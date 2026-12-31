//! Settings in a JSON file, for a system with no settings store of its own.
//! It holds what the user set, so a default that changes reaches everyone
//! who left it alone.

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::rc::Rc;

use serde_json::Value as Json;
use tracing::warn;

use crate::settings::{Store, Value, defaults};
use crate::store;

type Changed = Rc<dyn Fn(&str)>;

pub struct SettingsFile {
    path: PathBuf,
    defaults: HashMap<&'static str, Value>,
    /// Keys this version doesn't know stay, for the one that wrote them.
    set: RefCell<BTreeMap<String, Json>>,
    changed: RefCell<Vec<Changed>>,
}

impl SettingsFile {
    pub fn open(path: PathBuf) -> Self {
        Self {
            defaults: defaults().into_iter().collect(),
            set: RefCell::new(store::load(&path)),
            changed: RefCell::default(),
            path,
        }
    }

    fn default(&self, key: &str) -> &Value {
        self.defaults
            .get(key)
            .unwrap_or_else(|| panic!("no setting {key}"))
    }

    fn save(&self) {
        if let Err(error) = store::save(&self.path, &*self.set.borrow()) {
            warn!(%error, path = %self.path.display(), "couldn't save the settings");
        }
    }

    fn tell(&self, key: &str) {
        // Not borrowed while they run: one may change another setting.
        let changed = self.changed.borrow().clone();
        for changed in changed {
            changed(key);
        }
    }
}

impl Store for SettingsFile {
    fn get(&self, key: &str) -> Value {
        let default = self.default(key);
        let set = self.set.borrow().get(key).cloned();
        set.and_then(|set| {
            let read = read(default, set);
            if read.is_none() {
                warn!(key, "a setting of the wrong type, so its default is used");
            }
            read
        })
        .unwrap_or_else(|| default.clone())
    }

    fn set(&self, key: &str, value: Value) {
        if self.get(key) == value {
            return;
        }
        let json = serde_json::to_value(value).expect("a setting is plain data");
        self.set.borrow_mut().insert(key.to_string(), json);
        self.save();
        self.tell(key);
    }

    fn reset(&self, key: &str) {
        if self.set.borrow_mut().remove(key).is_some() {
            self.save();
            self.tell(key);
        }
    }

    fn on_change(&self, changed: Box<dyn Fn(&str)>) {
        self.changed.borrow_mut().push(changed.into());
    }
}

/// `json` as a setting of `default`'s type, or None when it's of another.
fn read(default: &Value, json: Json) -> Option<Value> {
    match default {
        Value::Switch(_) => serde_json::from_value(json).map(Value::Switch),
        Value::Number(_) => serde_json::from_value(json).map(Value::Number),
        Value::Text(_) => serde_json::from_value(json).map(Value::Text),
        Value::Numbers(_) => serde_json::from_value(json).map(Value::Numbers),
        Value::Switches(_) => serde_json::from_value(json).map(Value::Switches),
        Value::Texts(_) => serde_json::from_value(json).map(Value::Texts),
    }
    .ok()
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;
    use crate::settings::Settings;

    fn open() -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        (dir, path)
    }

    #[test]
    fn every_type_of_setting_is_there_after_a_restart() {
        let (_dir, path) = open();
        let set = [
            ("start-at-login", Value::Switch(false)),
            ("model-updates-checked-at", Value::Number(1_798_719_992)),
            ("personality", Value::Text("Like Zoë".into())),
            ("false-wakes", Value::Numbers(vec![1, 2])),
            (
                "music-services",
                Value::Switches([("spotify".to_string(), true)].into()),
            ),
            (
                "share-watermarks",
                Value::Texts([("wakes".to_string(), "a.wav".to_string())].into()),
            ),
        ];
        let file = SettingsFile::open(path.clone());
        for (key, value) in &set {
            file.set(key, value.clone());
        }
        let reopened = SettingsFile::open(path);
        for (key, value) in set {
            assert_eq!(reopened.get(key), value, "{key}");
        }
    }

    #[test]
    fn only_what_the_user_set_is_written() {
        let (_dir, path) = open();
        let file = SettingsFile::open(path.clone());
        assert_eq!(file.get("start-at-login"), Value::Switch(true));
        file.set("start-at-login", Value::Switch(true));
        assert!(!path.exists());
        file.set("wake-word", Value::Switch(true));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            r#"{"wake-word":true}"#
        );
        file.reset("wake-word");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "{}");
    }

    #[test]
    fn a_setting_from_a_newer_ari_is_kept_and_a_broken_one_ignored() {
        let (_dir, path) = open();
        std::fs::write(&path, r#"{"from-next-year":[1],"start-at-login":"yes"}"#).unwrap();
        let file = SettingsFile::open(path.clone());
        assert_eq!(file.get("start-at-login"), Value::Switch(true));
        file.set("wake-word", Value::Switch(true));
        let written = std::fs::read_to_string(&path).unwrap();
        assert!(written.contains(r#""from-next-year":[1]"#), "{written}");
    }

    #[test]
    fn a_change_is_told_once_and_one_may_make_another() {
        let (_dir, path) = open();
        let settings = Settings::new(SettingsFile::open(path));
        let told = Rc::new(Cell::new(0));
        let (counting, changing) = (told.clone(), settings.clone());
        settings.on_change("wake-word", move || {
            counting.set(counting.get() + 1);
            changing.set_boolean("barge-in", false);
        });
        settings.set_boolean("wake-word", true);
        settings.set_boolean("wake-word", true);
        assert_eq!(told.get(), 1);
        assert!(!settings.boolean("barge-in"));
    }
}
