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
        loop {
            match rx.try_recv() {
                Ok(Ok(rows)) => app.update(rows),
                Ok(Err(e)) => app.set_message(format!("reading /proc failed: {e}")),
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => return Err(io::Error::other("sampler stopped")),
            }
            terminal.draw(|f| render::render(f, &app, cpus))?;
            if !event::poll(Duration::from_millis(100))? {
                continue;
            }
            let Event::Key(key) = event::read()? else { continue };
            if key.kind != KeyEventKind::Press {
                continue;
            }
            match app.handle(key) {
                Command::None => {}
                Command::Quit => return Ok(()),
                Command::Signal(target, signal) => {
                    let message = match procfs.process(target.pid)? {
                        Some(p) if guard.check(&p).is_err() => {
                            format!("not signalling {}: {}", p.pid, guard.check(&p).unwrap_err())
                        }
                        _ => match target.send(&procfs, signal) {
                            Ok(()) => format!("sent {signal} to {} ({})", target.pid, target.comm),
                            Err(e) => format!("{} ({}): {e}", target.pid, target.comm),
                        },
                    };
                    app.set_message(message);
                }
                Command::Renice(target, nice) => {
                    let message = match target.renice(&procfs, nice) {
                        Ok(()) => format!("{} ({}) nice {nice}", target.pid, target.comm),
                        Err(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                            "permission denied: only root (CAP_SYS_NICE) can lower nice values".into()
                        }
                        Err(e) => format!("{}: {e}", target.pid),
                    };
                    app.set_message(message);
                }
            }
        }
    })();
    ratatui::restore();
    result
}
