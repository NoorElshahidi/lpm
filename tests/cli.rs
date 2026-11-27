//! End-to-end tests: run the real `lpm` binary against the real kernel.

use std::process::{Child, Command, Output};
use std::thread::sleep;
use std::time::Duration;

fn lpm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_lpm")).args(args).output().expect("run lpm")
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// A child process that is killed and reaped when dropped.
struct Spawned(Child);

impl Spawned {
    fn sh(script: &str) -> Spawned {
        let child = Command::new("sh").args(["-c", script]).spawn().expect("spawn");
        sleep(Duration::from_millis(150));
        Spawned(child)
    }

    fn pid(&self) -> u32 {
        self.0.id()
    }
}

impl Drop for Spawned {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn json_rows(out: &Output) -> Vec<serde_json::Value> {
    assert!(out.status.success(), "lpm failed: {}", stderr(out));
    serde_json::from_slice(&out.stdout).expect("valid JSON array")
}

#[test]
fn list_finds_a_process_by_its_command_line() {
    let child = Spawned::sh("exec sleep 31.337");
    let out = lpm(&["list", "--name", "31.337"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.lines().next().unwrap().contains("PID"), "header first:\n{text}");
    assert!(text.contains(&child.pid().to_string()), "{text}");
    assert_eq!(text.lines().count(), 2, "header + one row:\n{text}");
}

#[test]
fn list_json_has_parent_and_state() {
    let child = Spawned::sh("exec sleep 31.338");
    let rows = json_rows(&lpm(&["list", "--name", "31.338", "--json"]));
    assert_eq!(rows.len(), 1);
    let row = &rows[0];
    assert_eq!(row["pid"], child.pid());
    assert_eq!(row["ppid"], std::process::id());
    assert_eq!(row["comm"], "sleep");
    assert_eq!(row["state"], "Sleeping");
    assert!(row["cpu_percent"].as_f64().unwrap() >= 0.0);
    assert!(row["user"].as_str().is_some());
}

#[test]
fn list_shows_an_unreaped_child_as_a_zombie() {
    // Spawn and deliberately don't wait(): the child exits and stays a zombie.
    let mut child = Command::new("true").spawn().unwrap();
    sleep(Duration::from_millis(200));
    let me = std::process::id().to_string();
    let rows = json_rows(&lpm(&["list", "--state", "Z", "--ppid", &me, "--json"]));
    assert!(rows.iter().any(|r| r["pid"] == child.id()), "{rows:?}");
    child.wait().unwrap();
}

#[test]
fn list_limit_and_sort() {
    let rows = json_rows(&lpm(&["list", "--limit", "3", "--sort", "pid", "--json"]));
    assert_eq!(rows.len(), 3);
    let pids: Vec<i64> = rows.iter().map(|r| r["pid"].as_i64().unwrap()).collect();
    assert!(pids.windows(2).all(|w| w[0] < w[1]), "{pids:?}");
}

#[test]
fn list_hides_kernel_threads_on_request() {
    let rows = json_rows(&lpm(&["list", "--no-kernel", "--json"]));
    assert!(rows.iter().all(|r| r["kernel_thread"] == false));
}

#[test]
fn bad_arguments_fail_with_a_message_on_stderr() {
    let out = lpm(&["list", "--sort", "speed"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("speed"), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());

    let out = lpm(&["list", "--state", "Q"]);
    assert!(!out.status.success());
    assert!(stderr(&out).to_lowercase().contains("state"), "{}", stderr(&out));
}

#[test]
fn tree_shows_a_grandchild_under_its_parent() {
    // sh (child) -> sleep (grandchild); `wait` keeps sh from exec'ing.
    let child = Spawned::sh("sleep 31.339 & wait");
    let out = lpm(&["tree", "--pid", &child.pid().to_string()]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(lines[0].starts_with(&child.pid().to_string()), "{text}");
    assert!(lines[1].starts_with("└─ ") && lines[1].contains("sleep"), "{text}");
}

#[test]
fn tree_of_missing_pid_is_an_error() {
    let out = lpm(&["tree", "--pid", "999999999"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("999999999"), "{}", stderr(&out));
}

#[test]
fn whole_tree_starts_at_init() {
    let out = lpm(&["tree"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).starts_with("1 "), "{}", stdout(&out));
}

#[test]
fn info_shows_pcb_sections_for_a_child() {
    let child = Spawned::sh("exec sleep 31.340");
    let out = lpm(&["info", &child.pid().to_string()]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    for heading in ["Identity", "CPU scheduling", "Memory", "Accounting", "I/O status"] {
        assert!(text.contains(heading), "missing {heading}:\n{text}");
    }
    assert!(text.contains("sleep 31.340"), "{text}");
}

#[test]
fn info_on_a_zombie_points_at_the_parent() {
    let mut child = Command::new("true").spawn().unwrap();
    sleep(Duration::from_millis(200));
    let out = lpm(&["info", &child.id().to_string()]);
    let text = stdout(&out);
    assert!(text.contains("wait()"), "{text}");
    assert!(text.contains(&std::process::id().to_string()), "names the parent:\n{text}");
    child.wait().unwrap();
}

#[test]
fn info_json_and_missing_pid() {
    let child = Spawned::sh("exec sleep 31.341");
    let out = lpm(&["info", &child.pid().to_string(), "--json"]);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(value["process"]["pid"], child.pid());

    let out = lpm(&["info", "999999999"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("999999999"));
}

fn alive(child: &mut Spawned) -> bool {
    child.0.try_wait().unwrap().is_none()
}

#[test]
fn kill_by_pid_sends_term() {
    let mut child = Spawned::sh("exec sleep 31.350");
    let out = lpm(&["kill", &child.pid().to_string()]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("SIGTERM"), "{}", stdout(&out));
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.0.wait().unwrap().signal(), Some(libc::SIGTERM));
}

#[test]
fn kill_refuses_init_with_a_reason() {
    let out = lpm(&["kill", "1"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("init"), "{}", stderr(&out));
}

#[test]
fn kill_many_without_yes_refuses_when_not_interactive() {
    let mut a = Spawned::sh("exec sleep 31.351");
    let mut b = Spawned::sh("exec sleep 31.351");
    let out = lpm(&["kill", "--name", "31.351"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--yes"), "{}", stderr(&out));
    assert!(alive(&mut a) && alive(&mut b), "nothing was signalled");
}

#[test]
fn kill_dry_run_lists_targets_and_sends_nothing() {
    let mut a = Spawned::sh("exec sleep 31.352");
    let mut b = Spawned::sh("exec sleep 31.352");
    let out = lpm(&["kill", "--name", "31.352", "--dry-run"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains(&a.pid().to_string()) && text.contains(&b.pid().to_string()), "{text}");
    assert!(text.contains("would"), "{text}");
    sleep(Duration::from_millis(100));
    assert!(alive(&mut a) && alive(&mut b));
}

#[test]
fn kill_many_with_yes_signals_all_matches() {
    let mut a = Spawned::sh("exec sleep 31.353");
    let mut b = Spawned::sh("exec sleep 31.353");
    let out = lpm(&["kill", "--name", "31.353", "--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    a.0.wait().unwrap();
    b.0.wait().unwrap();
}

#[test]
fn kill_with_grace_escalates_on_a_stubborn_process() {
    let mut child = Spawned::sh("trap '' TERM; while :; do sleep 0.05; done");
    let out = lpm(&["kill", &child.pid().to_string(), "--grace", "0.3"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("SIGKILL"), "{}", stdout(&out));
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.0.wait().unwrap().signal(), Some(libc::SIGKILL));
}

#[test]
fn kill_tree_takes_the_whole_subtree() {
    // A parent with two children that would otherwise survive it as orphans.
    let mut parent = Spawned::sh("sleep 31.354 & sleep 31.354 & wait");
    let rows = json_rows(&lpm(&["list", "--name", "31.354", "--json"]));
    assert_eq!(rows.len(), 3, "parent shell and two sleeps: {rows:?}");
    let out = lpm(&["kill", &parent.pid().to_string(), "--tree", "--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    parent.0.wait().unwrap();
    sleep(Duration::from_millis(300));
    let rows = json_rows(&lpm(&["list", "--name", "31.354", "--json"]));
    assert!(rows.iter().all(|r| r["state"] == "Zombie"), "children gone too: {rows:?}");
}

#[test]
fn kill_on_a_zombie_explains_instead_of_signalling() {
    let mut child = Command::new("true").spawn().unwrap();
    sleep(Duration::from_millis(200));
    let out = lpm(&["kill", &child.id().to_string()]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("zombie"), "{}", stderr(&out));
    assert!(stderr(&out).contains(&std::process::id().to_string()), "names parent: {}", stderr(&out));
    child.wait().unwrap();
}

#[test]
fn stop_and_continue_through_the_cli() {
    let mut child = Spawned::sh("exec sleep 31.355");
    let pid = child.pid().to_string();
    assert!(lpm(&["kill", &pid, "--signal", "STOP"]).status.success());
    sleep(Duration::from_millis(100));
    let rows = json_rows(&lpm(&["list", "--name", "31.355", "--json"]));
    assert_eq!(rows[0]["state"], "Stopped");
    assert!(lpm(&["kill", &pid, "-s", "CONT"]).status.success());
    sleep(Duration::from_millis(100));
    let rows = json_rows(&lpm(&["list", "--name", "31.355", "--json"]));
    assert_eq!(rows[0]["state"], "Sleeping");
    assert!(alive(&mut child));
}

/// Lowering a nice value needs CAP_SYS_NICE (bit 23), which root has on a
/// host but a default Docker container does not.
fn has_cap_sys_nice() -> bool {
    let status = std::fs::read_to_string("/proc/self/status").unwrap();
    let caps = status.lines().find_map(|l| l.strip_prefix("CapEff:")).unwrap().trim();
    u64::from_str_radix(caps, 16).unwrap() & (1 << 23) != 0
}

fn nice_of(pid: u32) -> i64 {
    let rows = json_rows(&lpm(&["list", "--ppid", &std::process::id().to_string(), "--json"]));
    rows.iter().find(|r| r["pid"] == pid).expect("child listed")["nice"].as_i64().unwrap()
}

#[test]
fn nice_changes_the_priority_and_accepts_negative_numbers() {
    let child = Spawned::sh("exec sleep 31.360");
    let pid = child.pid().to_string();
    let out = lpm(&["nice", &pid, "12"]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(stdout(&out).contains("0 -> 12"), "{}", stdout(&out));
    assert_eq!(nice_of(child.pid()), 12);

    if has_cap_sys_nice() {
        let out = lpm(&["nice", &pid, "-5"]);
        assert!(out.status.success(), "{}", stderr(&out));
        assert_eq!(nice_of(child.pid()), -5);
    }
}

#[test]
fn nice_rejects_values_outside_the_range() {
    let child = Spawned::sh("exec sleep 31.361");
    let out = lpm(&["nice", &child.pid().to_string(), "25"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("-20") && stderr(&out).contains("19"), "{}", stderr(&out));
}

#[test]
fn nice_without_permission_explains_why() {
    use std::os::unix::process::CommandExt;
    if unsafe { libc::geteuid() } != 0 {
        return; // needs root to start lpm as another user
    }
    let child = Spawned::sh("exec sleep 31.362");
    let out = Command::new(env!("CARGO_BIN_EXE_lpm"))
        .args(["nice", &child.pid().to_string(), "5"])
        .uid(65534)
        .gid(65534)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("permission"), "{err}");
    assert!(err.contains("root"), "says who may do it: {err}");
}

#[test]
fn run_passes_the_exit_code_through() {
    let out = lpm(&["run", "--", "sh", "-c", "exit 3"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
}

#[test]
fn run_sets_open_file_limit_and_nice() {
    let out = lpm(&[
        "run",
        "--max-files",
        "17",
        "--nice",
        "6",
        "--",
        "sh",
        "-c",
        "ulimit -n; cut -d' ' -f19 /proc/self/stat",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert_eq!(stdout(&out).split_whitespace().collect::<Vec<_>>(), vec!["17", "6"]);
}

#[test]
fn run_cpu_time_limit_stops_a_busy_loop() {
    let start = std::time::Instant::now();
    // ulimit -c 0: SIGXCPU dumps core by default; don't leave one in the repo.
    let out = lpm(&["run", "--cpu-time", "1", "--", "sh", "-c", "ulimit -c 0; while :; do :; done"]);
    assert!(start.elapsed() < Duration::from_secs(10), "limit enforced");
    assert_eq!(out.status.code(), Some(128 + libc::SIGXCPU), "{}", stderr(&out));
    assert!(stderr(&out).contains("SIGXCPU"), "{}", stderr(&out));
}

#[test]
fn run_memory_limit_without_cgroup_falls_back_to_address_space() {
    // tail has to hold the whole newline-free input in memory.
    let script = "head -c 300000000 /dev/zero | tail -n 1 >/dev/null";
    if std::env::var("LPM_CGROUP_TESTS").is_ok() {
        return; // with cgroups the limit is memory.max; covered in cgroup tests
    }
    let out = lpm(&["run", "--mem", "64M", "--", "sh", "-c", script]);
    assert!(!out.status.success(), "allocation should fail under 64M");
    assert!(stderr(&out).contains("RLIMIT_AS"), "says which mechanism: {}", stderr(&out));
}

#[test]
fn run_rejects_bad_input() {
    let out = lpm(&["run", "--mem", "lots", "--", "true"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("lots"), "{}", stderr(&out));

    let out = lpm(&["run", "--", "no-such-program-xyz"]);
    assert_eq!(out.status.code(), Some(127), "{}", stderr(&out));
    assert!(stderr(&out).contains("no-such-program-xyz"), "{}", stderr(&out));
}

fn busy(marker: &str) -> Spawned {
    // The marker ends up in the command line so a rule can select it by name.
    Spawned::sh(&format!("while :; do :; done # {marker}"))
}

#[test]
fn watch_renices_a_process_that_stays_busy() {
    let child = busy("31.370");
    let out = lpm(&[
        "watch",
        "--rule",
        "name=31.370 cpu>50 for=1s action=renice:10",
        "--interval",
        "0.5",
        "--duration",
        "3",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("renice") && text.contains(&child.pid().to_string()), "{text}");
    assert_eq!(nice_of(child.pid()), 10);
}

#[test]
fn watch_kill_action_ends_the_process() {
    let mut child = busy("31.371");
    let out =
        lpm(&["watch", "--rule", "name=31.371 cpu>50 action=kill", "--interval", "0.5", "--duration", "2"]);
    assert!(out.status.success(), "{}", stderr(&out));
    use std::os::unix::process::ExitStatusExt;
    let status = child.0.wait().unwrap();
    assert_eq!(status.signal(), Some(libc::SIGTERM), "{}", stdout(&out));
}

#[test]
fn watch_does_not_fire_before_the_duration() {
    let child = busy("31.372");
    let out = lpm(&[
        "watch",
        "--rule",
        "name=31.372 cpu>50 for=30s action=stop",
        "--interval",
        "0.5",
        "--duration",
        "2",
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(!stdout(&out).contains("stop"), "{}", stdout(&out));
    let rows = json_rows(&lpm(&["list", "--name", "31.372", "--json"]));
    assert_ne!(rows[0]["state"], "Stopped");
    drop(child);
}

#[test]
fn watch_dry_run_reports_without_acting() {
    let child = busy("31.373");
    let out = lpm(&[
        "watch",
        "--rule",
        "name=31.373 cpu>50 action=stop",
        "--interval",
        "0.5",
        "--duration",
        "2",
        "--dry-run",
    ]);
    assert!(stdout(&out).contains("would"), "{}", stdout(&out));
    let rows = json_rows(&lpm(&["list", "--name", "31.373", "--json"]));
    assert_ne!(rows[0]["state"], "Stopped");
    drop(child);
}

#[test]
fn watch_writes_a_json_lines_history() {
    let _child = busy("31.374");
    let log = std::env::temp_dir().join(format!("lpm-history-{}.jsonl", std::process::id()));
    let out = lpm(&[
        "watch",
        "--rule",
        "name=31.374 cpu>50 action=alert",
        "--interval",
        "0.5",
        "--duration",
        "2",
        "--log",
        log.to_str().unwrap(),
    ]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = std::fs::read_to_string(&log).unwrap();
    let _ = std::fs::remove_file(&log);
    let lines: Vec<serde_json::Value> =
        text.lines().map(|l| serde_json::from_str(l).expect("each line is JSON")).collect();
    assert!(lines.iter().filter(|l| l["type"] == "sample").count() >= 2, "{text}");
    assert!(lines.iter().any(|l| l["type"] == "action" && l["action"] == "Alert"), "{text}");
    assert!(lines.iter().all(|l| l["time"].as_f64().is_some()), "{text}");
}

#[test]
fn watch_rejects_a_bad_rule_and_needs_something_to_do() {
    let out = lpm(&["watch", "--rule", "cpu>lots"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("lots"), "{}", stderr(&out));
    let out = lpm(&["watch"]);
    assert!(!out.status.success());
}

#[test]
fn watch_never_acts_on_itself() {
    // The marker appears only in this lpm's own arguments, so the rule
    // matches lpm itself and nothing else. (A broader rule such as name=lpm
    // would also stop the lpm processes of tests running in parallel.)
    let out =
        lpm(&["watch", "--rule", "cpu>-1 name=31.375 action=stop", "--interval", "0.3", "--duration", "1"]);
    assert!(out.status.success(), "{}", stderr(&out));
    let text = stdout(&out);
    assert!(text.contains("LPM itself") && !text.contains("-> stopped"), "{text}");
}

#[test]
fn top_without_a_terminal_says_so() {
    let out = lpm(&["top"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("terminal"), "{}", stderr(&out));
}

#[test]
fn absurd_durations_are_rejected_not_panics() {
    let child = Spawned::sh("exec sleep 31.380");
    let pid = child.pid().to_string();
    for args in [
        vec!["kill", pid.as_str(), "--grace", "inf"],
        vec!["kill", pid.as_str(), "--grace", "1e20"],
        vec!["kill", pid.as_str(), "--grace=-1"],
        vec!["watch", "--log", "/dev/null", "--duration", "inf"],
        vec!["watch", "--log", "/dev/null", "--interval", "1e20"],
        vec!["watch", "--log", "/dev/null", "--interval", "0"],
        vec!["top", "--interval", "NaN"],
    ] {
        let out = lpm(&args);
        assert_eq!(out.status.code(), Some(2), "{args:?} should be a usage error: {}", stderr(&out));
        assert!(stderr(&out).contains("seconds"), "{args:?}: {}", stderr(&out));
    }
    // Nothing was signalled by the rejected kills.
    let rows = json_rows(&lpm(&["list", "--name", "31.380", "--json"]));
    assert_eq!(rows.len(), 1);
}

#[test]
fn kill_tree_with_stop_leaves_the_tree_stopped() {
    let parent = Spawned::sh("sleep 31.381 & sleep 31.381 & wait");
    let out = lpm(&["kill", &parent.pid().to_string(), "--tree", "-s", "STOP", "--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    sleep(Duration::from_millis(150));
    let rows = json_rows(&lpm(&["list", "--name", "31.381", "--json"]));
    assert_eq!(rows.len(), 3, "{rows:?}");
    assert!(rows.iter().all(|r| r["state"] == "Stopped"), "{rows:?}");
    // Resume so Drop can clean up normally.
    let _ = lpm(&["kill", &parent.pid().to_string(), "--tree", "-s", "CONT", "--yes"]);
}

#[test]
fn kill_by_parent_pid_selects_its_children() {
    let parent = Spawned::sh("sleep 31.382 & sleep 31.382 & wait");
    let out = lpm(&["kill", "--ppid", &parent.pid().to_string(), "--yes"]);
    assert!(out.status.success(), "{}", stderr(&out));
    sleep(Duration::from_millis(200));
    let rows = json_rows(&lpm(&["list", "--name", "31.382", "--json"]));
    let sleeping: Vec<_> = rows.iter().filter(|r| r["comm"] == "sleep" && r["state"] != "Zombie").collect();
    assert!(sleeping.is_empty(), "children were signalled: {rows:?}");
}

#[test]
fn grace_and_an_explicit_signal_conflict() {
    let child = Spawned::sh("exec sleep 31.383");
    let out = lpm(&["kill", &child.pid().to_string(), "-s", "KILL", "--grace", "2"]);
    assert_eq!(out.status.code(), Some(2), "{}", stderr(&out));
}

#[test]
fn run_on_a_non_executable_file_says_permission_denied() {
    let path = std::env::temp_dir().join(format!("lpm-noexec-{}.sh", std::process::id()));
    std::fs::write(&path, "#!/bin/sh\necho hi\n").unwrap();
    let out = lpm(&["run", "--", path.to_str().unwrap()]);
    let _ = std::fs::remove_file(&path);
    assert_eq!(out.status.code(), Some(126), "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("permission denied") && !err.contains("nice"), "{err}");
}

#[test]
fn run_forwards_sigterm_to_the_command() {
    let mut lpm_run = Command::new(env!("CARGO_BIN_EXE_lpm"))
        .args(["run", "--", "sh", "-c", "exec sleep 31.390"])
        .spawn()
        .unwrap();
    sleep(Duration::from_millis(300));
    unsafe { libc::kill(lpm_run.id() as i32, libc::SIGTERM) };
    let start = std::time::Instant::now();
    let status = lpm_run.wait().unwrap();
    assert!(start.elapsed() < Duration::from_secs(3));
    assert_eq!(status.code(), Some(128 + libc::SIGTERM), "lpm reports the child's death");
    sleep(Duration::from_millis(100));
    let rows = json_rows(&lpm(&["list", "--name", "31.390", "--json"]));
    assert!(rows.iter().all(|r| r["state"] == "Zombie"), "command was stopped too: {rows:?}");
}

#[test]
fn run_keeps_sigint_ignored_when_it_was_ignored() {
    let lpm_bin = env!("CARGO_BIN_EXE_lpm");
    let probe = "grep SigIgn /proc/self/status";
    let ignored = |script: String| -> bool {
        let out = Command::new("sh").args(["-c", &script]).output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let mask = text.split_whitespace().nth(1).expect("SigIgn line");
        u64::from_str_radix(mask, 16).unwrap() & (1 << (libc::SIGINT - 1)) != 0
    };
    assert!(ignored(format!("trap '' INT; exec {lpm_bin} run -- sh -c '{probe}'")));
    assert!(!ignored(format!("exec {lpm_bin} run -- sh -c '{probe}'")));
}
