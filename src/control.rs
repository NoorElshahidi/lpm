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
