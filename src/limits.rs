//! `lpm run`: start a command with resource limits.
//!
//! Follows the textbook's process-creation steps (OSC 3.3.1): fork, set up
//! the child, exec, and wait in the parent. Between fork and exec the child
//! may only make async-signal-safe system calls (OSC 4.6.1), so everything
//! that needs memory allocation (paths, file opening) happens in the parent
//! before the fork.
//!
//! Limits that cover a group of processes (memory, process count, CPU
//! share) use cgroup v2 when LPM may create one, which normally needs root.
//! Without it LPM falls back to the per-process `setrlimit` equivalents and
//! says so, because they are weaker:
//!
//! | option        | cgroup v2   | fallback                                   |
//! |---------------|-------------|--------------------------------------------|
//! | `--mem`       | memory.max  | RLIMIT_AS (virtual size, stricter than RSS) |
//! | `--max-procs` | pids.max    | RLIMIT_NPROC (counts *all* the user's processes) |
//! | `--cpu`       | cpu.max     | none                                       |

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus};
use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};

use crate::output::human_bytes;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Limits {
    pub memory_bytes: Option<u64>,
    /// Total CPU time in seconds (RLIMIT_CPU): SIGXCPU when reached.
    pub cpu_seconds: Option<u64>,
    pub open_files: Option<u64>,
    pub max_procs: Option<u64>,
    /// Share of one CPU, in percent (cgroup cpu.max).
    pub cpu_percent: Option<u32>,
    pub nice: Option<i32>,
}

impl Limits {
    pub fn needs_cgroup(&self) -> bool {
        self.memory_bytes.is_some() || self.max_procs.is_some() || self.cpu_percent.is_some()
    }
}

/// What happened, for the summary printed after the command exits.
#[derive(Debug, Default)]
pub struct Report {
    pub cgroup: Option<PathBuf>,
    pub oom_kills: u64,
    pub cpu_used_secs: Option<f64>,
    pub peak_memory: Option<u64>,
}

/// Why `run` failed, so the caller can answer like a shell does.
#[derive(Debug)]
pub enum RunError {
    /// Preparing the limits failed (cgroup files, bad arguments).
    Setup(io::Error),
    /// The command could not be started: not found, not executable, or a
    /// limit the kernel refused (EPERM from setpriority/setrlimit).
    Start(io::Error),
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Setup(e) => write!(f, "setting up limits: {e}"),
            RunError::Start(e) => write!(f, "starting the command: {e}"),
        }
    }
}

impl std::error::Error for RunError {}

/// Runs `argv` under `limits` and waits for it. `cgroup_root` defaults to
/// `/sys/fs/cgroup`. `note` hears how each limit was applied, before the
/// command starts, so a long-running job doesn't hide that information.
pub fn run(
    argv: &[String],
    limits: &Limits,
    cgroup_root: Option<&Path>,
    note: &mut dyn FnMut(&str),
) -> Result<(ExitStatus, Report), RunError> {
    let (program, args) =
        argv.split_first().ok_or_else(|| RunError::Setup(io::Error::other("no command given")))?;
    let mut report = Report::default();
    let mut notes: Vec<String> = Vec::new();

    let cgroup = if limits.needs_cgroup() {
        match Cgroup::create(cgroup_root.unwrap_or(Path::new("/sys/fs/cgroup")), limits, &mut notes) {
            Ok(cg) => Some(cg),
            Err(e) => {
                notes.push(format!("cgroup v2 not available ({e}); using per-process rlimits instead"));
                None
            }
        }
    } else {
        None
    };

    let mut rlimits: Vec<(Resource, u64, u64)> = Vec::new();
    if let Some(n) = limits.open_files {
        rlimits.push((libc::RLIMIT_NOFILE as _, n, n));
        notes.push(format!("open files limited to {n} (RLIMIT_NOFILE)"));
    }
    if let Some(secs) = limits.cpu_seconds {
        // SIGXCPU at the soft limit, SIGKILL one second later if it's caught.
        rlimits.push((libc::RLIMIT_CPU as _, secs, secs + 1));
        notes.push(format!("CPU time limited to {secs}s (RLIMIT_CPU)"));
    }
    if cgroup.is_none() {
        if let Some(bytes) = limits.memory_bytes {
            rlimits.push((libc::RLIMIT_AS as _, bytes, bytes));
            notes.push(format!(
                "memory limited to {} of virtual address space (RLIMIT_AS); stricter than resident memory",
                human_bytes(bytes)
            ));
        }
        if let Some(n) = limits.max_procs {
            rlimits.push((libc::RLIMIT_NPROC as _, n, n));
            notes.push(format!(
                "processes limited with RLIMIT_NPROC = {n}; this counts all of the user's processes and root ignores it"
            ));
        }
        if limits.cpu_percent.is_some() {
            notes.push("--cpu needs cgroup v2 (cpu.max); not applied".into());
        }
    }
    if let Some(n) = limits.nice {
        notes.push(format!("nice {n}"));
    }

    for line in &notes {
        note(line);
    }

    // Opened now because the child can't allocate a path after fork.
    let procs_file = match &cgroup {
        Some(cg) => {
            Some(OpenOptions::new().write(true).open(cg.path.join("cgroup.procs")).map_err(RunError::Setup)?)
        }
        None => None,
    };
    let procs_fd = procs_file.as_ref().map(|f| f.as_raw_fd());
    let nice = limits.nice;

    // Like `time` and shells: while we wait, Ctrl-C goes to the child (it's
    // in the same process group) and LPM stays to report and clean up.
    // TERM and HUP aimed at LPM are passed on to the child.
    let signals = WaitSignals::install();
    let (restore_int, restore_quit) = (!signals.int_was_ignored(), !signals.quit_was_ignored());

    let mut command = Command::new(program);
    command.args(args);
    // SAFETY: the closure runs in the forked child before exec and only
    // makes async-signal-safe system calls (signal, write, setpriority,
    // setrlimit) on plain values and a vector moved in beforehand. It
    // allocates nothing.
    unsafe {
        command.pre_exec(move || {
            // We ignore SIGINT/SIGQUIT while waiting, and an ignored signal
            // stays ignored across exec. Give the child the default back,
            // unless LPM itself was started with them ignored (a background
            // job), in which case the child should inherit that too.
            if restore_int {
                libc::signal(libc::SIGINT, libc::SIG_DFL);
            }
            if restore_quit {
                libc::signal(libc::SIGQUIT, libc::SIG_DFL);
            }
            if let Some(fd) = procs_fd {
                // Writing "0" moves the writing process into the cgroup.
                if libc::write(fd, b"0".as_ptr().cast(), 1) < 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            if let Some(n) = nice {
                if libc::setpriority(libc::PRIO_PROCESS as _, 0, n) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            for &(resource, soft, hard) in &rlimits {
                let limit = libc::rlimit { rlim_cur: soft as _, rlim_max: hard as _ };
                if libc::setrlimit(resource, &limit) != 0 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        });
    }

    let spawned = command.spawn();
    drop(procs_file);
    let status = match spawned {
        Ok(mut child) => {
            signals.forward_to(child.id() as i32);
            child.wait().map_err(RunError::Setup)
        }
        Err(e) => Err(RunError::Start(e)),
    };
    drop(signals);

    if let Some(cg) = cgroup {
        report.oom_kills = cg.counter("memory.events", "oom_kill").unwrap_or(0);
        report.cpu_used_secs = cg.counter("cpu.stat", "usage_usec").map(|us| us as f64 / 1e6);
        report.peak_memory =
            fs::read_to_string(cg.path.join("memory.peak")).ok().and_then(|s| s.trim().parse().ok());
        report.cgroup = Some(cg.path.clone());
        if let Err(e) = cg.remove() {
            note(&format!("could not remove {}: {e}", cg.path.display()));
        }
    }
    status.map(|status| (status, report))
}

/// Exit code as a shell reports it: the code, or 128 + signal number.
pub fn shell_exit_code(status: ExitStatus) -> i32 {
    status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0))
}

/// `64M` → 67108864. Binary suffixes K, M, G, T; fractions allowed.
pub fn parse_size(text: &str) -> Result<u64, String> {
    let text = text.trim();
    let (number, multiplier) = match text.chars().last().map(|c| c.to_ascii_uppercase()) {
        Some('K') => (&text[..text.len() - 1], 1u64 << 10),
        Some('M') => (&text[..text.len() - 1], 1 << 20),
        Some('G') => (&text[..text.len() - 1], 1 << 30),
        Some('T') => (&text[..text.len() - 1], 1 << 40),
        _ => (text, 1),
    };
    let bad = || format!("invalid size {text:?}; use a number with an optional K, M, G or T suffix");
    if number.is_empty() || !number.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(bad());
    }
    let value: f64 = number.parse().map_err(|_| bad())?;
    let bytes = value * multiplier as f64;
    if !(1.0..=u64::MAX as f64 / 2.0).contains(&bytes) {
        return Err(bad());
    }
    Ok(bytes as u64)
}

/// The v2 entry (`0::/path`) from `/proc/<pid>/cgroup`.
pub fn parse_own_cgroup(text: &str) -> Option<String> {
    text.lines().find_map(|l| l.strip_prefix("0::")).map(str::to_string)
}

/// `cpu.max` for a percentage of one CPU, with the default 100 ms period.
pub fn cpu_max(percent: u32) -> String {
    const PERIOD_US: u64 = 100_000;
    format!("{} {PERIOD_US}", PERIOD_US * percent as u64 / 100)
}

#[cfg(target_env = "gnu")]
type Resource = libc::__rlimit_resource_t;
#[cfg(not(target_env = "gnu"))]
type Resource = libc::c_int;

struct Cgroup {
    path: PathBuf,
}

impl Cgroup {
    /// Creates `<root>/lpm/run-<pid>-<n>` with the requested limits.
    fn create(root: &Path, limits: &Limits, notes: &mut Vec<String>) -> io::Result<Cgroup> {
        if !root.join("cgroup.controllers").exists() {
            return Err(io::Error::other(format!("{} is not a cgroup v2 mount", root.display())));
        }
        let parent = root.join("lpm");
        fs::create_dir_all(&parent)?;
        // Controllers must be enabled on every level above the leaf.
        for dir in [root, parent.as_path()] {
            for controller in ["+memory", "+pids", "+cpu"] {
                let _ = fs::write(dir.join("cgroup.subtree_control"), controller);
            }
        }
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let path =
            parent.join(format!("run-{}-{}", std::process::id(), COUNTER.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&path)?;
        notes.push(format!("running in cgroup {}", path.display()));
        let cg = Cgroup { path };

        let mut configure = || -> io::Result<()> {
            if let Some(bytes) = limits.memory_bytes {
                write_file(&cg.path.join("memory.max"), &bytes.to_string())?;
                // Without this the group would swap instead of hitting the limit.
                let _ = write_file(&cg.path.join("memory.swap.max"), "0");
                notes.push(format!("memory limited by cgroup memory.max = {}", human_bytes(bytes)));
            }
            if let Some(n) = limits.max_procs {
                write_file(&cg.path.join("pids.max"), &n.to_string())?;
                notes.push(format!("processes limited by cgroup pids.max = {n}"));
            }
            if let Some(pct) = limits.cpu_percent {
                write_file(&cg.path.join("cpu.max"), &cpu_max(pct))?;
                notes.push(format!("CPU limited by cgroup cpu.max to {pct}% of one CPU"));
            }
            Ok(())
        };
        if let Err(e) = configure() {
            let _ = cg.remove();
            return Err(e);
        }
        Ok(cg)
    }

    /// Reads `key value` lines such as `memory.events` and `cpu.stat`.
    fn counter(&self, file: &str, key: &str) -> Option<u64> {
        let text = fs::read_to_string(self.path.join(file)).ok()?;
        text.lines().find_map(|l| l.strip_prefix(key)?.trim().parse().ok())
    }

    /// Kills anything the command left running in the group, then removes it.
    fn remove(&self) -> io::Result<()> {
        if !self.path.exists() {
            return Ok(());
        }
        let _ = fs::write(self.path.join("cgroup.kill"), "1");
        let mut last = Ok(());
        for _ in 0..50 {
            last = fs::remove_dir(&self.path);
            match &last {
                Ok(()) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        last
    }
}

/// Any path out of `run`, including errors, removes the cgroup.
impl Drop for Cgroup {
    fn drop(&mut self) {
        let _ = self.remove();
    }
}

fn write_file(path: &Path, value: &str) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).open(path)?;
    file.write_all(value.as_bytes())
        .map_err(|e| io::Error::new(e.kind(), format!("writing {value:?} to {}: {e}", path.display())))
}

/// The child `lpm run` is waiting for, for the signal handler. 0 = none yet.
static CHILD_PID: AtomicI32 = AtomicI32::new(0);
/// A TERM/HUP that arrived before the child existed.
static PENDING_SIGNAL: AtomicI32 = AtomicI32::new(0);

extern "C" fn forward_signal(signal: libc::c_int) {
    // Only an atomic load and kill(2): both async-signal-safe.
    let pid = CHILD_PID.load(Ordering::SeqCst);
    if pid > 0 {
        // SAFETY: kill(2) takes plain integers.
        unsafe { libc::kill(pid, signal) };
    } else {
        PENDING_SIGNAL.store(signal, Ordering::SeqCst);
    }
}

/// While waiting for the child: ignore SIGINT/SIGQUIT (the terminal sends
/// them to the child too) and forward SIGTERM/SIGHUP to it. Restores the
/// previous dispositions when dropped.
struct WaitSignals {
    old: [(libc::c_int, libc::sighandler_t); 4],
}

impl WaitSignals {
    fn install() -> WaitSignals {
        CHILD_PID.store(0, Ordering::SeqCst);
        PENDING_SIGNAL.store(0, Ordering::SeqCst);
        let forward = forward_signal as extern "C" fn(libc::c_int) as libc::sighandler_t;
        // SAFETY: signal(2) with SIG_IGN or a handler that only does
        // async-signal-safe work.
        unsafe {
            WaitSignals {
                old: [
                    (libc::SIGINT, libc::signal(libc::SIGINT, libc::SIG_IGN)),
                    (libc::SIGQUIT, libc::signal(libc::SIGQUIT, libc::SIG_IGN)),
                    (libc::SIGTERM, libc::signal(libc::SIGTERM, forward)),
                    (libc::SIGHUP, libc::signal(libc::SIGHUP, forward)),
                ],
            }
        }
    }

    fn int_was_ignored(&self) -> bool {
        self.old[0].1 == libc::SIG_IGN
    }

    fn quit_was_ignored(&self) -> bool {
        self.old[1].1 == libc::SIG_IGN
    }

    fn forward_to(&self, pid: i32) {
        CHILD_PID.store(pid, Ordering::SeqCst);
        let pending = PENDING_SIGNAL.swap(0, Ordering::SeqCst);
        if pending != 0 {
            // SAFETY: kill(2) takes plain integers.
            unsafe { libc::kill(pid, pending) };
        }
    }
}

impl Drop for WaitSignals {
    fn drop(&mut self) {
        CHILD_PID.store(0, Ordering::SeqCst);
        for (signal, old) in self.old {
            // SAFETY: restores the dispositions that were installed before.
            unsafe { libc::signal(signal, old) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_use_binary_suffixes() {
        assert_eq!(parse_size("4096").unwrap(), 4096);
        assert_eq!(parse_size("64K").unwrap(), 64 * 1024);
        assert_eq!(parse_size("64M").unwrap(), 64 * 1024 * 1024);
        assert_eq!(parse_size("2g").unwrap(), 2 * 1024 * 1024 * 1024);
        assert_eq!(parse_size("1.5M").unwrap(), 1024 * 1024 * 3 / 2);
        for bad in ["", "M", "-5M", "12X", "1e9", "99999999999999999999T"] {
            assert!(parse_size(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn own_cgroup_comes_from_the_v2_line() {
        assert_eq!(
            parse_own_cgroup("0::/user.slice/session-2.scope\n"),
            Some("/user.slice/session-2.scope".into())
        );
        // v1 hierarchies are listed with a controller name; we only use v2.
        assert_eq!(parse_own_cgroup("12:memory:/docker/abc\n0::/\n"), Some("/".into()));
        assert_eq!(parse_own_cgroup("12:memory:/docker/abc\n"), None);
    }

    #[test]
    fn cpu_quota_becomes_cpu_max() {
        // cpu.max is "<quota> <period>" in microseconds.
        assert_eq!(cpu_max(50), "50000 100000");
        assert_eq!(cpu_max(250), "250000 100000"); // 2.5 CPUs
        assert_eq!(cpu_max(1), "1000 100000");
    }

    #[test]
    fn limits_report_what_they_need() {
        let none = Limits::default();
        assert!(!none.needs_cgroup());
        let mem = Limits { memory_bytes: Some(1 << 20), ..Limits::default() };
        assert!(mem.needs_cgroup());
        let nofile = Limits { open_files: Some(10), ..Limits::default() };
        assert!(!nofile.needs_cgroup());
    }

    #[test]
    fn exit_codes_follow_the_shell_convention() {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(shell_exit_code(std::process::ExitStatus::from_raw(3 << 8)), 3);
        assert_eq!(shell_exit_code(std::process::ExitStatus::from_raw(libc::SIGKILL)), 128 + 9);
    }

    #[test]
    fn run_applies_rlimits_and_nice_in_the_child() {
        let limits = Limits { open_files: Some(17), nice: Some(6), ..Limits::default() };
        let out = std::env::temp_dir().join(format!("lpm-limits-{}", std::process::id()));
        // The child records its own soft NOFILE limit and nice value.
        let script = format!("ulimit -n > {0}; cut -d' ' -f19 /proc/self/stat >> {0}", out.display());
        let argv = ["sh".to_string(), "-c".to_string(), script];
        let (status, report) = run(&argv, &limits, None, &mut |_| {}).unwrap();
        let seen = std::fs::read_to_string(&out).unwrap();
        let _ = std::fs::remove_file(&out);
        assert!(status.success());
        assert_eq!(seen.split_whitespace().collect::<Vec<_>>(), vec!["17", "6"]);
        assert!(report.cgroup.is_none(), "no cgroup needed for these limits");
    }

    #[test]
    fn missing_program_is_an_error_not_a_panic() {
        match run(&["definitely-not-a-program-xyz".to_string()], &Limits::default(), None, &mut |_| {}) {
            Err(RunError::Start(e)) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound),
            other => panic!("expected a start error, got {other:?}"),
        }
    }
}
