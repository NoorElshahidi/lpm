//! Acting on processes: signals and priority, with safeguards.
//!
//! Two things go wrong with `kill` in practice: hitting something critical
//! (PID 1, your own shell) and hitting the wrong process because the PID was
//! recycled after you looked. `Guard` handles the first. `Target` remembers
//! the process start time and re-checks it before every syscall, which
//! handles the second for everything except a microsecond-wide window.
//! Limitation: `pidfd_send_signal` (Linux 5.3+) would close that window.

use std::fmt;
use std::io;
use std::str::FromStr;
use std::thread;
use std::time::{Duration, Instant};

use crate::procfs::{Pid, ProcFs, Process, State};
use crate::tree::Tree;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Signal {
    Hup,
    Int,
    Quit,
    Kill,
    Usr1,
    Usr2,
    Term,
    Cont,
    Stop,
}

impl Signal {
    const ALL: [Signal; 9] = [
        Signal::Hup,
        Signal::Int,
        Signal::Quit,
        Signal::Kill,
        Signal::Usr1,
        Signal::Usr2,
        Signal::Term,
        Signal::Cont,
        Signal::Stop,
    ];

    /// Name without the SIG prefix, and number.
    fn spec(self) -> (&'static str, libc::c_int) {
        match self {
            Signal::Hup => ("HUP", libc::SIGHUP),
            Signal::Int => ("INT", libc::SIGINT),
            Signal::Quit => ("QUIT", libc::SIGQUIT),
            Signal::Kill => ("KILL", libc::SIGKILL),
            Signal::Usr1 => ("USR1", libc::SIGUSR1),
            Signal::Usr2 => ("USR2", libc::SIGUSR2),
            Signal::Term => ("TERM", libc::SIGTERM),
            Signal::Cont => ("CONT", libc::SIGCONT),
            Signal::Stop => ("STOP", libc::SIGSTOP),
        }
    }

    pub fn number(self) -> libc::c_int {
        self.spec().1
    }

    pub fn name(self) -> &'static str {
        self.spec().0
    }
}

impl fmt::Display for Signal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SIG{}", self.name())
    }
}

impl FromStr for Signal {
    type Err = String;

    /// Accepts `TERM`, `SIGTERM`, `term` or the number `15`.
    fn from_str(s: &str) -> Result<Signal, String> {
        let upper = s.to_ascii_uppercase();
        let name = upper.strip_prefix("SIG").unwrap_or(&upper);
        let number: Option<libc::c_int> = s.parse().ok();
        Self::ALL
            .into_iter()
            .find(|sig| sig.name() == name || Some(sig.number()) == number)
            .ok_or_else(|| format!("unsupported signal {s:?} (HUP INT QUIT KILL USR1 USR2 TERM CONT STOP)"))
    }
}

/// Why LPM refused to touch a process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Init,
    Itself,
    Ancestor,
    KernelThread,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Refusal::Init => "PID 0/1 is init; signalling it can take the whole system down",
            Refusal::Itself => "that is LPM itself",
            Refusal::Ancestor => {
                "that process started LPM (probably your shell); pass --force if you mean it"
            }
            Refusal::KernelThread => "kernel threads can't be managed from user space",
        })
    }
}

/// The processes LPM must not act on without care.
#[derive(Debug, Clone)]
pub struct Guard {
    pub self_pid: Pid,
    pub ancestors: Vec<Pid>,
    /// Allows ancestors. Init, self and kernel threads stay refused.
    pub force: bool,
}

impl Guard {
    pub fn current(procfs: &ProcFs, force: bool) -> io::Result<Guard> {
        let snapshot = procfs.snapshot()?;
        let tree = Tree::build(snapshot.processes.iter().map(|p| (p.pid, p.ppid)));
        let self_pid = std::process::id() as Pid;
        Ok(Guard { self_pid, ancestors: tree.ancestors(self_pid), force })
    }

    pub fn check(&self, process: &Process) -> Result<(), Refusal> {
        if process.pid <= 1 {
            Err(Refusal::Init)
        } else if process.pid == self.self_pid {
            Err(Refusal::Itself)
        } else if process.kernel_thread {
            Err(Refusal::KernelThread)
        } else if !self.force && self.ancestors.contains(&process.pid) {
            Err(Refusal::Ancestor)
        } else {
            Ok(())
        }
    }
}

/// What a bulk action will do, decided before anything is sent so it can
/// be shown to the user (dry run, confirmation) first.
#[derive(Debug, Default)]
pub struct Plan {
    pub act: Vec<Target>,
    pub refused: Vec<(Process, Refusal)>,
    /// Already dead; signalling does nothing, the parent has to reap them.
    pub zombies: Vec<Process>,
}

impl Plan {
    pub fn new(candidates: Vec<Process>, guard: &Guard) -> Plan {
        let mut plan = Plan::default();
        let mut seen = std::collections::HashSet::new();
        for process in candidates {
            if !seen.insert(process.pid) {
                continue;
            }
            match guard.check(&process) {
                Err(refusal) => plan.refused.push((process, refusal)),
                Ok(()) if process.state == State::Zombie => plan.zombies.push(process),
                Ok(()) => plan.act.push(Target::of(&process)),
            }
        }
        plan
    }
}

/// How `terminate` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Exited within the grace period after SIGTERM.
    Terminated,
    /// Ignored SIGTERM and was sent SIGKILL.
    Killed,
    /// Had already exited before we signalled it.
    AlreadyGone,
}

/// A process identified by PID *and* start time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub pid: Pid,
    pub start_time: u64,
    pub comm: String,
}

impl Target {
    pub fn of(process: &Process) -> Target {
        Target { pid: process.pid, start_time: process.start_time, comm: process.comm.clone() }
    }

    pub fn lookup(procfs: &ProcFs, pid: Pid) -> io::Result<Target> {
        procfs.process(pid)?.map(|p| Target::of(&p)).ok_or_else(|| gone(pid))
    }

    /// Sends `signal` if this is still the same process.
    pub fn send(&self, procfs: &ProcFs, signal: Signal) -> io::Result<()> {
        self.verify(procfs)?;
        // SAFETY: kill(2) takes plain integers and has no memory effects.
        let rc = unsafe { libc::kill(self.pid, signal.number()) };
        if rc == 0 {
            Ok(())
        } else {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                Err(gone(self.pid))
            } else {
                Err(err)
            }
        }
    }

    /// SIGTERM, wait up to `grace`, then SIGKILL if it's still there.
    pub fn terminate(&self, procfs: &ProcFs, grace: Duration) -> io::Result<Outcome> {
        match self.send(procfs, Signal::Term) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Outcome::AlreadyGone),
            Err(e) => return Err(e),
        }
        Ok(kill_survivors(procfs, std::slice::from_ref(self), grace)?[0])
    }

    /// Sets the nice value (-20 is most favoured, 19 least).
    pub fn renice(&self, procfs: &ProcFs, nice: i32) -> io::Result<()> {
        if !(-20..=19).contains(&nice) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "nice must be between -20 and 19"));
        }
        self.verify(procfs)?;
        // SAFETY: setpriority(2) takes plain integers. The `which` argument's
        // C type differs between libc targets, hence the cast.
        let rc = unsafe { libc::setpriority(libc::PRIO_PROCESS as _, self.pid as libc::id_t, nice) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// True once the process is gone or a zombie (dead, just not reaped).
    fn has_exited(&self, procfs: &ProcFs) -> io::Result<bool> {
        Ok(match procfs.process(self.pid)? {
            None => true,
            Some(p) => p.start_time != self.start_time || p.state == State::Zombie,
        })
    }

    fn verify(&self, procfs: &ProcFs) -> io::Result<()> {
        match procfs.process(self.pid)? {
            None => Err(gone(self.pid)),
            Some(p) if p.start_time != self.start_time => Err(io::Error::other(format!(
                "PID {} was reused by another process ({}); not signalling it",
                self.pid, p.comm
            ))),
            Some(_) => Ok(()),
        }
    }
}

/// After SIGTERM has been sent: waits up to `grace` for every target to
/// exit, then sends SIGKILL to whatever is left. All targets share one
/// deadline, so ten stubborn processes take `grace`, not ten times it.
pub fn kill_survivors(procfs: &ProcFs, targets: &[Target], grace: Duration) -> io::Result<Vec<Outcome>> {
    let mut outcomes = vec![Outcome::Terminated; targets.len()];
    let mut alive: Vec<usize> = (0..targets.len()).collect();
    let deadline = Instant::now() + grace;
    loop {
        let mut still = Vec::with_capacity(alive.len());
        for i in alive {
            if !targets[i].has_exited(procfs)? {
                still.push(i);
            }
        }
        alive = still;
        if alive.is_empty() || Instant::now() >= deadline {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    for &i in &alive {
        match targets[i].send(procfs, Signal::Kill) {
            Ok(()) => outcomes[i] = Outcome::Killed,
            // It exited between the last check and the KILL.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    // SIGKILL can't be caught, but delivery isn't instant; give it a moment.
    let settle = Instant::now() + Duration::from_secs(2);
    while Instant::now() < settle {
        let mut done = true;
        for &i in &alive {
            done &= targets[i].has_exited(procfs)?;
        }
        if done {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    Ok(outcomes)
}

fn gone(pid: Pid) -> io::Error {
    io::Error::new(io::ErrorKind::NotFound, format!("process {pid} no longer exists"))
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{ProcFs, State};
    use std::process::{Child, Command};
    use std::time::Duration;

    fn spawn(script: &str) -> Child {
        let child = Command::new("sh").args(["-c", script]).spawn().unwrap();
        // Give the shell time to install its traps before we signal it.
        std::thread::sleep(Duration::from_millis(150));
        child
    }

    fn target_of(child: &Child) -> Target {
        Target::lookup(&ProcFs::system(), child.id() as Pid).unwrap()
    }

    fn fake(pid: Pid, kernel_thread: bool) -> Process {
        Process {
            pid,
            ppid: 1,
            comm: "x".into(),
            state: State::Sleeping,
            uid: 0,
            priority: 20,
            nice: 0,
            threads: 1,
            utime: 0,
            stime: 0,
            start_time: 1,
            vsize_bytes: 0,
            rss_bytes: 0,
            cmdline: vec![],
            kernel_thread,
            policy: crate::procfs::Policy::Other,
            switches: None,
        }
    }

    #[test]
    fn signal_names_and_numbers_parse() {
        assert_eq!("TERM".parse::<Signal>().unwrap(), Signal::Term);
        assert_eq!("sigkill".parse::<Signal>().unwrap(), Signal::Kill);
        assert_eq!("9".parse::<Signal>().unwrap(), Signal::Kill);
        assert_eq!("hup".parse::<Signal>().unwrap(), Signal::Hup);
        assert_eq!("STOP".parse::<Signal>().unwrap().number(), libc::SIGSTOP);
        assert!("BOGUS".parse::<Signal>().is_err());
        assert!("0".parse::<Signal>().is_err());
        assert!("999".parse::<Signal>().is_err());
    }

    #[test]
    fn guard_refuses_init_self_ancestors_and_kernel_threads() {
        let me = Guard { self_pid: 500, ancestors: vec![400, 1], force: false };
        assert_eq!(me.check(&fake(0, false)), Err(Refusal::Init));
        assert_eq!(me.check(&fake(1, false)), Err(Refusal::Init));
        assert_eq!(me.check(&fake(-3, false)), Err(Refusal::Init));
        assert_eq!(me.check(&fake(500, false)), Err(Refusal::Itself));
        assert_eq!(me.check(&fake(400, false)), Err(Refusal::Ancestor));
        assert_eq!(me.check(&fake(77, true)), Err(Refusal::KernelThread));
        assert_eq!(me.check(&fake(77, false)), Ok(()));
    }

    #[test]
    fn force_only_unlocks_ancestors() {
        let me = Guard { self_pid: 500, ancestors: vec![400], force: true };
        assert_eq!(me.check(&fake(400, false)), Ok(()));
        assert_eq!(me.check(&fake(1, false)), Err(Refusal::Init));
        assert_eq!(me.check(&fake(500, false)), Err(Refusal::Itself));
        assert_eq!(me.check(&fake(9, true)), Err(Refusal::KernelThread));
    }

    #[test]
    fn current_guard_knows_our_pid_and_parent() {
        let guard = Guard::current(&ProcFs::system(), false).unwrap();
        assert_eq!(guard.self_pid, std::process::id() as Pid);
        // The test harness that launched us is our parent.
        let ppid = unsafe { libc::getppid() };
        assert!(ppid <= 1 || guard.ancestors.contains(&ppid));
    }

    #[test]
    fn send_term_ends_a_normal_process() {
        let mut child = spawn("sleep 30");
        target_of(&child).send(&ProcFs::system(), Signal::Term).unwrap();
        let status = child.wait().unwrap();
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(libc::SIGTERM));
    }

    #[test]
    fn send_refuses_when_pid_was_reused() {
        let mut child = spawn("sleep 30");
        let mut target = target_of(&child);
        target.start_time += 1; // pretend we looked at an older process with this PID
        let err = target.send(&ProcFs::system(), Signal::Kill).unwrap_err();
        assert!(err.to_string().contains("reused"), "{err}");
        // The real process must still be alive.
        assert!(child.try_wait().unwrap().is_none());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn send_to_exited_process_reports_gone() {
        let mut child = spawn("exit 0");
        let target = Target { pid: child.id() as Pid, start_time: 0, comm: "sh".into() };
        child.wait().unwrap();
        let err = target.send(&ProcFs::system(), Signal::Term).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    }

    #[test]
    fn stop_and_continue_change_the_state() {
        let mut child = spawn("while :; do sleep 0.05; done");
        let procfs = ProcFs::system();
        let target = target_of(&child);

        target.send(&procfs, Signal::Stop).unwrap();
        assert!(wait_for_state(&procfs, target.pid, |s| s == State::Stopped));

        target.send(&procfs, Signal::Cont).unwrap();
        assert!(wait_for_state(&procfs, target.pid, |s| s != State::Stopped));

        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn terminate_exits_politely_when_term_works() {
        let mut child = spawn("sleep 30");
        let outcome = target_of(&child).terminate(&ProcFs::system(), Duration::from_secs(3)).unwrap();
        assert_eq!(outcome, Outcome::Terminated);
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    }

    #[test]
    fn terminate_escalates_to_kill_when_term_is_ignored() {
        let mut child = spawn("trap '' TERM; while :; do sleep 0.05; done");
        let started = std::time::Instant::now();
        let outcome = target_of(&child).terminate(&ProcFs::system(), Duration::from_millis(400)).unwrap();
        assert_eq!(outcome, Outcome::Killed);
        assert!(started.elapsed() >= Duration::from_millis(400), "waited the grace period");
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn renice_changes_nice_and_rejects_out_of_range() {
        let mut child = spawn("sleep 30");
        let procfs = ProcFs::system();
        let target = target_of(&child);
        target.renice(&procfs, 7).unwrap();
        assert_eq!(procfs.process(target.pid).unwrap().unwrap().nice, 7);

        assert!(target.renice(&procfs, 20).is_err());
        assert!(target.renice(&procfs, -21).is_err());
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[test]
    fn plan_sorts_targets_into_act_refuse_and_zombie() {
        let guard = Guard { self_pid: 500, ancestors: vec![400], force: false };
        let mut zombie = fake(60, false);
        zombie.state = State::Zombie;
        let plan = Plan::new(
            vec![fake(1, false), fake(50, false), zombie, fake(400, false), fake(51, true)],
            &guard,
        );
        assert_eq!(plan.act.iter().map(|t| t.pid).collect::<Vec<_>>(), vec![50]);
        assert_eq!(plan.zombies.iter().map(|p| p.pid).collect::<Vec<_>>(), vec![60]);
        let refused: Vec<(Pid, Refusal)> = plan.refused.iter().map(|(p, r)| (p.pid, *r)).collect();
        assert_eq!(refused, vec![(1, Refusal::Init), (400, Refusal::Ancestor), (51, Refusal::KernelThread)]);
    }

    #[test]
    fn plan_drops_duplicate_pids() {
        let guard = Guard { self_pid: 500, ancestors: vec![], force: false };
        let plan = Plan::new(vec![fake(50, false), fake(50, false)], &guard);
        assert_eq!(plan.act.len(), 1);
    }

    #[test]
    fn kill_survivors_shares_one_deadline() {
        let procfs = ProcFs::system();
        let mut a = spawn("trap '' TERM; while :; do sleep 0.05; done");
        let mut b = spawn("trap '' TERM; while :; do sleep 0.05; done");
        let targets = vec![target_of(&a), target_of(&b)];
        for t in &targets {
            t.send(&procfs, Signal::Term).unwrap();
        }
        let started = std::time::Instant::now();
        let outcomes = kill_survivors(&procfs, &targets, Duration::from_millis(400)).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(outcomes, vec![Outcome::Killed, Outcome::Killed]);
        assert!(elapsed >= Duration::from_millis(400), "waited the grace period: {elapsed:?}");
        assert!(
            elapsed < Duration::from_millis(750),
            "one shared deadline, not one per process: {elapsed:?}"
        );
        a.wait().unwrap();
        b.wait().unwrap();
    }

    #[test]
    fn kill_survivors_reports_processes_that_exit_in_time() {
        let procfs = ProcFs::system();
        let mut child = spawn("sleep 30");
        let target = target_of(&child);
        target.send(&procfs, Signal::Term).unwrap();
        assert_eq!(
            kill_survivors(&procfs, &[target], Duration::from_secs(3)).unwrap(),
            vec![Outcome::Terminated]
        );
        child.wait().unwrap();
    }

    fn wait_for_state(procfs: &ProcFs, pid: Pid, ok: impl Fn(State) -> bool) -> bool {
        for _ in 0..40 {
            if let Some(p) = procfs.process(pid).unwrap() {
                if ok(p.state) {
                    return true;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        false
    }
}
