//! Renders one frame of `lpm top` from the live system as plain text, for
//! the report. Uses the same renderer as the real UI, drawn into an
//! in-memory terminal.
//!
//!   scripts/dev.sh cargo run --example screenshot -- 110 24 [tree]

use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use lpm::procfs::ProcFs;
use lpm::sample::Sampler;
use lpm::tui::{render::render, state::App};
use ratatui::backend::TestBackend;
use ratatui::Terminal;

fn main() -> std::io::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    let width = args.get(1).and_then(|w| w.parse().ok()).unwrap_or(110);
    let height = args.get(2).and_then(|h| h.parse().ok()).unwrap_or(24);
    let procfs = ProcFs::system();
    let cpus = procfs.cpu_totals()?.cpus;
    let mut sampler = Sampler::new(procfs)?;
    std::thread::sleep(Duration::from_millis(500));
    let mut app = App::new();
    app.set_guard(lpm::control::Guard::current(&ProcFs::system(), false)?);
    app.update(sampler.sample()?);
    for key in args.iter().skip(3) {
        let code = match key.as_str() {
            "tree" => KeyCode::Char('t'),
            "kill" => KeyCode::Char('k'),
            "down" => KeyCode::Down,
            other => KeyCode::Char(other.chars().next().unwrap_or(' ')),
        };
        app.handle(KeyEvent::new(code, KeyModifiers::NONE));
    }
    let mut terminal = Terminal::new(TestBackend::new(width, height))?;
    terminal.draw(|frame| render(frame, &app, cpus))?;
    let buffer = terminal.backend().buffer();
    for y in 0..buffer.area.height {
        let line: String = (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect();
        println!("{}", line.trim_end());
    }
    Ok(())
}
