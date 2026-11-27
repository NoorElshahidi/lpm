//! Plain-text and JSON rendering for the CLI.
//!
//! Text output is aligned columns with no colour, so it works in pipes,
//! with `grep` and with screen readers. JSON is for scripts.

use std::fmt::Write;

use crate::procfs::global_priority;
use crate::sample::Row;

/// `1536` → `1.5K`, binary units like `ps` and `top`.
pub fn human_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "K", "M", "G", "T"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes}B")
    } else if value < 10.0 {
        format!("{value:.1}{}", UNITS[unit])
    } else {
        format!("{value:.0}{}", UNITS[unit])
    }
}

/// Replaces control characters with `?` for display. A process controls its
/// own argv, so it can contain newlines or terminal escape sequences.
pub fn printable(text: &str) -> String {
    text.chars().map(|c| if c.is_control() { '?' } else { c }).collect()
}

pub fn table(rows: &[Row]) -> String {
    let mut out = String::with_capacity(rows.len() * 96 + 96);
    let _ = writeln!(
        out,
        "{:>7} {:>7} {:<10} S {:>3} {:>3} {:>4} {:>6} {:>5} {:>6}  COMMAND",
        "PID", "PPID", "USER", "PRI", "NI", "THR", "CPU%", "MEM%", "RSS"
    );
    for row in rows {
        let p = &row.process;
        let _ = writeln!(
            out,
            "{:>7} {:>7} {:<10} {} {:>3} {:>3} {:>4} {:>6.1} {:>5.1} {:>6}  {}",
            p.pid,
            p.ppid,
            truncate(&row.user, 10),
            p.state.letter(),
            global_priority(p.priority),
            p.nice,
            p.threads,
            row.cpu_percent,
            row.mem_percent,
            human_bytes(p.rss_bytes),
            printable(&p.command())
        );
    }
    out
}

pub fn json<T: serde::Serialize>(value: &T) -> String {
    // Serializing plain structs of numbers and strings cannot fail.
    serde_json::to_string_pretty(value).unwrap_or_else(|e| format!("{{\"error\": \"{e}\"}}"))
}

fn truncate(text: &str, width: usize) -> String {
    if text.chars().count() <= width {
        text.to_string()
    } else {
        let mut cut: String = text.chars().take(width - 1).collect();
        cut.push('+');
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_bytes_picks_a_readable_unit() {
        assert_eq!(human_bytes(0), "0B");
        assert_eq!(human_bytes(1023), "1023B");
        assert_eq!(human_bytes(1536), "1.5K");
        assert_eq!(human_bytes(10 * 1024 * 1024), "10M");
        assert_eq!(human_bytes(3 * 1024 * 1024 * 1024), "3.0G");
        assert_eq!(human_bytes(u64::MAX), "16777216T");
    }

    #[test]
    fn control_characters_in_commands_are_shown_as_question_marks() {
        // argv is arbitrary bytes: newlines would break the table and escape
        // sequences could drive the user's terminal. ps does the same.
        assert_eq!(printable("sh -c a\nb\tc"), "sh -c a?b?c");
        assert_eq!(printable("evil\x1b[2Jcleared"), "evil?[2Jcleared");
        assert_eq!(printable("café ✓"), "café ✓");
    }

    #[test]
    fn long_user_names_are_cut_with_a_marker() {
        assert_eq!(truncate("root", 10), "root");
        assert_eq!(truncate("averyveryverylongname", 10), "averyvery+");
    }
}
