//! Which of a skill's settings show, and what the ones it fills in itself
//! depend on.

use std::collections::HashMap;

use ari_runtime::settings::SettingField;

/// Whether `field` shows, as its `show_when` says, among `fields`.
pub fn shown(field: &SettingField, fields: &[SettingField]) -> bool {
    let Some(key) = &field.show_when_key else {
        return true;
    };
    value(key, fields).is_some_and(|v| field.show_when_equals.contains(&v))
}

/// The setting `key`'s saved value, or its default.
fn value(key: &str, fields: &[SettingField]) -> Option<String> {
    fields
        .iter()
        .find(|f| f.key == key)
        .and_then(|f| f.current_value.clone().or_else(|| f.default_value.clone()))
}

/// The values of the settings `field`'s query depends on, or `None` until
/// every one of them is filled in.
pub fn dependencies(
    field: &SettingField,
    fields: &[SettingField],
) -> Option<HashMap<String, String>> {
    if field.depends_on.is_empty() {
        return None;
    }
    field
        .depends_on
        .iter()
        .map(|key| {
            let value = value(key, fields).filter(|v| !v.trim().is_empty())?;
            Some((key.clone(), value))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(key: &str, current: Option<&str>, default: Option<&str>) -> SettingField {
        SettingField {
            key: key.into(),
            label: key.into(),
            field_type: "select".into(),
            required: false,
            default_value: default.map(Into::into),
            current_value: current.map(Into::into),
            options: Vec::new(),
            show_when_key: None,
            show_when_equals: Vec::new(),
            media_service: None,
            depends_on: Vec::new(),
            validate: false,
            help_text: None,
            collapsed_group: None,
            keyboard: None,
        }
    }

    fn gated(on: &str, equals: &[&str]) -> SettingField {
        SettingField {
            show_when_key: Some(on.into()),
            show_when_equals: equals.iter().map(|e| e.to_string()).collect(),
            ..field("gated", None, None)
        }
    }

    #[test]
    fn a_field_with_no_condition_is_shown() {
        let plain = field("tier", None, None);
        assert!(shown(&plain, std::slice::from_ref(&plain)));
    }

    #[test]
    fn a_condition_reads_the_current_value_first() {
        let gate = gated("mode", &["cloud"]);
        let fields = [field("mode", Some("cloud"), Some("local")), gate.clone()];
        assert!(shown(&gate, &fields));
        let fields = [field("mode", Some("local"), Some("cloud")), gate.clone()];
        assert!(!shown(&gate, &fields));
    }

    #[test]
    fn a_condition_falls_back_to_the_default() {
        let gate = gated("mode", &["cloud", "both"]);
        assert!(shown(
            &gate,
            &[field("mode", None, Some("both")), gate.clone()]
        ));
        assert!(!shown(&gate, &[field("mode", None, None), gate.clone()]));
    }

    fn depending(on: &[&str]) -> SettingField {
        SettingField {
            depends_on: on.iter().map(|k| k.to_string()).collect(),
            ..field("agent", None, None)
        }
    }

    #[test]
    fn a_query_gets_the_saved_values_or_defaults_it_depends_on() {
        let agent = depending(&["url", "token"]);
        let fields = [
            field("url", None, Some("http://ha.local:8123")),
            field("token", Some("••••••••"), None),
            field("room", Some("kitchen"), None),
            agent.clone(),
        ];
        let values = dependencies(&agent, &fields).expect("both are filled in");
        assert_eq!(
            values,
            HashMap::from([
                ("url".to_string(), "http://ha.local:8123".to_string()),
                ("token".to_string(), "••••••••".to_string()),
            ])
        );
    }

    #[test]
    fn a_query_waits_until_everything_it_depends_on_is_filled_in() {
        let agent = depending(&["url", "token"]);
        let blank = [
            field("url", Some("  "), None),
            field("token", Some("t"), None),
        ];
        assert_eq!(dependencies(&agent, &blank), None);
        let missing = [field("url", Some("http://ha.local"), None)];
        assert_eq!(dependencies(&agent, &missing), None);
    }

    #[test]
    fn a_field_that_depends_on_nothing_is_never_queried() {
        let alone = depending(&[]);
        assert_eq!(dependencies(&alone, std::slice::from_ref(&alone)), None);
    }
}
