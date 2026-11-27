//! Everything the TUI knows, with no terminal attached: rows, sort order,
//! filter, selection and pending confirmations. Keys go in, commands come
//! out, so the whole interaction is unit-tested without a terminal.

use std::collections::HashMap;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

use crate::control::{Guard, Signal, Target};
use crate::procfs::{Pid, State};
use crate::sample::Row;
use crate::select::{sort, Filter, SortKey};
use crate::tree::Tree;

/// What the event loop should do after a key press.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    None,
    Quit,
    Signal(Target, Signal),
    Renice(Target, i32),
}

#[derive(Debug, Clone, PartialEq)]
enum Mode {
    Normal,
    Filter,
    Confirm(Target, Signal),
}

const PAGE: usize = 10;

pub struct App {
    rows: Vec<Row>,
    view: Vec<(Row, usize)>,
    pub sort: SortKey,
    pub reverse: bool,
    pub tree: bool,
    filter: String,
    mode: Mode,
    selected: usize,
    /// The selection is a process, not a row number, so a re-sort between
    /// looking and pressing `k` can't move it onto a different process.
    selected_pid: Option<Pid>,
    paused: bool,
    message: Option<String>,
    /// Checked before asking, so a protected process gets an immediate
    /// refusal instead of a y/n question for an action that would fail.
    guard: Option<Guard>,
}

impl Default for App {
    fn default() -> App {
        App::new()
    }
}

impl App {
    pub fn new() -> App {
        App {
            rows: Vec::new(),
            view: Vec::new(),
            sort: SortKey::Cpu,
            reverse: false,
            tree: false,
            filter: String::new(),
            mode: Mode::Normal,
            selected: 0,
            selected_pid: None,
            paused: false,
            message: None,
            guard: None,
        }
    }

    pub fn set_guard(&mut self, guard: Guard) {
        self.guard = Some(guard);
    }

    /// The selected row, unless the guard protects it (then says why).
    fn actionable_row(&mut self) -> Option<Row> {
        let row = self.selected_row()?.clone();
        if let Some(Err(refusal)) = self.guard.as_ref().map(|g| g.check(&row.process)) {
            self.message =
                Some(format!("not changing {} ({}): {refusal}", row.process.pid, row.process.comm));
            return None;
        }
        Some(row)
    }

    /// New sample from the sampler thread. Ignored while paused.
    pub fn update(&mut self, rows: Vec<Row>) {
        if self.paused {
            return;
        }
        self.rows = rows;
        self.refresh();
    }

    /// Rows in display order with their tree depth (0 outside tree mode).
    pub fn visible(&self) -> &[(Row, usize)] {
        &self.view
    }

    pub fn all_rows(&self) -> &[Row] {
        &self.rows
    }

    pub fn selected_index(&self) -> usize {
        self.selected
    }

    pub fn selected_pid(&self) -> Option<Pid> {
        self.selected_pid
    }

    pub fn editing_filter(&self) -> bool {
        self.mode == Mode::Filter
    }

    pub fn filter_text(&self) -> &str {
        &self.filter
    }

    pub fn paused(&self) -> bool {
        self.paused
    }

    pub fn message(&self) -> Option<&str> {
        self.message.as_deref()
    }

    pub fn set_message(&mut self, text: impl Into<String>) {
        self.message = Some(text.into());
    }

    /// The question being asked, if a confirmation is pending.
    pub fn prompt(&self) -> Option<String> {
        match &self.mode {
            Mode::Confirm(target, signal) => Some(format!(
                "Send {signal} to {} ({})?  y = yes, any other key = no",
                target.pid, target.comm
            )),
            _ => None,
        }
    }

    pub fn handle(&mut self, key: KeyEvent) -> Command {
        match self.mode.clone() {
            Mode::Filter => {
                match key.code {
                    KeyCode::Enter => self.mode = Mode::Normal,
                    KeyCode::Esc => {
                        self.filter.clear();
                        self.mode = Mode::Normal;
                    }
                    KeyCode::Backspace => {
                        self.filter.pop();
                    }
                    KeyCode::Char(c) => self.filter.push(c),
                    _ => {}
                }
                self.refresh();
                Command::None
            }
            Mode::Confirm(target, signal) => {
                self.mode = Mode::Normal;
                if matches!(key.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    Command::Signal(target, signal)
                } else {
                    self.message = Some("cancelled".into());
                    Command::None
                }
            }
            Mode::Normal => self.handle_normal(key),
        }
    }

    fn handle_normal(&mut self, key: KeyEvent) -> Command {
        self.message = None;
        if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
            return Command::Quit;
        }
        match key.code {
            KeyCode::Char('q') => return Command::Quit,
            KeyCode::Up => self.move_by(-1),
            KeyCode::Down => self.move_by(1),
            KeyCode::PageUp => self.move_by(-(PAGE as isize)),
            KeyCode::PageDown => self.move_by(PAGE as isize),
            KeyCode::Home => self.move_by(isize::MIN / 2),
            KeyCode::End => self.move_by(isize::MAX / 2),
            KeyCode::Char('s') => {
                let next = SortKey::ALL.iter().position(|k| *k == self.sort).map_or(0, |i| i + 1);
                self.sort = SortKey::ALL[next % SortKey::ALL.len()];
                self.refresh();
            }
            KeyCode::Char('r') => {
                self.reverse = !self.reverse;
                self.refresh();
            }
            KeyCode::Char('t') => {
                self.tree = !self.tree;
                self.refresh();
            }
            KeyCode::Char('/') => self.mode = Mode::Filter,
            KeyCode::Char(' ') => self.paused = !self.paused,
            KeyCode::Char('k') => self.ask(Signal::Term),
            KeyCode::Char('K') => self.ask(Signal::Kill),
            KeyCode::Char('z') => {
                let stopped = self.selected_row().is_some_and(|r| r.process.state == State::Stopped);
                self.ask(if stopped { Signal::Cont } else { Signal::Stop });
            }
            KeyCode::Char('+') => return self.renice_by(1),
            KeyCode::Char('-') => return self.renice_by(-1),
            _ => {}
        }
        Command::None
    }

    fn selected_row(&self) -> Option<&Row> {
        self.view.get(self.selected).map(|(row, _)| row)
    }

    fn ask(&mut self, signal: Signal) {
        if let Some(row) = self.actionable_row() {
            self.mode = Mode::Confirm(Target::of(&row.process), signal);
        }
    }

    fn renice_by(&mut self, delta: i32) -> Command {
        let Some(row) = self.actionable_row() else {
            return Command::None;
        };
        let nice = row.process.nice + delta;
        if !(-20..=19).contains(&nice) {
            return Command::None;
        }
        Command::Renice(Target::of(&row.process), nice)
    }

    fn move_by(&mut self, delta: isize) {
        if self.view.is_empty() {
            return;
        }
        let last = self.view.len() as isize - 1;
        self.selected = (self.selected as isize).saturating_add(delta).clamp(0, last) as usize;
        self.selected_pid = Some(self.view[self.selected].0.process.pid);
    }

    /// Rebuilds the visible list and keeps the selection on the same PID.
    fn refresh(&mut self) {
        let filter =
            Filter { name: (!self.filter.is_empty()).then(|| self.filter.clone()), ..Filter::default() };
        let mut rows = filter.apply(self.rows.clone());
        self.view = if self.tree {
            let tree = Tree::build(rows.iter().map(|r| (r.process.pid, r.process.ppid)));
            let mut by_pid: HashMap<Pid, Row> = rows.into_iter().map(|r| (r.process.pid, r)).collect();
            tree.flatten()
                .into_iter()
                .filter_map(|(pid, depth)| Some((by_pid.remove(&pid)?, depth)))
                .collect()
        } else {
            sort(&mut rows, self.sort, self.reverse);
            rows.into_iter().map(|r| (r, 0)).collect()
        };

        if let Some(i) =
            self.selected_pid.and_then(|pid| self.view.iter().position(|(r, _)| r.process.pid == pid))
        {
            self.selected = i;
        } else {
            self.selected = self.selected.min(self.view.len().saturating_sub(1));
        }
        self.selected_pid = self.view.get(self.selected).map(|(r, _)| r.process.pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{Policy, Process, State};
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

    fn row(pid: Pid, ppid: Pid, comm: &str, cpu: f64) -> Row {
        Row {
            process: Process {
                pid,
                ppid,
                comm: comm.into(),
                state: State::Sleeping,
                uid: 0,
                priority: 20,
                nice: 0,
                threads: 1,
                utime: 0,
                stime: 0,
                start_time: pid as u64,
                vsize_bytes: 0,
                rss_bytes: 1 << 20,
                cmdline: vec![comm.into()],
                kernel_thread: false,
                policy: Policy::Other,
                switches: None,
            },
            user: "root".into(),
            cpu_percent: cpu,
            mem_percent: 1.0,
        }
    }

    fn rows() -> Vec<Row> {
        vec![
            row(1, 0, "init", 1.0),
            row(10, 1, "editor", 30.0),
            row(11, 10, "plugin", 50.0),
            row(20, 1, "shell", 5.0),
        ]
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn ch(c: char) -> KeyEvent {
        key(KeyCode::Char(c))
    }

    fn app() -> App {
        let mut app = App::new();
        app.update(rows());
        app
    }

    fn visible_pids(app: &App) -> Vec<Pid> {
        app.visible().iter().map(|(r, _)| r.process.pid).collect()
    }

    #[test]
    fn starts_sorted_by_cpu_with_the_top_row_selected() {
        let app = app();
        assert_eq!(visible_pids(&app), vec![11, 10, 20, 1]);
        assert_eq!(app.selected_pid(), Some(11));
    }

    #[test]
    fn moving_is_clamped_to_the_list() {
        let mut app = app();
        app.handle(key(KeyCode::Up));
        assert_eq!(app.selected_pid(), Some(11));
        for _ in 0..10 {
            app.handle(key(KeyCode::Down));
        }
        assert_eq!(app.selected_pid(), Some(1));
        app.handle(key(KeyCode::Home));
        assert_eq!(app.selected_pid(), Some(11));
        app.handle(key(KeyCode::End));
        assert_eq!(app.selected_pid(), Some(1));
    }

    #[test]
    fn selection_follows_the_process_when_the_order_changes() {
        // The classic top accident: the list re-sorts and you kill the wrong row.
        let mut app = app();
        app.handle(key(KeyCode::Down)); // editor, pid 10
        assert_eq!(app.selected_pid(), Some(10));
        let mut next = rows();
        next[1].cpu_percent = 99.0; // editor jumps to the top
        app.update(next);
        assert_eq!(app.selected_pid(), Some(10));
        assert_eq!(visible_pids(&app)[0], 10);
    }

    #[test]
    fn selection_moves_on_when_the_process_exits() {
        let mut app = app();
        app.handle(key(KeyCode::Down));
        app.update(rows().into_iter().filter(|r| r.process.pid != 10).collect());
        assert!(app.selected_pid().is_some());
    }

    #[test]
    fn sort_keys_cycle_and_reverse() {
        let mut app = app();
        app.handle(ch('s'));
        assert_eq!(app.sort, SortKey::Mem);
        app.handle(ch('s'));
        assert_eq!(app.sort, SortKey::Pid);
        assert_eq!(visible_pids(&app), vec![1, 10, 11, 20]);
        app.handle(ch('r'));
        assert_eq!(visible_pids(&app), vec![20, 11, 10, 1]);
    }

    #[test]
    fn typing_a_filter_narrows_the_list() {
        let mut app = app();
        app.handle(ch('/'));
        assert!(app.editing_filter());
        for c in "plug".chars() {
            app.handle(ch(c));
        }
        app.handle(key(KeyCode::Enter));
        assert!(!app.editing_filter());
        assert_eq!(visible_pids(&app), vec![11]);
        // Esc while editing clears it again.
        app.handle(ch('/'));
        app.handle(key(KeyCode::Esc));
        assert_eq!(visible_pids(&app).len(), 4);
    }

    #[test]
    fn letters_typed_into_the_filter_are_not_commands() {
        let mut app = app();
        app.handle(ch('/'));
        assert_eq!(app.handle(ch('q')), Command::None, "q is text here, not quit");
        assert_eq!(app.handle(ch('k')), Command::None);
        app.handle(key(KeyCode::Backspace));
        app.handle(key(KeyCode::Backspace));
        app.handle(key(KeyCode::Enter));
        assert_eq!(visible_pids(&app).len(), 4);
    }

    #[test]
    fn tree_mode_lists_children_under_parents() {
        let mut app = app();
        app.handle(ch('t'));
        let visible: Vec<(Pid, usize)> = app.visible().iter().map(|(r, d)| (r.process.pid, *d)).collect();
        assert_eq!(visible, vec![(1, 0), (10, 1), (11, 2), (20, 1)]);
    }

    #[test]
    fn kill_asks_first_and_only_y_confirms() {
        let mut app = app();
        assert_eq!(app.handle(ch('k')), Command::None);
        assert!(app.prompt().unwrap().contains("SIGTERM"), "{:?}", app.prompt());
        assert_eq!(app.handle(ch('n')), Command::None);
        assert!(app.prompt().is_none());

        app.handle(ch('K'));
        match app.handle(ch('y')) {
            Command::Signal(target, Signal::Kill) => assert_eq!(target.pid, 11),
            other => panic!("expected SIGKILL, got {other:?}"),
        }
    }

    #[test]
    fn protected_processes_are_refused_before_asking() {
        // Selecting a process the guard protects must not open a y/n prompt
        // for an action that would be refused anyway.
        let mut app = app();
        app.set_guard(crate::control::Guard { self_pid: 11, ancestors: vec![], force: false });
        assert_eq!(app.selected_pid(), Some(11));
        assert_eq!(app.handle(ch('k')), Command::None);
        assert!(app.prompt().is_none(), "no prompt for a refused target");
        assert!(app.message().unwrap().contains("LPM itself"), "{:?}", app.message());
        assert_eq!(app.handle(ch('+')), Command::None, "renice is refused too");
        // An ordinary process still gets the prompt.
        app.handle(key(KeyCode::Down));
        app.handle(ch('k'));
        assert!(app.prompt().is_some());
    }

    #[test]
    fn stop_toggles_with_continue() {
        let mut app = app();
        app.handle(ch('z'));
        assert!(matches!(app.handle(ch('y')), Command::Signal(_, Signal::Stop)));
        let mut stopped = rows();
        stopped[2].process.state = State::Stopped;
        app.update(stopped);
        app.handle(ch('z'));
        assert!(matches!(app.handle(ch('y')), Command::Signal(_, Signal::Cont)));
    }

    #[test]
    fn plus_and_minus_renice_by_one_within_range() {
        let mut app = app();
        match app.handle(ch('+')) {
            Command::Renice(target, nice) => {
                assert_eq!(target.pid, 11);
                assert_eq!(nice, 1);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(app.handle(ch('-')), Command::Renice(_, -1)));
        let mut max = rows();
        max[2].process.nice = 19;
        app.update(max);
        assert_eq!(app.handle(ch('+')), Command::None, "already at 19");
    }

    #[test]
    fn q_quits_and_space_pauses() {
        let mut app = app();
        app.handle(ch(' '));
        assert!(app.paused());
        app.update(vec![row(99, 1, "new", 1.0)]);
        assert_eq!(visible_pids(&app).len(), 4, "paused: updates are ignored");
        app.handle(ch(' '));
        assert_eq!(app.handle(ch('q')), Command::Quit);
    }

    #[test]
    fn empty_list_is_safe() {
        let mut app = App::new();
        app.handle(key(KeyCode::Down));
        assert_eq!(app.handle(ch('k')), Command::None);
        assert!(app.selected_pid().is_none());
    }
}
