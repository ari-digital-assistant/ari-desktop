//! The user's settings, in GSettings: what the shared crate reads and sets
//! them through. The pages in Settings bind to the same object.

use std::collections::HashMap;

use ari_desktop_core::settings::{Store, Value};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use tracing::warn;

pub struct GSettings(pub gio::Settings);

impl Store for GSettings {
    fn get(&self, key: &str) -> Value {
        let value = self.0.value(key);
        read(&value).unwrap_or_else(|| {
            panic!(
                "the setting {key} has type {}, which Ari can't read",
                value.type_()
            )
        })
    }

    fn set(&self, key: &str, value: Value) {
        if let Err(error) = self.0.set_value(key, &variant(value)) {
            warn!(%error, key, "couldn't change a setting");
        }
    }

    fn reset(&self, key: &str) {
        self.0.reset(key);
    }

    fn on_change(&self, changed: Box<dyn Fn(&str)>) {
        self.0.connect_changed(None, move |_, key| changed(key));
    }
}

fn read(value: &glib::Variant) -> Option<Value> {
    Some(match value.type_().as_str() {
        "b" => Value::Switch(value.get()?),
        "x" => Value::Number(value.get()?),
        "s" => Value::Text(value.get()?),
        "ax" => Value::Numbers(value.get()?),
        "a{sb}" => Value::Switches(value.get::<HashMap<String, bool>>()?),
        "a{ss}" => Value::Texts(value.get::<HashMap<String, String>>()?),
        _ => return None,
    })
}

fn variant(value: Value) -> glib::Variant {
    match value {
        Value::Switch(on) => on.to_variant(),
        Value::Number(number) => number.to_variant(),
        Value::Text(text) => text.to_variant(),
        Value::Numbers(numbers) => numbers.to_variant(),
        Value::Switches(switches) => switches.to_variant(),
        Value::Texts(texts) => texts.to_variant(),
    }
}

#[cfg(test)]
mod tests {
    use ari_desktop_core::settings::defaults;

    use super::*;

    #[test]
    fn every_kind_of_setting_reads_back_as_it_was_set() {
        for value in [
            Value::Switch(true),
            Value::Number(-3),
            Value::Text("en_GB".into()),
            Value::Numbers(vec![1, 2]),
            Value::Switches(HashMap::from([("spotify".into(), true)])),
            Value::Texts(HashMap::from([("small".into(), "2026-12-01".into())])),
        ] {
            assert_eq!(read(&variant(value.clone())), Some(value));
        }
    }

    #[test]
    fn the_schema_and_the_shared_crate_have_the_same_settings() {
        let schema = include_str!("../../../packaging/gsettings/dev.heyari.Ari.gschema.xml");
        let between = |text: &str, from: &str, to: &str| {
            let (_, rest) = text.split_once(from).unwrap();
            rest.split_once(to).unwrap().0.to_string()
        };
        let in_schema: Vec<(String, Option<Value>)> = schema
            .split("<key ")
            .skip(1)
            .map(|key| {
                let kind = between(key, "type=\"", "\"");
                let default = between(key, "<default>", "</default>");
                let kind = glib::VariantTy::new(&kind).unwrap();
                let default = glib::Variant::parse(Some(kind), &default).unwrap();
                (between(key, "name=\"", "\""), read(&default))
            })
            .collect();
        let shared: Vec<(String, Option<Value>)> = defaults()
            .into_iter()
            .map(|(key, value)| (key.to_string(), Some(value)))
            .collect();
        assert_eq!(in_schema, shared);
    }
}
