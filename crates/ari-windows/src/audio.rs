//! The microphone and the speakers, which Ari for Windows doesn't use yet:
//! nothing in it starts a spoken turn, a voice or an alert.

use std::path::{Path, PathBuf};

use ari_desktop_core::platform::{Audio, Heard, Held, Played, Player, SystemSound, VoicePlaying};

pub struct Silent;

const NOT_YET: &str = "Ari for Windows has no sound yet";

impl Audio for Silent {
    fn open_mic(&self, _: Heard) -> Result<Held, String> {
        Err(NOT_YET.to_string())
    }

    fn conversation(&self, _: bool) {}

    fn system_sound(&self, _: SystemSound) -> Option<PathBuf> {
        None
    }

    fn play(&self, _: &Path, _: f32, _: Box<dyn Fn()>) -> Option<Box<dyn Player>> {
        None
    }

    fn play_voice(&self, _: u32, _: Played, _: Box<dyn Fn()>) -> Result<VoicePlaying, String> {
        Err(NOT_YET.to_string())
    }
}
