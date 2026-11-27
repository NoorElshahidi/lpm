---
title: "LPM: Linux Process Manager"
subtitle: "Phase I survey · CSCE 3401 · Fall 2026"
---

# Team

- Noor Ibrahim (900230000): lead, `/proc` parsing, CPU sampling, architecture
- Mohamed Azouz (900225230): signals, safeguards, renice, limits and cgroups
- Member 3: terminal UI, watchdog rules, usability testing
- Member 4: testing, benchmarks, docs, demo video

# The Linux process model

- A process is a program in execution; the kernel keeps its PCB (`task_struct`)
- `/proc/<pid>/` exposes the PCB as text: every tool reads it
- States: R running, S sleeping, D disk wait, T stopped, Z zombie, I idle
- `fork()` + `exec()` build a tree rooted at PID 1
- Zombies wait for `wait()`; orphans get re-parented to init

# What admins do with processes

- Observe: list, sort, tree, CPU and memory
- Signal: TERM, KILL, STOP/CONT, HUP
- Reprioritize: nice -20…19 (CFS weights, ~10% per step)
- Contain: `setrlimit`, cgroups v2 (`memory.max`, `cpu.max`)
- Debug: state `D`/`Z`, `strace -p`

# Tools surveyed

| Tool | Best at | Weak at |
|---|---|---|
| ps | scripts, snapshots | lifetime CPU%, two syntaxes |
| top / htop | live triage | no history, no rules |
| pgrep / pkill | by-name actions | over-matching, no preview |
| kill / nice | basics | manual TERM→KILL |
| systemd-run | real cgroup limits | verbose, systemd only |
| atop / glances | history, alerts | extra installs, hard replay |
| GUI monitors | beginners | no SSH, no scripting |

# Pitfalls we must avoid

- `pkill -f java` kills your IDE too
- Killing the wrong row after `top` re-sorts
- Signalling PID 1, yourself, or kernel threads
- PID reuse between "look" and "kill"
- Showing `/proc/<pid>/environ` secrets

# Gaps → LPM

- No time-aware rules ("CPU > 90% for 30 s → renice")
- No preview / confirm for bulk kills
- History needs atop
- Containment needs ulimit *or* systemd-run
- States shown but not explained (who reaps this zombie?)

# Planned features (prioritized)

- **Must:** list/filter/sort, tree, info, signals with safeguards, TERM→KILL, renice
- **Should:** live TUI, `run` with limits + cgroups, watchdog rules, JSONL history, JSON output
- **Later:** multi-host, pidfd signalling, per-thread view

# Direction

- One static Rust binary: CLI for scripts, TUI for humans
- Same filter syntax everywhere
- Every destructive action guarded
- Rust: memory safety, C-level speed, easy static builds
