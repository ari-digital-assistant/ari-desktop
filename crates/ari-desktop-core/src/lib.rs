//! What Ari's desktop apps do the same way on every system: running the
//! engine, carrying out what skills ask for, and keeping what Ari knows. Each
//! app adds its own windows and its system's services.

pub mod alarms;
pub mod alerts;
pub mod ari;
pub mod backup;
pub mod bug_report;
pub mod caldav;
pub mod calendar;
pub mod cards;
pub mod chat;
pub mod cider;
pub mod composer;
pub mod content_report;
pub mod conversation;
pub mod devices;
pub mod diagnostics;
pub mod downloads;
pub mod engine;
#[cfg(test)]
mod fake;
pub mod fields;
pub mod i18n;
pub mod links;
pub mod llm_models;
pub mod logging;
pub mod main_loop;
pub mod markdown;
pub mod media;
pub mod microphone;
pub mod model_updates;
pub mod music;
pub mod pages;
pub mod platform;
pub mod providers;
pub mod recordings;
pub mod secrets;
pub mod settings;
pub mod settings_file;
pub mod sharing;
pub mod signin;
pub mod skill_settings;
pub mod skills;
pub mod speech_models;
pub mod speech_out;
pub mod store;
pub mod tuning;
pub mod voices;
pub mod wake_samples;
pub mod whats_new;

/// Ari's id on every system: its settings, its secrets and its launcher
/// entry go by it.
pub const APP_ID: &str = "dev.heyari.Ari";

/// The system this copy of Ari is for, by its name.
pub const SYSTEM: &str = if cfg!(target_os = "windows") {
    "Windows"
} else if cfg!(target_os = "macos") {
    "macOS"
} else {
    "Linux"
};

/// The time now, Unix ms.
pub fn now_ms() -> i64 {
    jiff::Timestamp::now().as_millisecond()
}
