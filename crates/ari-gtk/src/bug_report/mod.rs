//! Bug reports from Ari for Linux, filed on ari-desktop's issues through
//! heyari.dev, as Android files its own. What a report carries, the log
//! scrubber, staging, the calls and the filed list are the engine's
//! (`ari_voice::bug_report`); this gathers what only the desktop knows and
//! shows the form.
//!
//! The reporter, the crash prompt, Crash Ari Now and the log file are in
//! testing builds only: debug builds, and those built with `ARI_TESTING=1`.
//! My Reports shows in every build, so a report filed from a testing build
//! can still be withdrawn.

pub mod crash;
pub mod dialog;
pub mod filed;
pub mod log_file;

use std::fs;
use std::path::PathBuf;

use ari_voice::bug_report::scrub::{KnownSecret, Scrubber};
use ari_voice::bug_report::{AppInfo, DeviceInfo, Line, SetupInfo, SkillInfo, Speaker};
use ari_voice::wake_log::WakeLog;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib, graphene};

use crate::ari::Ari;
use crate::diagnostics::Diagnostics;
use crate::{recordings, store};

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
pub fn install_id(settings: &gio::Settings) -> String {
    let id = settings.string(INSTALL_ID);
    if !id.is_empty() {
        return id.to_string();
    }
    let id = glib::uuid_string_random().to_string();
    let _ = settings.set_string(INSTALL_ID, &id);
    id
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
    pub fn gather(ari: &Ari) -> Self {
        let settings = &ari.settings;
        let details = Diagnostics::collect(ari, settings);
        let assistant = Some(settings.string("assistant").to_string()).filter(|a| !a.is_empty());
        let builtin = assistant.is_some() && ari.engine.builtin_assistant() == assistant.as_deref();
        let model = builtin
            .then(|| settings.string("assistant-model").to_string())
            .filter(|m| !m.is_empty());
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
                tts: Some(settings.string("voice").to_string())
                    .filter(|v| !v.is_empty())
                    .map(|v| cut(&v, 64)),
                wake: Some(cut(&details.wake, 64)),
            },
            device: DeviceInfo {
                model: cut(details.computer.as_deref().unwrap_or("Computer"), 64),
                system: cut(&details.system, 128),
                chip: details.processor.as_deref().map(|p| cut(p, 64)),
                cpu_features: details.cpu_features.clone(),
                fingerprint: None,
                ram_free_mb: fs::read_to_string("/proc/meminfo")
                    .ok()
                    .and_then(|m| available_mb(&m)),
                storage_free_mb: free_mb(&store::dir()),
                network: network(),
                battery_exempt: None,
                permissions: Vec::new(),
            },
            skills,
            header: details.to_text(),
        }
    }
}

/// `MemAvailable` in `/proc/meminfo`, in MB.
fn available_mb(meminfo: &str) -> Option<u64> {
    let line = meminfo.lines().find(|l| l.starts_with("MemAvailable:"))?;
    let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024)
}

/// Free space where Ari keeps its files, in MB.
fn free_mb(dir: &std::path::Path) -> Option<u64> {
    gio::File::for_path(dir)
        .query_filesystem_info("filesystem::free", gio::Cancellable::NONE)
        .ok()
        .map(|info| info.attribute_uint64("filesystem::free") / (1024 * 1024))
}

/// "wifi" or "ethernet" for the first network interface that's up, or
/// "offline" when none is.
fn network() -> Option<String> {
    let interfaces = fs::read_dir("/sys/class/net").ok()?;
    let mut up = interfaces.flatten().map(|i| i.path()).filter(|path| {
        path.file_name().is_some_and(|n| n != "lo")
            && fs::read_to_string(path.join("operstate")).is_ok_and(|s| s.trim() == "up")
    });
    Some(match up.next() {
        Some(path) if path.join("wireless").exists() || path.join("phy80211").exists() => {
            "wifi".into()
        }
        Some(_) => "ethernet".into(),
        None => "offline".into(),
    })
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
        let value = ari.settings.string(key).to_string();
        if !value.is_empty() {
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
        let now = glib::real_time() / 1000;
        let wakes = WakeLog::new(store::dir().join("wake-log.txt")).report(now, listening);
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

/// Ari's window as it looks now, as a PNG.
///
/// GTK keeps a widget's drawing only while a paintable is watching it, so
/// the paintable has to exist before the window is drawn: watch, ask for a
/// redraw, and take the picture once it comes. The content is used rather
/// than the window itself, and it holds everything Ari draws, header bar
/// included.
async fn screenshot(window: &libadwaita::ApplicationWindow) -> Option<Vec<u8>> {
    use futures_util::future::{Either, select};
    use libadwaita::prelude::AdwApplicationWindowExt;
    let missing = |what: &str| {
        tracing::warn!(what, "no screenshot for the bug report");
        None
    };
    let Some(widget) = window.content() else {
        return missing("the window has no content");
    };
    if widget.width() <= 0 || widget.height() <= 0 || !widget.is_mapped() {
        return missing("the window isn't on screen");
    }
    let paintable = gtk4::WidgetPaintable::new(Some(&widget));
    let (drawn, redrawn) = tokio::sync::oneshot::channel();
    let drawn = std::cell::RefCell::new(Some(drawn));
    let watching = paintable.connect_invalidate_contents(move |_| {
        if let Some(drawn) = drawn.borrow_mut().take() {
            let _ = drawn.send(());
        }
    });
    widget.queue_draw();
    let waited = select(
        redrawn,
        glib::timeout_future(std::time::Duration::from_secs(1)),
    )
    .await;
    paintable.disconnect(watching);
    if let Either::Right(_) = waited {
        return missing("the window wasn't drawn");
    }
    let (width, height) = (widget.width(), widget.height());
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
    let Some(node) = snapshot.to_node() else {
        return missing("the window's drawing was empty");
    };
    let Some(renderer) = window.renderer() else {
        return missing("the window has no renderer");
    };
    let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture: gdk::Texture = renderer.render_texture(&node, Some(&bounds));
    Some(texture.save_to_png_bytes().to_vec())
}

/// Report a Bug, from the main menu: take the screenshot before anything
/// covers the window, then open the form.
pub fn report(ari: &std::rc::Rc<Ari>) {
    dialog::open(ari, None);
}

/// What [`dialog::open`] collects before showing the form, on the main loop
/// and then off it.
async fn collect(ari: &Ari) -> (Facts, Gathered) {
    let facts = Facts::gather(ari);
    let shot = match ari.window_widget() {
        Some(window) => screenshot(&window).await,
        None => None,
    };
    let secrets = known_secrets(ari);
    let lines = conversation(ari);
    let header = facts.header.clone();
    let listening = ari.wake_listening();
    let gathered =
        gio::spawn_blocking(move || Gathered::gather(header, secrets, shot, lines, listening))
            .await
            .unwrap_or_else(|_| Gathered {
                log: String::new(),
                screenshot: None,
                conversation: Vec::new(),
                captures: recordings::dir(),
            });
    (facts, gathered)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn free_memory_is_read_in_megabytes() {
        let meminfo = "MemTotal:       32000000 kB\nMemFree:         1000000 kB\nMemAvailable:   20480000 kB\n";
        assert_eq!(available_mb(meminfo), Some(20_000));
        assert_eq!(available_mb("MemTotal: 1 kB\n"), None);
    }

    #[test]
    fn a_field_is_cut_to_the_servers_limit() {
        assert_eq!(cut("Intel Core Ultra 7 155H", 10), "Intel Core");
        assert_eq!(cut("é".repeat(70).as_str(), 64).chars().count(), 64);
    }
}
