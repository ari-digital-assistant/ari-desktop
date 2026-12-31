//! Ari's log: to the terminal, and in testing builds to a file a bug report
//! can carry as well.

use std::io::IsTerminal;
use std::path::PathBuf;
use std::sync::Mutex;

use tracing_subscriber::prelude::*;
use tracing_subscriber::{EnvFilter, fmt, registry};

use crate::bug_report::{TESTING, crash, log_file};

/// Start the log, with its file in `dir`.
pub fn start(dir: PathBuf) {
    let filter = || EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let file = TESTING
        .then(|| match log_file::open(dir) {
            Ok(file) => Some(file),
            Err(error) => {
                eprintln!("Ari's log file couldn't be opened: {error}");
                None
            }
        })
        .flatten()
        .map(|file| {
            fmt::layer()
                .with_ansi(false)
                .with_writer(Mutex::new(file))
                .with_filter(filter())
        });
    let terminal = fmt::layer()
        .with_ansi(std::io::stdout().is_terminal())
        .with_filter(filter());
    registry().with(terminal).with(file).init();
    if TESTING {
        crash::record_panics();
    }
}
