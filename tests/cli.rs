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
