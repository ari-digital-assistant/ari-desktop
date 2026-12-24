//! The on-device assistant's models on this computer: where each is kept,
//! whether it's there, and downloading it by its manifest, which has the
//! file's checksum. Which models there are is the engine's
//! (`ari_core::llm_models`).

use std::path::PathBuf;

use ari_core::llm_models::LlmModel;
use ari_core::model_manifest::ModelManifest;
use ari_core::model_memory::{COMPUTER, MemoryFit};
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

/// What `model` is called, in the user's words.
pub fn name(model: &LlmModel) -> String {
    match model.tier {
        "small" => gettext("Small (Gemma 3 1B)"),
        "medium" => gettext("Medium (Gemma 4 E2B)"),
        "large" => gettext("Large (Gemma 4 E4B)"),
        _ => model.id.to_string(),
    }
}

/// What `model` is good for, in a line.
pub fn blurb(model: &LlmModel) -> String {
    match model.tier {
        "small" => gettext("The quickest, for simple questions."),
        "medium" => gettext("Quick, and right more often."),
        "large" => gettext("The slowest, and right most often."),
        _ => String::new(),
    }
}

/// What `model` downloads, and what it takes once installed.
pub fn sizes(model: &LlmModel) -> String {
    let size = |bytes: u64| glib::format_size(bytes).to_string();
    gettext("{download} ({installed} installed)")
        .replace("{download}", &size(model.total_bytes))
        .replace("{installed}", &size(model.installed_bytes))
}

/// How much memory `model` takes while answering, and, with this computer's
/// memory in sold gigabytes, whether that's a squeeze or too much.
pub fn memory_use(model: &LlmModel, memory_gb: Option<u32>) -> String {
    let memory = glib::format_size(model.runtime_bytes).to_string();
    match memory_gb.map(|gb| COMPUTER.fit(model, gb)) {
        Some(MemoryFit::Tight) => gettext("{}, other apps may slow down").replace("{}", &memory),
        Some(MemoryFit::TooBig) => gettext("{memory}, needs a {gb} GB computer")
            .replace("{memory}", &memory)
            .replace("{gb}", &COMPUTER.minimum_gb(model).to_string()),
        Some(MemoryFit::Fits) | None => memory,
    }
}

/// `model`'s speed against the other models, as a screen reader says it.
pub fn speed(model: &LlmModel) -> String {
    gettext("Speed: {speed} of {max}")
        .replace("{speed}", &model.speed.to_string())
        .replace("{max}", &MAX_RATING.to_string())
}

/// `model`'s accuracy against the other models, as a screen reader says it.
pub fn accuracy(model: &LlmModel) -> String {
    gettext("Accuracy: {accuracy} of {max}")
        .replace("{accuracy}", &model.accuracy.to_string())
        .replace("{max}", &MAX_RATING.to_string())
}

/// What a model's speed and accuracy are out of, as on Android.
pub const MAX_RATING: u8 = 5;

/// This computer's memory in the gigabytes it was sold with, from
/// `/proc/meminfo`'s text.
pub fn memory_gb(meminfo: &str) -> Option<u32> {
    let kb: u64 = meminfo
        .lines()
        .find_map(|line| line.strip_prefix("MemTotal:"))?
        .trim()
        .strip_suffix("kB")?
        .trim()
        .parse()
        .ok()?;
    COMPUTER.sold_gb(kb * 1024)
}

/// The file `manifest` has for `model`, under the model's own name, whatever
/// the manifest's link ends in.
pub fn fetches(model: &LlmModel, manifest: &ModelManifest) -> Vec<Fetch> {
    manifest
        .files
        .iter()
        .take(1)
        .map(|f| Fetch {
            name: model.file_name.to_string(),
            url: f.url.clone(),
            sha256: Some(f.sha256.clone()),
            size: Some(f.size_bytes),
        })
        .collect()
}

/// Download `model` by its manifest, telling `progress` the bytes done of
/// the whole. Without the manifest the file comes straight from its source,
/// unchecked. Blocking: run it off the main loop.
pub fn download(model: &LlmModel, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let client = downloads::client()?;
    let dir = dir(model);
    match downloads::manifest(&client, model.manifest_url) {
        Ok(manifest) => downloads::install(
            &client,
            &manifest.version,
            &fetches(model, &manifest),
            &dir,
            progress,
        ),
        Err(error) => {
            warn!(
                error,
                model = model.id,
                "no manifest, so the file goes unchecked"
            );
            let fetch = Fetch {
                name: model.file_name.to_string(),
                url: model.download_url.to_string(),
                sha256: None,
                size: None,
            };
            downloads::fetch_all(&client, &[fetch], model.total_bytes, &dir, progress)
        }
    }
}

#[cfg(test)]
mod tests {
    use ari_core::llm_models::{LARGE, MEDIUM, SMALL};

    use super::*;

    #[test]
    fn each_model_says_its_name_sizes_memory_speed_and_accuracy() {
        assert_eq!(name(&SMALL), "Small (Gemma 3 1B)");
        assert_eq!(blurb(&LARGE), "The slowest, and right most often.");
        assert!(
            sizes(&SMALL).starts_with("1.1\u{a0}GB ("),
            "{}",
            sizes(&SMALL)
        );
        assert!(sizes(&SMALL).ends_with(" installed)"), "{}", sizes(&SMALL));
        assert_eq!(speed(&SMALL), format!("Speed: {} of 5", SMALL.speed));
        assert_eq!(
            accuracy(&SMALL),
            format!("Accuracy: {} of 5", SMALL.accuracy)
        );
        // 8 GB is a squeeze for Large and plenty for Medium.
        assert!(memory_use(&LARGE, Some(8)).ends_with(", other apps may slow down"));
        assert!(!memory_use(&MEDIUM, Some(8)).contains(','));
        assert!(memory_use(&LARGE, Some(4)).ends_with(", needs a 8 GB computer"));
        assert!(!memory_use(&LARGE, None).contains(','));
    }

    #[test]
    fn memory_is_read_as_the_size_it_was_sold_with() {
        let meminfo = "MemTotal:       32617324 kB\nMemFree:         1234 kB\n";
        assert_eq!(memory_gb(meminfo), Some(32));
        assert_eq!(memory_gb("MemFree: 12 kB\n"), None);
    }

    #[test]
    fn a_model_is_kept_in_a_folder_of_its_own() {
        assert!(file(&MEDIUM).ends_with("ari/models/llm/gemma4-e2b-q4/gemma-4-E2B-it.litertlm"));
    }
}
