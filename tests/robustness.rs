//! Robustness: hostile input to every parser, and `/proc` changing under
//! our feet while we read it.

use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;

use lpm::limits::parse_size;
use lpm::procfs::{parse_cmdline, parse_cpu_totals, parse_mem_total, parse_stat, parse_status_euid, ProcFs};
use lpm::rules::{parse_rules, Rule};

/// xorshift64: deterministic, so a failing input can be reproduced.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn bytes(&mut self, max_len: usize) -> Vec<u8> {
        // Bias towards the bytes that matter to the parsers.
        const INTERESTING: &[u8] = b"()0123456789 -:>=\n\0\tSRZDTkKMG.";
        let len = self.below(max_len + 1);
        (0..len)
            .map(|_| {
                if self.below(3) == 0 {
                    self.next() as u8
                } else {
                    INTERESTING[self.below(INTERESTING.len())]
                }
            })
            .collect()
    }
}

const REAL_STAT: &str =
    "4242 (my (weird) prog) S 1 4242 4242 0 -1 4194560 120 0 0 0 37 12 0 0 20 5 3 0 98765 \
    10485760 256 18446744073709551615 1 1 0 0 0 0 0 0 0 0 0 0 17 2 0 0 0 0 0";

#[test]
fn parsers_never_panic_on_random_input() {
    let mut rng = Rng(0x5eed_1234_abcd_ef01);
    for _ in 0..100_000 {
        let raw = rng.bytes(200);
        let text = String::from_utf8_lossy(&raw);
        let _ = parse_stat(&text);
        let _ = parse_status_euid(&text);
        let _ = parse_cpu_totals(&text);
        let _ = parse_mem_total(&text);
        let _ = parse_cmdline(&raw);
        let _ = parse_size(&text);
        let _ = Rule::parse(&text);
        let _ = parse_rules(&text);
    }
}

#[test]
fn mutated_stat_lines_are_rejected_or_parsed_never_panic() {
    let mut rng = Rng(42);
    let original = REAL_STAT.as_bytes();
    let mut parsed = 0;
    for _ in 0..100_000 {
        let mut line = original.to_vec();
        match rng.below(3) {
            0 => line.truncate(rng.below(line.len())),
            1 => {
                let at = rng.below(line.len());
                line[at] = rng.next() as u8;
            }
            _ => {
                let at = rng.below(line.len());
                let junk = rng.bytes(8);
                line.splice(at..at, junk);
            }
        }
        if let Ok(stat) = parse_stat(&String::from_utf8_lossy(&line)) {
            parsed += 1;
            assert!(!stat.comm.is_empty() || line.contains(&b'('));
        }
    }
    assert!(parsed > 0, "some mutations should still parse");
}

#[test]
fn snapshots_survive_heavy_process_churn() {
    // A thread keeps creating and reaping short-lived processes while we
    // read /proc, so directories disappear between readdir and open.
    let stop = Arc::new(AtomicBool::new(false));
    let churn = {
        let stop = stop.clone();
        thread::spawn(move || {
            let mut spawned = 0;
            while !stop.load(Ordering::Relaxed) && spawned < 400 {
                let children: Vec<_> = (0..8).filter_map(|_| Command::new("true").spawn().ok()).collect();
                spawned += children.len();
                for mut c in children {
                    let _ = c.wait();
                }
            }
            spawned
        })
    };
    let procfs = ProcFs::system();
    let mut snapshots = 0;
    while !churn.is_finished() {
        let snap = procfs.snapshot().expect("snapshot must not fail while processes come and go");
        assert!(!snap.processes.is_empty());
        snapshots += 1;
    }
    stop.store(true, Ordering::Relaxed);
    let spawned = churn.join().unwrap();
    assert!(spawned >= 100, "churn actually happened: {spawned}");
    assert!(snapshots >= 5, "took {snapshots} snapshots");
}

#[test]
fn cli_list_keeps_working_during_churn() {
    let stop = Arc::new(AtomicBool::new(false));
    let churn = {
        let stop = stop.clone();
        thread::spawn(move || {
            while !stop.load(Ordering::Relaxed) {
                if let Ok(mut c) = Command::new("sh").args(["-c", "true & true & wait"]).spawn() {
                    let _ = c.wait();
                }
            }
        })
    };
    for _ in 0..10 {
        let out = Command::new(env!("CARGO_BIN_EXE_lpm"))
            .args(["list", "--json", "--sample-ms", "20"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        let rows: Vec<serde_json::Value> = serde_json::from_slice(&out.stdout).unwrap();
        assert!(!rows.is_empty());
    }
    stop.store(true, Ordering::Relaxed);
    churn.join().unwrap();
}
