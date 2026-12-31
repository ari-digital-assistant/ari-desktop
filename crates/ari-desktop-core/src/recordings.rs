//! The recordings the voice session can keep, for finding out why Ari woke
//! by mistake or misheard: each kind off until switched on in Settings.
//! The engine writes them, a WAV and what was heard beside it, in a
//! directory per kind under [`dir`], and drops the oldest past its caps;
//! this counts and deletes them.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use crate::i18n::{gettext, ngettext, size};
use crate::store;

/// Where the voice session keeps its recordings.
pub fn dir() -> PathBuf {
    store::dir().join("recordings")
}

/// How many recordings `dir` holds, and their size in bytes.
pub fn count(dir: &Path) -> (usize, u64) {
    let Ok(kinds) = fs::read_dir(dir) else {
        return (0, 0);
    };
    kinds
        .flatten()
        .filter_map(|kind| fs::read_dir(kind.path()).ok())
        .flatten()
        .flatten()
        .filter(|file| file.path().extension().is_some_and(|e| e == "wav"))
        .fold((0, 0), |(n, bytes), file| {
            (n + 1, bytes + file.metadata().map_or(0, |m| m.len()))
        })
}

/// Delete every recording in `dir`.
pub fn delete_all(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        done => done,
    }
}

/// `n` recordings of `bytes` in all, for Settings.
pub fn describe(n: usize, bytes: u64) -> String {
    if n == 0 {
        return gettext("No recordings yet.");
    }
    ngettext("{n} recording, {size}", "{n} recordings, {size}", n as u32)
        .replace("{n}", &n.to_string())
        .replace("{size}", &size(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_recordings_of_every_kind_are_counted_and_their_notes_are_not() {
        let dir = tempfile::tempdir().unwrap();
        for (kind, name, bytes) in [
            ("wake-captures", "wake-1-silent.wav", 100),
            ("wake-captures", "wake-1-silent.txt", 7),
            ("utterance-captures", "utterance-2-opening.wav", 250),
        ] {
            fs::create_dir_all(dir.path().join(kind)).unwrap();
            fs::write(dir.path().join(kind).join(name), vec![0; bytes]).unwrap();
        }
        assert_eq!(count(dir.path()), (2, 350));
    }

    #[test]
    fn nothing_kept_yet_counts_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(count(&dir.path().join("recordings")), (0, 0));
    }

    #[test]
    fn deleting_takes_them_all_and_nothing_to_delete_is_fine() {
        let dir = tempfile::tempdir().unwrap();
        let recordings = dir.path().join("recordings");
        fs::create_dir_all(recordings.join("wake-captures")).unwrap();
        fs::write(recordings.join("wake-captures/wake-1-silent.wav"), [0; 4]).unwrap();
        delete_all(&recordings).unwrap();
        assert_eq!(count(&recordings), (0, 0));
        delete_all(&recordings).unwrap();
    }
}
