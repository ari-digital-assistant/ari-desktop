//! Sharing the recordings Ari keeps, to help train it, as on Android: each
//! kind off until switched on, and only what's recorded after. The engine
//! picks the clips and talks to heyari.dev (`ari_voice::contrib`); this keeps
//! the switches, the contributor code and how far each folder has been sent,
//! decides when a run happens, and shows it all on Settings, Developer.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

use ari_voice::contrib::{self, Category, Choices, ContribHost, DeleteOutcome, SweepOutcome};
use ari_voice::pipeline::LogLevel;
use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tracing::{debug, info, warn};

use crate::ari::Ari;
use crate::preferences::on_setting_changed;
use crate::recordings;
use crate::settings::SettingsHost;

/// Each kind's share switch, the keep switch it needs, and the category.
const KINDS: [Kind; 3] = [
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
const CODE: &str = "contributor-code";
const HAS_SHARED: &str = "has-shared-recordings";
const WATERMARKS: &str = "share-watermarks";

/// How often a run is due, as Android's, and how soon after a run the
/// network or the server let down.
const EVERY: Duration = Duration::from_secs(6 * 60 * 60);
const RETRY: Duration = Duration::from_secs(30 * 60);
/// How often Ari looks whether a run is due. Counted on the wall clock, so
/// time asleep counts towards the six hours.
const TICK_SECONDS: u32 = 15 * 60;
/// The first look after Ari starts.
const FIRST_TICK_SECONDS: u32 = 2 * 60;

type Kind = (&'static str, &'static str, Category);

fn choices(settings: &gio::Settings, key: fn(&Kind) -> &'static str) -> Choices {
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

fn kept(settings: &gio::Settings) -> Choices {
    choices(settings, |kind| kind.1)
}

fn shared(settings: &gio::Settings) -> Choices {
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
fn contributor_id(settings: &gio::Settings) -> String {
    let id = settings.string(CODE);
    if !id.is_empty() {
        return id.to_string();
    }
    let id = glib::uuid_string_random().to_lowercase();
    let _ = settings.set_string(CODE, &id);
    id
}

fn watermarks(settings: &gio::Settings) -> HashMap<String, String> {
    settings.value(WATERMARKS).get().unwrap_or_default()
}

fn set_watermark(settings: &gio::Settings, dir_name: &str, stem: &str) {
    let mut marks = watermarks(settings);
    marks.insert(dir_name.to_string(), stem.to_string());
    let _ = settings.set_value(WATERMARKS, &marks.to_variant());
}

fn log(level: LogLevel, message: &str) {
    match level {
        LogLevel::Warn => warn!(message, "sharing recordings"),
        LogLevel::Info => info!(message, "sharing recordings"),
        LogLevel::Debug => debug!(message, "sharing recordings"),
    }
}

/// What the engine keeps through Settings, on the main thread.
struct Stored<'a>(&'a gio::Settings);

impl ContribHost for Stored<'_> {
    fn contributor_id(&self) -> String {
        contributor_id(self.0)
    }

    fn watermark(&self, dir_name: &str) -> Option<String> {
        watermarks(self.0).remove(dir_name)
    }

    fn set_watermark(&self, dir_name: &str, stem: &str) {
        set_watermark(self.0, dir_name, stem);
    }

    fn shared(&self) {
        let _ = self.0.set_boolean(HAS_SHARED, true);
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
    let settings = ari.settings.clone();
    for (share, keep, category) in KINDS {
        // Sharing what isn't kept means nothing: stopping keeping a kind
        // stops sharing it.
        settings.connect_changed(Some(keep), move |settings, keep| {
            if !settings.boolean(keep) {
                let _ = settings.set_boolean(share, false);
            }
        });
        // Only what's recorded from now on: what's there already is set
        // aside the moment sharing goes on, however it was switched on, a
        // backup's import included.
        settings.connect_changed(Some(share), move |settings, share| {
            if settings.boolean(share) {
                contrib::seal(&recordings::dir(), &only(category), &Stored(settings));
                contributor_id(settings);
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
    let first = tick.clone();
    glib::timeout_add_seconds_local_once(FIRST_TICK_SECONDS, first);
    glib::timeout_add_seconds_local(TICK_SECONDS, move || {
        tick();
        glib::ControlFlow::Continue
    });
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
    let network = gio::NetworkMonitor::default();
    if !due
        || !network.is_network_available()
        || network.is_network_metered()
        || gio::PowerProfileMonitor::get_default().is_power_saver_enabled()
    {
        return;
    }
    running.set(true);
    let keep = kept(settings);
    let locale = ari.engine.language();
    let (changes, mut received) = unbounded_channel();
    let host = Running {
        id: contributor_id(settings),
        watermarks: Mutex::new(watermarks(settings)),
        changes,
    };
    let saving = settings.clone();
    glib::spawn_future_local(async move {
        while let Some(change) = received.recv().await {
            match change {
                Change::Watermark(dir_name, stem) => set_watermark(&saving, &dir_name, &stem),
                Change::Shared => {
                    let _ = saving.set_boolean(HAS_SHARED, true);
                }
            }
        }
    });
    let (last, running) = (last.clone(), running.clone());
    glib::spawn_future_local(async move {
        let outcome = gio::spawn_blocking(move || {
            contrib::sweep(&recordings::dir(), &keep, &share, &locale, &host)
        })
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

/// Settings, Developer's sharing: why, what, the contributor code, and
/// deleting what's been shared.
pub fn groups(settings: &gio::Settings, host: &SettingsHost) -> Vec<adw::PreferencesGroup> {
    let why = adw::PreferencesGroup::builder()
        .title(gettext("Why Share?"))
        .description(gettext(
            "Ari's wake word was trained on a handful of voices in a handful of rooms. Recordings from real computers, real accents and real rooms are the only thing that will make it better at hearing people it has never heard.\n\nSharing is off by default and entirely optional. Ari works exactly the same with it off. Only the kinds you switch on are sent, never over a metered connection, and only recordings made after you agreed: nothing already on this computer is sent. They go to a private store under an anonymous code, with no account, no name and nothing tying them to your bug reports.\n\nRecordings can carry other people's voices and whatever was being said near your computer. Please only share what you would be comfortable with a stranger hearing.",
        ))
        .build();

    let what = adw::PreferencesGroup::builder()
        .title(gettext("What to Share"))
        .build();
    let needs_keep = gettext(
        "Ari isn't keeping these, so there's nothing to share. Switch on the matching Keep above first.",
    );
    for (key, keep, title) in [
        (KINDS[0].0, KINDS[0].1, gettext("Share Wakes")),
        (KINDS[1].0, KINDS[1].1, gettext("Share False Wakes")),
        (KINDS[2].0, KINDS[2].1, gettext("Share What You Say")),
    ] {
        let row = adw::SwitchRow::builder().title(title).build();
        settings.bind(key, &row, "active").build();
        let show = glib::clone!(
            #[weak]
            row,
            #[strong]
            needs_keep,
            move |settings: &gio::Settings| {
                let allowed = settings.boolean(keep);
                row.set_sensitive(allowed);
                row.set_subtitle(if allowed { "" } else { &needs_keep });
            }
        );
        show(settings);
        on_setting_changed(settings, keep, &row, show);
        what.add(&row);
    }

    let code = adw::PreferencesGroup::builder()
        .title(gettext("Your Contributor Code"))
        .description(gettext(
            "The only name attached to anything you share. Keep a copy somewhere safe: it's how you ask for your recordings to be deleted if you lose this computer or reinstall Ari.",
        ))
        .build();
    let code_row = adw::ActionRow::builder().css_classes(["monospace"]).build();
    let copy = gtk4::Button::builder()
        .label(gettext("Copy"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    code_row.add_suffix(&copy);
    code.add(&code_row);
    let restore = adw::ButtonRow::builder()
        .title(gettext("I Have a Code from a Previous Install"))
        .build();
    code.add(&restore);
    let delete = adw::ButtonRow::builder()
        .title(gettext("Delete My Shared Data"))
        .css_classes(["destructive-action"])
        .build();
    code.add(&delete);

    let show = glib::clone!(
        #[weak]
        code_row,
        #[weak]
        delete,
        move |settings: &gio::Settings| {
            let id = settings.string(CODE);
            code_row.set_title(&id);
            code_row.set_visible(!id.is_empty());
            delete.set_visible(settings.boolean(HAS_SHARED));
        }
    );
    show(settings);
    for key in [CODE, HAS_SHARED] {
        on_setting_changed(settings, key, &code, show.clone());
    }

    let copied = gettext("Contributor code copied");
    copy.connect_clicked(glib::clone!(
        #[weak]
        settings,
        #[strong]
        host,
        move |button| {
            button.clipboard().set_text(&settings.string(CODE));
            host.toast(&copied);
        }
    ));
    restore.connect_activated(glib::clone!(
        #[weak]
        settings,
        move |row| ask_for_code(&settings, row)
    ));
    delete.connect_activated(glib::clone!(
        #[weak]
        settings,
        #[strong]
        host,
        move |row| confirm_delete(&settings, &host, row)
    ));

    vec![why, what, code]
}

/// Take on a contributor code from before, so deleting reaches what was
/// sent under it.
fn ask_for_code(settings: &gio::Settings, parent: &impl IsA<gtk4::Widget>) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Enter Your Contributor Code")),
        Some(&gettext(
            "Paste the code you saved from a previous install. Ari will share under that code from now on, and Delete My Shared Data will reach the recordings you sent before.",
        )),
    );
    let entry = gtk4::Entry::builder().activates_default(true).build();
    let invalid = gtk4::Label::builder()
        .label(gettext("That doesn't look like a contributor code."))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["error", "caption"])
        .visible(false)
        .build();
    let extra = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    extra.append(&entry);
    extra.append(&invalid);
    dialog.set_extra_child(Some(&extra));
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("use", &gettext("Use This Code")),
    ]);
    dialog.set_response_appearance("use", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("use"));
    dialog.set_close_response("cancel");
    dialog.set_response_enabled("use", false);
    entry.connect_changed(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        invalid,
        move |entry| {
            let text = entry.text();
            let valid = contrib::parse_contributor_code(&text).is_some();
            dialog.set_response_enabled("use", valid);
            invalid.set_visible(!valid && !text.trim().is_empty());
        }
    ));
    dialog.connect_response(
        Some("use"),
        glib::clone!(
            #[weak]
            settings,
            #[weak]
            entry,
            move |_, _| {
                if let Some(id) = contrib::parse_contributor_code(&entry.text()) {
                    let _ = settings.set_string(CODE, &id);
                    // The whole point of an old code is what's out there
                    // under it.
                    let _ = settings.set_boolean(HAS_SHARED, true);
                }
            }
        ),
    );
    dialog.present(Some(parent));
}

/// Ask the server to erase everything shared under the contributor code,
/// then switch sharing off.
fn confirm_delete(settings: &gio::Settings, host: &SettingsHost, parent: &impl IsA<gtk4::Widget>) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Delete Your Shared Data?")),
        Some(&gettext(
            "Every recording you have shared will be erased, and sharing will be switched off. Recordings already used to train a model can't be taken back out of it. Nothing on this computer is touched.",
        )),
    );
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("delete", &gettext("Delete")),
    ]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    let (done, failed) = (
        gettext("Your shared recordings have been deleted and sharing is now off."),
        gettext("Couldn't reach the server. Nothing was deleted. Try again when you're online."),
    );
    dialog.connect_response(
        Some("delete"),
        glib::clone!(
            #[weak]
            settings,
            #[strong]
            host,
            move |_, _| {
                let id = contributor_id(&settings);
                let (done, failed) = (done.clone(), failed.clone());
                glib::spawn_future_local(glib::clone!(
                    #[strong]
                    settings,
                    #[strong]
                    host,
                    async move {
                        let outcome = gio::spawn_blocking(move || contrib::delete_all(&id))
                            .await
                            .unwrap_or_else(|_| DeleteOutcome::Failed("panicked".into()));
                        match outcome {
                            DeleteOutcome::Erased(files) => {
                                info!(files, "erased the shared recordings");
                                // The code and how far each folder went stay,
                                // as on Android: switching sharing on again
                                // sends only what's new.
                                for (share, ..) in KINDS {
                                    let _ = settings.set_boolean(share, false);
                                }
                                let _ = settings.set_boolean(HAS_SHARED, false);
                                host.toast(&done);
                            }
                            DeleteOutcome::Refused(reason) => host.toast(&reason),
                            DeleteOutcome::Failed(error) => {
                                warn!(error, "couldn't erase the shared recordings");
                                host.toast(&failed);
                            }
                        }
                    }
                ));
            }
        ),
    );
    dialog.present(Some(parent));
}
