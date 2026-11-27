//! Reads process information from `/proc`.
//!
//! `/proc/<pid>/` is the kernel's view of each process control block. The
//! parsers here are pure functions over file contents so they can be tested
//! with fixed strings; `ProcFs` adds the file reading on top and takes a root
//! directory so tests can point it at a fake tree.

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::Instant;

use serde::Serialize;

pub type Pid = i32;

/// Set in the `flags` field of `/proc/<pid>/stat` for kernel threads.
const PF_KTHREAD: u64 = 0x0020_0000;

/// Scheduler state, the third field of `/proc/<pid>/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum State {
    Running,
    Sleeping,
    DiskSleep,
    Stopped,
    Traced,
    Zombie,
    Dead,
    Idle,
    Other(char),
}

impl State {
    pub fn from_letter(letter: char) -> State {
        match letter {
            'R' => State::Running,
            'S' => State::Sleeping,
            'D' => State::DiskSleep,
            'T' => State::Stopped,
            't' => State::Traced,
            'Z' => State::Zombie,
            'X' | 'x' => State::Dead,
            'I' => State::Idle,
            other => State::Other(other),
        }
    }

    pub fn letter(self) -> char {
        match self {
            State::Running => 'R',
            State::Sleeping => 'S',
            State::DiskSleep => 'D',
            State::Stopped => 'T',
            State::Traced => 't',
            State::Zombie => 'Z',
            State::Dead => 'X',
            State::Idle => 'I',
            State::Other(c) => c,
        }
    }

    pub fn describe(self) -> &'static str {
        match self {
            State::Running => "running",
            State::Sleeping => "sleeping",
            State::DiskSleep => "uninterruptible wait, usually I/O",
            State::Stopped => "stopped",
            State::Traced => "stopped by debugger",
            State::Zombie => "zombie, exited but not yet reaped",
            State::Dead => "dead",
            State::Idle => "idle kernel thread",
            State::Other(_) => "unknown",
        }
    }
}

/// Scheduling class, field 41 of `/proc/<pid>/stat` (`SCHED_*` constants).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum Policy {
    /// The default CFS class (`SCHED_OTHER`).
    Other,
    Fifo,
    RoundRobin,
    Batch,
    Idle,
    Deadline,
    Unknown,
}

impl Policy {
    fn from_number(n: u32) -> Policy {
        match n {
            0 => Policy::Other,
            1 => Policy::Fifo,
            2 => Policy::RoundRobin,
            3 => Policy::Batch,
            5 => Policy::Idle,
            6 => Policy::Deadline,
            _ => Policy::Unknown,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Policy::Other => "SCHED_OTHER (CFS)",
            Policy::Fifo => "SCHED_FIFO (real-time)",
            Policy::RoundRobin => "SCHED_RR (real-time)",
            Policy::Batch => "SCHED_BATCH",
            Policy::Idle => "SCHED_IDLE",
            Policy::Deadline => "SCHED_DEADLINE",
            Policy::Unknown => "unknown",
        }
    }
}

/// Converts the `priority` field of `/proc/<pid>/stat` to the kernel's
/// global 0-139 scale: real-time tasks 0-99, normal tasks 100-139 with
/// nice -20 at 100. Lower is more important. The kernel prints `prio - 100`.
pub fn global_priority(stat_priority: i64) -> i64 {
    stat_priority + 100
}

/// The subset of `/proc/<pid>/stat` that LPM uses.
#[derive(Debug, Clone, PartialEq)]
pub struct StatFields {
    pub pid: Pid,
    pub comm: String,
    pub state: State,
    pub ppid: Pid,
    pub utime: u64,
    pub stime: u64,
    pub priority: i64,
    pub nice: i32,
    pub threads: u32,
    /// Clock ticks after boot. Together with the PID this identifies a
    /// process even if the PID is later reused.
    pub start_time: u64,
    pub vsize_bytes: u64,
    pub rss_pages: u64,
    pub kernel_thread: bool,
    pub policy: Policy,
}

/// Parses one `/proc/<pid>/stat` line.
///
/// `comm` sits in parentheses and may itself contain spaces and `)`, so the
/// fields after it are found by splitting at the *last* `)`.
pub fn parse_stat(line: &str) -> io::Result<StatFields> {
    let open = line.find('(').ok_or_else(|| bad("stat: missing '('"))?;
    let close = line.rfind(')').ok_or_else(|| bad("stat: missing ')'"))?;
    if close < open {
        return Err(bad("stat: malformed comm"));
    }
    let pid = parse_num(line[..open].trim(), "pid")?;
    let comm = line[open + 1..close].to_string();

    // rest[0] is field 3 (state); field N is rest[N - 3].
    let rest: Vec<&str> = line[close + 1..].split_whitespace().collect();
    if rest.len() < 22 {
        return Err(bad("stat: too few fields"));
    }
    let state_letter = rest[0].chars().next().ok_or_else(|| bad("stat: empty state"))?;
    let flags: u64 = parse_num(rest[6], "flags")?;

    Ok(StatFields {
        pid,
        comm,
        state: State::from_letter(state_letter),
        ppid: parse_num(rest[1], "ppid")?,
        utime: parse_num(rest[11], "utime")?,
        stime: parse_num(rest[12], "stime")?,
        priority: parse_num(rest[15], "priority")?,
        nice: parse_num(rest[16], "nice")?,
        threads: parse_num(rest[17], "num_threads")?,
        start_time: parse_num(rest[19], "starttime")?,
        vsize_bytes: parse_num(rest[20], "vsize")?,
        rss_pages: parse_num(rest[21], "rss")?,
        kernel_thread: flags & PF_KTHREAD != 0,
        // Field 41; missing on very old kernels, so not an error.
        policy: rest.get(38).and_then(|f| f.parse().ok()).map_or(Policy::Unknown, Policy::from_number),
    })
}

/// Effective UID from `/proc/<pid>/status` (second column of `Uid:`), the
/// same user `ps` shows.
pub fn parse_status_euid(status: &str) -> Option<u32> {
    let line = status.lines().find(|l| l.starts_with("Uid:"))?;
    line.split_whitespace().nth(2)?.parse().ok()
}

/// `(voluntary, involuntary)` context switches from `/proc/<pid>/status`.
pub fn parse_status_switches(status: &str) -> Option<(u64, u64)> {
    let field = |key: &str| -> Option<u64> {
        status.lines().find_map(|l| l.strip_prefix(key)).and_then(|v| v.trim().parse().ok())
    };
    Some((field("voluntary_ctxt_switches:")?, field("nonvoluntary_ctxt_switches:")?))
}

/// Whether a process mostly waits (I/O-bound) or mostly computes
/// (CPU-bound), judged from how it gives up the CPU. A voluntary switch
/// means it blocked; an involuntary one means its time slice ran out.
///
/// Limitation: these are lifetime totals, so a process that changed
/// behaviour shows its average.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Boundness {
    IoBound,
    CpuBound,
    Mixed,
    Unknown,
}

impl Boundness {
    /// Fewer switches than this says nothing useful.
    const MIN_SWITCHES: u64 = 50;

    pub fn classify(switches: Option<(u64, u64)>) -> Boundness {
        let Some((voluntary, involuntary)) = switches else {
            return Boundness::Unknown;
        };
        let total = voluntary + involuntary;
        if total < Self::MIN_SWITCHES {
            return Boundness::Unknown;
        }
        let voluntary_share = voluntary as f64 / total as f64;
        if voluntary_share >= 0.8 {
            Boundness::IoBound
        } else if voluntary_share <= 0.2 {
            Boundness::CpuBound
        } else {
            Boundness::Mixed
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Boundness::IoBound => "I/O-bound (mostly blocks and waits)",
            Boundness::CpuBound => "CPU-bound (mostly preempted at end of time slice)",
            Boundness::Mixed => "mixed",
            Boundness::Unknown => "not enough data",
        }
    }
}

/// Splits `/proc/<pid>/cmdline` on NUL bytes. Kernel threads have an empty
/// command line.
pub fn parse_cmdline(raw: &[u8]) -> Vec<String> {
    let raw = raw.strip_suffix(b"\0").unwrap_or(raw);
    if raw.is_empty() {
        return Vec::new();
    }
    raw.split(|&b| b == 0).map(|arg| String::from_utf8_lossy(arg).into_owned()).collect()
}

/// Machine-wide CPU time from `/proc/stat`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CpuTotals {
    /// Sum of every column of the aggregate `cpu` line, in clock ticks.
    pub total_ticks: u64,
    pub cpus: usize,
}

pub fn parse_cpu_totals(stat: &str) -> io::Result<CpuTotals> {
    let mut total_ticks = None;
    let mut cpus = 0;
    for line in stat.lines() {
        let mut cols = line.split_whitespace();
        match cols.next() {
            Some("cpu") => {
                // user nice system idle iowait irq softirq steal. The next two
                // (guest, guest_nice) are already counted in user and nice.
                total_ticks = Some(cols.take(8).filter_map(|c| c.parse::<u64>().ok()).sum());
            }
            Some(name) if name.starts_with("cpu") => cpus += 1,
            _ => {}
        }
    }
    let total_ticks = total_ticks.ok_or_else(|| bad("/proc/stat: no cpu line"))?;
    Ok(CpuTotals { total_ticks, cpus: cpus.max(1) })
}

/// `MemTotal` from `/proc/meminfo`, in bytes.
pub fn parse_mem_total(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemTotal:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kib * 1024)
}

/// One process as LPM sees it: the parsed stat line plus owner and argv.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Process {
    pub pid: Pid,
    pub ppid: Pid,
    pub comm: String,
    pub state: State,
    pub uid: u32,
    pub priority: i64,
    pub nice: i32,
    pub threads: u32,
    pub utime: u64,
    pub stime: u64,
    pub start_time: u64,
    pub vsize_bytes: u64,
    pub rss_bytes: u64,
    pub cmdline: Vec<String>,
    pub kernel_thread: bool,
    pub policy: Policy,
    /// `(voluntary, involuntary)` context switches, if the kernel reports them.
    pub switches: Option<(u64, u64)>,
}

impl Process {
    /// Full command line, or `[comm]` for kernel threads, like `ps`.
    pub fn command(&self) -> String {
        if self.cmdline.is_empty() {
            format!("[{}]", self.comm)
        } else {
            self.cmdline.join(" ")
        }
    }

    pub fn cpu_ticks(&self) -> u64 {
        self.utime + self.stime
    }
}

/// Everything read from `/proc` at one moment.
#[derive(Debug, Clone)]
pub struct Snapshot {
    pub taken_at: Instant,
    pub cpu: CpuTotals,
    pub mem_total_bytes: u64,
    pub processes: Vec<Process>,
}

#[derive(Debug, Clone)]
pub struct ProcFs {
    root: PathBuf,
}

impl ProcFs {
    pub fn new(root: impl AsRef<Path>) -> ProcFs {
        ProcFs { root: root.as_ref().to_path_buf() }
    }

    pub fn system() -> ProcFs {
        ProcFs::new("/proc")
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn pid_dir(&self, pid: Pid) -> PathBuf {
        self.root.join(pid.to_string())
    }

    pub fn pids(&self) -> io::Result<Vec<Pid>> {
        let mut pids = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            if let Some(pid) = entry?.file_name().to_str().and_then(|n| n.parse().ok()) {
                pids.push(pid);
            }
        }
        Ok(pids)
    }

    /// Reads one process. `Ok(None)` means it no longer exists, which is
    /// normal: processes exit all the time while we are reading.
    pub fn process(&self, pid: Pid) -> io::Result<Option<Process>> {
        let dir = self.pid_dir(pid);
        let stat = match vanished_is_none(read_proc_file(&dir.join("stat")))? {
            Some(raw) => parse_stat(&String::from_utf8_lossy(&raw))?,
            None => return Ok(None),
        };
        // The directory is owned by the process's effective UID (proc(5)),
        // so one stat() replaces generating and parsing all of `status`.
        // Caveat from proc(5): non-dumpable (e.g. setuid) processes show as root.
        let Some(owner) = vanished_is_none(fs::metadata(&dir))? else {
            return Ok(None);
        };
        let Some(cmdline) = vanished_is_none(read_proc_file(&dir.join("cmdline")))? else {
            return Ok(None);
        };

        Ok(Some(Process {
            pid: stat.pid,
            ppid: stat.ppid,
            comm: stat.comm,
            state: stat.state,
            uid: owner.uid(),
            priority: stat.priority,
            nice: stat.nice,
            threads: stat.threads,
            utime: stat.utime,
            stime: stat.stime,
            start_time: stat.start_time,
            vsize_bytes: stat.vsize_bytes,
            rss_bytes: stat.rss_pages * page_size(),
            cmdline: parse_cmdline(&cmdline),
            kernel_thread: stat.kernel_thread,
            policy: stat.policy,
            // Read on demand by `switches()`; too costly for every sample.
            switches: None,
        }))
    }

    /// `(voluntary, involuntary)` context switches, from `status`.
    pub fn switches(&self, pid: Pid) -> io::Result<Option<(u64, u64)>> {
        Ok(vanished_is_none(fs::read_to_string(self.pid_dir(pid).join("status")))?
            .and_then(|status| parse_status_switches(&status)))
    }

    pub fn cpu_totals(&self) -> io::Result<CpuTotals> {
        parse_cpu_totals(&fs::read_to_string(self.root.join("stat"))?)
    }

    pub fn snapshot(&self) -> io::Result<Snapshot> {
        let cpu = self.cpu_totals()?;
        let mem_total_bytes =
            fs::read_to_string(self.root.join("meminfo")).ok().and_then(|m| parse_mem_total(&m)).unwrap_or(0);
        let pids = self.pids()?;
        let mut processes = Vec::with_capacity(pids.len());
        for pid in pids {
            // One unreadable or malformed process must not hide all the others.
            if let Ok(Some(process)) = self.process(pid) {
                processes.push(process);
            }
        }
        Ok(Snapshot { taken_at: Instant::now(), cpu, mem_total_bytes, processes })
    }
}

pub fn page_size() -> u64 {
    static PAGE_SIZE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *PAGE_SIZE.get_or_init(|| {
        // SAFETY: sysconf has no preconditions and only reads a system constant.
        let size = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
        if size > 0 {
            size as u64
        } else {
            4096
        }
    })
}

pub fn clock_ticks_per_second() -> u64 {
    // SAFETY: as above.
    let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if ticks > 0 {
        ticks as u64
    } else {
        100
    }
}

/// Reads a whole `/proc` file with plain open/read/close.
///
/// `fs::read` first calls `statx` to size its buffer, which is useless here
/// (proc files report size 0) and doubles the system calls per file. This
/// matters because a snapshot reads two files for every process.
pub fn read_proc_file(path: &Path) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut file = fs::File::open(path)?;
    let mut data = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match file.read(&mut chunk) {
            Ok(0) => return Ok(data),
            Ok(n) => {
                data.extend_from_slice(&chunk[..n]);
                // /proc files are generated whole by the kernel (seq_file):
                // a read that doesn't fill the buffer has reached the end.
                // procps relies on the same thing. Skipping the extra
                // read-to-EOF saves one system call per file.
                if n < chunk.len() {
                    return Ok(data);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

/// Maps "file is gone" errors to `None`. ESRCH shows up when the process
/// exits while the kernel is producing the file.
fn vanished_is_none<T>(result: io::Result<T>) -> io::Result<Option<T>> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ESRCH) => Ok(None),
        Err(e) => Err(e),
    }
}

fn parse_num<T: std::str::FromStr>(field: &str, name: &str) -> io::Result<T> {
    field.parse().map_err(|_| bad(&format!("stat: bad {name} {field:?}")))
}

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    // Real line from a kernel, with a comm that contains a space and a ')'.
    const STAT_TRICKY: &str = "4242 (my (weird) prog) S 1 4242 4242 0 -1 4194560 120 0 0 0 \
        37 12 0 0 20 5 3 0 98765 10485760 256 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 \
        0 17 2 0 0 0 0 0";

    #[test]
    fn stat_parses_comm_with_spaces_and_parens() {
        let stat = parse_stat(STAT_TRICKY).unwrap();
        assert_eq!(stat.pid, 4242);
        assert_eq!(stat.comm, "my (weird) prog");
        assert_eq!(stat.state, State::Sleeping);
        assert_eq!(stat.ppid, 1);
        assert_eq!(stat.utime, 37);
        assert_eq!(stat.stime, 12);
        assert_eq!(stat.priority, 20);
        assert_eq!(stat.nice, 5);
        assert_eq!(stat.threads, 3);
        assert_eq!(stat.start_time, 98765);
        assert_eq!(stat.vsize_bytes, 10_485_760);
        assert_eq!(stat.rss_pages, 256);
        assert!(!stat.kernel_thread);
    }

    #[test]
    fn stat_flags_mark_kernel_threads() {
        // flags = 0x00208040 has PF_KTHREAD (0x00200000) set.
        let line = "2 (kthreadd) S 0 0 0 0 -1 2129984 0 0 0 0 0 0 0 0 20 0 1 0 2 0 0 \
            18446744073709551615 0 0 0 0 0 0 0 2147483647 0 0 0 0 17 0 0 0 0 0 0";
        assert!(parse_stat(line).unwrap().kernel_thread);
    }

    #[test]
    fn stat_negative_nice_and_every_state_letter() {
        let cases = [
            ('R', State::Running),
            ('S', State::Sleeping),
            ('D', State::DiskSleep),
            ('T', State::Stopped),
            ('t', State::Traced),
            ('Z', State::Zombie),
            ('X', State::Dead),
            ('I', State::Idle),
            ('W', State::Other('W')),
        ];
        for (letter, state) in cases {
            let line = format!("7 (x) {letter} 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 0 -10 1 0 5 0 0 0");
            let stat = parse_stat(&line).unwrap();
            assert_eq!(stat.state, state, "letter {letter}");
            assert_eq!(stat.state.letter(), letter);
            assert_eq!(stat.nice, -10);
        }
    }

    #[test]
    fn stat_rejects_garbage() {
        for bad in [
            "",
            "12",
            "12 (unterminated S 1",
            "12 (x)",
            "12 (x) S 1 2",
            "abc (x) S 1 0 0 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0",
            "12 (x) S notanumber 0 0 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0",
        ] {
            assert!(parse_stat(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn stat_reads_scheduling_policy_when_present() {
        assert_eq!(parse_stat(STAT_TRICKY).unwrap().policy, Policy::Other);
        // Same line with field 41 (policy) set to 1 = SCHED_FIFO.
        let fifo = STAT_TRICKY.replacen(" 17 2 0 0 0 ", " 17 2 0 1 0 ", 1);
        assert_eq!(parse_stat(&fifo).unwrap().policy, Policy::Fifo);
        // Very old kernels stop before field 41.
        let short = "7 (x) S 1 7 7 0 -1 0 0 0 0 0 0 0 0 0 20 0 1 0 5 0 0";
        assert_eq!(parse_stat(short).unwrap().policy, Policy::Unknown);
    }

    #[test]
    fn global_priority_follows_the_0_to_139_scale() {
        // Kernel /proc prints prio - 100: normal tasks 0..39, real-time -100..-2.
        assert_eq!(global_priority(20), 120); // nice 0
        assert_eq!(global_priority(0), 100); // nice -20
        assert_eq!(global_priority(39), 139); // nice 19
        assert_eq!(global_priority(-100), 0); // RT priority 99
        assert_eq!(global_priority(-2), 98); // RT priority 1
    }

    #[test]
    fn status_reads_context_switch_counts() {
        let status = "voluntary_ctxt_switches:\t150\nnonvoluntary_ctxt_switches:\t3\n";
        assert_eq!(parse_status_switches(status), Some((150, 3)));
        assert_eq!(parse_status_switches("Name:\tx\n"), None);
    }

    #[test]
    fn boundness_needs_enough_switches_and_a_clear_ratio() {
        assert_eq!(Boundness::classify(Some((900, 20))), Boundness::IoBound);
        assert_eq!(Boundness::classify(Some((10, 400))), Boundness::CpuBound);
        assert_eq!(Boundness::classify(Some((300, 250))), Boundness::Mixed);
        assert_eq!(Boundness::classify(Some((3, 1))), Boundness::Unknown);
        assert_eq!(Boundness::classify(None), Boundness::Unknown);
    }

    #[test]
    fn status_reads_effective_uid() {
        let status = "Name:\tbash\nState:\tS (sleeping)\nUid:\t1000\t1001\t1000\t1000\n\
            Gid:\t1000\t1000\t1000\t1000\nThreads:\t1\n";
        assert_eq!(parse_status_euid(status), Some(1001));
        assert_eq!(parse_status_euid("Name:\tx\n"), None);
        assert_eq!(parse_status_euid("Uid:\tbogus\n"), None);
    }

    #[test]
    fn cmdline_splits_on_nul_and_drops_trailing_empty() {
        assert_eq!(parse_cmdline(b"sleep\x0030\x00"), vec!["sleep", "30"]);
        assert_eq!(parse_cmdline(b"a\x00\x00b\x00"), vec!["a", "", "b"]);
        assert!(parse_cmdline(b"").is_empty());
        // Some programs rewrite argv into one space-separated string.
        assert_eq!(parse_cmdline(b"nginx: worker process"), vec!["nginx: worker process"]);
        // Invalid UTF-8 must not panic.
        assert_eq!(parse_cmdline(b"\xff\xfe\x00"), vec!["\u{fffd}\u{fffd}"]);
    }

    #[test]
    fn cpu_line_sums_all_columns_and_counts_cpus() {
        let stat = "cpu  100 5 50 1000 20 0 3 0 0 0\n\
            cpu0 50 2 25 500 10 0 1 0 0 0\n\
            cpu1 50 3 25 500 10 0 2 0 0 0\n\
            intr 12345\nctxt 999\n";
        let cpu = parse_cpu_totals(stat).unwrap();
        assert_eq!(cpu.total_ticks, 1178);
        assert_eq!(cpu.cpus, 2);
        assert!(parse_cpu_totals("intr 1\n").is_err());
        // guest and guest_nice (columns 9-10) are already inside user and
        // nice; counting them again would make every CPU% read low.
        let with_guests = parse_cpu_totals("cpu  100 0 0 100 0 0 0 0 50 7\ncpu0 1\n").unwrap();
        assert_eq!(with_guests.total_ticks, 200);
    }

    #[test]
    fn proc_file_reader_handles_multiple_chunks_and_empty_files() {
        let dir = std::env::temp_dir().join(format!("lpm-read-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..10_000u32).map(|i| (i % 251) as u8).collect();
        fs::write(dir.join("big"), &big).unwrap();
        fs::write(dir.join("empty"), b"").unwrap();
        assert_eq!(read_proc_file(&dir.join("big")).unwrap(), big);
        assert!(read_proc_file(&dir.join("empty")).unwrap().is_empty());
        assert_eq!(read_proc_file(&dir.join("missing")).unwrap_err().kind(), io::ErrorKind::NotFound);
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn meminfo_total_in_bytes() {
        let meminfo = "MemTotal:        2048 kB\nMemFree:  1 kB\n";
        assert_eq!(parse_mem_total(meminfo), Some(2048 * 1024));
        assert_eq!(parse_mem_total("MemFree: 1 kB\n"), None);
    }

    /// Builds a throwaway /proc-like directory under the system temp dir.
    struct FakeProc(PathBuf);

    impl FakeProc {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("lpm-fake-{tag}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("stat"), "cpu  10 0 10 80 0 0 0 0 0 0\ncpu0 10 0 10 80 0 0 0 0 0 0\n")
                .unwrap();
            fs::write(dir.join("meminfo"), "MemTotal: 1000 kB\n").unwrap();
            fs::create_dir(dir.join("self")).unwrap(); // non-numeric entries are ignored
            FakeProc(dir)
        }

        fn add(&self, pid: i32, ppid: i32, comm: &str, argv: &[u8]) {
            let p = self.0.join(pid.to_string());
            fs::create_dir(&p).unwrap();
            fs::write(
                p.join("stat"),
                format!("{pid} ({comm}) S {ppid} 0 0 0 -1 0 0 0 0 0 4 2 0 0 20 0 1 0 100 4096 3 0"),
            )
            .unwrap();
            fs::write(p.join("status"), "Uid:\t0\t0\t0\t0\n").unwrap();
            fs::write(p.join("cmdline"), argv).unwrap();
        }
    }

    impl Drop for FakeProc {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn fake_tree_snapshot_lists_numeric_dirs_and_skips_vanished() {
        let fake = FakeProc::new("snap");
        fake.add(1, 0, "init", b"/sbin/init\x00");
        fake.add(20, 1, "worker", b"worker\x00--fast\x00");
        // A process that exited between readdir and open: directory but no stat.
        fs::create_dir(fake.0.join("30")).unwrap();

        let procfs = ProcFs::new(&fake.0);
        let mut pids = procfs.pids().unwrap();
        pids.sort();
        assert_eq!(pids, vec![1, 20, 30]);

        assert!(procfs.process(30).unwrap().is_none());
        assert!(procfs.process(999).unwrap().is_none());

        let snap = procfs.snapshot().unwrap();
        assert_eq!(snap.processes.len(), 2);
        assert_eq!(snap.cpu.total_ticks, 100);
        assert_eq!(snap.mem_total_bytes, 1000 * 1024);

        let worker = snap.processes.iter().find(|p| p.pid == 20).unwrap();
        assert_eq!(worker.ppid, 1);
        assert_eq!(worker.comm, "worker");
        assert_eq!(worker.cmdline, vec!["worker", "--fast"]);
        // Owner of the fake directory, i.e. whoever runs the test.
        assert_eq!(worker.uid, unsafe { libc::geteuid() });
        assert_eq!(worker.rss_bytes, 3 * page_size());
    }

    #[test]
    fn real_proc_contains_this_test_process() {
        let procfs = ProcFs::system();
        let me = procfs.process(std::process::id() as Pid).unwrap().expect("own pid");
        assert_eq!(me.pid, std::process::id() as Pid);
        assert!(me.threads >= 1);
        assert!(me.rss_bytes > 0);
        assert_eq!(me.policy, Policy::Other);
        assert!(procfs.switches(me.pid).unwrap().is_some(), "kernel reports context switches");
        assert_eq!(me.uid, unsafe { libc::geteuid() });
        let snap = procfs.snapshot().unwrap();
        assert!(snap.processes.iter().any(|p| p.pid == me.ppid || me.ppid == 0));
        assert!(snap.cpu.cpus >= 1);
    }
}
