//! Filtering and sorting rows. The CLI, the TUI and the watchdog all select
//! processes the same way, so a filter you try interactively behaves the
//! same in a script.

use std::cmp::Ordering;
use std::str::FromStr;

use crate::procfs::Pid;
use crate::sample::Row;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Filter {
    /// Case-insensitive substring of comm or the full command line.
    pub name: Option<String>,
    /// With `exact`, `name` must equal comm (case-sensitive), like `pgrep -x`.
    pub exact: bool,
    pub user: Option<String>,
    /// State letters (`R`, `S`, `Z`...). Empty means any state.
    pub states: Vec<char>,
    pub ppid: Option<Pid>,
    pub hide_kernel: bool,
    /// Never match this PID. The CLI passes its own PID, like `pgrep` does,
    /// so a name search doesn't find LPM's own command line.
    pub exclude: Option<Pid>,
}

impl Filter {
    pub fn matches(&self, row: &Row) -> bool {
        let p = &row.process;
        if self.exclude == Some(p.pid) || (self.hide_kernel && p.kernel_thread) {
            return false;
        }
        if self.ppid.is_some_and(|ppid| p.ppid != ppid) {
            return false;
        }
        if self.user.as_ref().is_some_and(|user| &row.user != user) {
            return false;
        }
        if !self.states.is_empty() {
            let letter = p.state.letter().to_ascii_uppercase();
            if !self.states.iter().any(|s| s.to_ascii_uppercase() == letter) {
                return false;
            }
        }
        match &self.name {
            None => true,
            Some(name) if self.exact => p.comm == *name,
            Some(name) => {
                let needle = name.to_lowercase();
                p.comm.to_lowercase().contains(&needle) || p.command().to_lowercase().contains(&needle)
            }
        }
    }

    pub fn apply(&self, rows: Vec<Row>) -> Vec<Row> {
        rows.into_iter().filter(|r| self.matches(r)).collect()
    }

    pub fn is_empty(&self) -> bool {
        *self == Filter::default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Pid,
    Cpu,
    Mem,
    Name,
    User,
    Threads,
    /// Total CPU time used since the process started.
    Time,
}

impl SortKey {
    pub const ALL: [SortKey; 7] = [
        SortKey::Cpu,
        SortKey::Mem,
        SortKey::Pid,
        SortKey::Name,
        SortKey::User,
        SortKey::Threads,
        SortKey::Time,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Pid => "pid",
            SortKey::Cpu => "cpu",
            SortKey::Mem => "mem",
            SortKey::Name => "name",
            SortKey::User => "user",
            SortKey::Threads => "threads",
            SortKey::Time => "time",
        }
    }
}

impl FromStr for SortKey {
    type Err = String;

    fn from_str(s: &str) -> Result<SortKey, String> {
        SortKey::ALL
            .into_iter()
            .find(|k| k.label().eq_ignore_ascii_case(s))
            .ok_or_else(|| format!("unknown sort key {s:?} (use pid, cpu, mem, name, user, threads, time)"))
    }
}

/// Sorts in the natural direction for the key: biggest first for usage
/// columns, alphabetical or ascending for the rest. `reverse` flips it.
/// Ties fall back to PID so the order doesn't jump between refreshes.
pub fn sort(rows: &mut [Row], key: SortKey, reverse: bool) {
    rows.sort_by(|a, b| {
        let primary = match key {
            SortKey::Pid => Ordering::Equal,
            SortKey::Cpu => b.cpu_percent.total_cmp(&a.cpu_percent),
            SortKey::Mem => b.mem_percent.total_cmp(&a.mem_percent),
            SortKey::Name => a.process.comm.to_lowercase().cmp(&b.process.comm.to_lowercase()),
            SortKey::User => a.user.cmp(&b.user),
            SortKey::Threads => b.process.threads.cmp(&a.process.threads),
            SortKey::Time => b.process.cpu_ticks().cmp(&a.process.cpu_ticks()),
        };
        let order = primary.then(a.process.pid.cmp(&b.process.pid));
        if reverse {
            order.reverse()
        } else {
            order
        }
    });
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{Process, State};
    use crate::sample::Row;

    fn row(pid: Pid, comm: &str, user: &str, state: State, cpu: f64, mem: f64) -> Row {
        Row {
            process: Process {
                pid,
                ppid: if pid == 1 { 0 } else { 1 },
                comm: comm.to_string(),
                state,
                uid: 0,
                priority: 20,
                nice: 0,
                threads: pid as u32 % 4 + 1,
                utime: pid as u64 * 10,
                stime: 0,
                start_time: 0,
                vsize_bytes: 0,
                rss_bytes: 0,
                cmdline: vec![format!("/usr/bin/{comm}"), "--flag".into()],
                kernel_thread: comm.starts_with('k'),
                policy: crate::procfs::Policy::Other,
                switches: None,
            },
            user: user.to_string(),
            cpu_percent: cpu,
            mem_percent: mem,
        }
    }

    fn sample_rows() -> Vec<Row> {
        vec![
            row(1, "init", "root", State::Sleeping, 0.1, 0.5),
            row(2, "kthreadd", "root", State::Sleeping, 0.0, 0.0),
            row(300, "Firefox", "alice", State::Running, 55.0, 20.0),
            row(301, "firefox-helper", "alice", State::Sleeping, 3.0, 4.0),
            row(400, "bash", "bob", State::Stopped, 0.0, 0.1),
            row(500, "defunct", "bob", State::Zombie, 0.0, 0.0),
        ]
    }

    fn pids(rows: &[Row]) -> Vec<Pid> {
        rows.iter().map(|r| r.process.pid).collect()
    }

    #[test]
    fn empty_filter_keeps_everything() {
        assert_eq!(Filter::default().apply(sample_rows()).len(), 6);
    }

    #[test]
    fn name_is_case_insensitive_substring_of_comm_or_command() {
        let f = Filter { name: Some("FIREFOX".into()), ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![300, 301]);
        // Matches the path in argv, not just comm.
        let f = Filter { name: Some("/usr/bin/bash".into()), ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![400]);
    }

    #[test]
    fn exact_name_matches_comm_only_and_is_case_sensitive() {
        let f = Filter { name: Some("Firefox".into()), exact: true, ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![300]);
        // Like pgrep -x: exact means exact, so a different case doesn't match.
        let f = Filter { name: Some("firefox".into()), exact: true, ..Filter::default() };
        assert!(f.apply(sample_rows()).is_empty());
        let f = Filter { name: Some("Fire".into()), exact: true, ..Filter::default() };
        assert!(f.apply(sample_rows()).is_empty());
    }

    #[test]
    fn user_state_ppid_and_kernel_filters_combine() {
        let f = Filter { user: Some("bob".into()), ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![400, 500]);

        let f = Filter { states: vec!['Z', 'T'], ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![400, 500]);

        let f = Filter { ppid: Some(0), ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![1]);

        let f = Filter { hide_kernel: true, ..Filter::default() };
        assert!(!pids(&f.apply(sample_rows())).contains(&2));

        let f = Filter { user: Some("alice".into()), states: vec!['R'], ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![300]);
    }

    #[test]
    fn excluded_pid_never_matches() {
        // LPM excludes itself so `lpm list --name foo` doesn't find its own argv.
        let f = Filter { name: Some("fire".into()), exclude: Some(301), ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![300]);
    }

    #[test]
    fn state_filter_accepts_lowercase_letters() {
        let f = Filter { states: vec!['z'], ..Filter::default() };
        assert_eq!(pids(&f.apply(sample_rows())), vec![500]);
    }

    #[test]
    fn sort_keys_and_direction() {
        let mut rows = sample_rows();
        sort(&mut rows, SortKey::Cpu, false);
        assert_eq!(rows[0].process.pid, 300, "cpu sorts busiest first");

        sort(&mut rows, SortKey::Mem, false);
        assert_eq!(pids(&rows)[..2], [300, 301]);

        sort(&mut rows, SortKey::Pid, false);
        assert_eq!(pids(&rows), vec![1, 2, 300, 301, 400, 500]);

        sort(&mut rows, SortKey::Pid, true);
        assert_eq!(pids(&rows)[0], 500);

        sort(&mut rows, SortKey::Name, false);
        assert_eq!(rows[0].process.comm, "bash");

        sort(&mut rows, SortKey::User, false);
        assert_eq!(rows[0].user, "alice");

        sort(&mut rows, SortKey::Time, false);
        assert_eq!(rows[0].process.pid, 500);
    }

    #[test]
    fn sort_is_stable_for_ties_by_pid() {
        let mut rows = sample_rows();
        rows.reverse();
        sort(&mut rows, SortKey::Cpu, false);
        // 2, 400 and 500 all have 0% CPU; they come out in PID order.
        let zero: Vec<Pid> = rows.iter().filter(|r| r.cpu_percent == 0.0).map(|r| r.process.pid).collect();
        assert_eq!(zero, vec![2, 400, 500]);
    }

    #[test]
    fn sort_key_parses_from_cli_words() {
        assert_eq!("cpu".parse::<SortKey>().unwrap(), SortKey::Cpu);
        assert_eq!("MEM".parse::<SortKey>().unwrap(), SortKey::Mem);
        assert!("speed".parse::<SortKey>().is_err());
    }
}
