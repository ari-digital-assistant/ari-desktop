//! The settings backup Settings exports and imports. The file is the engine's
//! (`ari_core::settings_backup`), the one Android writes, so a phone's backup
//! loads here and this computer's on a phone.
//!
//! Settings that mean the same on both go by Android's names. The desktop's
//! own go in as `desktop_` names, which Android passes over. Reading a file,
//! a shared setting it leaves out goes back to its default, as on Android; a
//! desktop setting it leaves out stays as it is, so a phone's file doesn't
//! wipe the CalDAV account or the map.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;

use ari_core::settings_backup::{self, Backup, BackupError, Origin, Setting, SkillKey};
use ari_voice::{stt_models, tts_voices, wake_model};
use tracing::warn;

use crate::ari::Ari;
use crate::i18n::gettext;
use crate::main_loop::background;
use crate::providers::LANGUAGES;
use crate::settings::{Settings, Value};
use crate::{llm_models, model_updates, speech_models, voices};

/// Desktop key and Android name, for settings that mean the same on both
/// and hold the same values.
const SHARED: [(&str, &str); 19] = [
    ("conversation-memory", "conversation_memory_enabled"),
    ("conversation-length", "conversation_length"),
    ("personality", "personality"),
    ("barge-in", "barge_in_enabled"),
    ("assistant", "active_assistant"),
    ("assistant-model", "active_llm_model"),
    ("ask-cloud-assistant", "handoff_enabled"),
    ("speech-model", "active_stt_model"),
    ("speech-server", "cloud_stt_endpoint"),
    ("speech-server-model", "cloud_stt_model"),
    ("tune-during-use", "tune_during_normal_use"),
    ("wake-speech-check", "wake_speech_check"),
    ("keep-false-wake-audio", "keep_false_trigger_audio"),
    ("keep-wake-audio", "keep_wake_audio"),
    ("keep-command-audio", "keep_utterance_audio"),
    ("share-wake-audio", "share_wake_audio"),
    ("share-false-wake-audio", "share_false_trigger_audio"),
    ("share-command-audio", "share_utterance_audio"),
    ("start-at-login", "start_on_boot"),
];

/// Settings only the desktop has, each under `desktop_` and its key.
const DESKTOP: [&str; 6] = [
    "voice",
    "search-engine",
    "maps",
    "caldav-server",
    "caldav-username",
    "wake-word",
];

/// The desktop's speech choices and Android's names for them.
const SPEECH_MODES: [(&str, &str); 3] = [
    ("on-device", "on_device"),
    ("openai", "openai"),
    ("self-hosted", "self_hosted"),
];

const SPEECH: (&str, &str) = ("speech-recognition", "stt_mode");
const LANGUAGE: (&str, &str) = ("language", "active_locale");
const WAKE_PHRASE: (&str, &str) = ("wake-phrase", "active_wake_word");
const SENSITIVITY: (&str, &str) = ("wake-sensitivity", "wake_word_sensitivity");
const FACTS: &str = "remembered_facts";
const MUSIC: (&str, &str) = ("music-services", "desktop_music_services");

/// A change reading a backup makes to a desktop setting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Change {
    Set(&'static str, Setting),
    Reset(&'static str),
}

fn desktop_name(key: &str) -> String {
    format!(
        "{}{}",
        settings_backup::COMPUTER_PREFIX,
        key.replace('-', "_")
    )
}

/// The backup of settings read through `get`, which gives each desktop key's
/// value, plus the remembered facts, the skills' settings that aren't
/// secret, and the installed skills.
fn collect(
    get: impl Fn(&str) -> Option<Setting>,
    music: &HashMap<String, bool>,
    facts: &[String],
    skill_values: &BTreeMap<String, BTreeMap<String, String>>,
    skills: Vec<String>,
) -> Backup {
    let switch = |key: &str| match get(key) {
        Some(Setting::Switch(on)) => Some(on),
        _ => None,
    };
    let mut settings = BTreeMap::new();
    for (key, name) in SHARED {
        if let Some(value) = get(key) {
            settings.insert(name.to_string(), value);
        }
    }
    for key in DESKTOP {
        if let Some(value) = get(key) {
            settings.insert(desktop_name(key), value);
        }
    }
    if let Some(Setting::Text(mode)) = get(SPEECH.0)
        && let Some((_, android)) = SPEECH_MODES.iter().find(|(ours, _)| *ours == mode)
    {
        settings.insert(SPEECH.1.into(), Setting::Text(android.to_string()));
    }
    for (key, name) in [LANGUAGE, WAKE_PHRASE] {
        if let Some(Setting::Text(value)) = get(key)
            && !value.is_empty()
        {
            settings.insert(name.into(), Setting::Text(value));
        }
    }
    if let Some(Setting::Text(level)) = get(SENSITIVITY.0) {
        let level = Setting::Text(level.to_ascii_uppercase());
        let phrase = match get(WAKE_PHRASE.0) {
            Some(Setting::Text(id)) if !id.is_empty() => id,
            _ => wake_model::default_model().id,
        };
        // Android keeps one per phrase, and reads the plain one for the rest.
        settings.insert(format!("{}_{phrase}", SENSITIVITY.1), level.clone());
        settings.insert(SENSITIVITY.1.into(), level);
    }
    if !facts.is_empty() {
        settings.insert(
            FACTS.into(),
            Setting::Text(serde_json::to_string(facts).unwrap_or_default()),
        );
    }
    if !music.is_empty() {
        let music: BTreeMap<_, _> = music.iter().collect();
        settings.insert(
            MUSIC.1.into(),
            Setting::Text(serde_json::to_string(&music).unwrap_or_default()),
        );
    }
    for (skill, values) in skill_values {
        for (key, value) in values {
            settings.insert(
                settings_backup::skill_setting_name(skill, key),
                Setting::Text(value.clone()),
            );
        }
    }
    Backup {
        settings,
        auto_update: switch(model_updates::ENABLED),
        auto_update_on_metered: switch(model_updates::ON_METERED),
        skills,
    }
}

/// What reading `backup` changes in the desktop's settings. Values the
/// desktop can't use, such as Android's system speech service, leave the
/// setting at its default.
fn changes(backup: &Backup) -> Vec<Change> {
    let text = |name: &str| match backup.settings.get(name) {
        Some(Setting::Text(text)) => Some(text.clone()),
        _ => None,
    };
    let mut changes = Vec::new();
    for (key, name) in SHARED {
        changes.push(match backup.settings.get(name) {
            Some(value) => Change::Set(key, value.clone()),
            None => Change::Reset(key),
        });
    }
    for key in DESKTOP {
        if let Some(value) = backup.settings.get(&desktop_name(key)) {
            changes.push(Change::Set(key, value.clone()));
        }
    }
    // The backup keeps these apart from the rest, and they stay as they are
    // when it leaves them out, as on Android.
    for (key, on) in [
        (model_updates::ENABLED, backup.auto_update),
        (model_updates::ON_METERED, backup.auto_update_on_metered),
    ] {
        if let Some(on) = on {
            changes.push(Change::Set(key, Setting::Switch(on)));
        }
    }
    let mode = text(SPEECH.1).and_then(|android| {
        SPEECH_MODES
            .iter()
            .find(|(_, theirs)| *theirs == android)
            .map(|(ours, _)| ours.to_string())
    });
    let language = text(LANGUAGE.1).filter(|code| LANGUAGES.contains(&code.as_str()));
    let phrase =
        text(WAKE_PHRASE.1).filter(|id| wake_model::all().iter().any(|model| model.id == *id));
    let phrase_id = phrase
        .clone()
        .unwrap_or_else(|| wake_model::default_model().id);
    let sensitivity = text(&format!("{}_{phrase_id}", SENSITIVITY.1))
        .or_else(|| text(SENSITIVITY.1))
        .map(|level| level.to_ascii_lowercase())
        .filter(|level| ["high", "medium", "low"].contains(&level.as_str()));
    for (key, value) in [
        (SPEECH.0, mode),
        (LANGUAGE.0, language),
        (WAKE_PHRASE.0, phrase),
        (SENSITIVITY.0, sensitivity),
    ] {
        changes.push(match value {
            Some(value) => Change::Set(key, Setting::Text(value)),
            None => Change::Reset(key),
        });
    }
    changes
}

/// The remembered facts in `backup`: none when it leaves them out, as on
/// Android.
fn facts(backup: &Backup) -> Vec<String> {
    match backup.settings.get(FACTS) {
        Some(Setting::Text(json)) => serde_json::from_str(json).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The music services switched on or off in `backup`, if it says.
fn music(backup: &Backup) -> Option<HashMap<String, bool>> {
    match backup.settings.get(MUSIC.1) {
        Some(Setting::Text(json)) => serde_json::from_str(json).ok(),
        _ => None,
    }
}

/// The settings of `skills` that name something on this computer: a
/// calendar or a task list. Blocking.
fn own_fields(ari: &Ari, skills: Vec<String>) -> impl FnOnce() -> HashSet<SkillKey> + Send + use<> {
    let registry = ari.engine.skills.clone();
    let locale = ari.engine.language();
    move || {
        skills
            .into_iter()
            .flat_map(|id| {
                let fields = registry
                    .get_skill_settings(&id, &locale)
                    .unwrap_or_default();
                fields
                    .into_iter()
                    .filter(|field| {
                        matches!(
                            field.field_type.as_str(),
                            "device_calendar" | "device_task_list"
                        )
                    })
                    .map(move |field| (id.clone(), field.key))
            })
            .collect()
    }
}

/// Start the downloads the imported settings need, as Android does: the
/// speech model when speech is recognised on this computer, the on-device
/// assistant's model when it answers, and Ari's voice. Their names.
fn start_downloads(ari: &Rc<Ari>) -> Vec<String> {
    let settings = &ari.settings;
    let language = ari.engine.language();
    let mut started = Vec::new();
    if settings.string("speech-recognition") == "on-device" {
        let model =
            stt_models::on_device_for(&language, settings.chosen("speech-model").as_deref());
        if !speech_models::downloaded(&model, &speech_models::dir(&model))
            && ari.download_of(model.id).is_none()
        {
            ari.download_speech(model);
            started.push(speech_models::describe(&model).0);
        }
    }
    if ari.engine.builtin_assistant() == Some(settings.string("assistant").as_str())
        && let Some(model) = settings
            .chosen("assistant-model")
            .and_then(|id| ari_core::llm_models::by_id(&id))
        && !llm_models::downloaded(&model)
        && ari.download_of(model.id).is_none()
    {
        ari.download_on_device_model(model);
        started.push(llm_models::name(&model));
    }
    if let Some(voice) = tts_voices::for_locale(&language, settings.chosen("voice").as_deref())
        && !voices::downloaded(&voice, &voices::dir(&voice))
        && ari.download_of(voice.id).is_none()
    {
        ari.download_voice(voice);
        started.push(voices::describe(&voice).0);
    }
    started
}

fn read(settings: &Settings, key: &str) -> Option<Setting> {
    match settings.get(key) {
        Value::Text(text) => Some(Setting::Text(text)),
        Value::Switch(on) => Some(Setting::Switch(on)),
        _ => None,
    }
}

fn write(settings: &Settings, change: Change) {
    let (key, value) = match change {
        Change::Set(key, Setting::Text(text)) => (key, Value::Text(text)),
        Change::Set(key, Setting::Switch(on)) => (key, Value::Switch(on)),
        Change::Reset(key) => return settings.reset(key),
    };
    // A file changed by hand can hold a value of the wrong type.
    if std::mem::discriminant(&settings.get(key)) == std::mem::discriminant(&value) {
        settings.set(key, value);
    } else {
        warn!(key, ?value, "a setting from the backup didn't take");
    }
}

/// What to call a backup made today.
pub fn file_name() -> String {
    settings_backup::file_name(&jiff::ZonedDateTime::now().date().to_string())
}

/// The file holding this computer's settings and the skills installed here.
pub async fn export(ari: &Rc<Ari>) -> String {
    let settings = &ari.settings;
    let registry = ari.engine.skills.clone();
    let skills = background(move || {
        registry
            .list_installed()
            .into_iter()
            .map(|skill| skill.id)
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    let language = ari.engine.language();
    let backup = collect(
        |key| match key {
            // Unpicked, it's the one recommended for Ari's language. Android
            // needs it by name: given an empty one, it has no model to use.
            "speech-model" => {
                let model = stt_models::on_device_for(&language, settings.chosen(key).as_deref());
                Some(Setting::Text(model.id.to_string()))
            }
            _ => read(settings, key),
        },
        &settings.switches(MUSIC.0),
        &ari.facts(),
        &ari.engine.settings.plain_values(),
        skills,
    );
    settings_backup::encode(&backup)
}

/// The backup in a file's `bytes`, or why there's none, in words for the
/// user.
pub fn parse(bytes: &[u8]) -> Result<Backup, String> {
    if bytes.len() > settings_backup::MAX_BYTES {
        return Err(unreadable());
    }
    settings_backup::parse(&String::from_utf8_lossy(bytes)).map_err(|error| match error {
        BackupError::NotAnExport => gettext("That file isn't an Ari settings export."),
        BackupError::FromNewerAri => {
            gettext("That file comes from a newer version of Ari. Update Ari, then try again.")
        }
    })
}

/// What to say of a file that can't be read.
pub fn unreadable() -> String {
    gettext("Couldn't read that file.")
}

/// Put `backup` in place of this computer's settings, installing its skills
/// and downloading the models it uses. What to tell the user about it.
pub async fn import(ari: &Rc<Ari>, backup: Backup) -> String {
    // Skills first: the settings name them.
    let registry = ari.engine.skills.clone();
    let wanted = backup.skills.clone();
    let not_installed = background(move || {
        let installed: Vec<String> = registry
            .list_installed()
            .into_iter()
            .map(|skill| skill.id)
            .collect();
        wanted
            .into_iter()
            .filter(|id| !installed.contains(id))
            .filter(|id| match registry.install_skill_by_id(id) {
                Ok(_) => false,
                Err(error) => {
                    warn!(%error, id, "a skill from the backup didn't install");
                    true
                }
            })
            .collect::<Vec<_>>()
    })
    .await
    .unwrap_or_default();
    for change in changes(&backup) {
        write(&ari.settings, change);
    }
    if let Some(music) = music(&backup) {
        ari.settings.set(MUSIC.0, Value::Switches(music));
    }
    ari.replace_facts(facts(&backup));
    let own = background(own_fields(ari, backup.skills.clone()))
        .await
        .unwrap_or_default();
    let current: Vec<_> = ari
        .engine
        .settings
        .plain_values()
        .into_iter()
        .flat_map(|(skill, values)| {
            values
                .into_iter()
                .map(move |(key, value)| (skill.clone(), key, value))
        })
        .collect();
    let skills = settings_backup::skill_changes(&backup, &current, &own, Origin::Computer);
    for (skill, key) in &skills.forget {
        if let Err(error) = ari.engine.settings.forget(skill, key) {
            warn!(
                error,
                skill, key, "a skill setting the backup leaves out stayed"
            );
        }
    }
    for (skill, key, value) in skills.set {
        if let Err(error) = ari.engine.settings.set(&skill, &key, &value, false).await {
            warn!(
                error,
                skill, key, "a skill setting from the backup didn't save"
            );
        }
    }
    if ari.engine.reload_skills().await.is_err() {
        warn!("loading the installed skills panicked");
    }
    let downloads = start_downloads(ari);

    let mut body = gettext(
        "API keys and sign-ins aren't in the file. Enter them again in each skill's settings.",
    );
    if !downloads.is_empty() {
        body.push_str("\n\n");
        body.push_str(
            &gettext("Downloading what they use: {}").replace("{}", &downloads.join(", ")),
        );
    }
    if !not_installed.is_empty() {
        body.push_str("\n\n");
        body.push_str(
            &gettext("These skills didn't install. Try them again from Skills: {}")
                .replace("{}", &not_installed.join(", ")),
        );
    }
    body
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::fake::InMemory;

    fn desktop(key: &str) -> Option<Setting> {
        Some(match key {
            "speech-recognition" => Setting::Text("self-hosted".into()),
            "wake-sensitivity" => Setting::Text("low".into()),
            "wake-phrase" => Setting::Text("ok_ari".into()),
            "language" => Setting::Text(String::new()),
            "conversation-memory" => Setting::Switch(false),
            "check-model-updates" => Setting::Switch(false),
            "caldav-server" => Setting::Text("https://nc.example".into()),
            _ => return None,
        })
    }

    #[test]
    fn the_desktop_writes_androids_names_and_values() {
        let skills = BTreeMap::from([(
            "dev.heyari.weather".to_string(),
            BTreeMap::from([("units".to_string(), "metric".to_string())]),
        )]);
        let backup = collect(
            desktop,
            &HashMap::new(),
            &["the cat is called Bob".to_string()],
            &skills,
            vec!["dev.heyari.weather".into()],
        );
        let get = |name: &str| backup.settings.get(name).cloned();
        assert_eq!(get("stt_mode"), Some(Setting::Text("self_hosted".into())));
        assert_eq!(
            get("conversation_memory_enabled"),
            Some(Setting::Switch(false))
        );
        assert_eq!(
            get("wake_word_sensitivity_ok_ari"),
            Some(Setting::Text("LOW".into()))
        );
        assert_eq!(
            get("active_wake_word"),
            Some(Setting::Text("ok_ari".into()))
        );
        assert_eq!(
            get("desktop_caldav_server"),
            Some(Setting::Text("https://nc.example".into()))
        );
        assert_eq!(
            get("assistant_config_dev.heyari.weather_units"),
            Some(Setting::Text("metric".into()))
        );
        assert_eq!(backup.auto_update, Some(false));
        assert_eq!(backup.auto_update_on_metered, None);
        // Following the system's language is the absence of one.
        assert_eq!(get("active_locale"), None);
        assert_eq!(facts(&backup), ["the cat is called Bob"]);
    }

    #[test]
    fn a_backup_reads_back_into_the_same_settings() {
        let backup = collect(desktop, &HashMap::new(), &[], &BTreeMap::new(), Vec::new());
        let changes = changes(&backup);
        assert!(changes.contains(&Change::Set(
            "speech-recognition",
            Setting::Text("self-hosted".into())
        )));
        assert!(changes.contains(&Change::Set(
            "wake-sensitivity",
            Setting::Text("low".into())
        )));
        assert!(changes.contains(&Change::Set(
            "caldav-server",
            Setting::Text("https://nc.example".into())
        )));
        assert!(changes.contains(&Change::Reset("language")));
        assert!(changes.contains(&Change::Set("check-model-updates", Setting::Switch(false))));
    }

    #[test]
    fn a_phones_backup_leaves_the_desktops_own_settings_alone() {
        let phone = settings_backup::parse(
            r#"{"format": "ari-settings", "version": 1, "settings": {
                "stt_mode": "system_service",
                "active_locale": "it",
                "wake_word_sensitivity": "HIGH",
                "pure_black": true
            }}"#,
        )
        .unwrap();
        let changes = changes(&phone);
        // Nothing for the desktop's own settings, set or reset.
        assert!(!changes.iter().any(|change| matches!(
            change,
            Change::Set("caldav-server", _) | Change::Reset("caldav-server")
        )));
        assert!(!changes.iter().any(|change| matches!(
            change,
            Change::Set("check-model-updates", _) | Change::Reset("check-model-updates")
        )));
        // Android's system speech service isn't the desktop's to have.
        assert!(changes.contains(&Change::Reset("speech-recognition")));
        assert!(changes.contains(&Change::Set("language", Setting::Text("it".into()))));
        assert!(changes.contains(&Change::Set(
            "wake-sensitivity",
            Setting::Text("high".into())
        )));
        // A shared setting the file leaves out goes back to its default.
        assert!(changes.contains(&Change::Reset("personality")));
    }

    #[test]
    fn a_value_of_the_wrong_type_leaves_the_setting_alone() {
        let settings = Settings::new(InMemory::new([("voice", Value::Text("alba".into()))]));
        write(&settings, Change::Set("voice", Setting::Switch(true)));
        assert_eq!(settings.string("voice"), "alba");
        write(
            &settings,
            Change::Set("voice", Setting::Text("jenny".into())),
        );
        assert_eq!(settings.string("voice"), "jenny");
        write(&settings, Change::Reset("voice"));
        assert_eq!(settings.string("voice"), "alba");
    }
}
