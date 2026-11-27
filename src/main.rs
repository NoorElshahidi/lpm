//! `lpm` command-line entry point. Parses arguments and hands off to the
//! library; everything with logic in it lives in `lpm::*` and is tested there.

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

use lpm::control::{Guard, Outcome, Plan, Signal, Target};
use lpm::output;
use lpm::procfs::ProcFs;
use lpm::sample::{Row, Sampler};
use lpm::select::{self, Filter, SortKey};
use lpm::tree::Tree;

#[derive(Parser)]
#[command(
    name = "lpm",
    version,
    about = "Linux Process Manager: list, inspect, signal, limit and watch processes"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// List processes (like ps, with live CPU%).
    List(ListArgs),
    /// Show one process in detail, grouped like its process control block.
    Info {
        pid: i32,
        /// Print JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Send a signal (default TERM) with safeguards.
    Kill(KillArgs),
    /// Change a process's nice value (-20 most favoured, 19 least).
    Nice {
        pid: i32,
        #[arg(allow_negative_numbers = true, value_parser = clap::value_parser!(i32).range(-20..=19))]
        value: i32,
    },
    /// Run a command with resource limits (cgroup v2 when available).
    Run(RunArgs),
    /// Watch processes and apply rules (alert, renice, stop, kill); log history.
    Watch(WatchArgs),
    /// Interactive live view (like top/htop) with safe kill and renice.
    Top {
        /// Seconds between refreshes.
        #[arg(short, long, default_value = "1", value_parser = parse_interval)]
        interval: Duration,
    },
    /// Show the parent/child process tree.
    Tree {
        /// Only the subtree under this PID.
        #[arg(short, long)]
        pid: Option<i32>,
    },
}

/// Filters shared by every command that selects processes.
#[derive(Args, Clone)]
struct FilterArgs {
    /// Case-insensitive substring of the name or command line.
    #[arg(short, long)]
    name: Option<String>,
    /// Match the process name exactly (case-sensitive), like pgrep -x.
    #[arg(long, requires = "name")]
    exact: bool,
    /// Only processes owned by this user.
    #[arg(short, long)]
    user: Option<String>,
    /// Only these states, e.g. `Z` or `RD` (R S D T t Z X I).
    #[arg(long, value_parser = parse_states)]
    state: Option<States>,
    /// Only children of this PID.
    #[arg(long)]
    ppid: Option<i32>,
    /// Hide kernel threads.
    #[arg(long)]
    no_kernel: bool,
}

impl FilterArgs {
    fn to_filter(&self) -> Filter {
        Filter {
            name: self.name.clone(),
            exact: self.exact,
            user: self.user.clone(),
            states: self.state.clone().map(|s| s.0).unwrap_or_default(),
            ppid: self.ppid,
            hide_kernel: self.no_kernel,
            exclude: Some(std::process::id() as i32),
        }
    }
}

#[derive(Args)]
struct ListArgs {
    #[command(flatten)]
    filter: FilterArgs,
    /// Sort column: cpu, mem, pid, name, user, threads, time.
    #[arg(long, default_value = "cpu")]
    sort: SortKey,
    /// Reverse the sort order.
    #[arg(short, long)]
    reverse: bool,
    /// Show at most this many rows.
    #[arg(long)]
    limit: Option<usize>,
    /// Print JSON instead of a table.
    #[arg(long)]
    json: bool,
    /// How long to measure CPU usage, in milliseconds.
    #[arg(long, default_value_t = 250)]
    sample_ms: u64,
}

#[derive(Args)]
struct KillArgs {
    /// PIDs to signal. Can be combined with --name.
    pids: Vec<i32>,
    #[command(flatten)]
    filter: FilterArgs,
    /// Signal name or number: TERM, KILL, HUP, INT, QUIT, USR1, USR2, STOP, CONT.
    #[arg(short, long, default_value = "TERM")]
    signal: Signal,
    /// Send TERM, wait this many seconds, then KILL whatever is left.
    #[arg(short, long, value_name = "SECONDS", value_parser = parse_seconds, conflicts_with = "signal")]
    grace: Option<Duration>,
    /// Also signal every descendant (cascading termination).
    #[arg(long)]
    tree: bool,
    /// Show what would be signalled and stop.
    #[arg(long)]
    dry_run: bool,
    /// Don't ask before signalling more than one process.
    #[arg(short, long)]
    yes: bool,
    /// Allow signalling processes that started LPM, such as your shell.
    #[arg(long)]
    force: bool,
}

#[derive(Args)]
struct RunArgs {
    /// Memory limit, e.g. 512M or 2G.
    #[arg(long, value_parser = lpm::limits::parse_size, value_name = "SIZE")]
    mem: Option<u64>,
    /// Share of one CPU in percent, e.g. 50 (needs cgroup v2).
    #[arg(long, value_name = "PERCENT", value_parser = clap::value_parser!(u32).range(1..=100_000))]
    cpu: Option<u32>,
    /// Total CPU time in seconds; the command gets SIGXCPU when it runs out.
    #[arg(long, value_name = "SECONDS")]
    cpu_time: Option<u64>,
    /// Maximum open files.
    #[arg(long, value_name = "N")]
    max_files: Option<u64>,
    /// Maximum number of processes (stops fork bombs).
    #[arg(long, value_name = "N")]
    max_procs: Option<u64>,
    /// Start at this nice value.
    #[arg(long, allow_negative_numbers = true, value_parser = clap::value_parser!(i32).range(-20..=19))]
    nice: Option<i32>,
    /// The command and its arguments, after `--`.
    #[arg(last = true, required = true)]
    command: Vec<String>,
}

#[derive(Args)]
struct WatchArgs {
    /// A rule, e.g. "name=ffmpeg cpu>90 for=30s action=renice:10". Repeatable.
    #[arg(short, long = "rule", value_name = "RULE")]
    rules: Vec<String>,
    /// File with one rule per line (# comments allowed).
    #[arg(long, value_name = "FILE")]
    rules_file: Option<std::path::PathBuf>,
    /// Seconds between samples.
    #[arg(short, long, default_value = "1", value_parser = parse_interval)]
    interval: Duration,
    /// Stop after this many seconds (default: run until Ctrl-C).
    #[arg(long, value_name = "SECONDS", value_parser = parse_seconds)]
    duration: Option<Duration>,
    /// Append a JSON Lines history of samples and actions to this file.
    #[arg(long, value_name = "FILE")]
    log: Option<std::path::PathBuf>,
    /// Report what rules would do without doing it.
    #[arg(long)]
    dry_run: bool,
}

/// Longest wait any option accepts (about four months). Far beyond any real
/// use, and small enough that `Instant::now() + d` can't overflow.
const MAX_SECONDS: f64 = 1e7;

/// A number of seconds, zero or more: `--grace`, `--duration`.
fn parse_seconds(text: &str) -> Result<Duration, String> {
    let secs: f64 = text.parse().map_err(|_| format!("{text:?} is not a number of seconds"))?;
    if !(0.0..=MAX_SECONDS).contains(&secs) {
        return Err(format!("{text} is out of range; use 0 to {MAX_SECONDS} seconds"));
    }
    Ok(Duration::from_secs_f64(secs))
}

/// A sampling interval: more than zero seconds.
fn parse_interval(text: &str) -> Result<Duration, String> {
    let interval = parse_seconds(text)?;
    if interval.is_zero() {
        return Err("the interval must be more than 0 seconds".into());
    }
    Ok(interval)
}

/// State letters from `--state`, e.g. `ZD`.
#[derive(Clone)]
struct States(Vec<char>);

fn parse_states(text: &str) -> Result<States, String> {
    const KNOWN: &str = "RSDTtZXI";
    let states: Vec<char> = text.chars().filter(|c| !c.is_whitespace() && *c != ',').collect();
    let known = |c: &char| KNOWN.contains(*c) || KNOWN.contains(c.to_ascii_uppercase());
    match states.iter().find(|c| !known(c)) {
        Some(bad) => Err(format!("unknown state {bad:?}; use letters from {KNOWN}")),
        None if states.is_empty() => Err("give at least one state letter".into()),
        None => Ok(States(states)),
    }
}

fn main() -> ExitCode {
    match run(Cli::parse()) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("lpm: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run(cli: Cli) -> Result<ExitCode> {
    match cli.command {
        Command::List(args) => list(args),
        Command::Tree { pid } => tree(pid),
        Command::Info { pid, json } => info(pid, json),
        Command::Kill(args) => kill(args),
        Command::Nice { pid, value } => nice(pid, value),
        Command::Run(args) => run_limited(args),
        Command::Watch(args) => watch(args),
        Command::Top { interval } => {
            lpm::tui::run(interval)?;
            Ok(ExitCode::SUCCESS)
        }
    }
}

/// Two snapshots `ms` apart, so CPU% is current rather than a lifetime average.
fn sample_rows(procfs: ProcFs, ms: u64) -> Result<Vec<Row>> {
    let mut sampler = Sampler::new(procfs).context("reading /proc")?;
    thread::sleep(Duration::from_millis(ms));
    sampler.sample().context("reading /proc")
}

fn list(args: ListArgs) -> Result<ExitCode> {
    let mut rows = args.filter.to_filter().apply(sample_rows(ProcFs::system(), args.sample_ms)?);
    select::sort(&mut rows, args.sort, args.reverse);
    if let Some(limit) = args.limit {
        rows.truncate(limit);
    }
    if args.json {
        println!("{}", output::json(&rows));
    } else {
        print!("{}", output::table(&rows));
    }
    Ok(ExitCode::SUCCESS)
}

fn tree(root: Option<i32>) -> Result<ExitCode> {
    let snapshot = ProcFs::system().snapshot().context("reading /proc")?;
    let by_pid: std::collections::HashMap<i32, &lpm::procfs::Process> =
        snapshot.processes.iter().map(|p| (p.pid, p)).collect();
    if let Some(pid) = root.filter(|pid| !by_pid.contains_key(pid)) {
        anyhow::bail!("no process with PID {pid}");
    }
    let tree = Tree::build(snapshot.processes.iter().map(|p| (p.pid, p.ppid)));
    let lines = tree.render(root, |pid| match by_pid.get(&pid) {
        Some(p) => format!("{pid} {} [{}]", output::printable(&p.comm), p.state.letter()),
        None => pid.to_string(),
    });
    for line in lines {
        println!("{line}");
    }
    Ok(ExitCode::SUCCESS)
}

fn info(pid: i32, json: bool) -> Result<ExitCode> {
    let details = lpm::info::gather(&ProcFs::system(), pid)
        .context("reading /proc")?
        .with_context(|| format!("no process with PID {pid}"))?;
    if json {
        println!("{}", output::json(&details));
    } else {
        print!("{}", lpm::info::render(&details));
    }
    Ok(ExitCode::SUCCESS)
}

fn kill(args: KillArgs) -> Result<ExitCode> {
    let procfs = ProcFs::system();
    let snapshot = procfs.snapshot().context("reading /proc")?;
    let by_pid: std::collections::HashMap<i32, &lpm::procfs::Process> =
        snapshot.processes.iter().map(|p| (p.pid, p)).collect();

    let mut chosen: Vec<i32> = Vec::new();
    for &pid in &args.pids {
        if !by_pid.contains_key(&pid) {
            anyhow::bail!("no process with PID {pid}");
        }
        chosen.push(pid);
    }
    let f = &args.filter;
    if f.name.is_some() || f.user.is_some() || f.state.is_some() || f.ppid.is_some() {
        let rows = args.filter.to_filter().apply(lpm::sample::rows(
            &snapshot,
            &snapshot,
            &lpm::users::Users::system(),
        ));
        chosen.extend(rows.iter().map(|r| r.process.pid));
    }
    if chosen.is_empty() {
        anyhow::bail!("nothing matched; give PIDs or --name/--user/--state/--ppid");
    }
    let roots = chosen.clone();
    if args.tree {
        let tree = Tree::build(snapshot.processes.iter().map(|p| (p.pid, p.ppid)));
        // Parents before children, so the freeze below goes top-down.
        chosen =
            chosen.into_iter().flat_map(|pid| std::iter::once(pid).chain(tree.descendants(pid))).collect();
    }

    let guard = Guard::current(&procfs, args.force).context("reading /proc")?;
    let plan =
        Plan::new(chosen.iter().filter_map(|pid| by_pid.get(pid).map(|p| (*p).clone())).collect(), &guard);
    let mut failed = !plan.refused.is_empty() || !plan.zombies.is_empty();
    for (p, refusal) in &plan.refused {
        eprintln!("lpm: not signalling {} ({}): {refusal}", p.pid, p.comm);
    }
    for z in &plan.zombies {
        let tips = lpm::info::advice(z, by_pid.get(&z.ppid).copied());
        eprintln!("lpm: {} ({}) is a zombie. {}", z.pid, z.comm, tips.join(" "));
    }
    if plan.act.is_empty() {
        anyhow::bail!("no process left to signal");
    }

    let signal = if args.grace.is_some() { Signal::Term } else { args.signal };
    if args.dry_run {
        for t in &plan.act {
            println!("would send {signal} to {} ({})", t.pid, t.comm);
        }
        return Ok(ExitCode::SUCCESS);
    }
    if plan.act.len() > 1 && !args.yes && !confirm(&plan.act, signal)? {
        anyhow::bail!("not confirmed; nothing was signalled");
    }

    // Cascading termination (OSC 3.3.2): freeze the subtree first so no
    // parent can respawn children while we work through it, then signal,
    // then thaw. Not when the signal is STOP or CONT itself: thawing would
    // undo a STOP, and freezing before a CONT is pointless.
    let mut act = plan.act;
    let mut thaw = Vec::new();
    if args.tree && !matches!(signal, Signal::Stop | Signal::Cont) {
        let already_stopped =
            |pid: i32| by_pid.get(&pid).is_some_and(|p| p.state == lpm::procfs::State::Stopped);
        for t in &act {
            if t.send(&procfs, Signal::Stop).is_ok() && !already_stopped(t.pid) {
                thaw.push(t.clone());
            }
        }
        // Children forked after our snapshot (for example while the prompt
        // waited) escaped the list. Now that the tree is frozen it can't
        // grow, so look again and freeze any newcomers.
        for _ in 0..10 {
            let now = procfs.snapshot().context("reading /proc")?;
            let tree = Tree::build(now.processes.iter().map(|p| (p.pid, p.ppid)));
            let known: std::collections::HashSet<i32> = act.iter().map(|t| t.pid).collect();
            let fresh: Vec<_> = roots
                .iter()
                .flat_map(|&root| tree.descendants(root))
                .filter(|pid| !known.contains(pid))
                .filter_map(|pid| now.processes.iter().find(|p| p.pid == pid).cloned())
                .collect();
            if fresh.is_empty() {
                break;
            }
            let more = Plan::new(fresh, &guard);
            for (p, refusal) in &more.refused {
                eprintln!("lpm: not signalling {} ({}): {refusal}", p.pid, p.comm);
            }
            for t in more.act {
                if t.send(&procfs, Signal::Stop).is_ok() {
                    thaw.push(t.clone());
                }
                act.push(t);
            }
        }
    }
    let mut pending = Vec::new();
    for t in &act {
        match t.send(&procfs, signal) {
            Ok(()) => {
                println!("{} ({}): sent {signal}", t.pid, t.comm);
                pending.push(t.clone());
            }
            Err(e) => {
                eprintln!("lpm: {} ({}): {e}", t.pid, t.comm);
                failed = true;
            }
        }
    }
    for t in &thaw {
        let _ = t.send(&procfs, Signal::Cont);
    }
    if let Some(grace) = args.grace {
        match lpm::control::kill_survivors(&procfs, &pending, grace) {
            Ok(outcomes) => {
                for (t, outcome) in pending.iter().zip(outcomes) {
                    match outcome {
                        Outcome::Killed => println!("{} ({}): ignored SIGTERM, sent SIGKILL", t.pid, t.comm),
                        _ => println!("{} ({}): exited", t.pid, t.comm),
                    }
                }
            }
            Err(e) => {
                eprintln!("lpm: {e}");
                failed = true;
            }
        }
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

/// Asks on the terminal. Without a terminal (scripts, pipes) the answer is
/// no: bulk actions in scripts must say `--yes` explicitly.
fn confirm(targets: &[Target], signal: Signal) -> Result<bool> {
    use std::io::{BufRead, IsTerminal, Write};
    if !std::io::stdin().is_terminal() {
        anyhow::bail!(
            "{} processes matched; pass --yes to signal them all, or --dry-run to see them",
            targets.len()
        );
    }
    for t in targets {
        eprintln!("  {} ({})", t.pid, t.comm);
    }
    eprint!("Send {signal} to these {} processes? [y/N] ", targets.len());
    std::io::stderr().flush()?;
    let mut answer = String::new();
    std::io::stdin().lock().read_line(&mut answer)?;
    Ok(matches!(answer.trim(), "y" | "Y" | "yes"))
}

fn nice(pid: i32, value: i32) -> Result<ExitCode> {
    let procfs = ProcFs::system();
    let process = procfs
        .process(pid)
        .context("reading /proc")?
        .with_context(|| format!("no process with PID {pid}"))?;
    if let Err(refusal) = Guard::current(&procfs, true).context("reading /proc")?.check(&process) {
        anyhow::bail!("not changing {pid} ({}): {refusal}", process.comm);
    }
    Target::of(&process).renice(&procfs, value).map_err(|e| explain_permission(e, "change its priority"))?;
    println!("{pid} ({}): nice {} -> {value}", process.comm, process.nice);
    Ok(ExitCode::SUCCESS)
}

/// Turns a bare EPERM into something a user can act on. The kernel is the
/// one deciding (OSC 1.4.2); LPM never tries to get around it.
fn explain_permission(err: std::io::Error, action: &str) -> anyhow::Error {
    if err.kind() == std::io::ErrorKind::PermissionDenied {
        anyhow::anyhow!(
            "permission denied: you may {action} only for your own processes, and only root (with CAP_SYS_NICE) \
             can lower a nice value or act on other users' processes"
        )
    } else {
        err.into()
    }
}

fn run_limited(args: RunArgs) -> Result<ExitCode> {
    use lpm::limits::{self, Limits};
    let limits = Limits {
        memory_bytes: args.mem,
        cpu_seconds: args.cpu_time,
        open_files: args.max_files,
        max_procs: args.max_procs,
        cpu_percent: args.cpu,
        nice: args.nice,
    };
    let mut note = |line: &str| eprintln!("lpm: {line}");
    let (status, report) = match limits::run(&args.command, &limits, None, &mut note) {
        Ok(result) => result,
        // Exit codes as a shell uses them: 127 not found, 126 can't run.
        Err(limits::RunError::Start(e)) => {
            let program = &args.command[0];
            let (code, why) = match (e.kind(), e.raw_os_error()) {
                (std::io::ErrorKind::NotFound, _) => (127, "command not found".to_string()),
                (_, Some(libc::EACCES)) => (126, "permission denied (is it executable?)".to_string()),
                (_, Some(libc::EPERM)) => {
                    (126, "permission denied: only root (CAP_SYS_NICE) can set a negative nice".to_string())
                }
                _ => (126, e.to_string()),
            };
            eprintln!("lpm: {program}: {why}");
            return Ok(ExitCode::from(code));
        }
        Err(e @ limits::RunError::Setup(_)) => return Err(e.into()),
    };
    use std::os::unix::process::ExitStatusExt;
    if report.oom_kills > 0 {
        eprintln!("lpm: killed by the kernel OOM killer: the memory.max limit was reached");
    } else if let Some(sig) = status.signal() {
        let why = match sig {
            libc::SIGXCPU => " (CPU time limit reached)",
            libc::SIGKILL => " (SIGKILL)",
            _ => "",
        };
        let name = if sig == libc::SIGXCPU { "SIGXCPU".to_string() } else { format!("signal {sig}") };
        eprintln!("lpm: killed by {name}{why}");
    }
    let mut usage = Vec::new();
    if let Some(cpu) = report.cpu_used_secs {
        usage.push(format!("cpu used {cpu:.2}s"));
    }
    if let Some(peak) = report.peak_memory {
        usage.push(format!("peak memory {}", output::human_bytes(peak)));
    }
    if !usage.is_empty() {
        eprintln!("lpm: {}", usage.join(", "));
    }
    let code = limits::shell_exit_code(status);
    Ok(ExitCode::from(u8::try_from(code).unwrap_or(1)))
}

fn watch(args: WatchArgs) -> Result<ExitCode> {
    use lpm::rules::{parse_rules, Rule};
    let mut rules = Vec::new();
    if let Some(path) = &args.rules_file {
        let text = std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        rules.extend(parse_rules(&text).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?);
    }
    for text in &args.rules {
        rules.push(Rule::parse(text).map_err(|e| anyhow::anyhow!("rule {text:?}: {e}"))?);
    }
    if rules.is_empty() && args.log.is_none() {
        anyhow::bail!("nothing to do: give --rule, --rules-file or --log");
    }
    let mut log_file = match &args.log {
        Some(path) => Some(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .with_context(|| format!("opening {}", path.display()))?,
        ),
        None => None,
    };
    let options =
        lpm::watch::Options { interval: args.interval, duration: args.duration, dry_run: args.dry_run };
    eprintln!("lpm: watching with {} rule(s) every {:?}", rules.len(), args.interval);
    let mut stdout = std::io::stdout();
    lpm::watch::run(
        ProcFs::system(),
        rules,
        &options,
        &mut stdout,
        log_file.as_mut().map(|f| f as &mut dyn std::io::Write),
    )?;
    Ok(ExitCode::SUCCESS)
}
