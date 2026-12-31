//! Newer versions of the speech and assistant models in use, as on Android's
//! Auto-update page: a daily look at each one's manifest, and a notification
//! when there's something new. Nothing downloads until it's asked for. What
//! counts as an update is the engine's (`ari_core::model_updates`).

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, SystemTime};

use ari_core::llm_models::{self as assistant_models, LlmModel};
use ari_core::model_manifest::ModelManifest;
use ari_core::model_updates::{self, UNKNOWN_VERSION};
use ari_voice::stt_models::{self, SttModel};
use tokio::sync::watch;
use tracing::info;

use crate::ari::Ari;
use crate::downloads::{self, Download, Fetch};
use crate::i18n::{gettext, ngettext};
use crate::main_loop::background;
use crate::platform::{Action, Connection, Notification, Place, Priority};
use crate::settings::Value;
use crate::{llm_models, now_ms, speech_models};

/// Whether Ari looks for updates, and whether on a metered connection too.
pub const ENABLED: &str = "check-model-updates";
pub const ON_METERED: &str = "check-model-updates-on-metered";
pub const CHECKED_AT: &str = "model-updates-checked-at";
/// By model id, the version the user chose not to have.
const SKIPPED: &str = "skipped-model-versions";
/// The updates the user knows of, as the engine's key. It changes whenever
/// what's pending does, which the page follows.
pub const TOLD: &str = "model-updates-told";
const NOTIFICATION: &str = "model-updates";

const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// How often Ari sees whether a look is due. Counted on the wall clock, so
/// time asleep counts towards the day.
const TICK: Duration = Duration::from_secs(15 * 60);
/// The first look after Ari starts.
const FIRST_TICK: Duration = Duration::from_secs(2 * 60);

/// A model that can have updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Model {
    Assistant(LlmModel),
    Speech(SttModel),
}

impl Model {
    pub fn id(&self) -> &'static str {
        match self {
            Model::Assistant(model) => model.id,
            Model::Speech(model) => model.id,
        }
    }

    pub fn name(&self) -> String {
        match self {
            Model::Assistant(model) => llm_models::name(model),
            Model::Speech(model) => speech_models::describe(model).0,
        }
    }

    /// The version downloaded, or None until a look says which it is.
    pub fn version(&self) -> Option<String> {
        Some(downloads::installed_version(&self.dir())).filter(|v| v != UNKNOWN_VERSION)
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

    pub fn download(self, ari: &Rc<Ari>) -> watch::Receiver<Download> {
        match self {
            Model::Assistant(model) => ari.download_on_device_model(model),
            Model::Speech(model) => ari.download_speech(model),
        }
    }
}

/// A model whose manifest had another version than the one installed.
#[derive(Debug, Clone)]
pub struct ModelUpdate {
    pub model: Model,
    pub manifest: ModelManifest,
}

/// The downloaded models Ari uses: the assistant's and the one that
/// recognises speech in Ari's language.
pub fn in_use(ari: &Ari) -> Vec<Model> {
    let speech = stt_models::on_device_for(
        &ari.engine.language(),
        ari.settings.chosen("speech-model").as_deref(),
    );
    assistant_models::by_id(&ari.settings.string("assistant-model"))
        .map(Model::Assistant)
        .into_iter()
        .chain([Model::Speech(speech)])
        .filter(Model::downloaded)
        .collect()
}

/// Whether the user chose not to have some version.
pub fn any_skipped(ari: &Ari) -> bool {
    !ari.settings.strings(SKIPPED).is_empty()
}

/// Leave out `update`, until the model has another.
pub fn skip(ari: &Ari, update: &ModelUpdate) {
    let id = update.model.id();
    ari.stop_download(id);
    let mut skipped = ari.settings.strings(SKIPPED);
    skipped.insert(id.to_string(), update.manifest.version.clone());
    ari.settings.set(SKIPPED, Value::Texts(skipped));
    told(ari);
}

/// Offer again the versions the user chose not to have.
pub fn forget_skipped(ari: &Ari) {
    ari.settings.reset(SKIPPED);
    told(ari);
}

/// What the last look found that still stands: for a model in use, not
/// installed since, and not skipped.
pub fn pending(ari: &Ari) -> Vec<ModelUpdate> {
    if !ari.settings.boolean(ENABLED) {
        return Vec::new();
    }
    let in_use = in_use(ari);
    let skipped = ari.settings.strings(SKIPPED);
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
    if pending.is_empty() {
        ari.system.withdraw(NOTIFICATION);
    }
    // Only when it changes: any setting written on a fresh install makes first
    // run take it for one already in use.
    let key = key(&pending);
    if ari.settings.string(TOLD) != key {
        ari.settings.set_string(TOLD, &key);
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
pub async fn check(ari: &Ari) -> Result<(), String> {
    let models = in_use(ari);
    if models.is_empty() {
        return Ok(());
    }
    let found = background(move || look(models))
        .await
        .map_err(|_| "looking for model updates panicked".to_string())??;
    *ari.model_updates.borrow_mut() = found;
    ari.settings.set_int64(CHECKED_AT, now_ms());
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
    ari.main_loop.every(FIRST_TICK, TICK, tick);
}

/// Look if a day has gone by, there's a connection the settings allow, and
/// power saver is off. One that fails is tried again at the next tick.
fn look_if_due(ari: &Rc<Ari>, last: &Rc<Cell<Option<SystemTime>>>) {
    let settings = &ari.settings;
    let due = last
        .get()
        .is_none_or(|at| at.elapsed().unwrap_or(EVERY) >= EVERY);
    let connected = match ari.system.connection() {
        Connection::Offline => false,
        Connection::Metered => settings.boolean(ON_METERED),
        Connection::Unmetered => true,
    };
    if !due || !settings.boolean(ENABLED) || !connected || ari.system.saving_power() {
        return;
    }
    let (looking, last) = (ari.clone(), last.clone());
    ari.main_loop.spawn(async move {
        match check(&looking).await {
            Ok(()) => {
                last.set(Some(SystemTime::now()));
                notify(&looking);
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
    if pending.is_empty() || key(&pending) == known {
        return;
    }
    let count = pending.len();
    ari.system.notify(
        Some(NOTIFICATION),
        Notification {
            title: gettext("Model Updates"),
            body: Some(
                ngettext(
                    "{} model can be updated.",
                    "{} models can be updated.",
                    count as u32,
                )
                .replace("{}", &count.to_string()),
            ),
            priority: Priority::Normal,
            buttons: vec![(gettext("Show Updates"), Action::Open(Place::ModelUpdates))],
            clicked: None,
        },
    );
}
