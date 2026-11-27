//! `lpm` command-line entry point. Parses arguments and hands off to the
//! library; everything with logic in it lives in `lpm::*` and is tested there.

use std::process::ExitCode;
use std::thread;
use std::time::Duration;

use anyhow::{Context, Result};
use clap::{Args, Parser, Subcommand};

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
    #[arg(short, long, value_parser = parse_states)]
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
        Some(p) => format!("{pid} {} [{}]", p.comm, p.state.letter()),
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
