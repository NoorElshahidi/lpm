//! `lpm top`: the interactive terminal UI.
//!
//! Two threads (OSC 4.1.2, responsiveness): a sampler thread reads `/proc`
//! and the UI thread draws and handles keys, so a slow `/proc` read never
//! freezes the keyboard. They share nothing; each sample is *moved* through
//! a `sync_channel(1)`, a bounded buffer of one (OSC 3.6.3, 7.1.1). With no
//! shared mutable state there are no locks, so no deadlock or priority
//! inversion (OSC 6.8). The sampler stops by deferred cancellation (OSC
//! 4.6.3): when the UI drops its receiver, the sampler's next `send` fails
//! and it returns.

pub mod render;
pub mod state;

use std::io::{self, IsTerminal};
use std::sync::mpsc::{sync_channel, TryRecvError};
use std::thread;
use std::time::Duration;

use crossterm::event::{self, Event, KeyEventKind};

use crate::control::Guard;
use crate::procfs::ProcFs;
use crate::sample::{Row, Sampler};
use state::{App, Command};

pub fn run(interval: Duration) -> io::Result<()> {
    if !io::stdout().is_terminal() {
        return Err(io::Error::other("lpm top needs a terminal; use `lpm list` in scripts"));
    }
    let procfs = ProcFs::system();
    let cpus = procfs.cpu_totals()?.cpus;
    let guard = Guard::current(&procfs, false)?;

    let (tx, rx) = sync_channel::<io::Result<Vec<Row>>>(1);
    let sampler_procfs = procfs.clone();
    thread::spawn(move || {
        let mut sampler = match Sampler::new(sampler_procfs) {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(Err(e));
                return;
            }
        };
        // First screen quickly, then at the normal pace.
        let mut wait = Duration::from_millis(200);
        loop {
            thread::sleep(wait);
            wait = interval;
            if tx.send(sampler.sample()).is_err() {
                return; // UI is gone: our cancellation point.
            }
        }
    });

    let mut terminal = ratatui::init();
    let result = (|| -> io::Result<()> {
        let mut app = App::new();
        app.set_guard(guard.clone());
        // Redraw only when something changed: a new sample, a key, or a
        // resize. Drawing on every 100 ms poll tripled the CPU cost.
        let mut dirty = true;
        loop {
            match rx.try_recv() {
                Ok(Ok(rows)) => {
                    app.update(rows);
                    dirty = true;
                }
                Ok(Err(e)) => {
                    app.set_message(format!("reading /proc failed: {e}"));
                    dirty = true;
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return Err(io::Error::other("sampler stopped")),
            }
            if dirty {
                terminal.draw(|f| render::render(f, &app, cpus))?;
                dirty = false;
            }
            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            let key = match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => key,
                Event::Resize(..) => {
                    dirty = true;
                    continue;
                }
                _ => continue,
            };
            dirty = true;
            match app.handle(key) {
                Command::None => {}
                Command::Quit => return Ok(()),
                action => app.set_message(execute(&procfs, &guard, action)),
            }
        }
    })();
    ratatui::restore();
    result
}

/// Carries out a signal or renice chosen in the UI and describes the result.
/// The same guard as the CLI applies to both, and a failure (including the
/// process having exited) becomes a message on screen, never an error that
/// would close the UI.
pub fn execute(procfs: &ProcFs, guard: &Guard, action: Command) -> String {
    let (target, what) = match &action {
        Command::Signal(t, signal) => (t, signal.to_string()),
        Command::Renice(t, nice) => (t, format!("nice {nice}")),
        Command::None | Command::Quit => return String::new(),
    };
    let process = match procfs.process(target.pid) {
        Ok(Some(p)) if p.start_time == target.start_time => p,
        Ok(_) => return format!("{} ({}) no longer exists", target.pid, target.comm),
        Err(e) => return format!("{}: {e}", target.pid),
    };
    if let Err(refusal) = guard.check(&process) {
        return format!("not changing {} ({}): {refusal}", target.pid, target.comm);
    }
    let result = match &action {
        Command::Signal(t, signal) => t.send(procfs, *signal),
        Command::Renice(t, nice) => t.renice(procfs, *nice),
        Command::None | Command::Quit => Ok(()),
    };
    match result {
        Ok(()) => format!("{} ({}): {what}", target.pid, target.comm),
        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
            format!(
                "{}: permission denied (only root can lower nice or touch other users' processes)",
                target.pid
            )
        }
        Err(e) => format!("{} ({}): {e}", target.pid, target.comm),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{Signal, Target};

    fn guard() -> Guard {
        Guard { self_pid: std::process::id() as i32, ancestors: vec![], force: false }
    }

    fn target(pid: i32) -> Target {
        Target::lookup(&ProcFs::system(), pid).unwrap()
    }

    #[test]
    fn renice_goes_through_the_guard() {
        // Our own process stands in for any protected one.
        let me = target(std::process::id() as i32);
        let message = execute(&ProcFs::system(), &guard(), Command::Renice(me, 5));
        assert!(message.contains("LPM itself"), "{message}");
        let nice_now = ProcFs::system().process(std::process::id() as i32).unwrap().unwrap().nice;
        assert_eq!(nice_now, 0, "nothing was changed");
    }

    #[test]
    fn signals_go_through_the_guard() {
        let me = target(std::process::id() as i32);
        let message = execute(&ProcFs::system(), &guard(), Command::Signal(me, Signal::Stop));
        assert!(message.contains("LPM itself"), "{message}");
    }

    #[test]
    fn a_vanished_target_is_a_message_not_an_error() {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let t = Target { pid: child.id() as i32, start_time: 1, comm: "true".into() };
        child.wait().unwrap();
        let message = execute(&ProcFs::system(), &guard(), Command::Renice(t, 3));
        assert!(message.contains("no longer exists"), "{message}");
    }

    #[test]
    fn renice_works_on_an_ordinary_child() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let t = target(child.id() as i32);
        let message = execute(&ProcFs::system(), &guard(), Command::Renice(t, 4));
        assert!(message.contains("nice 4"), "{message}");
        child.kill().unwrap();
        child.wait().unwrap();
    }
}
