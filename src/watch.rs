//! `lpm watch`: sample `/proc` on an interval, apply watchdog rules, and
//! optionally record a JSON Lines history.
//!
//! Single-threaded on purpose (OSC 4.8): there is nothing to keep
//! responsive, and a sequential loop is the easiest thing to test and
//! reason about. The guard still applies, so a rule can never stop init,
//! LPM itself or the shell that started it.

use std::io::{self, Write};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::control::{Guard, Outcome, Signal, Target};
use crate::procfs::ProcFs;
use crate::rules::{Action, Evaluator, Fire, Rule};
use crate::sample::{Row, Sampler};
use crate::select::{sort, SortKey};

pub struct Options {
    pub interval: Duration,
    /// Stop after this long; `None` runs until interrupted.
    pub duration: Option<Duration>,
    pub dry_run: bool,
}

/// How long `kill` waits after SIGTERM before SIGKILL. Short, because the
/// loop blocks while it waits.
/// ponytail: blocking escalation; track pending kills across samples if
/// rules ever need to act on many processes at once.
const KILL_GRACE: Duration = Duration::from_secs(2);
const TOP_IN_LOG: usize = 5;

pub fn run(
    procfs: ProcFs,
    rules: Vec<Rule>,
    options: &Options,
    out: &mut dyn Write,
    mut log: Option<&mut dyn Write>,
) -> io::Result<()> {
    let guard = Guard::current(&procfs, false)?;
    let mut evaluator = Evaluator::new(rules);
    let mut sampler = Sampler::new(procfs.clone())?;
    let start = Instant::now();

    loop {
        thread::sleep(options.interval);
        let mut rows = sampler.sample()?;
        let now = start.elapsed();
        let fires = evaluator.step(&rows, now);

        if let Some(log) = log.as_deref_mut() {
            sort(&mut rows, SortKey::Cpu, false);
            let top: Vec<_> = rows
                .iter()
                .take(TOP_IN_LOG)
                .map(|r| json!({"pid": r.process.pid, "comm": r.process.comm, "cpu": r.cpu_percent, "mem": r.mem_percent}))
                .collect();
            write_line(
                log,
                json!({"type": "sample", "time": now.as_secs_f64(), "processes": rows.len(), "top": top}),
            )?;
        }

        for fire in fires {
            let result = apply(&procfs, &guard, &rows, &fire, options.dry_run);
            writeln!(
                out,
                "{:7.1}s  {} ({}): {} -> {result}",
                now.as_secs_f64(),
                fire.pid,
                fire.comm,
                fire.reason
            )?;
            out.flush()?;
            if let Some(log) = log.as_deref_mut() {
                write_line(
                    log,
                    json!({
                        "type": "action",
                        "time": now.as_secs_f64(),
                        "rule": evaluator.rules()[fire.rule].text,
                        "pid": fire.pid,
                        "comm": fire.comm,
                        "action": fire.action,
                        "reason": fire.reason,
                        "result": result,
                    }),
                )?;
            }
        }

        if options.duration.is_some_and(|d| start.elapsed() >= d) {
            return Ok(());
        }
    }
}

/// Carries out one fired rule and describes what happened.
fn apply(procfs: &ProcFs, guard: &Guard, rows: &[Row], fire: &Fire, dry_run: bool) -> String {
    let Some(row) =
        rows.iter().find(|r| r.process.pid == fire.pid && r.process.start_time == fire.start_time)
    else {
        return "gone".into();
    };
    if fire.action != Action::Alert {
        if let Err(refusal) = guard.check(&row.process) {
            return format!("skipped: {refusal}");
        }
    }
    let verb = match fire.action {
        Action::Alert => return "alert".into(),
        Action::Renice(n) => format!("renice to {n}"),
        Action::Stop => "stop".into(),
        Action::Kill => "kill".into(),
    };
    if dry_run {
        return format!("would {verb}");
    }
    let target = Target::of(&row.process);
    let result = match fire.action {
        Action::Alert => Ok("alert".into()),
        Action::Renice(n) => target.renice(procfs, n).map(|_| format!("reniced to {n}")),
        Action::Stop => target.send(procfs, Signal::Stop).map(|_| "stopped".into()),
        Action::Kill => target.terminate(procfs, KILL_GRACE).map(|o| match o {
            Outcome::Killed => "ignored SIGTERM, killed with SIGKILL".into(),
            _ => "terminated with SIGTERM".into(),
        }),
    };
    result.unwrap_or_else(|e| format!("failed: {e}"))
}

/// One `write` per line: formatting straight into an unbuffered file
/// would issue a system call for every fragment.
fn write_line(log: &mut dyn Write, value: serde_json::Value) -> io::Result<()> {
    let mut line = value.to_string();
    line.push('\n');
    log.write_all(line.as_bytes())?;
    log.flush()
}
