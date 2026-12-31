//! Downloading the models and voices Ari runs on this computer: each file by
//! way of a `.part` file a stopped download resumes from, checked against its
//! checksum where there is one. A model already there stays in use until all
//! of the new one is in, and a record beside it says which version it is
//! (`ari_core::model_updates`).

use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ari_core::model_manifest::ModelManifest;
use ari_core::model_updates::{self, RECORD_FILE, UNKNOWN_VERSION};

/// Where a model's or voice's download is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    /// Bytes done of the whole.
    Running(u64, u64),
    Failed(String),
    /// Cancelled: starting it again carries on where it stopped.
    Stopped,
    Done,
}

/// One file to fetch.
pub struct Fetch {
    pub name: String,
    pub url: String,
    /// None when the file can't be checked.
    pub sha256: Option<String>,
    pub size: Option<u64>,
}

pub fn client() -> Result<reqwest::blocking::Client, String> {
    reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        // A gigabyte takes as long as it takes.
        .timeout(None)
        .build()
        .map_err(|e| e.to_string())
}

/// The manifest published at `url`: the model's version and its files, each
/// with its checksum.
pub fn manifest(client: &reqwest::blocking::Client, url: &str) -> Result<ModelManifest, String> {
    let text = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::text)
        .map_err(|e| e.to_string())?;
    ModelManifest::parse(&text).map_err(|e| e.to_string())
}

/// Install `version` of a model, made of `fetches`, into `dir`, as
/// [`fetch_all`] does, and record which version it is.
pub fn install(
    client: &reqwest::blocking::Client,
    version: &str,
    fetches: &[Fetch],
    dir: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    fetch_all(client, fetches, 0, dir, progress)?;
    record(dir, version, fetches)
}

/// Record that `dir` holds `version` of a model, made of `fetches`.
pub fn record(dir: &Path, version: &str, fetches: &[Fetch]) -> Result<(), String> {
    let files = fetches
        .iter()
        .map(|f| (f.name.as_str(), f.sha256.as_deref().unwrap_or_default()));
    fs::write(dir.join(RECORD_FILE), model_updates::record(version, files))
        .map_err(|e| e.to_string())
}

/// The version of the model in `dir`, as its record says.
pub fn installed_version(dir: &Path) -> String {
    let record = fs::read_to_string(dir.join(RECORD_FILE)).ok();
    model_updates::installed_version(record.as_deref())
}

/// The version of the model in `dir`. One with no record, downloaded before
/// Ari kept them, is `version` if its files are the `fetches` that make it,
/// and gets its record. Blocking: that reads the files through.
pub fn identify(dir: &Path, version: &str, fetches: &[Fetch]) -> Result<String, String> {
    let installed = installed_version(dir);
    let same = |fetch: &Fetch| is_fetched(fetch, &dir.join(&fetch.name));
    if installed == UNKNOWN_VERSION && fetches.iter().all(same) {
        record(dir, version, fetches)?;
        return Ok(version.to_string());
    }
    Ok(installed)
}

/// Fetch each of `fetches` into `dir`, telling `progress` the bytes done of
/// the whole, which is `total` unless every file's size is known. A file
/// already there is kept if it's the one asked for. An older one of the same
/// name is replaced once every file is in, so a download that stops halfway
/// leaves the old model whole. Blocking: run it off the main loop.
pub fn fetch_all(
    client: &reqwest::blocking::Client,
    fetches: &[Fetch],
    total: u64,
    dir: &Path,
    progress: &dyn Fn(u64, u64),
) -> Result<(), String> {
    let total = fetches
        .iter()
        .map(|f| f.size)
        .sum::<Option<u64>>()
        .unwrap_or(total);
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let mut done = 0;
    let mut fetched = Vec::new();
    for fetch in fetches {
        let path = dir.join(&fetch.name);
        let here = if is_fetched(fetch, &path) {
            path
        } else {
            let part = part_path(dir, fetch);
            remove_other_parts(dir, fetch, &part)?;
            fetch_file(client, fetch, &part, &mut |bytes| {
                progress(done + bytes, total)
            })?;
            fetched.push((part.clone(), path));
            part
        };
        done += fs::metadata(&here).map(|m| m.len()).unwrap_or_default();
        progress(done, total);
    }
    for (part, path) in fetched {
        fs::rename(&part, &path).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Where `fetch` is downloaded to until it's whole: named for what it holds,
/// so one version's half is never carried on into another's.
fn part_path(dir: &Path, fetch: &Fetch) -> PathBuf {
    let holds = fetch
        .sha256
        .as_deref()
        .and_then(|sha256| sha256.get(..12))
        .unwrap_or("unchecked");
    dir.join(format!("{}.{holds}.part", fetch.name))
}

/// Delete what downloads of other versions of `fetch`'s file left in `dir`.
fn remove_other_parts(dir: &Path, fetch: &Fetch, part: &Path) -> Result<(), String> {
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(&fetch.name) && name.ends_with(".part") && entry.path() != part {
            fs::remove_file(entry.path()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// `path` is the file `fetch` names, as far as can be checked.
fn is_fetched(fetch: &Fetch, path: &Path) -> bool {
    let size = match fs::metadata(path) {
        Ok(file) if file.is_file() => file.len(),
        _ => return false,
    };
    if fetch.size.is_some_and(|wanted| size != wanted) {
        return false;
    }
    fetch
        .sha256
        .as_ref()
        .is_none_or(|wanted| sha256(path).is_ok_and(|actual| actual.eq_ignore_ascii_case(wanted)))
}

/// What a download that was cancelled fails with.
pub const STOPPED: &str = "stopped";

thread_local! {
    /// The flag that cancels the download running on this thread.
    static STOP: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

/// Have the downloads this thread runs from now on stop when `flag` is set.
/// Each download runs on a thread of its own, so the flag reaches it without
/// every fetch passing it along.
pub fn stop_on(flag: Arc<AtomicBool>) {
    STOP.with(|stop| *stop.borrow_mut() = Some(flag));
}

fn stopped() -> bool {
    STOP.with(|stop| {
        stop.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    })
}

/// Fetch `fetch` into `part`, carrying on from what a stopped download left
/// there, and check it.
fn fetch_file(
    client: &reqwest::blocking::Client,
    fetch: &Fetch,
    part: &Path,
    progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let have = fs::metadata(part).map(|m| m.len()).unwrap_or_default();
    // Whole already when the download stopped at a later file.
    if have == 0 || fetch.size != Some(have) {
        receive(client, fetch, part, have, progress)?;
    }
    let done = fs::metadata(part).map_err(|e| e.to_string())?.len();
    if let Some(size) = fetch.size
        && done != size
    {
        return Err(format!("{}: got {done} bytes of {size}", fetch.name));
    }
    if let Some(expected) = &fetch.sha256 {
        let actual = sha256(part)?;
        if !actual.eq_ignore_ascii_case(expected) {
            // Start it again next time rather than resume a bad file.
            let _ = fs::remove_file(part);
            return Err(format!("{} didn't match its checksum", fetch.name));
        }
    }
    Ok(())
}

/// Append to `part`, which has `have` bytes of `fetch`, the rest of it.
fn receive(
    client: &reqwest::blocking::Client,
    fetch: &Fetch,
    part: &Path,
    have: u64,
    progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let mut request = client.get(&fetch.url);
    if have > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let response = request.send().map_err(|e| format!("{}: {e}", fetch.name))?;
    // Nothing comes after what's here: it's whole.
    if have > 0 && response.status() == reqwest::StatusCode::RANGE_NOT_SATISFIABLE {
        return Ok(());
    }
    let mut response = response
        .error_for_status()
        .map_err(|e| format!("{}: {e}", fetch.name))?;
    // A server that ignores the range sends the whole file again.
    let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(part)
        .map_err(|e| e.to_string())?;
    let mut done = if resumed { have } else { 0 };
    let mut buffer = vec![0; 256 * 1024];
    loop {
        let read = response
            .read(&mut buffer)
            .map_err(|e| format!("{}: {e}", fetch.name))?;
        if read == 0 {
            break;
        }
        file.write_all(&buffer[..read]).map_err(|e| e.to_string())?;
        done += read as u64;
        progress(done);
        // The part file stays, so downloading again carries on from it.
        if stopped() {
            return Err(STOPPED.into());
        }
    }
    file.flush().map_err(|e| e.to_string())
}

fn sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = File::open(path).map_err(|e| e.to_string())?;
    let mut hasher = Sha256::new();
    let mut buffer = vec![0; 1024 * 1024];
    loop {
        let read = file.read(&mut buffer).map_err(|e| e.to_string())?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_already_there_is_kept_only_if_it_s_the_one_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.txt");
        fs::write(&path, b"abc").unwrap();
        let fetch = |sha256: Option<&str>, size| Fetch {
            name: "tokens.txt".into(),
            url: String::new(),
            sha256: sha256.map(str::to_string),
            size,
        };
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert!(is_fetched(&fetch(Some(abc), Some(3)), &path));
        assert!(is_fetched(&fetch(None, None), &path));
        assert!(!is_fetched(&fetch(Some(abc), Some(4)), &path));
        assert!(!is_fetched(&fetch(Some(&"0".repeat(64)), Some(3)), &path));
    }

    const FILE: &[u8] = b"abcdefghij";

    /// A server for one request for [`FILE`], answering a range request with
    /// the rest of it when `ranges`, else with all of it. Gives the request's
    /// head.
    fn serve(ranges: bool) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/tokens.txt", listener.local_addr().unwrap());
        let (heads, head) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut reader = std::io::BufReader::new(socket.try_clone().unwrap());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line.trim().is_empty() {
                    break;
                }
                request.push_str(&line.to_ascii_lowercase());
            }
            let from = request
                .lines()
                .find_map(|l| l.strip_prefix("range: bytes="))
                .and_then(|r| r.trim().trim_end_matches('-').parse::<usize>().ok())
                .filter(|_| ranges);
            let (status, body) = match from {
                Some(from) => ("206 Partial Content", &FILE[from..]),
                None => ("200 OK", FILE),
            };
            write!(
                socket,
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            socket.write_all(body).unwrap();
            heads.send(request).unwrap();
        });
        (url, head)
    }

    fn wanted(url: String) -> Fetch {
        Fetch {
            name: "tokens.txt".into(),
            url,
            sha256: Some(sha256_of(FILE)),
            size: Some(FILE.len() as u64),
        }
    }

    fn resume(ranges: bool) -> (String, Vec<u8>, Vec<u64>) {
        let dir = tempfile::tempdir().unwrap();
        let (url, head) = serve(ranges);
        let fetch = wanted(url);
        let part = part_path(dir.path(), &fetch);
        fs::write(&part, &FILE[..4]).unwrap();
        let seen = RefCell::new(Vec::new());
        fetch_all(&client().unwrap(), &[fetch], 0, dir.path(), &|done, _| {
            seen.borrow_mut().push(done)
        })
        .unwrap();
        assert!(!part.exists());
        (
            head.recv().unwrap(),
            fs::read(dir.path().join("tokens.txt")).unwrap(),
            seen.into_inner(),
        )
    }

    fn sha256_of(bytes: &[u8]) -> String {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, bytes).unwrap();
        sha256(&path).unwrap()
    }

    #[test]
    fn a_stopped_download_carries_on_from_its_part_file() {
        let (head, file, seen) = resume(true);
        assert!(head.contains("range: bytes=4-"), "{head}");
        assert_eq!(file, FILE);
        assert_eq!(seen.last(), Some(&10));
        assert!(seen.iter().all(|&done| done > 4), "{seen:?}");
    }

    #[test]
    fn a_server_that_ignores_the_range_starts_the_file_again() {
        let (head, file, seen) = resume(false);
        assert!(head.contains("range: bytes=4-"), "{head}");
        assert_eq!(file, FILE);
        assert_eq!(seen.last(), Some(&10));
    }

    fn names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_update_replaces_the_old_files_only_once_every_new_one_is_in() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["encoder.onnx", "tokens.txt"] {
            fs::write(dir.path().join(name), b"old").unwrap();
        }
        let encoder = |url| Fetch {
            name: "encoder.onnx".into(),
            ..wanted(url)
        };
        let install =
            |fetches: &[Fetch]| install(&client().unwrap(), "2", fetches, dir.path(), &|_, _| {});
        let read = |name: &str| fs::read(dir.path().join(name)).unwrap();

        // The second file can't be fetched: nothing listens on port 1.
        let nowhere = || "http://127.0.0.1:1/tokens.txt".to_string();
        install(&[encoder(serve(true).0), wanted(nowhere())]).unwrap_err();
        assert_eq!(read("encoder.onnx"), b"old");
        assert_eq!(read("tokens.txt"), b"old");
        assert_eq!(installed_version(dir.path()), "unknown");

        // The first is here already, so it isn't fetched again.
        install(&[encoder(nowhere()), wanted(serve(true).0)]).unwrap();
        assert_eq!(read("encoder.onnx"), FILE);
        assert_eq!(read("tokens.txt"), FILE);
        assert_eq!(installed_version(dir.path()), "2");
        assert_eq!(
            names(dir.path()),
            ["encoder.onnx", "tokens.txt", RECORD_FILE]
        );
    }

    #[test]
    fn a_model_with_no_record_is_known_by_its_files() {
        let dir = tempfile::tempdir().unwrap();
        let fetches = [wanted(String::new())];
        let version = || identify(dir.path(), "2", &fetches).unwrap();
        fs::write(dir.path().join("tokens.txt"), b"older file").unwrap();
        assert_eq!(version(), "unknown");
        fs::write(dir.path().join("tokens.txt"), FILE).unwrap();
        assert_eq!(version(), "2");
        assert_eq!(installed_version(dir.path()), "2");
        // From then on the record says, whatever version is asked about.
        assert_eq!(identify(dir.path(), "3", &fetches).unwrap(), "2");
    }

    #[test]
    fn another_version_s_part_file_is_thrown_away() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("tokens.txt.0123456789ab.part"), b"zzzz").unwrap();
        let (url, head) = serve(true);
        fetch_all(
            &client().unwrap(),
            &[wanted(url)],
            0,
            dir.path(),
            &|_, _| {},
        )
        .unwrap();
        assert!(!head.recv().unwrap().contains("range:"));
        assert_eq!(names(dir.path()), ["tokens.txt"]);
    }

    #[test]
    fn a_file_s_checksum_is_its_sha256() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.txt");
        fs::write(&path, b"abc").unwrap();
        assert_eq!(
            sha256(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
