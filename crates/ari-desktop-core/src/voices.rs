//! The Piper voices on this computer: where each is kept, whether it's all
//! there, what it's called, downloading it, and its preview, each file
//! checked against the checksum the engine lists. Which voices there are,
//! and which speaks which language, is the engine's (`ari_voice::tts_voices`).

use std::path::{Path, PathBuf};

use ari_voice::tts_voices::{PiperVoice, VoiceFile};

use crate::downloads::{self, Fetch};
use crate::i18n::gettext;
use crate::store;

/// Where `voice` is kept.
pub fn dir(voice: &PiperVoice) -> PathBuf {
    store::dir().join("voices").join(voice.id)
}

/// Every file `voice` speaks with is in `dir`.
pub fn downloaded(voice: &PiperVoice, dir: &Path) -> bool {
    voice
        .files()
        .iter()
        .all(|file| dir.join(file.name).is_file())
}

/// What `voice` is called, and what it sounds like and weighs, in the
/// user's words.
pub fn describe(voice: &PiperVoice) -> (String, String) {
    let (name, sound) = match voice.id {
        "en_GB-cori-medium" => (gettext("Cori"), gettext("Southern English accent, female.")),
        "en_GB-alba-medium" => (gettext("Alba"), gettext("Scottish accent, female.")),
        // Dioco's licence asks for the voice to be called this.
        "en_GB-jenny_dioco-medium" => (gettext("Jenny (Dioco)"), gettext("Irish accent, female.")),
        "en_GB-northern_english_male-medium" => (
            gettext("Northern English"),
            gettext("Northern English accent, male."),
        ),
        "en_US-kristin-medium" => (gettext("Kristin"), gettext("American accent, female.")),
        "en_US-kathleen-medium" => (gettext("Kathleen"), gettext("American accent, female.")),
        "en_US-joe-medium" => (gettext("Joe"), gettext("American accent, male.")),
        "en_US-mike-medium" => (gettext("Mike"), gettext("American accent, male.")),
        "en_US-norman-medium" => (gettext("Norman"), gettext("American accent, male.")),
        "en_US-john-medium" => (gettext("John"), gettext("American accent, male.")),
        "en_US-ljspeech-medium" => (gettext("LJ Speech"), gettext("American accent, female.")),
        "en_US-sam-medium" => (gettext("Sam"), gettext("American accent, non-binary.")),
        "it_IT-paola-medium" => (gettext("Paola"), gettext("Italian, female.")),
        "it_IT-serena-medium" => (gettext("Serena"), gettext("Italian, female.")),
        other => (other.to_string(), String::new()),
    };
    let size = gettext("{} MB.").replace("{}", &(voice.total_bytes() / 1_000_000).to_string());
    (name, format!("{sound} {size}"))
}

fn fetch(voice: &PiperVoice, file: &VoiceFile) -> Fetch {
    Fetch {
        name: file.name.to_string(),
        url: voice.url(file),
        sha256: Some(file.sha256.to_string()),
        size: Some(file.size_bytes),
    }
}

/// Download `voice` into `dir`, telling `progress` the bytes done of the
/// whole. Blocking: run it off the main loop.
pub fn download(voice: &PiperVoice, dir: &Path, progress: &dyn Fn(u64, u64)) -> Result<(), String> {
    let fetches: Vec<Fetch> = voice.files().iter().map(|f| fetch(voice, f)).collect();
    downloads::fetch_all(
        &downloads::client()?,
        &fetches,
        voice.total_bytes(),
        dir,
        progress,
    )
}

/// `voice`'s preview, fetched the first time it's asked for. Blocking: run
/// it off the main loop.
pub fn preview(voice: &PiperVoice) -> Result<PathBuf, String> {
    let dir = store::dir().join("voices").join("previews");
    let path = dir.join(voice.preview.name);
    if !path.is_file() {
        downloads::fetch_all(
            &downloads::client()?,
            &[fetch(voice, &voice.preview)],
            voice.preview.size_bytes,
            &dir,
            &|_, _| {},
        )?;
    }
    Ok(path)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;
    use ari_voice::tts_voices::{ALL, CORI};

    #[test]
    fn a_voice_is_downloaded_once_its_model_and_tokens_are_there() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(CORI.tokens.name), b"x").unwrap();
        assert!(!downloaded(&CORI, dir.path()));
        fs::write(dir.path().join(CORI.model.name), b"x").unwrap();
        assert!(downloaded(&CORI, dir.path()));
    }

    #[test]
    fn every_voice_has_a_description() {
        for voice in ALL {
            let (name, sound) = describe(&voice);
            assert_ne!(name, voice.id);
            assert!(sound.ends_with(" MB."), "{sound}");
        }
    }
}
