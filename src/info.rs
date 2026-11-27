//! `lpm info`: one process in detail, laid out like the textbook's process
//! control block (OSC Fig. 3.3), plus plain-language advice for the states
//! that confuse people (zombie, uninterruptible sleep, stopped).

use std::fmt::Write;
use std::fs;
use std::io;

use serde::Serialize;

use crate::output::{human_bytes, printable};
use crate::procfs::{clock_ticks_per_second, global_priority, Boundness, Pid, ProcFs, Process, State};
use crate::tree::Tree;
use crate::users::Users;

#[derive(Debug, Clone, Serialize)]
pub struct Details {
    pub process: Process,
    pub user: String,
    /// Parent first, then grandparent, up to the root.
    pub ancestors: Vec<(Pid, String)>,
    pub children: Vec<Pid>,
    pub thread_ids: Vec<Pid>,
    /// `None` when we may not look (another user's process without root).
    pub open_files: Option<usize>,
    pub cgroup: Option<String>,
    pub age_secs: f64,
    pub cpu_secs: f64,
    pub mem_percent: f64,
    pub advice: Vec<String>,
}

/// Collects everything about `pid`. `Ok(None)` if it doesn't exist.
pub fn gather(procfs: &ProcFs, pid: Pid) -> io::Result<Option<Details>> {
    let snapshot = procfs.snapshot()?;
    let Some(mut process) = snapshot.processes.iter().find(|p| p.pid == pid).cloned() else {
        return Ok(None);
    };
    process.switches = procfs.switches(pid)?;
    let name_of = |pid: Pid| snapshot.processes.iter().find(|p| p.pid == pid);
    let tree = Tree::build(snapshot.processes.iter().map(|p| (p.pid, p.ppid)));
    let ancestors = tree
        .ancestors(pid)
        .into_iter()
        .map(|a| (a, name_of(a).map_or_else(String::new, |p| p.comm.clone())))
        .collect();

    let dir = procfs.pid_dir(pid);
    let mut thread_ids: Vec<Pid> = fs::read_dir(dir.join("task"))
        .map(|entries| entries.flatten().filter_map(|e| e.file_name().to_str()?.parse().ok()).collect())
        .unwrap_or_default();
    thread_ids.sort_unstable();
    let open_files = fs::read_dir(dir.join("fd")).ok().map(|entries| entries.count());
    let cgroup = fs::read_to_string(dir.join("cgroup"))
        .ok()
        .and_then(|text| text.lines().next().map(|l| l.rsplit(':').next().unwrap_or(l).to_string()));

    let ticks = clock_ticks_per_second() as f64;
    let uptime = fs::read_to_string(procfs.root().join("uptime"))
        .ok()
        .and_then(|u| u.split_whitespace().next()?.parse::<f64>().ok())
        .unwrap_or(0.0);
    let mem_percent = if snapshot.mem_total_bytes > 0 {
        process.rss_bytes as f64 / snapshot.mem_total_bytes as f64 * 100.0
    } else {
        0.0
    };

    Ok(Some(Details {
        user: Users::system().name(process.uid),
        children: tree.children(pid).to_vec(),
        advice: advice(&process, name_of(process.ppid)),
        age_secs: (uptime - process.start_time as f64 / ticks).max(0.0),
        cpu_secs: process.cpu_ticks() as f64 / ticks,
        ancestors,
        thread_ids,
        open_files,
        cgroup,
        mem_percent,
        process,
    }))
}

/// Hints for states whose fix is not obvious.
pub fn advice(process: &Process, parent: Option<&Process>) -> Vec<String> {
    if process.kernel_thread {
        return vec![
            "This is a kernel thread. It has no user-space program and can't be signalled or reniced.".into(),
        ];
    }
    let tip = match process.state {
        State::Zombie => {
            let parent =
                parent.map_or(format!("PID {}", process.ppid), |p| format!("PID {} ({})", p.pid, p.comm));
            format!(
                "Zombie: the process has exited and only its process-table entry is left. Signals do nothing. \
                 Its parent, {parent}, must call wait() to reap it. If the parent never does, ending the \
                 parent makes init adopt and reap it."
            )
        }
        State::DiskSleep => {
            "Uninterruptible sleep, usually waiting on disk or network I/O. Signals, even SIGKILL, \
                             take effect only when the I/O completes."
                .into()
        }
        State::Stopped | State::Traced => {
            format!("Stopped. Resume it with `lpm kill --signal CONT {}`.", process.pid)
        }
        _ => return Vec::new(),
    };
    vec![tip]
}

pub fn render(d: &Details) -> String {
    let p = &d.process;
    let mut out = String::new();
    let mut section = |title: &str, rows: &[(&str, String)]| {
        let _ = writeln!(out, "{title}");
        for (key, value) in rows {
            let _ = writeln!(out, "  {key:<18} {value}");
        }
        out.push('\n');
    };

    let ancestry =
        d.ancestors.iter().map(|(pid, name)| format!("{pid} {name}")).collect::<Vec<_>>().join(" <- ");
    section(
        "Identity",
        &[
            ("PID", p.pid.to_string()),
            ("Parent", format!("{} {}", p.ppid, d.ancestors.first().map_or("", |a| a.1.as_str()))),
            ("Ancestry", if ancestry.is_empty() { "-".into() } else { ancestry }),
            ("Children", if d.children.is_empty() { "-".into() } else { join(&d.children) }),
            ("User", format!("{} (uid {})", d.user, p.uid)),
            ("Command", printable(&p.command())),
            ("State", format!("{} ({})", p.state.letter(), p.state.describe())),
        ],
    );
    section(
        "CPU scheduling",
        &[
            ("Policy", p.policy.name().into()),
            ("Priority", format!("{} on the 0-139 scale (lower runs first)", global_priority(p.priority))),
            ("Nice", p.nice.to_string()),
            ("Threads", format!("{} ({})", p.threads, join(&d.thread_ids))),
            ("Behaviour", Boundness::classify(p.switches).label().into()),
            (
                "Context switches",
                p.switches.map_or("-".into(), |(v, i)| format!("{v} voluntary, {i} involuntary")),
            ),
        ],
    );
    section(
        "Memory",
        &[
            ("Resident (RSS)", format!("{} ({:.1}% of RAM)", human_bytes(p.rss_bytes), d.mem_percent)),
            ("Virtual (VSZ)", human_bytes(p.vsize_bytes)),
        ],
    );
    section(
        "Accounting",
        &[
            ("Running for", duration(d.age_secs)),
            ("CPU time used", format!("{:.2}s", d.cpu_secs)),
            ("cgroup", d.cgroup.clone().unwrap_or_else(|| "-".into())),
        ],
    );
    section(
        "I/O status",
        &[("Open files", d.open_files.map_or("not permitted to read".into(), |n| n.to_string()))],
    );
    for tip in &d.advice {
        let _ = writeln!(out, "Note: {tip}");
    }
    out
}

/// `3725` → `1h 2m 5s`.
pub fn duration(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    let parts = [(total / 86_400, "d"), (total / 3600 % 24, "h"), (total / 60 % 60, "m"), (total % 60, "s")];
    let text: Vec<String> = parts
        .iter()
        .skip_while(|(n, unit)| *n == 0 && *unit != "s")
        .map(|(n, unit)| format!("{n}{unit}"))
        .collect();
    text.join(" ")
}

fn join(pids: &[Pid]) -> String {
    pids.iter().map(Pid::to_string).collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::procfs::{Policy, Process, State};

    fn proc(pid: Pid, ppid: Pid, comm: &str, state: State) -> Process {
        Process {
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
            start_time: 0,
            vsize_bytes: 0,
            rss_bytes: 0,
            cmdline: vec![],
            kernel_thread: false,
            policy: Policy::Other,
            switches: None,
        }
    }

    #[test]
    fn zombie_advice_names_the_parent_that_must_reap_it() {
        let parent = proc(40, 1, "buggy-server", State::Sleeping);
        let zombie = proc(41, 40, "worker", State::Zombie);
        let tips = advice(&zombie, Some(&parent));
        assert_eq!(tips.len(), 1);
        assert!(tips[0].contains("wait()"), "{}", tips[0]);
        assert!(tips[0].contains("40") && tips[0].contains("buggy-server"), "{}", tips[0]);
    }

    #[test]
    fn disk_sleep_and_stopped_get_their_own_advice() {
        let d = advice(&proc(5, 1, "dd", State::DiskSleep), None);
        assert!(d[0].contains("SIGKILL"), "{}", d[0]);
        let t = advice(&proc(5, 1, "vim", State::Stopped), None);
        assert!(t[0].contains("CONT"), "{}", t[0]);
        assert!(advice(&proc(5, 1, "bash", State::Sleeping), None).is_empty());
    }

    #[test]
    fn kernel_threads_are_explained() {
        let mut k = proc(2, 0, "kthreadd", State::Sleeping);
        k.kernel_thread = true;
        assert!(advice(&k, None)[0].contains("kernel thread"));
    }

    #[test]
    fn render_groups_fields_like_the_pcb() {
        let details = Details {
            process: proc(77, 1, "app", State::Running),
            user: "root".into(),
            ancestors: vec![(1, "init".into())],
            children: vec![78, 79],
            thread_ids: vec![77, 80],
            open_files: Some(12),
            cgroup: Some("/user.slice".into()),
            age_secs: 3725.0,
            cpu_secs: 1.5,
            mem_percent: 2.5,
            advice: vec![],
        };
        let text = render(&details);
        let order = ["Identity", "CPU scheduling", "Memory", "Accounting", "I/O status"];
        let positions: Vec<usize> = order.iter().map(|h| text.find(h).expect(h)).collect();
        assert!(positions.windows(2).all(|w| w[0] < w[1]), "sections in PCB order:\n{text}");
        assert!(text.contains("1h 2m 5s"), "{text}");
        assert!(text.contains("120"), "global priority shown:\n{text}");
        assert!(text.contains("SCHED_OTHER"), "{text}");
        assert!(text.contains("1 init"), "ancestry:\n{text}");
        assert!(text.contains("12"), "{text}");
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(0.4), "0s");
        assert_eq!(duration(59.0), "59s");
        assert_eq!(duration(61.0), "1m 1s");
        assert_eq!(duration(90061.0), "1d 1h 1m 1s");
    }

    #[test]
    fn gather_reads_a_real_child() {
        let mut child = std::process::Command::new("sleep").arg("30").spawn().unwrap();
        let pid = child.id() as Pid;
        let details = gather(&ProcFs::system(), pid).unwrap().expect("child exists");
        assert_eq!(details.process.comm, "sleep");
        assert_eq!(details.thread_ids, vec![pid]);
        assert!(details.open_files.unwrap() >= 3, "stdin/out/err");
        assert_eq!(details.ancestors.first().map(|a| a.0), Some(std::process::id() as Pid));
        assert!(details.age_secs >= 0.0);
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(gather(&ProcFs::system(), pid).unwrap().is_none());
    }
}
