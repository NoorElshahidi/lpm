//! LPM library: everything except argument parsing and terminal setup.
//!
//! Pure modules take a `Snapshot` and do no I/O, so they can be tested with
//! hand-built data. Anything that touches the system lives in `procfs`
//! (reading) or `control` / `limits` (acting).

pub mod control;
pub mod info;
pub mod limits;
pub mod output;
pub mod procfs;
pub mod rules;
pub mod sample;
pub mod select;
pub mod tree;
pub mod tui;
pub mod users;
pub mod watch;
