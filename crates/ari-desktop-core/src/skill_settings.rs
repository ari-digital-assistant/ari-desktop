//! Skills' settings kept between runs. The engine's [`SettingsStore`] only
//! holds them in memory, so every value is written here too and put back at
//! start: plain ones in a JSON file, secrets (API keys) where the app keeps
//! them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use ari_runtime::settings::SettingsStore;
use ari_skill_loader::SettingWriter;
use tokio::runtime::Handle;
use tracing::{info, warn};

use crate::secrets::{Answer, Secrets, SkillSecret};
use crate::store;

/// skill id → key → value.
type Values = BTreeMap<String, BTreeMap<String, String>>;

pub struct SkillSettings {
    store: Arc<SettingsStore>,
    path: PathBuf,
    plain: Mutex<Values>,
    kept: Arc<dyn Secrets>,
    /// The skills and keys of the secrets kept.
    secrets: Mutex<BTreeSet<(String, String)>>,
    runtime: Handle,
}

impl SkillSettings {
    /// The plain values saved at `path`, put into `store` at once. Secrets
    /// follow with [`Self::load_secrets`]. `runtime` runs the calls to `kept`.
    pub fn open(
        store: Arc<SettingsStore>,
        path: PathBuf,
        kept: Arc<dyn Secrets>,
        runtime: Handle,
    ) -> Arc<Self> {
        let plain: Values = store::load(&path);
        for (skill, values) in &plain {
            for (key, value) in values {
                store.set(skill, key, value);
            }
        }
        Arc::new(Self {
            store,
            path,
            plain: Mutex::new(plain),
            kept,
            secrets: Mutex::default(),
            runtime,
        })
    }

    /// Every setting that isn't a secret, skill by skill, for a settings
    /// backup, which never holds a secret.
    pub fn plain_values(&self) -> Values {
        self.plain
            .lock()
            .expect("skill settings lock poisoned")
            .clone()
    }

    /// Every setting, secrets included, as skill, key and value: what a bug
    /// report's log must never show.
    pub fn every_value(&self) -> Vec<(String, String, String)> {
        let mut values: Vec<(String, String, String)> = self
            .plain_values()
            .into_iter()
            .flat_map(|(skill, keys)| {
                keys.into_iter()
                    .map(move |(key, value)| (skill.clone(), key, value))
            })
            .collect();
        let secrets = self
            .secrets
            .lock()
            .expect("skill settings lock poisoned")
            .clone();
        for (skill, key) in secrets {
            if let Some(value) = self.store.get_value(&skill, &key) {
                values.push((skill, key, value));
            }
        }
        values
    }

    /// The engine's store, for its rules about what's set.
    pub fn store(&self) -> &SettingsStore {
        &self.store
    }

    /// Put every secret kept into the engine's store.
    pub async fn load_secrets(&self) {
        let secrets = match self.runtime.spawn(self.kept.skill_secrets()).await {
            Ok(Ok(secrets)) => secrets,
            Ok(Err(error)) => {
                warn!(error, "couldn't read the skills' secrets");
                return;
            }
            Err(error) => {
                warn!(%error, "reading the skills' secrets stopped");
                return;
            }
        };
        for secret in &secrets {
            self.store.set(&secret.skill, &secret.key, &secret.value);
            self.note_secret(&secret.skill, &secret.key, true);
        }
        info!(count = secrets.len(), "skill secrets loaded");
    }

    /// `key` of skill `skill`, secret or not, once [`Self::load_secrets`] has
    /// run for the secrets.
    pub fn get(&self, skill: &str, key: &str) -> Option<String> {
        self.store.get_value(skill, key)
    }

    /// Set `key` of skill `skill` for the engine and keep it. An empty
    /// secret is forgotten.
    pub async fn set(
        &self,
        skill: &str,
        key: &str,
        value: &str,
        secret: bool,
    ) -> Result<(), String> {
        self.store.set(skill, key, value);
        if !secret {
            return self.keep_plain(skill, key, value);
        }
        self.runtime
            .spawn(self.keep_secret(skill, key, value))
            .await
            .map_err(|error| error.to_string())?
    }

    /// Forget plain setting `key` of skill `skill`, here and in the
    /// engine, so the skill falls back to its default.
    pub fn forget(&self, skill: &str, key: &str) -> Result<(), String> {
        self.store.remove(skill, key);
        let mut plain = self.plain.lock().expect("skill settings lock poisoned");
        if let Some(values) = plain.get_mut(skill) {
            values.remove(key);
            if values.is_empty() {
                plain.remove(skill);
            }
        }
        store::save(&self.path, &*plain).map_err(|error| error.to_string())
    }

    fn keep_plain(&self, skill: &str, key: &str, value: &str) -> Result<(), String> {
        let mut plain = self.plain.lock().expect("skill settings lock poisoned");
        plain
            .entry(skill.to_string())
            .or_default()
            .insert(key.to_string(), value.to_string());
        store::save(&self.path, &*plain).map_err(|error| error.to_string())
    }

    fn note_secret(&self, skill: &str, key: &str, kept: bool) {
        let mut secrets = self.secrets.lock().expect("skill settings lock poisoned");
        let entry = (skill.to_string(), key.to_string());
        if kept {
            secrets.insert(entry);
        } else {
            secrets.remove(&entry);
        }
    }

    fn keep_secret(&self, skill: &str, key: &str, value: &str) -> Answer<()> {
        self.note_secret(skill, key, !value.is_empty());
        self.kept.keep_skill_secret(SkillSecret {
            skill: skill.to_string(),
            key: key.to_string(),
            value: value.to_string(),
        })
    }
}

/// What a skill's `ari::setting_set` calls, on the engine's thread.
impl SettingWriter for SkillSettings {
    fn set_value(&self, skill_id: &str, key: &str, value: &str, is_secret: bool) -> bool {
        self.store.set(skill_id, key, value);
        let kept = if is_secret {
            self.runtime
                .block_on(self.keep_secret(skill_id, key, value))
        } else {
            self.keep_plain(skill_id, key, value)
        };
        if let Err(error) = &kept {
            warn!(%error, skill_id, key, "couldn't keep a skill's setting");
        }
        kept.is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::fake::InMemory;

    // Plain values only: no secret is kept, so no runtime runs.
    fn settings(dir: &tempfile::TempDir, store: Arc<SettingsStore>) -> Arc<SkillSettings> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap();
        SkillSettings::open(
            store,
            dir.path().join("skill-settings.json"),
            Arc::new(InMemory::default()),
            runtime.handle().clone(),
        )
    }

    #[test]
    fn a_plain_value_is_kept_and_back_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let first = Arc::new(SettingsStore::new());
        let kept = settings(&dir, first.clone());
        assert!(kept.set_value("dev.heyari.chatgpt", "tier", "smartest", false));
        assert_eq!(
            first.get_value("dev.heyari.chatgpt", "tier").as_deref(),
            Some("smartest")
        );

        let again = Arc::new(SettingsStore::new());
        settings(&dir, again.clone());
        assert_eq!(
            again.get_value("dev.heyari.chatgpt", "tier").as_deref(),
            Some("smartest")
        );
    }

    #[test]
    fn a_forgotten_value_is_gone_now_and_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(SettingsStore::new());
        let kept = settings(&dir, store.clone());
        kept.set_value("dev.heyari.weather", "units", "metric", false);
        kept.set_value("dev.heyari.weather", "city", "Valletta", false);
        kept.forget("dev.heyari.weather", "units").unwrap();
        assert_eq!(store.get_value("dev.heyari.weather", "units"), None);

        let again = Arc::new(SettingsStore::new());
        settings(&dir, again.clone());
        assert_eq!(again.get_value("dev.heyari.weather", "units"), None);
        assert_eq!(
            again.get_value("dev.heyari.weather", "city").as_deref(),
            Some("Valletta")
        );
    }

    #[test]
    fn a_changed_value_replaces_the_old_one() {
        let dir = tempfile::tempdir().unwrap();
        let kept = settings(&dir, Arc::new(SettingsStore::new()));
        kept.set_value("dev.heyari.chatgpt", "tier", "fast", false);
        kept.set_value("dev.heyari.chatgpt", "tier", "balanced", false);
        kept.set_value("dev.heyari.weather", "units", "metric", false);

        let again = Arc::new(SettingsStore::new());
        settings(&dir, again.clone());
        assert_eq!(
            again.get_value("dev.heyari.chatgpt", "tier").as_deref(),
            Some("balanced")
        );
        assert_eq!(
            again.get_value("dev.heyari.weather", "units").as_deref(),
            Some("metric")
        );
    }

    #[test]
    fn a_secret_is_kept_apart_from_the_plain_values_until_its_emptied() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let secrets = InMemory::default();
        let open = |store: &Arc<SettingsStore>| {
            SkillSettings::open(
                store.clone(),
                dir.path().join("skill-settings.json"),
                Arc::new(secrets.clone()),
                runtime.handle().clone(),
            )
        };
        let (skill, key) = ("dev.heyari.chatgpt", "api_key");
        let first = open(&Arc::new(SettingsStore::new()));
        runtime
            .block_on(first.set(skill, key, "sk-1", true))
            .unwrap();
        assert!(first.plain_values().is_empty());

        let store = Arc::new(SettingsStore::new());
        let again = open(&store);
        assert_eq!(store.get_value(skill, key), None);
        runtime.block_on(again.load_secrets());
        assert_eq!(store.get_value(skill, key).as_deref(), Some("sk-1"));
        assert_eq!(
            again.every_value(),
            [(skill.to_string(), key.to_string(), "sk-1".to_string())]
        );

        runtime.block_on(again.set(skill, key, "", true)).unwrap();
        assert!(secrets.skills.lock().unwrap().is_empty());
    }
}
