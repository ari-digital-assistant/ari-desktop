//! The on-device assistant's models on this computer: where each is kept,
//! whether it's there, and downloading it by its manifest, which has the
//! file's checksum. Which models there are is the engine's
//! (`ari_core::llm_models`).

use std::path::PathBuf;

use ari_core::llm_models::LlmModel;
use gettextrs::gettext;
use tracing::warn;

use crate::downloads::{self, Fetch};
use crate::store;

/// Where `model` is kept. LiteRT-LM writes its weight cache beside the file,
/// about as big again.
pub fn dir(model: &LlmModel) -> PathBuf {
    store::dir().join("models").join("llm").join(model.id)
}

pub fn file(model: &LlmModel) -> PathBuf {
    dir(model).join(model.file_name)
}

pub fn downloaded(model: &LlmModel) -> bool {
    file(model).is_file()
}

/// What `model` is called and what it is, in the user's words.
pub fn describe(model: &LlmModel) -> (String, String) {
    let size = glib::format_size(model.total_bytes).to_string();
    let (name, description) = match model.tier {
        "small" => (
            gettext("Small (Gemma 3 1B)"),
            gettext("{}. The quickest, for simple questions."),
        ),
        "medium" => (
            gettext("Medium (Gemma 4 E2B)"),
            gettext("{}. Quick, and right more often."),
        ),
        "large" => (
            gettext("Large (Gemma 4 E4B)"),
            gettext("{}. The slowest, and right most often."),
        ),
        _ => (model.id.to_string(), "{}".to_string()),
    };
    (name, description.replace("{}", &size))
}

/// Download `model` by its manifest, telling `progress` the bytes done of
/// the whole. Without the manifest the file comes straight from its source,
/// unchecked. Blocking: run it off the main loop.
pub fn download(model: &LlmModel, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let client = downloads::client()?;
    // Under the model's own name, whatever the manifest's link ends in.
    let fetch = match downloads::manifest(&client, model.manifest_url) {
        Ok(manifest) => manifest.files.into_iter().next().map(|f| Fetch {
            name: model.file_name.to_string(),
            url: f.url,
            sha256: Some(f.sha256),
            size: Some(f.size_bytes),
        }),
        Err(error) => {
            warn!(
                error,
                model = model.id,
                "no manifest, so the file goes unchecked"
            );
            None
        }
    }
    .unwrap_or_else(|| Fetch {
        name: model.file_name.to_string(),
        url: model.download_url.to_string(),
        sha256: None,
        size: None,
    });
    downloads::fetch_all(&client, &[fetch], model.total_bytes, &dir(model), progress)
}

#[cfg(test)]
mod tests {
    use ari_core::llm_models::{LARGE, MEDIUM, SMALL};

    use super::*;

    #[test]
    fn each_model_is_named_with_its_download_size() {
        assert_eq!(
            describe(&SMALL),
            (
                "Small (Gemma 3 1B)".to_string(),
                "1.1\u{a0}GB. The quickest, for simple questions.".to_string()
            )
        );
        assert_eq!(
            describe(&MEDIUM).1,
            "2.5\u{a0}GB. Quick, and right more often."
        );
        assert_eq!(
            describe(&LARGE).1,
            "3.5\u{a0}GB. The slowest, and right most often."
        );
    }

    #[test]
    fn a_model_is_kept_in_a_folder_of_its_own() {
        assert!(file(&MEDIUM).ends_with("ari/models/llm/gemma4-e2b-q4/gemma-4-E2B-it.litertlm"));
    }
}
