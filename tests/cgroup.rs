//! cgroup v2 containment. Needs root and a writable cgroup v2 hierarchy, so
//! it only runs when LPM_CGROUP_TESTS=1 (scripts/test-cgroups.sh sets that up
//! in a privileged container).

use std::process::{Command, Output};

fn enabled() -> bool {
    std::env::var("LPM_CGROUP_TESTS").is_ok()
}

fn lpm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lpm")).args(args).output().expect("run lpm")
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn cgroup_memory_limit_ends_in_an_oom_kill() {
    if !enabled() {
        return;
    }
    let out = lpm(&["run", "--mem", "32M", "--", "sh", "-c", "head -c 300000000 /dev/zero | tail -n 1"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("memory.max"), "{err}");
    assert!(err.contains("OOM"), "reports the OOM kill: {err}");
}

#[test]
fn cgroup_pids_limit_stops_a_fork_storm() {
    if !enabled() {
        return;
    }
    let out =
        lpm(&["run", "--max-procs", "8", "--", "sh", "-c", "for i in $(seq 30); do sleep 2 & done; wait"]);
    let err = stderr(&out);
    assert!(err.contains("pids.max"), "{err}");
    assert!(err.to_lowercase().contains("fork"), "the shell reports failed forks: {err}");
}

#[test]
fn cgroup_cpu_quota_slows_a_busy_loop() {
    if !enabled() {
        return;
    }
    // 2 s of wall time at 20% of one CPU is about 0.4 s of CPU.
    let out = lpm(&["run", "--cpu", "20", "--", "timeout", "2", "sh", "-c", "while :; do :; done"]);
    let err = stderr(&out);
    let cpu: f64 = err
        .lines()
        .find_map(|l| l.split("cpu used ").nth(1))
        .and_then(|rest| {
            rest.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect::<String>().parse().ok()
        })
        .unwrap_or_else(|| panic!("no cpu report in: {err}"));
    assert!(cpu < 0.8, "quota held CPU to {cpu}s");
}

#[test]
fn cgroup_is_removed_afterwards() {
    if !enabled() {
        return;
    }
    let out = lpm(&["run", "--max-procs", "50", "--", "sh", "-c", "sleep 30 & exit 0"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let err = stderr(&out);
    let path = err
        .lines()
        .find_map(|l| l.strip_prefix("lpm: running in cgroup "))
        .unwrap_or_else(|| panic!("cgroup path reported: {err}"));
    // The background sleep outlived its parent; LPM must have killed it and
    // removed the group.
    assert!(!std::path::Path::new(path).exists(), "{path} still exists");
}
