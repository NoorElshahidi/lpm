//! Drawing. No colour is needed to read anything: the selection is shown
//! in reverse video, zombies in bold, and state letters stay visible.

use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;
use ratatui::widgets::{Cell, Paragraph, Row as TableRow, Table, TableState};
use ratatui::Frame;

use super::state::App;
use crate::output::{human_bytes, printable};
use crate::procfs::{global_priority, State};

const HELP: &str = "q quit  ↑↓ move  s sort  r reverse  / filter  t tree  k TERM  K KILL  z stop/cont  +/- nice  space pause";

pub fn render(frame: &mut Frame, app: &App, cpus: usize) {
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(2), Constraint::Min(3), Constraint::Length(1)])
            .areas(frame.area());

    frame.render_widget(Paragraph::new(summary(app, cpus)), header);

    let widths = [
        Constraint::Length(7),
        Constraint::Length(9),
        Constraint::Length(1),
        Constraint::Length(3),
        Constraint::Length(3),
        Constraint::Length(6),
        Constraint::Length(5),
        Constraint::Length(6),
        Constraint::Fill(1),
    ];
    let head = TableRow::new(["PID", "USER", "S", "PRI", "NI", "CPU%", "MEM%", "RSS", "COMMAND"])
        .style(Style::new().add_modifier(Modifier::BOLD));
    let rows = app.visible().iter().map(|(row, depth)| {
        let p = &row.process;
        let indent =
            if app.tree && *depth > 0 { format!("{}└ ", "  ".repeat(depth - 1)) } else { String::new() };
        let style =
            if p.state == State::Zombie { Style::new().add_modifier(Modifier::BOLD) } else { Style::new() };
        TableRow::new([
            Cell::from(p.pid.to_string()),
            Cell::from(row.user.clone()),
            Cell::from(p.state.letter().to_string()),
            Cell::from(global_priority(p.priority).to_string()),
            Cell::from(p.nice.to_string()),
            Cell::from(format!("{:.1}", row.cpu_percent)),
            Cell::from(format!("{:.1}", row.mem_percent)),
            Cell::from(human_bytes(p.rss_bytes)),
            Cell::from(format!("{indent}{}", printable(&p.command()))),
        ])
        .style(style)
    });
    let table = Table::new(rows, widths)
        .header(head)
        .column_spacing(1)
        .row_highlight_style(Style::new().add_modifier(Modifier::REVERSED));
    let mut state =
        TableState::default().with_selected((!app.visible().is_empty()).then_some(app.selected_index()));
    frame.render_stateful_widget(table, body, &mut state);

    let bottom = if let Some(prompt) = app.prompt() {
        Line::from(prompt).style(Style::new().add_modifier(Modifier::BOLD))
    } else if app.editing_filter() {
        Line::from(format!("filter: {}_   (Enter keep, Esc clear)", app.filter_text()))
    } else if let Some(message) = app.message() {
        Line::from(message.to_string())
    } else {
        Line::from(HELP)
    };
    frame.render_widget(Paragraph::new(bottom), footer);
}

fn summary(app: &App, cpus: usize) -> Vec<Line<'static>> {
    let rows = app.all_rows();
    let count = |s: State| rows.iter().filter(|r| r.process.state == s).count();
    let cpu: f64 = rows.iter().map(|r| r.cpu_percent).sum::<f64>() / cpus.max(1) as f64;
    let mem: f64 = rows.iter().map(|r| r.mem_percent).sum();
    let mut flags =
        vec![format!("sort {}{}", app.sort.label(), if app.reverse { " (reversed)" } else { "" })];
    if app.tree {
        flags.push("tree".into());
    }
    if !app.filter_text().is_empty() {
        flags.push(format!("filter \"{}\"", app.filter_text()));
    }
    if app.paused() {
        flags.push("PAUSED".into());
    }
    vec![
        Line::from(format!(
            "LPM  {} processes  {} running  {} sleeping  {} stopped  {} zombie  CPU {cpu:.1}% of {cpus}  MEM {mem:.1}%",
            rows.len(),
            count(State::Running),
            count(State::Sleeping) + count(State::DiskSleep) + count(State::Idle),
            count(State::Stopped),
            count(State::Zombie),
        ))
        .style(Style::new().add_modifier(Modifier::BOLD)),
        Line::from(flags.join("  ")),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{Policy, Process};
    use crate::sample::Row;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    fn row(pid: i32, ppid: i32, comm: &str, state: State) -> Row {
        Row {
            process: Process {
                pid,
                ppid,
                comm: comm.into(),
                state,
                uid: 0,
                priority: 20,
                nice: 0,
                threads: 1,
                utime: 0,
                stime: 0,
                start_time: 1,
                vsize_bytes: 0,
                rss_bytes: 2 << 20,
                cmdline: vec![format!("/bin/{comm}")],
                kernel_thread: false,
                policy: Policy::Other,
                switches: None,
            },
            user: "root".into(),
            cpu_percent: pid as f64,
            mem_percent: 0.5,
        }
    }

    fn screen(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(110, 12)).unwrap();
        terminal.draw(|f| render(f, app, 2)).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| (0..buffer.area.width).map(|x| buffer[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn app() -> App {
        let mut app = App::new();
        app.update(vec![row(1, 0, "init", State::Sleeping), row(42, 1, "worker", State::Zombie)]);
        app
    }

    #[test]
    fn shows_summary_columns_rows_and_help() {
        let text = screen(&app());
        assert!(text.contains("2 processes"), "{text}");
        assert!(text.contains("1 zombie"), "{text}");
        assert!(text.contains("PID") && text.contains("COMMAND"), "{text}");
        assert!(text.contains("/bin/worker"), "{text}");
        assert!(text.contains("q quit"), "{text}");
    }

    #[test]
    fn confirmation_replaces_the_help_line() {
        let mut app = app();
        app.handle(KeyEvent::new(KeyCode::Char('k'), KeyModifiers::NONE));
        let text = screen(&app);
        assert!(text.contains("Send SIGTERM to 42 (worker)?"), "{text}");
        assert!(!text.contains("q quit"));
    }

    #[test]
    fn tree_mode_indents_children() {
        let mut app = app();
        app.handle(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        let text = screen(&app);
        assert!(text.contains("└ /bin/worker"), "{text}");
        assert!(text.contains("tree"), "{text}");
    }

    #[test]
    fn tiny_terminals_do_not_panic() {
        for (w, h) in [(1, 1), (10, 3), (20, 5)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| render(f, &app(), 2)).unwrap();
        }
    }
}
