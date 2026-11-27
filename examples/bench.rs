//! Benchmarks for the report. Writes CSV files into `docs/bench/`.
//!
//!   scripts/dev.sh cargo run --release --example bench
//!
//! 1. snapshot.csv: time to read all of /proc as the number of processes
//!    grows, with `ps` as a baseline (p50/p95/max, OSC 5.2: variance matters
//!    for interactive tools, not just the mean).
//! 2. overhead.csv: CPU and peak memory of `lpm watch` at different
//!    sampling intervals, measured with wait4() resource usage.

use std::fs;
use std::io::Write;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use lpm::procfs::ProcFs;

const OUT_DIR: &str = "docs/bench";
const LOADS: [usize; 5] = [0, 250, 500, 1000, 2000];
const SNAPSHOT_RUNS: usize = 200;
const PROCESS_RUNS: usize = 30;
const INTERVALS: [f64; 5] = [2.0, 1.0, 0.5, 0.25, 0.1];
const WATCH_SECONDS: f64 = 15.0;
const WATCH_REPEATS: usize = 3;

fn main() -> std::io::Result<()> {
    fs::create_dir_all(OUT_DIR)?;
    let lpm = std::env::current_exe()?
        .parent()
        .and_then(|examples| examples.parent())
        .map(|release| release.join("lpm"))
        .filter(|p| p.exists())
        .expect("build the binary first: cargo build --release");
    write_environment()?;

    let procfs = ProcFs::system();
    let mut csv = String::from("processes,lpm_p50_ms,lpm_p95_ms,lpm_max_ms,ps_p50_ms,lpm_list_p50_ms\n");
    let mut sleepers: Vec<Child> = Vec::new();
    for load in LOADS {
        while sleepers.len() < load {
            sleepers.push(Command::new("sleep").arg("600").spawn()?);
        }
        std::thread::sleep(Duration::from_millis(300));
        let processes = procfs.snapshot()?.processes.len();

        let snapshot = timings(SNAPSHOT_RUNS, || {
            procfs.snapshot().expect("snapshot");
        });
        let ps = timings(PROCESS_RUNS, || {
            run_quiet(Command::new("ps").args(["-e", "-o", "pid,ppid,stat,ni,pcpu,rss,comm"]));
        });
        let list = timings(PROCESS_RUNS, || {
            run_quiet(Command::new(&lpm).args(["list", "--sample-ms", "0"]));
        });
        let line = format!(
            "{processes},{:.3},{:.3},{:.3},{:.3},{:.3}\n",
            pct(&snapshot, 50.0),
            pct(&snapshot, 95.0),
            pct(&snapshot, 100.0),
            pct(&ps, 50.0),
            pct(&list, 50.0)
        );
        eprint!("snapshot: {line}");
        csv.push_str(&line);
    }
    fs::write(format!("{OUT_DIR}/snapshot.csv"), csv)?;

    // Overhead at a realistic desktop size: keep 250 sleepers around.
    while sleepers.len() > 250 {
        let mut child = sleepers.pop().expect("non-empty");
        // Always reap, even if kill fails, so no zombie is left behind.
        let _ = child.kill();
        child.wait()?;
    }
    let mut csv = String::from("interval_s,cpu_percent,cpu_stddev,peak_rss_kib\n");
    for interval in INTERVALS {
        let mut cpus = Vec::new();
        let mut rss = 0;
        for _ in 0..WATCH_REPEATS {
            let (cpu, peak) = watch_cost(&lpm, interval)?;
            cpus.push(cpu);
            rss = rss.max(peak);
        }
        let mean = cpus.iter().sum::<f64>() / cpus.len() as f64;
        let sd = (cpus.iter().map(|c| (c - mean).powi(2)).sum::<f64>() / cpus.len() as f64).sqrt();
        let line = format!("{interval},{mean:.3},{sd:.3},{rss}\n");
        eprint!("overhead: {line}");
        csv.push_str(&line);
    }
    fs::write(format!("{OUT_DIR}/overhead.csv"), csv)?;

    for mut child in sleepers {
        let _ = child.kill();
        let _ = child.wait();
    }
    Ok(())
}

/// Runs `lpm watch` for WATCH_SECONDS and returns (CPU % of one core, peak RSS KiB).
fn watch_cost(lpm: &std::path::Path, interval: f64) -> std::io::Result<(f64, i64)> {
    let child = Command::new(lpm)
        .args(["watch", "--rule", "cpu>100000", "--log", "/dev/null"])
        .args(["--interval", &interval.to_string(), "--duration", &WATCH_SECONDS.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let start = Instant::now();
    let mut status = 0;
    // SAFETY: rusage is plain old data; wait4 fills it in for our own child.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    let pid = unsafe { libc::wait4(child.id() as i32, &mut status, 0, &mut usage) };
    if pid < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let wall = start.elapsed().as_secs_f64();
    let cpu = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
    let cpu_percent = (cpu(usage.ru_utime) + cpu(usage.ru_stime)) / wall * 100.0;
    Ok((cpu_percent, usage.ru_maxrss))
}

fn timings(runs: usize, mut f: impl FnMut()) -> Vec<f64> {
    let mut ms: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    ms.sort_by(f64::total_cmp);
    ms
}

/// Nearest-rank percentile of sorted data.
fn pct(sorted: &[f64], p: f64) -> f64 {
    let rank = ((p / 100.0) * sorted.len() as f64).ceil().max(1.0) as usize;
    sorted[rank.min(sorted.len()) - 1]
}

fn run_quiet(command: &mut Command) {
    let status = command.stdout(Stdio::null()).stderr(Stdio::null()).status().expect("run");
    assert!(status.success());
}

fn write_environment() -> std::io::Result<()> {
    let read = |p: &str| fs::read_to_string(p).unwrap_or_default();
    let cpus = read("/proc/cpuinfo").lines().filter(|l| l.starts_with("processor")).count();
    let mem = read("/proc/meminfo").lines().next().unwrap_or("").to_string();
    let kernel = read("/proc/sys/kernel/osrelease");
    let mut f = fs::File::create(format!("{OUT_DIR}/environment.txt"))?;
    writeln!(f, "arch: {}", std::env::consts::ARCH)?;
    writeln!(f, "cpus: {cpus}")?;
    writeln!(f, "{mem}")?;
    writeln!(f, "kernel: {}", kernel.trim())?;
    writeln!(f, "snapshot runs per point: {SNAPSHOT_RUNS}; process runs per point: {PROCESS_RUNS}")?;
    writeln!(
        f,
        "watch: {WATCH_REPEATS} runs of {WATCH_SECONDS}s per interval, 250 extra sleeping processes"
    )?;
    Ok(())
}
