//! CPU usage from two `/proc` snapshots.
//!
//! The kernel only exposes cumulative CPU ticks per process. Current usage is
//! the change in a process's ticks divided by the change in wall-clock ticks,
//! which is why every live view has to sample twice.

use std::collections::HashMap;
use std::io;

use serde::Serialize;

use crate::procfs::{Pid, ProcFs, Process, Snapshot};
use crate::users::Users;

/// CPU% per PID between two snapshots. 100% means one full CPU, so a
/// multithreaded process can go up to `cpus * 100` (the same as `top`).
pub fn cpu_percent(prev: &Snapshot, cur: &Snapshot) -> HashMap<Pid, f64> {
    let cpus = cur.cpu.cpus.max(1) as f64;
    // /proc/stat counts ticks summed over every CPU.
    let ticks_per_cpu = cur.cpu.total_ticks.saturating_sub(prev.cpu.total_ticks) as f64 / cpus;

    let before: HashMap<Pid, &Process> = prev.processes.iter().map(|p| (p.pid, p)).collect();

    cur.processes
        .iter()
        .map(|p| {
            // A missing or reused PID means every tick it has happened since `prev`.
            let earlier = match before.get(&p.pid) {
                Some(old) if old.start_time == p.start_time => old.cpu_ticks(),
                _ => 0,
            };
            let used = p.cpu_ticks().saturating_sub(earlier) as f64;
            let pct = if ticks_per_cpu > 0.0 { used / ticks_per_cpu * 100.0 } else { 0.0 };
            (p.pid, pct.min(cpus * 100.0))
        })
        .collect()
}

/// A process plus the numbers derived for display.
#[derive(Debug, Clone, Serialize)]
pub struct Row {
    #[serde(flatten)]
    pub process: Process,
    pub user: String,
    pub cpu_percent: f64,
    pub mem_percent: f64,
}

pub fn rows(prev: &Snapshot, cur: &Snapshot, users: &Users) -> Vec<Row> {
    let cpu = cpu_percent(prev, cur);
    let mem_total = cur.mem_total_bytes as f64;
    cur.processes
        .iter()
        .map(|p| Row {
            user: users.name(p.uid),
            cpu_percent: cpu.get(&p.pid).copied().unwrap_or(0.0),
            mem_percent: if mem_total > 0.0 { p.rss_bytes as f64 / mem_total * 100.0 } else { 0.0 },
            process: p.clone(),
        })
        .collect()
}

/// Keeps the previous snapshot so each call reports usage since the last one.
pub struct Sampler {
    procfs: ProcFs,
    users: Users,
    prev: Snapshot,
}

impl Sampler {
    pub fn new(procfs: ProcFs) -> io::Result<Sampler> {
        let prev = procfs.snapshot()?;
        Ok(Sampler { procfs, users: Users::system(), prev })
    }

    pub fn sample(&mut self) -> io::Result<Vec<Row>> {
        let cur = self.procfs.snapshot()?;
        let rows = rows(&self.prev, &cur, &self.users);
        self.prev = cur;
        Ok(rows)
    }

    pub fn procfs(&self) -> &ProcFs {
        &self.procfs
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{CpuTotals, State};
    use std::time::Instant;

    fn proc(pid: Pid, ticks: u64, start_time: u64) -> Process {
        Process {
            pid,
            ppid: 1,
            comm: format!("p{pid}"),
            state: State::Running,
            uid: 0,
            priority: 20,
            nice: 0,
            threads: 1,
            utime: ticks,
            stime: 0,
            start_time,
            vsize_bytes: 0,
            rss_bytes: 1000,
            cmdline: vec![],
            kernel_thread: false,
            policy: crate::procfs::Policy::Other,
            switches: None,
        }
    }

    fn snap(total_ticks: u64, cpus: usize, processes: Vec<Process>) -> Snapshot {
        Snapshot {
            taken_at: Instant::now(),
            cpu: CpuTotals { total_ticks, cpus },
            mem_total_bytes: 10_000,
            processes,
        }
    }

    #[test]
    fn percent_is_share_of_one_cpu() {
        // 2 CPUs, 200 machine ticks elapsed = 100 ticks per CPU.
        let prev = snap(1000, 2, vec![proc(10, 50, 7), proc(11, 0, 7)]);
        let cur = snap(1200, 2, vec![proc(10, 100, 7), proc(11, 100, 7)]);
        let pct = cpu_percent(&prev, &cur);
        assert!((pct[&10] - 50.0).abs() < 1e-9);
        assert!((pct[&11] - 100.0).abs() < 1e-9);
    }

    #[test]
    fn new_process_counts_all_its_ticks() {
        let prev = snap(1000, 1, vec![]);
        let cur = snap(1100, 1, vec![proc(12, 25, 9)]);
        assert!((cpu_percent(&prev, &cur)[&12] - 25.0).abs() < 1e-9);
    }

    #[test]
    fn reused_pid_is_treated_as_new_process() {
        // Same PID, different start time: the old ticks belong to someone else.
        let prev = snap(1000, 1, vec![proc(13, 900, 1)]);
        let cur = snap(1100, 1, vec![proc(13, 10, 50)]);
        assert!((cpu_percent(&prev, &cur)[&13] - 10.0).abs() < 1e-9);
    }

    #[test]
    fn no_elapsed_time_gives_zero_not_nan() {
        let prev = snap(1000, 1, vec![proc(14, 5, 1)]);
        let cur = snap(1000, 1, vec![proc(14, 9, 1)]);
        assert_eq!(cpu_percent(&prev, &cur)[&14], 0.0);
    }

    #[test]
    fn percent_is_capped_at_all_cpus() {
        let prev = snap(1000, 2, vec![proc(15, 0, 1)]);
        let cur = snap(1010, 2, vec![proc(15, 500, 1)]);
        assert_eq!(cpu_percent(&prev, &cur)[&15], 200.0);
    }

    #[test]
    fn counter_going_backwards_does_not_underflow() {
        let prev = snap(1000, 1, vec![proc(16, 50, 1)]);
        let cur = snap(1100, 1, vec![proc(16, 40, 1)]);
        assert_eq!(cpu_percent(&prev, &cur)[&16], 0.0);
    }

    #[test]
    fn rows_join_cpu_memory_and_user_names() {
        let prev = snap(1000, 1, vec![proc(10, 0, 1)]);
        let cur = snap(1100, 1, vec![proc(10, 30, 1)]);
        let rows = rows(&prev, &cur, &Users::from_passwd("root:x:0:0::/root:/bin/sh\n"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].user, "root");
        assert!((rows[0].cpu_percent - 30.0).abs() < 1e-9);
        assert!((rows[0].mem_percent - 10.0).abs() < 1e-9);
    }

    #[test]
    fn sampler_measures_a_busy_child() {
        use std::process::Command;
        // A shell loop burns one CPU for the length of the test.
        let mut child = Command::new("sh").args(["-c", "while :; do :; done"]).spawn().unwrap();
        let pid = child.id() as Pid;
        let mut sampler = Sampler::new(crate::procfs::ProcFs::system()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let rows = sampler.sample().unwrap();
        child.kill().unwrap();
        child.wait().unwrap();
        let busy = rows.iter().find(|r| r.process.pid == pid).expect("child listed");
        assert!(busy.cpu_percent > 50.0, "busy loop showed {}%", busy.cpu_percent);
    }
}
