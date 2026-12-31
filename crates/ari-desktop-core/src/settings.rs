//! What the user set, kept by each app the way its system keeps settings.
//! Every key and its default are in [`defaults`]; asking for one as another
//! type is a mistake in Ari, and panics.

use std::collections::HashMap;
use std::rc::Rc;

use serde::Serialize;

/// How assistant answers should sound, in the user's words.
pub const PERSONALITY: &str = "personality";
/// Whether the user may talk over Ari in a conversation.
pub const BARGE_IN: &str = "barge-in";
/// Whether the on-device assistant offers to ask a cloud one.
pub const HANDOFF: &str = "ask-cloud-assistant";
/// First run's pick of a cloud assistant, until one is installed.
pub const CLOUD_PENDING: &str = "cloud-assistant-pending";

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Value {
    Switch(bool),
    Number(i64),
    Text(String),
    Numbers(Vec<i64>),
    Switches(HashMap<String, bool>),
    Texts(HashMap<String, String>),
}

/// Every setting, with its value until the user sets it.
pub fn defaults() -> Vec<(&'static str, Value)> {
    let text = |text: &str| Value::Text(text.to_string());
    vec![
        ("start-at-login", Value::Switch(true)),
        ("set-up", Value::Switch(false)),
        ("cloud-assistant-pending", Value::Switch(false)),
        ("language", text("")),
        ("conversation-memory", Value::Switch(true)),
        ("conversation-length", text("short")),
        ("wake-phrase", text("")),
        ("wake-speech-check", Value::Switch(true)),
        ("barge-in", Value::Switch(true)),
        ("personality", text("")),
        ("search-engine", text("duckduckgo")),
        ("maps", text("openstreetmap")),
        ("speech-recognition", text("on-device")),
        ("speech-model", text("")),
        ("speech-server", text("http://homeassistant.local:10300/v1")),
        ("speech-server-model", text("whisper-1")),
        ("voice", text("")),
        ("wake-word", Value::Switch(false)),
        ("wake-sensitivity", text("medium")),
        ("wake-ladder", text("")),
        ("tune-during-use", Value::Switch(false)),
        ("false-wakes", Value::Numbers(Vec::new())),
        ("false-wakes-offered-at", Value::Number(0)),
        ("wake-tightened-at", Value::Number(0)),
        ("wake-ladder-before-tightening", text("")),
        ("wake-sensitivity-before-tightening", text("low")),
        ("keep-false-wake-audio", Value::Switch(false)),
        ("keep-wake-audio", Value::Switch(false)),
        ("keep-command-audio", Value::Switch(false)),
        ("share-wake-audio", Value::Switch(false)),
        ("share-false-wake-audio", Value::Switch(false)),
        ("share-command-audio", Value::Switch(false)),
        ("contributor-code", text("")),
        ("has-shared-recordings", Value::Switch(false)),
        ("share-watermarks", Value::Texts(HashMap::new())),
        ("assistant", text("")),
        ("assistant-model", text("gemma4-e4b-q4")),
        ("ask-cloud-assistant", Value::Switch(false)),
        ("last-cloud-assistant", text("")),
        ("caldav-server", text("")),
        ("caldav-username", text("")),
        ("music-services", Value::Switches(HashMap::new())),
        ("check-model-updates", Value::Switch(true)),
        ("check-model-updates-on-metered", Value::Switch(false)),
        ("model-updates-checked-at", Value::Number(0)),
        ("model-updates-told", text("")),
        ("skipped-model-versions", Value::Texts(HashMap::new())),
        ("hide-installed-skills", Value::Switch(false)),
        ("whats-new-seen", text("")),
        ("bug-report-install-id", text("")),
        ("filed-bug-reports", text("")),
    ]
}

/// Where an app keeps settings.
pub trait Store {
    /// Setting `key`, or its default while the user hasn't set it.
    fn get(&self, key: &str) -> Value;
    fn set(&self, key: &str, value: Value);
    /// Put `key` back to its default.
    fn reset(&self, key: &str);
    /// Call `changed` with the key of every setting that changes, for as long
    /// as Ari runs.
    fn on_change(&self, changed: Box<dyn Fn(&str)>);
}

#[derive(Clone)]
pub struct Settings(Rc<dyn Store>);

impl Settings {
    pub fn new(store: impl Store + 'static) -> Self {
        Self(Rc::new(store))
    }

    pub fn get(&self, key: &str) -> Value {
        self.0.get(key)
    }

    pub fn boolean(&self, key: &str) -> bool {
        match self.0.get(key) {
            Value::Switch(on) => on,
            other => wrong(key, &other),
        }
    }

    pub fn int64(&self, key: &str) -> i64 {
        match self.0.get(key) {
            Value::Number(number) => number,
            other => wrong(key, &other),
        }
    }

    pub fn string(&self, key: &str) -> String {
        match self.0.get(key) {
            Value::Text(text) => text,
            other => wrong(key, &other),
        }
    }

    /// `key`'s text, or None when it's empty, which is how a choice nobody
    /// has made is kept.
    pub fn chosen(&self, key: &str) -> Option<String> {
        Some(self.string(key)).filter(|text| !text.is_empty())
    }

    pub fn numbers(&self, key: &str) -> Vec<i64> {
        match self.0.get(key) {
            Value::Numbers(numbers) => numbers,
            other => wrong(key, &other),
        }
    }

    pub fn switches(&self, key: &str) -> HashMap<String, bool> {
        match self.0.get(key) {
            Value::Switches(switches) => switches,
            other => wrong(key, &other),
        }
    }

    pub fn strings(&self, key: &str) -> HashMap<String, String> {
        match self.0.get(key) {
            Value::Texts(texts) => texts,
            other => wrong(key, &other),
        }
    }

    pub fn set(&self, key: &str, value: Value) {
        self.0.set(key, value);
    }

    pub fn set_boolean(&self, key: &str, on: bool) {
        self.set(key, Value::Switch(on));
    }

    pub fn set_int64(&self, key: &str, number: i64) {
        self.set(key, Value::Number(number));
    }

    pub fn set_string(&self, key: &str, text: &str) {
        self.set(key, Value::Text(text.to_string()));
    }

    pub fn reset(&self, key: &str) {
        self.0.reset(key);
    }

    /// Call `changed` with the key of every setting that changes.
    pub fn on_any_change(&self, changed: impl Fn(&str) + 'static) {
        self.0.on_change(Box::new(changed));
    }

    /// Call `changed` whenever `key` changes.
    pub fn on_change(&self, key: &'static str, changed: impl Fn() + 'static) {
        self.on_any_change(move |now| {
            if now == key {
                changed();
            }
        });
    }
}

fn wrong(key: &str, value: &Value) -> ! {
    panic!("the setting {key} isn't of the type asked for: {value:?}");
}

#[cfg(test)]
pub mod fake {
    use std::cell::RefCell;

    use super::*;

    type Changed = Rc<dyn Fn(&str)>;

    /// Settings kept in memory, from `defaults`.
    #[derive(Default)]
    pub struct InMemory {
        defaults: HashMap<String, Value>,
        set: RefCell<HashMap<String, Value>>,
        changed: RefCell<Vec<Changed>>,
    }

    impl InMemory {
        pub fn new(defaults: impl IntoIterator<Item = (&'static str, Value)>) -> Self {
            Self {
                defaults: defaults
                    .into_iter()
                    .map(|(key, value)| (key.to_string(), value))
                    .collect(),
                ..Self::default()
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

    impl Store for InMemory {
        fn get(&self, key: &str) -> Value {
            let set = self.set.borrow().get(key).cloned();
            set.or_else(|| self.defaults.get(key).cloned())
                .unwrap_or_else(|| panic!("no setting {key}"))
        }

        fn set(&self, key: &str, value: Value) {
            let before = self.get(key);
            self.set.borrow_mut().insert(key.to_string(), value.clone());
            if before != value {
                self.tell(key);
            }
        }

        fn reset(&self, key: &str) {
            self.set.borrow_mut().remove(key);
            self.tell(key);
        }

        fn on_change(&self, changed: Box<dyn Fn(&str)>) {
            self.changed.borrow_mut().push(changed.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::fake::InMemory;
    use super::*;

    #[test]
    fn a_choice_nobody_has_made_is_none() {
        let settings = Settings::new(InMemory::new([("voice", Value::Text(String::new()))]));
        assert_eq!(settings.chosen("voice"), None);
        settings.set_string("voice", "en_GB-alba");
        assert_eq!(settings.chosen("voice").as_deref(), Some("en_GB-alba"));
    }

    #[test]
    fn only_the_key_followed_calls_back() {
        let settings = Settings::new(InMemory::new([
            ("barge-in", Value::Switch(true)),
            ("wake-word", Value::Switch(true)),
        ]));
        let calls = Rc::new(Cell::new(0));
        let counting = calls.clone();
        settings.on_change("barge-in", move || counting.set(counting.get() + 1));
        settings.set_boolean("wake-word", false);
        assert_eq!(calls.get(), 0);
        settings.set_boolean("barge-in", false);
        assert_eq!(calls.get(), 1);
    }

    #[test]
    #[should_panic(expected = "the setting voice isn't of the type asked for")]
    fn the_wrong_type_is_a_mistake_in_ari() {
        Settings::new(InMemory::new([("voice", Value::Text(String::new()))])).boolean("voice");
    }
}
