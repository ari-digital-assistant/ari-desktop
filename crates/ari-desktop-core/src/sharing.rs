//! Sharing the recordings Ari keeps, to help train it, as on Android: each
//! kind off until switched on, and only what's recorded after. The engine
//! picks the clips and talks to heyari.dev (`ari_voice::contrib`); this keeps
//! the switches, the contributor code and how far each folder has been sent,
//! and decides when a run happens.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use ari_voice::contrib::{self, Category, Choices, ContribHost, DeleteOutcome, SweepOutcome};
use ari_voice::pipeline::LogLevel;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tracing::{debug, info, warn};
use uuid::Uuid;

use crate::ari::Ari;
use crate::i18n::gettext;
use crate::main_loop::background;
use crate::platform::Connection;
use crate::recordings;
use crate::settings::{Settings, Value};

/// Each kind's share switch, the keep switch it needs, and the category.
pub const KINDS: [Kind; 3] = [
    ("share-wake-audio", "keep-wake-audio", Category::Wake),
    (
        "share-false-wake-audio",
        "keep-false-wake-audio",
        Category::FalseTrigger,
    ),
    (
        "share-command-audio",
        "keep-command-audio",
        Category::Command,
    ),
];
/// The contributor code, empty until something is shared.
pub const CODE: &str = "contributor-code";
/// Whether anything has been shared under it.
pub const HAS_SHARED: &str = "has-shared-recordings";
const WATERMARKS: &str = "share-watermarks";

/// How often a run is due, as Android's, and how soon after a run the
/// network or the server let down.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(30 * 60);
/// How often Ari looks whether a run is due. Counted on the wall clock, so
/// time asleep counts towards the six hours.
const TICK: Duration = Duration::from_secs(15 * 60);
/// The first look after Ari starts.
const FIRST_TICK: Duration = Duration::from_secs(2 * 60);

pub type Kind = (&'static str, &'static str, Category);

fn choices(settings: &Settings, key: fn(&Kind) -> &'static str) -> Choices {
    let on = |category| {
        KINDS
            .iter()
            .any(|kind| kind.2 == category && settings.boolean(key(kind)))
    };
    Choices {
        wake: on(Category::Wake),
        false_trigger: on(Category::FalseTrigger),
        command: on(Category::Command),
        everything: false,
    }
}

fn kept(settings: &Settings) -> Choices {
    choices(settings, |kind| kind.1)
}

fn shared(settings: &Settings) -> Choices {
    choices(settings, |kind| kind.0)
}

fn only(category: Category) -> Choices {
    Choices {
        wake: category == Category::Wake,
        false_trigger: category == Category::FalseTrigger,
        command: category == Category::Command,
        everything: false,
    }
}

/// The contributor code, made the first time it's asked for: a random
/// UUID, lowercase, as Android's.
fn contributor_id(settings: &Settings) -> String {
    settings.chosen(CODE).unwrap_or_else(|| {
        let id = Uuid::new_v4().to_string();
        settings.set_string(CODE, &id);
        id
    })
}

fn set_watermark(settings: &Settings, dir_name: &str, stem: &str) {
    let mut marks = settings.strings(WATERMARKS);
    marks.insert(dir_name.to_string(), stem.to_string());
    settings.set(WATERMARKS, Value::Texts(marks));
}

fn log(level: LogLevel, message: &str) {
    match level {
        LogLevel::Warn => warn!(message, "sharing recordings"),
        LogLevel::Info => info!(message, "sharing recordings"),
        LogLevel::Debug => debug!(message, "sharing recordings"),
    }
}

/// What the engine keeps through Settings, on the main thread.
struct Stored<'a>(&'a Settings);

impl ContribHost for Stored<'_> {
    fn contributor_id(&self) -> String {
        contributor_id(self.0)
    }

    fn watermark(&self, dir_name: &str) -> Option<String> {
        self.0.strings(WATERMARKS).remove(dir_name)
    }

    fn set_watermark(&self, dir_name: &str, stem: &str) {
        set_watermark(self.0, dir_name, stem);
    }

    fn shared(&self) {
        self.0.set_boolean(HAS_SHARED, true);
    }

    fn log(&self, level: LogLevel, message: &str) {
        log(level, message);
    }
}

/// A change a run makes, for the main thread to keep.
enum Change {
    Watermark(String, String),
    Shared,
}

/// What the engine keeps, for a run off the main thread: read before it
/// starts, and each change sent back as it's made, so a run cut short still
/// keeps what it sent.
struct Running {
    id: String,
    watermarks: Mutex<HashMap<String, String>>,
    changes: UnboundedSender<Change>,
}

impl ContribHost for Running {
    fn contributor_id(&self) -> String {
        self.id.clone()
    }

    fn watermark(&self, dir_name: &str) -> Option<String> {
        self.watermarks
            .lock()
            .expect("watermarks lock poisoned")
            .get(dir_name)
            .cloned()
    }

    fn set_watermark(&self, dir_name: &str, stem: &str) {
        self.watermarks
            .lock()
            .expect("watermarks lock poisoned")
            .insert(dir_name.to_string(), stem.to_string());
        let _ = self
            .changes
            .send(Change::Watermark(dir_name.to_string(), stem.to_string()));
    }

    fn shared(&self) {
        let _ = self.changes.send(Change::Shared);
    }

    fn log(&self, level: LogLevel, message: &str) {
        log(level, message);
    }
}

/// Keep the switches in step and send what's shared now and then, for as
/// long as Ari runs.
pub fn follow(ari: &Rc<Ari>) {
    for (share, keep, category) in KINDS {
        // Sharing what isn't kept means nothing: stopping keeping a kind
        // stops sharing it.
        let settings = ari.settings.clone();
        ari.settings.on_change(keep, move || {
            if !settings.boolean(keep) {
                settings.set_boolean(share, false);
            }
        });
        // Only what's recorded from now on: what's there already is set
        // aside the moment sharing goes on, however it was switched on, a
        // backup's import included.
        let settings = ari.settings.clone();
        ari.settings.on_change(share, move || {
            if settings.boolean(share) {
                contrib::seal(&recordings::dir(), &only(category), &Stored(&settings));
                contributor_id(&settings);
            }
        });
    }

    let last = Rc::new(Cell::new(None::<(SystemTime, bool)>));
    let running = Rc::new(Cell::new(false));
    let weak = Rc::downgrade(ari);
    let tick = move || {
        if let Some(ari) = weak.upgrade() {
            run_if_due(&ari, &last, &running);
        }
    };
    ari.main_loop.every(FIRST_TICK, TICK, tick);
}

/// Send what's waiting, if something's shared, a run is due, the network
/// isn't metered and power saver is off: Android waits for Wi-Fi and a
/// battery that isn't low.
fn run_if_due(ari: &Ari, last: &Rc<Cell<Option<(SystemTime, bool)>>>, running: &Rc<Cell<bool>>) {
    let settings = &ari.settings;
    let share = shared(settings);
    if running.get() || share.is_empty() {
        return;
    }
    let due = last.get().is_none_or(|(at, retry)| {
        let wait = if retry { RETRY } else { EVERY };
        at.elapsed().unwrap_or(wait) >= wait
    });
    if !due || ari.system.connection() != Connection::Unmetered || ari.system.saving_power() {
        return;
    }
    running.set(true);
    let keep = kept(settings);
    let locale = ari.engine.language();
    let (changes, mut received) = unbounded_channel();
    let host = Running {
        id: contributor_id(settings),
        watermarks: Mutex::new(settings.strings(WATERMARKS)),
        changes,
    };
    let saving = settings.clone();
    ari.main_loop.spawn(async move {
        while let Some(change) = received.recv().await {
            match change {
                Change::Watermark(dir_name, stem) => set_watermark(&saving, &dir_name, &stem),
                Change::Shared => saving.set_boolean(HAS_SHARED, true),
            }
        }
    });
    let (last, running) = (last.clone(), running.clone());
    ari.main_loop.spawn(async move {
        let outcome =
            background(move || contrib::sweep(&recordings::dir(), &keep, &share, &locale, &host))
                .await;
        running.set(false);
        let retry = match outcome {
            Ok(SweepOutcome::Sent(clips)) => {
                info!(clips, "shared recordings");
                false
            }
            Ok(SweepOutcome::Idle) => false,
            Ok(SweepOutcome::Retry) => true,
            Err(_) => {
                warn!("sharing recordings panicked");
                false
            }
        };
        last.set(Some((SystemTime::now(), retry)));
    });
}

/// Whether `text` is a contributor code.
pub fn is_code(text: &str) -> bool {
    contrib::parse_contributor_code(text).is_some()
}

/// Share from now on under `code`, from a previous install.
pub fn use_code(settings: &Settings, code: &str) {
    if let Some(id) = contrib::parse_contributor_code(code) {
        settings.set_string(CODE, &id);
        // The whole point of an old code is what's out there under it.
        settings.set_boolean(HAS_SHARED, true);
    }
}

/// Have the server erase everything shared under the contributor code, then
/// switch sharing off. What to tell the user.
pub async fn delete_shared(settings: &Settings) -> String {
    let id = contributor_id(settings);
    let outcome = background(move || contrib::delete_all(&id))
        .await
        .unwrap_or_else(|_| DeleteOutcome::Failed("panicked".into()));
    match outcome {
        DeleteOutcome::Erased(files) => {
            info!(files, "erased the shared recordings");
            // The code and how far each folder went stay, as on Android:
            // switching sharing on again sends only what's new.
            for (share, ..) in KINDS {
                settings.set_boolean(share, false);
            }
            settings.set_boolean(HAS_SHARED, false);
            gettext("Your shared recordings have been deleted and sharing is now off.")
        }
        DeleteOutcome::Refused(reason) => reason,
        DeleteOutcome::Failed(error) => {
            warn!(error, "couldn't erase the shared recordings");
            gettext("Couldn't reach the server. Nothing was deleted. Try again when you're online.")
        }
    }
}
