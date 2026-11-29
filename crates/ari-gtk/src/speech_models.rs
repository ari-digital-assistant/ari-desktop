//! The on-device speech models on this computer: where each is kept, whether
//! it's all there, and downloading it by its manifest, which has each file's
//! checksum. Which models there are, and which serves which language, is the
//! engine's (`ari_voice::stt_models`).

use std::path::{Path, PathBuf};

use ari_core::model_manifest::ModelManifest;
use ari_voice::stt_models::SttModel;
use gettextrs::gettext;
use tracing::warn;

use crate::downloads::{self, Fetch};
use crate::store;

/// Where `model` is kept.
pub fn dir(model: &SttModel) -> PathBuf {
    store::dir().join("models").join(model.id)
}

/// Every file of `model` is in `dir`.
pub fn downloaded(model: &SttModel, dir: &Path) -> bool {
    model.files().iter().all(|file| dir.join(file).is_file())
}

/// What `model` is called and what it is, in the user's words.
pub fn describe(model: &SttModel) -> (String, String) {
    match model.id {
        "kroko-2025-08-06" => (
            gettext("English speech model"),
            gettext("Kroko, 71 MB. Works offline."),
        ),
        "parakeet-ultra-int8-2026-11" => (
            gettext("European speech model"),
            gettext(
                "Parakeet Ultra, 671 MB. Works offline, 25 European languages. Your words appear once you finish speaking.",
            ),
        ),
        "whisper-turbo-int8-2024-09" => (
            gettext("Multilingual speech model"),
            gettext("Whisper Turbo, 1 GB. Works offline, 99 languages."),
        ),
        other => (other.to_string(), String::new()),
    }
}

/// Download `model` into `dir` by its manifest, telling `progress` the
/// bytes done of the whole. Without the manifest the files come straight
/// from their source, unchecked. Blocking: run it off the main loop.
pub fn download(model: &SttModel, dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let client = downloads::client()?;
    let fetches = match manifest(&client, model.manifest_url) {
        Ok(manifest) => manifest
            .files
            .into_iter()
            .map(|f| Fetch {
                name: f.name,
                url: f.url,
                sha256: Some(f.sha256),
                size: Some(f.size_bytes),
            })
            .collect::<Vec<_>>(),
        Err(error) => {
            warn!(
                error,
                model = model.id,
                "no manifest, so the files go unchecked"
            );
            model
                .files()
                .into_iter()
                .map(|name| Fetch {
                    name: name.to_string(),
                    url: format!("{}/{name}", model.base_url),
                    sha256: None,
                    size: None,
                })
                .collect()
        }
    };
    downloads::fetch_all(&client, &fetches, model.total_bytes, dir, progress)
}

fn manifest(client: &reqwest::blocking::Client, url: &str) -> Result<ModelManifest, String> {
    let text = client
        .get(url)
        .send()
        .and_then(reqwest::blocking::Response::error_for_status)
        .and_then(reqwest::blocking::Response::text)
        .map_err(|e| e.to_string())?;
    ModelManifest::parse(&text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use ari_voice::stt_models::{KROKO, WHISPER_TURBO};

    #[test]
    fn a_model_is_downloaded_once_every_file_is_there() {
        let dir = tempfile::tempdir().unwrap();
        for file in ["encoder.onnx", "decoder.onnx", "joiner.onnx"] {
            fs::write(dir.path().join(file), b"x").unwrap();
        }
        assert!(!downloaded(&KROKO, dir.path()));
        fs::write(dir.path().join("tokens.txt"), b"x").unwrap();
        assert!(downloaded(&KROKO, dir.path()));
        assert!(!downloaded(&WHISPER_TURBO, dir.path()));
    }
}
