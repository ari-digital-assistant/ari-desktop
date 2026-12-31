//! Ari's log on disk, in testing builds, for a bug report to carry: this
//! run's and the one before, each capped.
//!
//! The run before is kept because a crash report is filed by the run after
//! the crash, and the lines worth reading are the ones before it.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// How much of one run is kept. Past it the file starts again, so it holds
/// the latest lines rather than the first.
const CAP: u64 = 2 * 1024 * 1024;

const RESTARTED: &[u8] = b"--------- earlier lines of this run were dropped at the size cap\n";

/// Where the logs go, and what a crash leaves: see [`open`].
static DIR: OnceLock<PathBuf> = OnceLock::new();

pub(super) fn dir() -> &'static Path {
    DIR.get().expect("the log is opened as Ari starts")
}

fn current() -> PathBuf {
    dir().join("ari.log")
}

fn previous() -> PathBuf {
    dir().join("ari.previous.log")
}

/// This run's log in `dir`, with the last run's moved aside first.
pub fn open(dir: PathBuf) -> io::Result<Capped> {
    let dir = DIR.get_or_init(|| dir);
    fs::create_dir_all(dir)?;
    match fs::rename(current(), previous()) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    Capped::create(&current(), CAP)
}

/// The two runs' logs, the earlier first, each under a heading.
pub(super) fn read() -> String {
    let mut text = String::new();
    for (heading, path) in [("previous run", previous()), ("this run", current())] {
        if let Ok(log) = fs::read_to_string(path) {
            text.push_str(&format!("--------- beginning of {heading}\n"));
            text.push_str(&log);
        }
    }
    text
}

/// A file that starts again once `cap` bytes are written to it.
pub struct Capped {
    file: File,
    written: u64,
    cap: u64,
}

impl Capped {
    fn create(path: &Path, cap: u64) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)?;
        Ok(Self {
            file,
            written: 0,
            cap,
        })
    }
}

impl Write for Capped {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written + buf.len() as u64 > self.cap {
            self.file.set_len(0)?;
            self.file.seek(SeekFrom::Start(0))?;
            self.file.write_all(RESTARTED)?;
            self.written = RESTARTED.len() as u64;
        }
        self.file.write_all(buf)?;
        self.written += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn past_the_cap_it_keeps_the_latest_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("ari.log");
        let mut log = Capped::create(&path, 100).unwrap();
        // Digits, which the marker has none of.
        log.write_all(&[b'1'; 60]).unwrap();
        log.write_all(&[b'2'; 60]).unwrap();
        let kept = fs::read(&path).unwrap();
        assert!(kept.starts_with(RESTARTED));
        assert!(kept.ends_with(&[b'2'; 60]));
        assert!(!kept.contains(&b'1'));
    }
}
