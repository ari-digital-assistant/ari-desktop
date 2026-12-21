//! Downloading the models and voices Ari runs on this computer: each file by
//! way of a `.part` file a stopped download resumes from, checked against its
//! checksum where there is one.

use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ari_core::model_manifest::ModelManifest;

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
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::text)
        .map_err(|e| e.to_string())?;
    ModelManifest::parse(&text).map_err(|e| e.to_string())
}

/// Fetch each of `fetches` into `dir`, telling `progress` the bytes done of
/// the whole, which is `total` unless every file's size is known. A file
/// already there is kept if it's the one asked for: an older one of the same
/// name is fetched again. Blocking: run it off the main loop.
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
    for fetch in fetches {
        let path = dir.join(&fetch.name);
        if path.is_file() && !is_fetched(fetch, &path) {
            fs::remove_file(&path).map_err(|e| e.to_string())?;
        }
        if !path.is_file() {
            fetch_file(client, fetch, &path, &mut |bytes| {
                progress(done + bytes, total)
            })?;
        }
        done += fs::metadata(&path).map(|m| m.len()).unwrap_or_default();
        progress(done, total);
    }
    Ok(())
}

/// `path` is the file `fetch` names, as far as can be checked.
fn is_fetched(fetch: &Fetch, path: &Path) -> bool {
    let size = fs::metadata(path).map(|m| m.len()).ok();
    if fetch.size.is_some_and(|wanted| size != Some(wanted)) {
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

/// Fetch `fetch` into `path`, by way of `path.part`, which a stopped
/// download is resumed from.
fn fetch_file(
    client: &reqwest::blocking::Client,
    fetch: &Fetch,
    path: &Path,
    progress: &mut dyn FnMut(u64),
) -> Result<(), String> {
    let part = path.with_extension(path.extension().map_or("part".into(), |ext| {
        format!("{}.part", ext.to_string_lossy())
    }));
    let have = fs::metadata(&part).map(|m| m.len()).unwrap_or_default();
    let mut request = client.get(&fetch.url);
    if have > 0 {
        request = request.header(reqwest::header::RANGE, format!("bytes={have}-"));
    }
    let mut response = request
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .map_err(|e| format!("{}: {e}", fetch.name))?;
    // A server that ignores the range sends the whole file again.
    let resumed = response.status() == reqwest::StatusCode::PARTIAL_CONTENT;
    let mut file = OpenOptions::new()
        .create(true)
        .write(true)
        .append(resumed)
        .truncate(!resumed)
        .open(&part)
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
    file.flush().map_err(|e| e.to_string())?;
    if let Some(size) = fetch.size
        && done != size
    {
        return Err(format!("{}: got {done} bytes of {size}", fetch.name));
    }
    if let Some(expected) = &fetch.sha256 {
        let actual = sha256(&part)?;
        if !actual.eq_ignore_ascii_case(expected) {
            // Start it again next time rather than resume a bad file.
            let _ = fs::remove_file(&part);
            return Err(format!("{} didn't match its checksum", fetch.name));
        }
    }
    fs::rename(&part, path).map_err(|e| e.to_string())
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

    fn resume(ranges: bool) -> (String, Vec<u8>, Vec<u64>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tokens.txt");
        fs::write(dir.path().join("tokens.txt.part"), &FILE[..4]).unwrap();
        let (url, head) = serve(ranges);
        let fetch = Fetch {
            name: "tokens.txt".into(),
            url,
            sha256: Some(sha256_of(FILE)),
            size: Some(FILE.len() as u64),
        };
        let mut seen = Vec::new();
        fetch_file(&client().unwrap(), &fetch, &path, &mut |done| {
            seen.push(done)
        })
        .unwrap();
        assert!(!dir.path().join("tokens.txt.part").exists());
        (head.recv().unwrap(), fs::read(&path).unwrap(), seen)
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
