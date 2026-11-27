# LPM: Linux Process Manager

LPM lists, inspects, signals, limits and watches Linux processes. It is one static binary with a command-line interface for scripts and a live terminal view for people. Every destructive action goes through the same safeguards.

It was built for CSCE 3401 (Operating Systems), Fall 2026. The design follows the process model in Silberschatz, Galvin and Gagne, *Operating System Concepts* (10th ed.); the final report in `docs/report.pdf` explains each decision.

## What it does

| Command | Purpose |
|---|---|
| `lpm list` | Processes with live CPU%, memory, state and priority. Filter by name, user, state or parent; sort by any column; JSON output. |
| `lpm tree` | The parent/child tree, for the whole system or under one PID. |
| `lpm info PID` | One process in detail, laid out like its process control block, with advice for zombies, stopped processes and uninterruptible sleep. |
| `lpm kill` | Send a signal by PID or pattern. Refuses PID 1, itself, its own shell and kernel threads. Asks before acting on several processes, has `--dry-run`, escalates TERM to KILL with `--grace`, and takes down whole subtrees with `--tree`. |
| `lpm nice PID N` | Change the nice value. |
| `lpm run -- CMD` | Run a command under memory, CPU, file and process limits. Uses cgroup v2 when it can and falls back to `setrlimit` when it can't, and says which one it used. |
| `lpm watch` | Apply rules such as "if ffmpeg stays above 90% CPU for 30 seconds, renice it", and record a JSON Lines history. |
| `lpm top` | Interactive view with sorting, filtering, a tree mode, kill and stop with confirmation, and renice by one step. |

## Getting it

### Prebuilt binary

The release page has static executables for x86_64 and aarch64. They need nothing installed.

```sh
chmod +x lpm-linux-x86_64
./lpm-linux-x86_64 list --limit 10
```

### Building from source on Linux

Needs Rust 1.82 or newer (`rustup` is the easiest way to get it).

```sh
cargo build --release
./target/release/lpm --help
```

### Building on macOS or Windows

LPM reads `/proc`, so it only runs on Linux. The scripts in `scripts/` build and test inside a Docker container:

```sh
scripts/dev.sh cargo build --release     # any cargo command, run in Linux
scripts/check.sh                         # rustfmt, clippy and every test
scripts/build-release.sh                 # static binaries in dist/
```

## Examples

```sh
# The ten busiest processes, then the same as JSON for a script
lpm list --limit 10
lpm list --user www-data --sort mem --json

# Every zombie, and why it is still there
lpm list --state Z
lpm info 4321

# Stop a runaway job politely, then forcefully after 5 seconds
lpm kill 4321 --grace 5

# See what a pattern would hit before hitting it
lpm kill --name chrome --dry-run
lpm kill --name chrome --yes

# Kill a build and everything it started
lpm kill 7000 --tree --yes

# Pause and resume
lpm kill 4321 --signal STOP
lpm kill 4321 -s CONT

# Run a test suite with at most 1 GiB of memory, half a CPU, and 200 processes
sudo lpm run --mem 1G --cpu 50 --max-procs 200 -- make test

# Keep the encoder polite, and kill anything that grows past 4 GiB
lpm watch \
  --rule "name=ffmpeg cpu>90 for=30s action=renice:10" \
  --rule "rss>4G for=10s action=kill" \
  --log history.jsonl
```

## Watchdog rules

A rule is a set of conditions that must all hold, an optional duration, and an action:

```text
name=ffmpeg user=alice cpu>90 mem>20 rss>2G threads>100 for=30s action=renice:10
```

- Selectors: `name=` (substring of the name or command line), `user=`.
- Conditions: `cpu>` (percent of one core), `mem>` (percent of RAM), `rss>` (size such as `500M`), `threads>`.
- `for=` sets how long the conditions must hold (`500ms`, `10s`, `2m`). A single busy sample never triggers anything; CPU use comes in bursts.
- `action=` is one of `alert`, `renice:N`, `stop` or `kill` (TERM, then KILL after two seconds).

A rule fires once per episode. It has to stop matching before it can fire again for the same process. Rules can also live in a file passed with `--rules-file`, one per line, with `#` comments.

## Safety

- LPM never signals PID 0 or 1, itself, or kernel threads. It won't signal the shell that started it unless you pass `--force`.
- Before every signal it re-reads the target's start time. If the PID now belongs to a different process, it refuses.
- Signalling more than one process needs a `y` at the terminal or `--yes`. Scripts without a terminal must pass `--yes`.
- Zombies are reported, not signalled. LPM names the parent that has to reap them.
- LPM is never setuid and never shells out. Permission checks are left to the kernel, and LPM explains an `EPERM` instead of retrying.

## Interactive keys (`lpm top`)

`↑ ↓ PgUp PgDn Home End` move, `s` cycles the sort column, `r` reverses it, `/` filters, `t` toggles the tree, `k` sends TERM, `K` sends KILL, `z` stops or continues, `+`/`-` change the nice value by one, `space` pauses, `q` quits. Signals ask for a `y` first; renice happens at once. Both go through the same safeguards as the command line. The selection follows the process, not the row, so a refresh can't move it onto a different process.

## Testing

```sh
scripts/check.sh          # formatting, clippy -D warnings, all tests
scripts/test-cgroups.sh   # cgroup v2 tests; needs a privileged container
cargo run --release --example bench   # benchmarks into docs/bench/
```

There are unit tests for every module, end-to-end tests that run the real binary against real processes (zombies, stubborn processes that ignore SIGTERM, process trees), fuzz tests for every parser, and churn tests that create hundreds of processes while LPM reads `/proc`.

## Performance

Measured on a 6-core aarch64 Linux VM (details in `docs/bench/environment.txt`):

- Reading the full process table takes 1.3 ms with 250 processes and 11.8 ms with 2,000. `ps` takes 4.2 ms and 32.4 ms for the same work.
- `lpm watch` sampling once a second uses 0.96% of one core and 2.8 MB of memory; `lpm top` at its default refresh uses 1.2% and 4.9 MB.
- Line coverage across all test suites is 92.5% (`scripts/coverage.sh`).

## Layout

```text
src/procfs.rs    reading /proc (the PCB as text)
src/sample.rs    CPU% from two snapshots
src/select.rs    filters and sorting shared by every command
src/tree.rs      the process tree
src/info.rs      `lpm info`
src/control.rs   signals, renice, safeguards
src/limits.rs    `lpm run`: rlimits and cgroup v2
src/rules.rs     watchdog rule language and evaluator
src/watch.rs     `lpm watch` loop and history log
src/tui/         `lpm top`
src/main.rs      command-line parsing
docs/            survey, final report, benchmark data
```

## Limitations

- Linux only. It reads `/proc`, which other systems don't have in this form.
- `--mem`, `--max-procs` and `--cpu` need a writable cgroup v2 tree, which normally means root. Without it LPM uses weaker per-process limits and says so.
- Users who exist only in LDAP or another NSS source show up as numbers.
- The PID-reuse check leaves a window of microseconds; `pidfd_send_signal` would close it.
- One machine at a time.
