//! Watchdog rules: "if a process matches X for Y seconds, do Z".
//!
//! This is the policy half of the watchdog (OSC 2.7.2): rules are data the
//! administrator writes, and `control` is the mechanism that carries them
//! out. The `for=` duration matters because CPU use comes in bursts (OSC
//! 5.1.1); acting on one hot sample would punish normal behaviour.
//!
//! ```text
//! name=ffmpeg cpu>90 for=30s action=renice:10
//! user=build mem>40 for=1m action=stop
//! rss>2G action=kill
//! ```

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::Serialize;

use crate::limits::parse_size;
use crate::output::human_bytes;
use crate::procfs::Pid;
use crate::sample::Row;

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub enum Condition {
    /// CPU% above this (100 = one full core).
    Cpu(f64),
    /// Share of RAM above this percentage.
    Mem(f64),
    RssBytes(u64),
    Threads(u32),
}

impl Condition {
    fn holds(self, row: &Row) -> bool {
        match self {
            Condition::Cpu(limit) => row.cpu_percent > limit,
            Condition::Mem(limit) => row.mem_percent > limit,
            Condition::RssBytes(limit) => row.process.rss_bytes > limit,
            Condition::Threads(limit) => row.process.threads > limit,
        }
    }

    fn describe(self, row: &Row) -> String {
        match self {
            Condition::Cpu(limit) => format!("cpu {:.1}% > {limit}%", row.cpu_percent),
            Condition::Mem(limit) => format!("mem {:.1}% > {limit}%", row.mem_percent),
            Condition::RssBytes(limit) => {
                format!("rss {} > {}", human_bytes(row.process.rss_bytes), human_bytes(limit))
            }
            Condition::Threads(limit) => format!("threads {} > {limit}", row.process.threads),
        }
    }
}

/// What to do when a rule fires, from mildest to harshest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum Action {
    Alert,
    Renice(i32),
    Stop,
    /// SIGTERM, then SIGKILL after a short grace period.
    Kill,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rule {
    pub text: String,
    pub name: Option<String>,
    pub user: Option<String>,
    pub conditions: Vec<Condition>,
    pub sustain: Duration,
    pub action: Action,
}

impl Rule {
    pub fn parse(text: &str) -> Result<Rule, String> {
        let mut rule = Rule {
            text: text.trim().to_string(),
            name: None,
            user: None,
            conditions: Vec::new(),
            sustain: Duration::ZERO,
            action: Action::Alert,
        };
        for word in text.split_whitespace() {
            if let Some((key, value)) = word.split_once('>') {
                let number =
                    |v: &str| v.parse::<f64>().map_err(|_| format!("{key}>{v}: {v:?} is not a number"));
                rule.conditions.push(match key {
                    "cpu" => Condition::Cpu(number(value)?),
                    "mem" => Condition::Mem(number(value)?),
                    "rss" => Condition::RssBytes(parse_size(value)?),
                    "threads" => Condition::Threads(
                        value
                            .parse()
                            .map_err(|_| format!("threads>{value}: {value:?} is not a whole number"))?,
                    ),
                    other => {
                        return Err(format!("unknown condition {other:?}; use cpu, mem, rss or threads"))
                    }
                });
            } else if let Some((key, value)) = word.split_once('=') {
                match key {
                    "name" => rule.name = Some(value.to_string()),
                    "user" => rule.user = Some(value.to_string()),
                    "for" => rule.sustain = parse_duration(value)?,
                    "action" => rule.action = parse_action(value)?,
                    "cpu" | "mem" | "rss" | "threads" => {
                        return Err(format!("{key} needs a comparison, like {key}>80"));
                    }
                    other => return Err(format!("unknown key {other:?}; use name, user, for or action")),
                }
            } else {
                return Err(format!("can't read {word:?}; expected key=value or key>number"));
            }
        }
        if rule.conditions.is_empty() {
            return Err("a rule needs at least one condition, such as cpu>80".into());
        }
        Ok(rule)
    }

    /// Selectors and every condition hold for this row.
    pub fn matches(&self, row: &Row) -> bool {
        let p = &row.process;
        let name_ok = self.name.as_ref().is_none_or(|n| {
            let n = n.to_lowercase();
            p.comm.to_lowercase().contains(&n) || p.command().to_lowercase().contains(&n)
        });
        name_ok
            && self.user.as_ref().is_none_or(|u| &row.user == u)
            && !p.kernel_thread
            && self.conditions.iter().all(|c| c.holds(row))
    }
}

/// One rule per line; blank lines and `#` comments are ignored.
pub fn parse_rules(text: &str) -> Result<Vec<Rule>, String> {
    text.lines()
        .enumerate()
        .map(|(i, line)| (i + 1, line.split('#').next().unwrap_or("").trim()))
        .filter(|(_, line)| !line.is_empty())
        .map(|(n, line)| Rule::parse(line).map_err(|e| format!("line {n}: {e}")))
        .collect()
}

fn parse_duration(text: &str) -> Result<Duration, String> {
    let bad = || format!("invalid duration {text:?}; use e.g. 500ms, 10s, 2m");
    let (number, unit) = match text.find(|c: char| c.is_ascii_alphabetic()) {
        Some(i) => text.split_at(i),
        None => (text, "s"),
    };
    let value: f64 = number.parse().map_err(|_| bad())?;
    let secs = match unit {
        "ms" => value / 1000.0,
        "s" => value,
        "m" => value * 60.0,
        "h" => value * 3600.0,
        _ => return Err(bad()),
    };
    Duration::try_from_secs_f64(secs).map_err(|_| bad())
}

fn parse_action(text: &str) -> Result<Action, String> {
    match text.split_once(':') {
        Some(("renice", n)) => {
            let nice: i32 = n.parse().map_err(|_| format!("renice:{n}: not a number"))?;
            if !(-20..=19).contains(&nice) {
                return Err("renice value must be between -20 and 19".into());
            }
            Ok(Action::Renice(nice))
        }
        None if text == "alert" => Ok(Action::Alert),
        None if text == "stop" => Ok(Action::Stop),
        None if text == "kill" => Ok(Action::Kill),
        _ => Err(format!("unknown action {text:?}; use alert, renice:N, stop or kill")),
    }
}

/// A rule that just fired for a process.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Fire {
    pub rule: usize,
    pub pid: Pid,
    pub start_time: u64,
    pub comm: String,
    pub action: Action,
    pub reason: String,
}

/// Remembers how long each process has matched each rule.
pub struct Evaluator {
    rules: Vec<Rule>,
    /// (rule index, pid, start time) -> (matching since, already fired).
    episodes: HashMap<(usize, Pid, u64), (Duration, bool)>,
}

impl Evaluator {
    pub fn new(rules: Vec<Rule>) -> Evaluator {
        Evaluator { rules, episodes: HashMap::new() }
    }

    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// Feeds one sample taken at `now` (time since the watch started) and
    /// returns the rules that fire. A rule fires once per episode: it has
    /// to stop matching before it can fire for that process again.
    pub fn step(&mut self, rows: &[Row], now: Duration) -> Vec<Fire> {
        let mut fired = Vec::new();
        let mut live = HashSet::new();
        for (index, rule) in self.rules.iter().enumerate() {
            for row in rows {
                let key = (index, row.process.pid, row.process.start_time);
                if !rule.matches(row) {
                    self.episodes.remove(&key);
                    continue;
                }
                live.insert(key);
                let (since, done) = self.episodes.entry(key).or_insert((now, false));
                if !*done && now.saturating_sub(*since) >= rule.sustain {
                    *done = true;
                    let mut reason: Vec<String> = rule.conditions.iter().map(|c| c.describe(row)).collect();
                    if !rule.sustain.is_zero() {
                        reason.push(format!("for {:?}", rule.sustain));
                    }
                    fired.push(Fire {
                        rule: index,
                        pid: row.process.pid,
                        start_time: row.process.start_time,
                        comm: row.process.comm.clone(),
                        action: rule.action,
                        reason: reason.join(", "),
                    });
                }
            }
        }
        self.episodes.retain(|key, _| live.contains(key));
        fired
    }

    /// Number of (rule, process) pairs currently being timed.
    pub fn tracked(&self) -> usize {
        self.episodes.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{Policy, Process, State};
    use crate::sample::Row;
    use std::time::Duration;

    fn row(pid: Pid, start_time: u64, comm: &str, cpu: f64) -> Row {
        Row {
            process: Process {
                pid,
                ppid: 1,
                comm: comm.into(),
                state: State::Running,
                uid: 1000,
                priority: 20,
                nice: 0,
                threads: 4,
                utime: 0,
                stime: 0,
                start_time,
                vsize_bytes: 0,
                rss_bytes: 300 << 20,
                cmdline: vec![comm.into()],
                kernel_thread: false,
                policy: Policy::Other,
                switches: None,
            },
            user: "alice".into(),
            cpu_percent: cpu,
            mem_percent: 12.0,
        }
    }

    fn secs(s: f64) -> Duration {
        Duration::from_secs_f64(s)
    }

    #[test]
    fn parses_a_full_rule() {
        let rule =
            Rule::parse("name=ffmpeg user=alice cpu>90 mem>5 rss>200M threads>2 for=30s action=renice:10")
                .unwrap();
        assert_eq!(rule.name.as_deref(), Some("ffmpeg"));
        assert_eq!(rule.user.as_deref(), Some("alice"));
        assert_eq!(rule.conditions.len(), 4);
        assert_eq!(rule.sustain, secs(30.0));
        assert_eq!(rule.action, Action::Renice(10));
    }

    #[test]
    fn defaults_are_alert_and_no_wait() {
        let rule = Rule::parse("cpu>50").unwrap();
        assert_eq!(rule.action, Action::Alert);
        assert_eq!(rule.sustain, Duration::ZERO);
    }

    #[test]
    fn durations_accept_units() {
        assert_eq!(Rule::parse("cpu>1 for=500ms").unwrap().sustain, secs(0.5));
        assert_eq!(Rule::parse("cpu>1 for=2m").unwrap().sustain, secs(120.0));
        assert_eq!(Rule::parse("cpu>1 for=3").unwrap().sustain, secs(3.0));
    }

    #[test]
    fn rejects_bad_rules_with_a_reason() {
        for (bad, expect) in [
            ("", "condition"),
            ("name=x", "condition"),
            ("cpu>abc", "abc"),
            ("cpu=50", "cpu"),
            ("speed>5", "speed"),
            ("cpu>5 action=explode", "explode"),
            ("cpu>5 action=renice:40", "-20"),
            ("cpu>5 for=soon", "soon"),
            ("rss>lots", "lots"),
            ("threads>-5", "-5"),
            ("threads>2.5", "2.5"),
        ] {
            let err = Rule::parse(bad).unwrap_err();
            assert!(err.contains(expect), "{bad:?} -> {err}");
        }
    }

    #[test]
    fn rules_file_skips_comments_and_reports_line_numbers() {
        let text = "# policy for the build box\n\ncpu>90 for=10s action=renice:15\nmem>50 action=kill\n";
        assert_eq!(parse_rules(text).unwrap().len(), 2);
        let err = parse_rules("cpu>90\nbogus\n").unwrap_err();
        assert!(err.contains("line 2"), "{err}");
    }

    #[test]
    fn conditions_and_selectors_must_all_match() {
        let r = row(10, 1, "ffmpeg", 95.0);
        assert!(Rule::parse("name=ffm cpu>90").unwrap().matches(&r));
        assert!(!Rule::parse("name=ffm cpu>96").unwrap().matches(&r));
        assert!(!Rule::parse("name=vlc cpu>90").unwrap().matches(&r));
        assert!(Rule::parse("user=alice rss>250M threads>3").unwrap().matches(&r));
        assert!(!Rule::parse("user=bob cpu>1").unwrap().matches(&r));
        assert!(Rule::parse("mem>11.5").unwrap().matches(&r));
    }

    #[test]
    fn a_short_spike_does_not_fire() {
        let mut eval = Evaluator::new(vec![Rule::parse("cpu>80 for=3s").unwrap()]);
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(0.0)).is_empty());
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(1.0)).is_empty());
        // Drops below the threshold: the clock resets.
        assert!(eval.step(&[row(10, 1, "x", 5.0)], secs(2.0)).is_empty());
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(3.0)).is_empty());
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(5.0)).is_empty());
    }

    #[test]
    fn sustained_load_fires_once_per_episode() {
        let mut eval = Evaluator::new(vec![Rule::parse("cpu>80 for=2s action=stop").unwrap()]);
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(0.0)).is_empty());
        let fired = eval.step(&[row(10, 1, "x", 99.0)], secs(2.0));
        assert_eq!(fired.len(), 1);
        assert_eq!(fired[0].pid, 10);
        assert_eq!(fired[0].action, Action::Stop);
        assert!(fired[0].reason.contains("cpu"), "{}", fired[0].reason);
        // Still high: no repeat.
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(4.0)).is_empty());
        // Clears, then a new episode fires again.
        assert!(eval.step(&[row(10, 1, "x", 1.0)], secs(5.0)).is_empty());
        assert!(eval.step(&[row(10, 1, "x", 99.0)], secs(6.0)).is_empty());
        assert_eq!(eval.step(&[row(10, 1, "x", 99.0)], secs(8.0)).len(), 1);
    }

    #[test]
    fn processes_are_tracked_separately_and_pid_reuse_starts_over() {
        let mut eval = Evaluator::new(vec![Rule::parse("cpu>80 for=1s").unwrap()]);
        eval.step(&[row(10, 1, "a", 99.0), row(11, 1, "b", 99.0)], secs(0.0));
        // PID 10 was reused by a new process (different start time).
        let fired = eval.step(&[row(10, 7, "c", 99.0), row(11, 1, "b", 99.0)], secs(1.0));
        assert_eq!(fired.iter().map(|f| f.pid).collect::<Vec<_>>(), vec![11]);
        assert_eq!(eval.step(&[row(10, 7, "c", 99.0)], secs(2.0)).len(), 1);
    }

    #[test]
    fn zero_duration_fires_immediately() {
        let mut eval = Evaluator::new(vec![Rule::parse("cpu>80").unwrap()]);
        assert_eq!(eval.step(&[row(10, 1, "x", 99.0)], secs(0.0)).len(), 1);
    }

    #[test]
    fn vanished_processes_are_forgotten() {
        let mut eval = Evaluator::new(vec![Rule::parse("cpu>80 for=10s").unwrap()]);
        eval.step(&[row(10, 1, "x", 99.0)], secs(0.0));
        eval.step(&[], secs(1.0));
        assert_eq!(eval.tracked(), 0);
    }
}
