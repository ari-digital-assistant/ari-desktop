//! Bug reports from Ari's desktop apps, filed on ari-desktop's issues
//! through heyari.dev, as Android files its own. What a report carries, the
//! log scrubber, staging, the calls and the filed list are the engine's
//! (`ari_voice::bug_report`); this gathers what only the desktop knows, for
//! each app's form.
//!
//! The reporter, the crash prompt, Crash Ari Now and the log file are in
//! testing builds only: debug builds, and those built with `ARI_TESTING=1`.
//! My Reports shows in every build, so a report filed from a testing build
//! can still be withdrawn.

pub mod crash;
pub mod filed;
pub mod log_file;

use std::path::PathBuf;

use ari_voice::bug_report::filed::FiledReport;
use ari_voice::bug_report::scrub::{KnownSecret, Scrubber};
use ari_voice::bug_report::send::{self, SendOutcome};
use ari_voice::bug_report::{
    AppInfo, Attachment, AttachmentKind, BugReport, DeviceInfo, Line, Offer, Platform, SetupInfo,
    SkillInfo, Speaker,
};
use ari_voice::wake_log::WakeLog;
use tracing::warn;
use uuid::Uuid;

use crate::ari::Ari;
use crate::diagnostics::{Computer, Diagnostics};
use crate::i18n::{gettext, ngettext, size};
use crate::main_loop::background;
use crate::settings::Settings;
use crate::{now_ms, recordings, store};

/// A testing build: one with the reporter in it. A debug build is one, and
/// so is a release built with `ARI_TESTING=1`.
pub const TESTING: bool = cfg!(debug_assertions) || is_one(option_env!("ARI_TESTING"));

const fn is_one(value: Option<&str>) -> bool {
    match value {
        Some(value) => matches!(value.as_bytes(), b"1"),
        None => false,
    }
}

const INSTALL_ID: &str = "bug-report-install-id";

/// The anonymous id bug reports carry, minted the first time it's asked
/// for. The server counts a day's reports by it; nothing else uses it.
fn install_id(settings: &Settings) -> String {
    settings.chosen(INSTALL_ID).unwrap_or_else(|| {
        let id = Uuid::new_v4().to_string();
        settings.set_string(INSTALL_ID, &id);
        id
    })
}

/// The server's limits on each field, in characters. A value over its limit
/// is dropped there, so it's cut here instead.
fn cut(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

fn build_type() -> &'static str {
    if cfg!(debug_assertions) {
        "debug"
    } else if TESTING {
        "testing"
    } else {
        "release"
    }
}

/// How this computer is doing as a report is made, read by each app.
pub struct Now {
    /// Memory free, in MB.
    pub memory_mb: Option<u64>,
    /// Room free where Ari keeps its files, in MB.
    pub storage_mb: Option<u64>,
    /// "wifi", "ethernet" or "offline".
    pub network: Option<String>,
}

/// Everything about this computer and its Ari that a report always carries.
pub struct Facts {
    pub app: AppInfo,
    pub setup: SetupInfo,
    pub device: DeviceInfo,
    pub skills: Vec<SkillInfo>,
    /// The Debug page's details, on top of the log.
    header: String,
}

impl Facts {
    fn gather(ari: &Ari, computer: Computer, now: Now) -> Self {
        let settings = &ari.settings;
        let details = Diagnostics::collect(ari, computer);
        let assistant = settings.chosen("assistant");
        let builtin = assistant.is_some() && ari.engine.builtin_assistant() == assistant.as_deref();
        let model = builtin
            .then(|| settings.chosen("assistant-model"))
            .flatten();
        let skills = ari
            .engine
            .skills
            .list_installed()
            .into_iter()
            .map(|skill| SkillInfo {
                id: skill.id,
                version: Some(skill.version),
            })
            .collect();
        let computer = &details.computer;
        Self {
            app: AppInfo {
                version: env!("CARGO_PKG_VERSION").into(),
                build_type: build_type().into(),
                commit: None,
                engine_version: Some(cut(details.engine, 12)),
                locale: Some(ari.engine.language()),
            },
            setup: SetupInfo {
                assistant: assistant.map(|a| cut(&a, 32)),
                model: model.map(|m| cut(&m, 64)),
                stt: Some(cut(&details.speech, 64)),
                tts: settings.chosen("voice").map(|v| cut(&v, 64)),
                wake: Some(cut(&details.wake, 64)),
            },
            device: DeviceInfo {
                model: cut(computer.name.as_deref().unwrap_or("Computer"), 64),
                system: cut(&computer.system, 128),
                chip: computer.processor.as_deref().map(|p| cut(p, 64)),
                cpu_features: details.cpu_features.clone(),
                fingerprint: None,
                ram_free_mb: now.memory_mb,
                storage_free_mb: now.storage_mb,
                network: now.network,
                battery_exempt: None,
                permissions: Vec::new(),
            },
            skills,
            header: details.to_text(),
        }
    }
}

/// The values a log must never show, named so a redaction still says which
/// one it was: every skill setting, the speech server, the calendar account
/// and the contributor code.
fn known_secrets(ari: &Ari) -> Vec<KnownSecret> {
    let mut secrets: Vec<KnownSecret> = ari
        .engine
        .settings
        .every_value()
        .into_iter()
        .map(|(skill, key, value)| KnownSecret {
            label: format!("{skill}_{key}"),
            value,
        })
        .collect();
    for key in [
        "speech-server",
        "caldav-server",
        "caldav-username",
        "contributor-code",
    ] {
        if let Some(value) = ari.settings.chosen(key) {
            secrets.push(KnownSecret {
                label: key.replace('-', "_"),
                value,
            });
        }
    }
    secrets
}

/// What the form offers to attach, gathered as it opens.
pub struct Gathered {
    /// The log, the device on top and the wake log under it, scrubbed.
    pub log: String,
    pub screenshot: Option<Vec<u8>>,
    pub conversation: Vec<Line>,
    pub captures: PathBuf,
}

impl Gathered {
    /// Reads files: run it off the main loop.
    fn gather(
        header: String,
        secrets: Vec<KnownSecret>,
        screenshot: Option<Vec<u8>>,
        conversation: Vec<Line>,
        listening: bool,
    ) -> Self {
        let wakes = WakeLog::new(store::dir().join("wake-log.txt")).report(now_ms(), listening);
        let log = format!(
            "--------- beginning of device\n{header}\n{wakes}{}",
            log_file::read()
        );
        Self {
            log: Scrubber::new(&secrets).scrub(&log),
            screenshot,
            conversation,
            captures: recordings::dir(),
        }
    }
}

/// The conversation as the report's attachment has it.
fn conversation(ari: &Ari) -> Vec<Line> {
    ari.messages()
        .iter()
        .map(|m| Line {
            from: if m.from_user {
                Speaker::User
            } else {
                Speaker::Ari
            },
            text: m.text.clone(),
        })
        .collect()
}

/// What the form shows and offers, with `screenshot`, a PNG of the window
/// taken before the form covered it.
pub async fn collect(
    ari: &Ari,
    computer: Computer,
    now: Now,
    screenshot: Option<Vec<u8>>,
) -> (Facts, Gathered) {
    let facts = Facts::gather(ari, computer, now);
    let secrets = known_secrets(ari);
    let lines = conversation(ari);
    let header = facts.header.clone();
    let listening = ari.wake_listening();
    let gathered =
        background(move || Gathered::gather(header, secrets, screenshot, lines, listening))
            .await
            .unwrap_or_else(|_| Gathered {
                log: String::new(),
                screenshot: None,
                conversation: Vec::new(),
                captures: recordings::dir(),
            });
    (facts, gathered)
}

pub fn label(kind: AttachmentKind) -> String {
    match kind {
        AttachmentKind::Log => gettext("Scrubbed Log"),
        AttachmentKind::Screenshot => gettext("Screenshot"),
        AttachmentKind::Conversation => gettext("This Conversation"),
        AttachmentKind::Commands => gettext("Command Recordings"),
        AttachmentKind::WakeAudio => gettext("Wake Word Recordings"),
        AttachmentKind::AllAudio => gettext("All Recordings"),
    }
}

/// "3 recordings · 1.1 MB": a reporter deciding whether to hand over their
/// own voice deserves to know how much of it there is.
pub fn summary(offer: &Offer) -> String {
    let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    let with_size = |what: String| {
        gettext("{what} · {size}")
            .replace("{what}", &what)
            .replace("{size}", &size(offer.bytes))
    };
    match offer.kind {
        AttachmentKind::Log => with_size(gettext("Keys and addresses removed")),
        AttachmentKind::Screenshot => gettext("The window as it looks now"),
        AttachmentKind::Conversation => ngettext("{n} message", "{n} messages", count(offer.files))
            .replace("{n}", &offer.files.to_string()),
        _ => with_size(
            ngettext("{n} recording", "{n} recordings", count(offer.files))
                .replace("{n}", &offer.files.to_string()),
        ),
    }
}

/// What the user wrote, and what goes with it.
pub struct Written {
    /// Posted publicly.
    pub description: String,
    pub private_note: String,
    /// The last run's panic, when the crash prompt opened the form.
    pub stack_trace: Option<String>,
    /// The files staged from those ticked.
    pub attachments: Vec<Attachment>,
}

/// Send a report of `facts` and what the user wrote. The report as filed, or
/// what to tell the user when it wasn't.
pub async fn send(
    settings: &Settings,
    platform: Platform,
    facts: &Facts,
    written: Written,
) -> Result<FiledReport, String> {
    let description = written.description.trim().to_string();
    let private_note = written.private_note.trim().to_string();
    let report = BugReport {
        install_id: install_id(settings),
        platform,
        description: description.clone(),
        private_note: Some(private_note).filter(|note| !note.is_empty()),
        stack_trace: written.stack_trace,
        app: facts.app.clone(),
        setup: facts.setup.clone(),
        device: facts.device.clone(),
        skills: facts.skills.clone(),
        attachments: written.attachments,
    };
    let outcome = background(move || send::send(&report))
        .await
        .unwrap_or_else(|_| SendOutcome::Failed("sending panicked".into()));
    match outcome {
        SendOutcome::Filed(filed) => {
            // Kept before the user hears: the delete token exists nowhere
            // else.
            let record = FiledReport::new(filed, &description, now_ms());
            filed::remember(settings, record.clone());
            Ok(record)
        }
        SendOutcome::Rejected(reason) => {
            warn!(reason, "the bug report was refused");
            Err(
                gettext("That report wasn't accepted: {reason}. Change it and try again.")
                    .replace("{reason}", &reason),
            )
        }
        SendOutcome::Failed(reason) => {
            warn!(reason, "the bug report couldn't be sent");
            Err(gettext(
                "Couldn't reach Ari's server. Check your connection and try again.",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Value;
    use crate::settings::fake::InMemory;

    #[test]
    fn a_field_is_cut_to_the_servers_limit() {
        assert_eq!(cut("Intel Core Ultra 7 155H", 10), "Intel Core");
        assert_eq!(cut("é".repeat(70).as_str(), 64).chars().count(), 64);
    }

    #[test]
    fn every_report_from_an_install_carries_the_same_id() {
        let settings = Settings::new(InMemory::new([(INSTALL_ID, Value::Text(String::new()))]));
        let id = install_id(&settings);
        assert_eq!(id.len(), 36);
        assert_eq!(install_id(&settings), id);
    }
}
