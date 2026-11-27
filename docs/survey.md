---
title: "LPM: Linux Process Manager"
subtitle: "Phase I survey · CSCE 3401 Operating Systems · Fall 2026"
---

# Cover page

**Project:** LPM, a Linux process manager written in Rust.

| Member | ID | Role |
|---|---|---|
| _Member 1_ | _ID_ | Team lead. `/proc` parsing, CPU sampling, architecture and integration. |
| _Member 2_ | _ID_ | Process control: signals, safeguards, renice, resource limits and cgroups. |
| _Member 3_ | _ID_ | Terminal UI, the watchdog rule engine, and usability testing. |
| _Member 4_ | _ID_ | Testing, benchmarks, documentation, presentation and demo video. |

# 1. Background: the Linux process model

A process is a program in execution. The kernel tracks each one in a process control block (Silberschatz et al. call it the PCB; in Linux it is `struct task_struct`). The PCB holds the process ID, state, CPU registers, scheduling information, memory maps, open files and accounting counters. User space can't read `task_struct` directly, but Linux exposes most of it as text files under `/proc/<pid>/`. Every tool in this survey, from `ps` to `htop`, is a reader of those files.

**States.** The textbook model has five states: new, ready, running, waiting and terminated. Linux reports a slightly different set in the third field of `/proc/<pid>/stat`:

| Code | Meaning | Textbook state |
|---|---|---|
| `R` | Running or runnable (on a run queue) | running / ready |
| `S` | Interruptible sleep, waiting for an event | waiting |
| `D` | Uninterruptible sleep, usually disk I/O | waiting |
| `T` / `t` | Stopped by a signal or by a debugger | (Linux addition) |
| `Z` | Zombie: exited, but the parent hasn't called `wait()` | terminated |
| `I` | Idle kernel thread | (Linux addition) |

**Creation and the process tree.** A process is created by `fork()`, which copies the parent, and usually followed by `exec()`, which replaces the child's memory with a new program. So processes form a tree rooted at PID 1 (`systemd` on most distributions). When a parent dies first, its children become orphans and are re-parented to PID 1 or to a "subreaper". When a child dies first, it stays a zombie until the parent collects its exit status with `wait()`. Zombies use no CPU or memory, only a slot in the process table, but a parent that never reaps them can exhaust PIDs.

**Common operations.**

- *Observe:* list processes, read CPU and memory use, see the tree.
- *Signal:* `SIGTERM` (ask politely), `SIGKILL` (cannot be caught), `SIGSTOP`/`SIGCONT` (pause and resume), `SIGHUP` (often "reload config").
- *Reprioritize:* the nice value ranges from -20 to 19. The CFS scheduler turns it into a weight, and each nice step changes the CPU share by about 10%. Only root can lower a nice value.
- *Contain:* `setrlimit()` caps a single process (address space, CPU seconds, open files). Control groups (cgroups v2) cap a whole group of processes, for example `memory.max` and `cpu.max`.
- *Trace:* `ptrace()` lets a debugger or `strace` watch system calls.

**How CPU% is computed.** `/proc/<pid>/stat` fields 14 and 15 (`utime`, `stime`) count clock ticks spent in user and kernel mode. `/proc/stat` gives the total ticks for the whole machine. A tool samples both twice and divides the process's delta by the elapsed time. That is why `top` needs a refresh before it shows CPU numbers, and why a one-shot `ps` shows a lifetime average instead.

# 2. Survey of existing tools

### ps
**Purpose:** one-shot snapshot of processes. **Workflows:** `ps aux | grep nginx`, `ps -ef --forest`, `ps -eo pid,rss,cmd --sort=-rss | head` in scripts. **Strengths:** on every system, scriptable, very flexible output columns. **Limitations:** two option syntaxes (BSD and System V) that confuse everyone; `%CPU` is a lifetime average, not current load; piping to `grep` matches the grep itself.

### top
**Purpose:** live, refreshing view sorted by CPU. **Workflows:** "why is the machine slow?"; press `k` to kill, `r` to renice, `M` to sort by memory. **Strengths:** always installed; batch mode (`top -b -n1`) for logs. **Limitations:** cramped keys you have to memorize; no mouse; no tree by default; you type PIDs by hand to kill.

### htop
**Purpose:** a friendlier `top`. **Workflows:** scroll, search with `/`, filter with `\`, tree with `F5`, kill with `F9` and a signal menu. **Strengths:** colors, mouse, per-core meters, tree view, multi-select. **Limitations:** not installed everywhere; no history (close it and the data is gone); no alerts or rules; can't limit resources; one host only.

### btop / glances / atop
`btop` adds graphs and disk/network panes. `glances` adds a web UI, alerts with thresholds, and export to InfluxDB and similar. `atop` is the only common tool that **records history** to disk and replays it, which is how admins find out what happened at 3 a.m. All three are optional installs, and `atop`'s replay interface is hard to learn.

### pgrep / pkill
**Purpose:** find or signal processes by name, user or other attributes. **Workflows:** `pgrep -u alice python`, `pkill -HUP nginx`. **Strengths:** no PID copying; avoids the `ps | grep` trap. **Limitations:** a loose pattern can match more than you meant (`pkill -f java` kills every Java process, including your IDE). There is no confirmation and no dry-run beyond running `pgrep` first by hand.

### kill / killall
**Purpose:** send a signal to a PID (`kill`) or to every process with a given name (`killall`). **Workflows:** `kill <pid>`, then `kill -9 <pid>` if it doesn't die. **Strengths:** universal and simple. **Limitations:** the TERM-then-KILL escalation is manual. On Solaris, `killall` kills *everything*, a famous trap for people who move between systems.

### nice / renice
**Purpose:** start a command with a priority (`nice -n 10 make`) or change a running one (`renice +5 -p 1234`). **Strengths:** simple, standard. **Limitations:** the sign convention confuses people (higher nice means lower priority); only root can raise priority; it has no effect on I/O priority (that's `ionice`).

### strace
**Purpose:** trace system calls and signals. **Workflows:** `strace -p <pid>` to see what a hung process is blocked on; `strace -f -e trace=open` to find a missing file. **Strengths:** often the fastest route to root cause. **Limitations:** slows the target a lot; output is huge; needs ptrace permission.

### systemctl / systemd-cgls / systemd-cgtop
**Purpose:** manage services (start, stop, restart, enable), see processes grouped by cgroup, watch per-cgroup resource use. **Workflows:** `systemctl status nginx`, `systemd-run --scope -p MemoryMax=500M ./job` to run something with a cap. **Strengths:** real containment through cgroups; restart policies; journald logs. **Limitations:** only on systemd distributions; unit files are heavy for a one-off job; `systemd-run` flags are hard to remember.

### pstree
Shows the parent/child tree. Great for understanding who started what. Read-only: you can't act on what you see.

### GUI tools
GNOME System Monitor, KDE System Monitor (KSysGuard / Plasma System Monitor) and XFCE Task Manager give point-and-click lists, graphs, and right-click "End process". They're the most approachable for new users. They are useless over SSH, which is where most process administration happens, and they can't be scripted.

# 3. User practices and workflows

From the tutorials and comparison articles in our references, and from our own use, the same handful of jobs keep coming up:

| Job | What people do today | Pain point |
|---|---|---|
| Interactive triage ("it's slow") | `htop`, sort by CPU, kill the culprit | Picking the right PID under pressure; killing the wrong row after the list re-sorts |
| Automation | `pgrep`/`pkill` in cron and shell scripts | Patterns over-match; no dry-run; parsing `ps` output is fragile |
| Monitoring | Leave `htop` open, or install glances/Prometheus | Nothing in between "watch a screen" and "deploy a monitoring stack" |
| Debugging | `ps` to find state `D`/`Z`, `strace -p`, `/proc/<pid>/status` | Data is spread over many files and tools |
| Containment | `ulimit` in a shell, `systemd-run`, Docker | Three different interfaces, each with its own syntax |
| Cleanup | `kill`, wait, `kill -9` | Manual escalation; zombies "won't die" because you have to signal the parent |

# 4. Common and desirable capabilities

| Capability | ps | top | htop | pkill | systemd | atop/glances | **LPM target** |
|---|---|---|---|---|---|---|---|
| Filter (user, name, state) | yes | some | yes | yes | — | some | **yes** |
| Sort by CPU/mem | yes | yes | yes | — | cgtop | yes | **yes** |
| Tree / dependency view | `--forest` | — | yes | — | cgls | — | **yes** |
| Signals with confirmation | — | — | yes | — | — | — | **yes, plus dry-run** |
| TERM → KILL escalation | — | — | — | — | yes (stop timeout) | — | **yes** |
| Job control (stop/continue) | — | — | yes | yes | — | — | **yes** |
| Renice | — | yes | yes | — | yes | — | **yes** |
| Resource limits / cgroups | — | — | — | — | yes | — | **yes** |
| Persistent rules / policies | — | — | — | — | restart policy | thresholds | **yes** |
| Alerts | — | — | — | — | — | yes | **yes** |
| Historical data | — | — | — | — | journal | yes | **yes (JSONL log)** |
| Machine-readable output | partial | batch | — | — | JSON | yes | **JSON** |
| Multi-host | — | — | — | — | — | glances server | not in scope |

# 5. UI/UX preferences

**CLI.** Composable, scriptable, works over SSH, easy to document. Weakness: discoverability, and you need a two-step "find PID, then act" workflow.

**TUI.** Works over SSH, gives a live view, needs no X server. Weakness: keyboard shortcuts have to be learned; screen readers handle full-screen terminal apps poorly.

**GUI.** Easiest for beginners; mouse and graphs. Weakness: no SSH, no scripting, heavy.

Most admins we read about want **both a CLI and a TUI in one tool**, sharing one filter syntax, so what you find interactively can turn into a script. For accessibility: never rely on color alone (state letters stay visible), keep keys mnemonic (`k` kill, `/` filter), show a help line on screen, and make the CLI output plain text so screen readers and `grep` both work.

# 6. Security, safety, and pitfalls

- **Accidental kills.** `pkill -f` matching too much; killing a row in `top` after the list re-sorted under the cursor; `killall` meaning "everything" on other Unixes. *Safeguards:* show matches and ask before acting on more than one process; `--dry-run`; act on a PID the user confirmed, re-checking the process start time so a reused PID isn't hit.
- **Critical processes.** Signalling PID 1, the tool itself, or kernel threads can hang or crash the system. *Safeguard:* refuse these unless explicitly forced, and refuse kernel threads always.
- **Privilege escalation.** Running a process manager as root with setuid, or shelling out with unsanitized names. *Safeguard:* never setuid; call `kill()`/`setpriority()` directly instead of building shell commands; report `EPERM` clearly instead of retrying with sudo.
- **PID reuse race.** Between reading a PID and signalling it, the process can exit and a new one can take the PID. *Safeguard:* compare the start time from `/proc/<pid>/stat` before each signal. (`pidfd_send_signal` closes the race completely; noted as future work.)
- **Information leaks.** `/proc/<pid>/environ` can contain secrets. *Safeguard:* don't display environments by default.
- **Self-inflicted load.** A monitor that rereads all of `/proc` at a high rate costs CPU itself. *Safeguard:* sensible default interval and a measured overhead.

# 7. Gap analysis and opportunity statement

Each existing tool does one part of the job well, and none of them puts the parts together:

1. **Rules that act over time.** Nothing standard says "if `ffmpeg` uses more than 90% CPU for 30 seconds, renice it", short of writing a cron script.
2. **Safe bulk actions.** `pkill` has no preview or confirmation, and `htop` has no pattern actions.
3. **Lightweight history.** `atop` is the only common recorder, and its replay interface is hard to use.
4. **Ad-hoc containment.** Limiting one command means `ulimit` or `systemd-run`, two unrelated interfaces.
5. **Explaining process state.** Tools show `Z` or `D` but don't point you at the parent to signal or the ancestry chain.

**Opportunity:** LPM will be one static Rust binary with a scriptable CLI and an interactive TUI. It will put safe signalling, renice, resource containment, a time-aware rule engine and a history log behind one filter syntax.

# 8. Preliminary functional requirements (prioritized)

**Must have**

- FR1. List processes with PID, PPID, user, state, nice, threads, CPU%, memory, command.
- FR2. Filter by user, name substring, state and parent; sort by any column; limit row count.
- FR3. Process tree, whole system or rooted at a PID.
- FR4. Detailed view of one process: ancestry, memory, threads, open file count, cgroup, command line.
- FR5. Send signals by PID or pattern; TERM→KILL escalation with a grace period; stop/continue.
- FR6. Safeguards: refuse PID 1, self and kernel threads; preview plus confirmation for multi-match; `--dry-run`; PID-reuse check.
- FR7. Change nice value.

**Should have**

- FR8. Interactive TUI: live refresh, sort, filter, tree toggle, kill/renice with confirmation.
- FR9. Run a command under resource limits (memory, CPU time, open files; cgroup v2 when available).
- FR10. Watchdog rules: condition + duration + action (alert, renice, stop, kill).
- FR11. History log in JSON Lines, readable with standard tools.
- FR12. JSON output for scripting.

**Could have / future:** multi-host view, `pidfd`-based signalling, per-thread view, I/O statistics.

**Non-functional:** single static binary; no daemon required; sampling overhead under 1% CPU at a 1 s interval; never crash on a vanishing process; clear errors with non-zero exit codes.

# 9. Summary

The existing tools are mature but split by job: `ps`/`pgrep` for scripts, `top`/`htop` for interactive use, `systemd` for containment, `atop`/`glances` for history and alerts. The biggest gaps are safety on bulk actions, policies that act over time, and getting containment without writing a unit file. We recommend a Rust CLI plus TUI that reads `/proc` directly, puts guardrails on every destructive action, and adds a small rule engine and history log. Rust gives us memory safety, a single static binary, and C-level speed for parsing `/proc`.

# References

1. A. Silberschatz, P. B. Galvin, G. Gagne. *Operating System Concepts*, 10th ed., Wiley, 2018. Ch. 3 (Processes), Ch. 5 (CPU Scheduling).
2. Linux man-pages: `proc_pid_stat(5)`, `proc(5)`, `kill(2)`, `signal(7)`, `setpriority(2)`, `setrlimit(2)`, `cgroups(7)`. https://man7.org/linux/man-pages/
3. Linux kernel documentation, Control Group v2. https://docs.kernel.org/admin-guide/cgroup-v2.html
4. Course resources: makeuseof.com "Linux process management"; tutorialspoint "Unix processes"; fosslinux, ionos, linuxhint, ubuntupit, dunebook and idroot comparisons of Linux task managers; linuxandubuntu "10 best Linux task managers".
5. htop, btop, glances and atop project documentation.
6. Rutgers CS 416 notes, "Processes" (zombies and reaping). https://people.cs.rutgers.edu/pxk/416/notes/04-processes.html

# Appendix A. `/proc` files LPM reads

| File | Fields used |
|---|---|
| `/proc/<pid>/stat` | comm, state, ppid, utime, stime, priority, nice, num_threads, starttime, vsize, rss |
| `/proc/<pid>/status` | Name, Uid, Threads, VmRSS |
| `/proc/<pid>/cmdline` | NUL-separated argv |
| `/proc/<pid>/cgroup` | cgroup path |
| `/proc/<pid>/fd/` | open file count |
| `/proc/stat` | total CPU ticks, CPU count |
| `/proc/meminfo` | MemTotal (for memory %) |
