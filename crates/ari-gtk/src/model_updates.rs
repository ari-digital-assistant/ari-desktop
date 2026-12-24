//! Newer versions of the speech and assistant models in use, as on Android's
//! Auto-update page: a daily look at each one's manifest, a notification when
//! there's something new, and the page to update from. Nothing downloads
//! until it's asked for. What counts as an update is the engine's
//! (`ari_core::model_updates`).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use ari_core::llm_models::{self as assistant_models, LlmModel};
use ari_core::model_manifest::ModelManifest;
use ari_core::model_updates::{self, UNKNOWN_VERSION};
use ari_voice::stt_models::{self, SttModel};
use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::watch;
use tracing::info;

use crate::ari::{Ari, Download};
use crate::cards::now_ms;
use crate::downloads::{self, Fetch};
use crate::preferences::{download_state, on_setting_changed};
use crate::settings::SettingsHost;
use crate::{chat, llm_models, speech_models};

/// Whether Ari looks for updates, and whether on a metered connection too.
pub const ENABLED: &str = "check-model-updates";
pub const ON_METERED: &str = "check-model-updates-on-metered";
const CHECKED_AT: &str = "model-updates-checked-at";
/// By model id, the version the user chose not to have.
const SKIPPED: &str = "skipped-model-versions";
/// The updates the user knows of, as the engine's key. It changes whenever
/// what's pending does, which the page follows.
const TOLD: &str = "model-updates-told";
const NOTIFICATION: &str = "model-updates";

const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// How often Ari sees whether a look is due. Counted on the wall clock, so
/// time asleep counts towards the day.
const TICK_SECONDS: u32 = 15 * 60;
/// The first look after Ari starts.
const FIRST_TICK_SECONDS: u32 = 2 * 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Model {
    Assistant(LlmModel),
    Speech(SttModel),
}

impl Model {
    fn id(&self) -> &'static str {
        match self {
            Model::Assistant(model) => model.id,
            Model::Speech(model) => model.id,
        }
    }

    fn name(&self) -> String {
        match self {
            Model::Assistant(model) => llm_models::name(model),
            Model::Speech(model) => speech_models::describe(model).0,
        }
    }

    fn dir(&self) -> PathBuf {
        match self {
            Model::Assistant(model) => llm_models::dir(model),
            Model::Speech(model) => speech_models::dir(model),
        }
    }

    fn downloaded(&self) -> bool {
        match self {
            Model::Assistant(model) => llm_models::downloaded(model),
            Model::Speech(model) => speech_models::downloaded(model, &self.dir()),
        }
    }

    fn manifest_url(&self) -> &'static str {
        match self {
            Model::Assistant(model) => model.manifest_url,
            Model::Speech(model) => model.manifest_url,
        }
    }

    fn fetches(&self, manifest: &ModelManifest) -> Vec<Fetch> {
        match self {
            Model::Assistant(model) => llm_models::fetches(model, manifest),
            Model::Speech(_) => speech_models::fetches(manifest),
        }
    }

    fn download(self, ari: &Rc<Ari>) -> watch::Receiver<Download> {
        match self {
            Model::Assistant(model) => ari.download_on_device_model(model),
            Model::Speech(model) => ari.download_speech(model),
        }
    }
}

/// A model whose manifest had another version than the one installed.
#[derive(Debug, Clone)]
pub struct ModelUpdate {
    model: Model,
    manifest: ModelManifest,
}

/// The downloaded models Ari uses: the assistant's and the one that
/// recognises speech in Ari's language.
fn in_use(ari: &Ari) -> Vec<Model> {
    let picked = ari.settings.string("speech-model");
    let speech = stt_models::on_device_for(
        &ari.engine.language(),
        Some(picked.as_str()).filter(|p| !p.is_empty()),
    );
    assistant_models::by_id(&ari.settings.string("assistant-model"))
        .map(Model::Assistant)
        .into_iter()
        .chain([Model::Speech(speech)])
        .filter(Model::downloaded)
        .collect()
}

fn skipped(settings: &gio::Settings) -> HashMap<String, String> {
    settings.value(SKIPPED).get().unwrap_or_default()
}

/// What the last look found that still stands: for a model in use, not
/// installed since, and not skipped.
fn pending(ari: &Ari) -> Vec<ModelUpdate> {
    if !ari.settings.boolean(ENABLED) {
        return Vec::new();
    }
    let in_use = in_use(ari);
    let skipped = skipped(&ari.settings);
    ari.model_updates
        .borrow()
        .iter()
        .filter(|update| in_use.contains(&update.model))
        .filter(|update| {
            model_updates::is_update(
                &update.manifest.version,
                &downloads::installed_version(&update.model.dir()),
                skipped.get(update.model.id()).map(String::as_str),
            )
        })
        .cloned()
        .collect()
}

/// The user knows of what's pending now: no notification mentions it again.
pub fn told(ari: &Ari) {
    let pending = pending(ari);
    if pending.is_empty()
        && let Some(app) = gio::Application::default()
    {
        app.withdraw_notification(NOTIFICATION);
    }
    // Only when it changes: any setting written on a fresh install makes first
    // run take it for one already in use.
    let key = key(&pending);
    if ari.settings.string(TOLD) != key {
        let _ = ari.settings.set_string(TOLD, &key);
    }
}

fn key(pending: &[ModelUpdate]) -> String {
    model_updates::pending_key(
        pending
            .iter()
            .map(|update| (update.model.id(), update.manifest.version.as_str())),
    )
}

/// Look for updates to the models in use.
async fn check(ari: &Ari) -> Result<(), String> {
    let models = in_use(ari);
    if models.is_empty() {
        return Ok(());
    }
    let found = gio::spawn_blocking(move || look(models))
        .await
        .map_err(|_| "looking for model updates panicked".to_string())??;
    *ari.model_updates.borrow_mut() = found;
    let _ = ari.settings.set_int64(CHECKED_AT, now_ms());
    Ok(())
}

/// Those of `models` whose manifest has another version. Blocking.
fn look(models: Vec<Model>) -> Result<Vec<ModelUpdate>, String> {
    let client = downloads::client()?;
    let mut found = Vec::new();
    for model in models {
        let manifest = downloads::manifest(&client, model.manifest_url())?;
        let installed =
            downloads::identify(&model.dir(), &manifest.version, &model.fetches(&manifest))?;
        if model_updates::is_update(&manifest.version, &installed, None) {
            info!(
                model = model.id(),
                installed,
                available = manifest.version,
                "a model has an update"
            );
            found.push(ModelUpdate { model, manifest });
        }
    }
    Ok(found)
}

/// Look for updates soon after Ari starts and daily from then, while the
/// setting is on.
pub fn follow(ari: &Rc<Ari>) {
    let last: Rc<Cell<Option<SystemTime>>> = Rc::default();
    let weak = Rc::downgrade(ari);
    let tick = move || {
        if let Some(ari) = weak.upgrade() {
            look_if_due(&ari, &last);
        }
    };
    glib::timeout_add_seconds_local_once(FIRST_TICK_SECONDS, tick.clone());
    glib::timeout_add_seconds_local(TICK_SECONDS, move || {
        tick();
        glib::ControlFlow::Continue
    });
}

/// Look if a day has gone by, there's a connection the settings allow, and
/// power saver is off. One that fails is tried again at the next tick.
fn look_if_due(ari: &Rc<Ari>, last: &Rc<Cell<Option<SystemTime>>>) {
    let settings = &ari.settings;
    let due = last
        .get()
        .is_none_or(|at| at.elapsed().unwrap_or(EVERY) >= EVERY);
    let network = gio::NetworkMonitor::default();
    if !due
        || !settings.boolean(ENABLED)
        || !network.is_network_available()
        || (network.is_network_metered() && !settings.boolean(ON_METERED))
        || gio::PowerProfileMonitor::get_default().is_power_saver_enabled()
    {
        return;
    }
    let (ari, last) = (ari.clone(), last.clone());
    glib::spawn_future_local(async move {
        match check(&ari).await {
            Ok(()) => {
                last.set(Some(SystemTime::now()));
                notify(&ari);
            }
            Err(error) => info!(error, "couldn't check for model updates"),
        }
    });
}

/// Say what's pending, unless the user already knows of it.
fn notify(ari: &Ari) {
    let pending = pending(ari);
    let known = ari.settings.string(TOLD);
    told(ari);
    let Some(app) =
        gio::Application::default().filter(|_| !pending.is_empty() && key(&pending) != known)
    else {
        return;
    };
    let count = pending.len();
    let notification = gio::Notification::new(&gettext("Model Updates"));
    notification.set_body(Some(
        &ngettext(
            "{} model can be updated.",
            "{} models can be updated.",
            count as u32,
        )
        .replace("{}", &count.to_string()),
    ));
    // A button rather than a click action, as for skill updates.
    notification.add_button(&gettext("Show Updates"), "app.show-model-updates");
    app.send_notification(Some(NOTIFICATION), &notification);
}

/// The Auto-Update page: whether to look, what can be updated, and the
/// models in use with their versions.
pub fn page(ari: &Rc<Ari>, host: &SettingsHost) -> adw::PreferencesPage {
    let settings = &ari.settings;
    let look = adw::PreferencesGroup::new();
    let enabled = adw::SwitchRow::builder()
        .title(gettext("Look for Model Updates"))
        .subtitle(gettext(
            "Once a day, Ari looks for newer versions of the speech and assistant models it uses. A notification tells you, and nothing downloads until you say so.",
        ))
        .build();
    settings.bind(ENABLED, &enabled, "active").build();
    let metered = adw::SwitchRow::builder()
        .title(gettext("Use Metered Connections"))
        .subtitle(gettext(
            "Leave this off to look only when the connection isn't metered.",
        ))
        .build();
    settings.bind(ON_METERED, &metered, "active").build();
    settings.bind(ENABLED, &metered, "sensitive").get().build();
    let checked = adw::ActionRow::builder()
        .title(gettext("Last Checked"))
        .build();
    let check_now = gtk4::Button::builder()
        .label(gettext("Check Now"))
        .valign(gtk4::Align::Center)
        .build();
    checked.add_suffix(&check_now);
    look.add(&enabled);
    look.add(&metered);
    look.add(&checked);

    let updates = adw::PreferencesGroup::builder()
        .title(gettext("Available Updates"))
        .build();
    let models = adw::PreferencesGroup::builder()
        .title(gettext("Models in Use"))
        .build();
    let skips = adw::PreferencesGroup::new();
    let reset = adw::ButtonRow::builder()
        .title(gettext("Reset Skipped Versions"))
        .build();
    reset.connect_activated(glib::clone!(
        #[weak]
        ari,
        move |_| {
            ari.settings.reset(SKIPPED);
            told(&ari);
        }
    ));
    skips.add(&reset);

    let page = adw::PreferencesPage::new();
    for group in [&look, &updates, &models, &skips] {
        page.add(group);
    }

    let rows: Rc<RefCell<Vec<(adw::PreferencesGroup, adw::ActionRow)>>> = Rc::default();
    let show = Rc::new(glib::clone!(
        #[weak]
        ari,
        #[weak]
        checked,
        #[weak]
        check_now,
        #[weak]
        updates,
        #[weak]
        models,
        #[weak]
        skips,
        move || {
            for (group, row) in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let add = |group: &adw::PreferencesGroup, row: adw::ActionRow| {
                group.add(&row);
                rows.borrow_mut().push((group.clone(), row));
            };
            let pending = pending(&ari);
            updates.set_visible(!pending.is_empty());
            for update in &pending {
                add(&updates, update_row(&ari, update));
            }
            let in_use = in_use(&ari);
            check_now.set_sensitive(ari.settings.boolean(ENABLED) && !in_use.is_empty());
            if in_use.is_empty() {
                add(&models, no_models_row());
            }
            for model in &in_use {
                add(&models, model_row(model));
            }
            skips.set_visible(!skipped(&ari.settings).is_empty());
            checked.set_subtitle(&last_checked(&ari.settings));
        }
    ));
    show();
    on_setting_changed(
        settings,
        ENABLED,
        &page,
        glib::clone!(
            #[weak]
            ari,
            #[strong]
            show,
            move |_| {
                told(&ari);
                show();
            }
        ),
    );
    for key in [TOLD, CHECKED_AT] {
        let show = show.clone();
        on_setting_changed(settings, key, &page, move |_| show());
    }
    // Worded out here: xgettext doesn't look inside glib::clone!.
    let (label, checking) = (gettext("Check Now"), gettext("Checking…"));
    let up_to_date = gettext("Your models are up to date");
    let failed = gettext("Couldn't check for updates. Check your connection and try again.");
    check_now.connect_clicked(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        move |button| {
            button.set_sensitive(false);
            button.set_label(&checking);
            let (label, up_to_date, failed) = (label.clone(), up_to_date.clone(), failed.clone());
            let host = host.clone();
            glib::spawn_future_local(glib::clone!(
                #[weak]
                button,
                async move {
                    match check(&ari).await {
                        Ok(()) => {
                            told(&ari);
                            if pending(&ari).is_empty() {
                                host.toast(&up_to_date);
                            }
                        }
                        Err(error) => {
                            info!(error, "couldn't check for model updates");
                            host.toast(&failed);
                        }
                    }
                    button.set_label(&label);
                    button.set_sensitive(true);
                }
            ));
        }
    ));
    page
}

fn last_checked(settings: &gio::Settings) -> String {
    match settings.int64(CHECKED_AT) {
        0 => gettext("Never"),
        at => chat::ago(at),
    }
}

/// An update to have or to skip.
fn update_row(ari: &Rc<Ari>, update: &ModelUpdate) -> adw::ActionRow {
    let ModelUpdate { model, manifest } = update;
    let model = *model;
    let installed = downloads::installed_version(&model.dir());
    let versions = if installed == UNKNOWN_VERSION {
        manifest.version.clone()
    } else {
        format!("{installed} → {}", manifest.version)
    };
    let size = glib::format_size(manifest.total_size_bytes());
    let released = manifest
        .released_at
        .as_deref()
        .and_then(|at| glib::DateTime::from_iso8601(at, None).ok())
        .and_then(|at| at.to_local().ok()?.format("%x").ok());
    let about = match released {
        Some(date) => gettext("{size}, released {date}")
            .replace("{size}", &size)
            .replace("{date}", &date),
        None => size.to_string(),
    };
    let row = adw::ActionRow::builder()
        .title(model.name())
        .subtitle(format!("{versions}\n{about}"))
        .build();
    let skip = gtk4::Button::builder()
        .label(gettext("Skip This Version"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let version = manifest.version.clone();
    skip.connect_clicked(glib::clone!(
        #[weak]
        ari,
        move |_| {
            ari.stop_download(model.id());
            let mut skipped = skipped(&ari.settings);
            skipped.insert(model.id().to_string(), version.clone());
            let _ = ari.settings.set_value(SKIPPED, &skipped.to_variant());
            told(&ari);
        }
    ));
    row.add_suffix(&skip);
    row.add_suffix(&download_state(
        ari,
        model.id(),
        false,
        gettext("Update"),
        None,
        None,
        move |ari| model.download(ari),
    ));
    row
}

fn model_row(model: &Model) -> adw::ActionRow {
    let version = downloads::installed_version(&model.dir());
    let subtitle = if version == UNKNOWN_VERSION {
        gettext("Version not known until Ari checks")
    } else {
        gettext("Version {}").replace("{}", &version)
    };
    adw::ActionRow::builder()
        .title(model.name())
        .subtitle(subtitle)
        .build()
}

fn no_models_row() -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(gettext("No models downloaded yet"))
        .css_classes(["dim-label"])
        .build()
}
