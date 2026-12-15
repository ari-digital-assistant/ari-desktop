//! A skill's settings as rows to edit, for the skill's page and the
//! assistant's: text, secrets, choices, choices the skill fetches, buttons
//! that run the skill's actions, and a calendar or task list on the calendar
//! account. A field the skill can check gets a row saying whether it works.

use std::collections::HashMap;
use std::rc::Rc;

use ari_runtime::settings::SettingField;
use gettextrs::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ari::Ari;

/// What a row does once its value is kept: show what went wrong, or redraw
/// the fields, since a choice can show or hide another. `said` shows what
/// a skill's settings action answered.
pub struct Changed {
    pub failed: Box<dyn Fn(String)>,
    pub saved: Box<dyn Fn()>,
    pub said: Box<dyn Fn(String)>,
}

/// The rows for `fields` of skill `skill`, leaving out any whose `show_when`
/// doesn't hold.
pub fn rows(
    ari: &Rc<Ari>,
    skill: &str,
    fields: &[SettingField],
    changed: Rc<Changed>,
) -> Vec<gtk4::Widget> {
    placed_rows(ari, skill, fields, changed)
        .into_iter()
        .map(|(_, row)| row)
        .collect()
}

/// [`rows`], each with the music service its field belongs to, if any, for
/// a page that shows those with the service.
pub fn placed_rows(
    ari: &Rc<Ari>,
    skill: &str,
    fields: &[SettingField],
    changed: Rc<Changed>,
) -> Vec<(Option<String>, gtk4::Widget)> {
    fields
        .iter()
        .filter(|field| shown(field, fields))
        .flat_map(|field| {
            let mut rows = vec![row(ari, skill, field, fields, changed.clone())];
            // A dropdown the skill fills already shows how its query went.
            if field.validate
                && field.field_type != "dynamic_select"
                && let Some(values) = dependencies(field, fields)
            {
                rows.push(verdict(ari, skill, field, values));
            }
            rows.into_iter()
                .map(|row| (field.media_service.clone(), row))
        })
        .collect()
}

fn shown(field: &SettingField, fields: &[SettingField]) -> bool {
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
fn dependencies(field: &SettingField, fields: &[SettingField]) -> Option<HashMap<String, String>> {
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

fn row(
    ari: &Rc<Ari>,
    skill: &str,
    field: &SettingField,
    fields: &[SettingField],
    changed: Rc<Changed>,
) -> gtk4::Widget {
    let keep = {
        let (ari, skill, key) = (ari.clone(), skill.to_string(), field.key.clone());
        let changed = changed.clone();
        let secret = field.field_type == "secret";
        move |value: String| {
            let (ari, skill, key, changed) =
                (ari.clone(), skill.clone(), key.clone(), changed.clone());
            glib::spawn_future_local(async move {
                match ari.engine.settings.set(&skill, &key, &value, secret).await {
                    Ok(()) => (changed.saved)(),
                    Err(error) => (changed.failed)(error),
                }
            });
        }
    };
    match field.field_type.as_str() {
        "text" => {
            let entry = adw::EntryRow::builder()
                .title(&field.label)
                .text(field.current_value.as_deref().unwrap_or_default())
                .show_apply_button(true)
                .build();
            entry.connect_apply(move |entry| keep(entry.text().to_string()));
            with_help(entry.upcast(), field)
        }
        "secret" => {
            let entry = adw::PasswordEntryRow::builder().title(&field.label).build();
            // A saved secret is never handed out: the engine gives bullets in
            // its place, which show as dots here.
            let saved = field.current_value.clone().unwrap_or_default();
            entry.set_text(&saved);
            // After the text is set, so the dots don't count as an edit.
            entry.set_show_apply_button(true);
            if !saved.is_empty() {
                // Typing or pasting into the dots replaces them.
                let saved = saved.clone();
                entry.connect_changed(move |entry| {
                    let text = entry.text();
                    if text != saved && text.contains(saved.as_str()) {
                        entry.set_text(&text.replace(saved.as_str(), ""));
                        entry.set_position(-1);
                    }
                });
            }
            entry.connect_apply(move |entry| {
                let text = entry.text();
                if text != saved {
                    keep(text.to_string());
                }
            });
            with_help(entry.upcast(), field)
        }
        "select" => {
            let labels: Vec<&str> = field.options.iter().map(|o| o.label.as_str()).collect();
            let chosen = field
                .current_value
                .as_ref()
                .or(field.default_value.as_ref())
                .and_then(|value| field.options.iter().position(|o| &o.value == value));
            let combo = adw::ComboRow::builder()
                .title(&field.label)
                .model(&gtk4::StringList::new(&labels))
                .build();
            if let Some(subtitle) = &field.help_text {
                combo.set_subtitle(subtitle);
            }
            whole_labels(&combo);
            combo.set_selected(chosen.map_or(gtk4::INVALID_LIST_POSITION, |i| i as u32));
            let values: Vec<String> = field.options.iter().map(|o| o.value.clone()).collect();
            combo.connect_selected_notify(move |combo| {
                if let Some(value) = values.get(combo.selected() as usize) {
                    keep(value.clone());
                }
            });
            combo.upcast()
        }
        "action" => {
            let button = adw::ButtonRow::builder().title(&field.label).build();
            // Added to the row's own classes: setting them would drop those.
            button.add_css_class("suggested-action");
            // The skill reads its other settings during the action, such as
            // the server address it signs in to. Saved secrets arrive as
            // bullets, which the engine swaps for the real ones.
            let values: HashMap<String, String> = fields
                .iter()
                .filter_map(|f| {
                    let value = f
                        .current_value
                        .clone()
                        .or_else(|| f.default_value.clone())?;
                    Some((f.key.clone(), value))
                })
                .collect();
            let (ari, skill, action) = (ari.clone(), skill.to_string(), field.key.clone());
            let failed = gettext("That didn't work. Try again.");
            button.connect_activated(move |button| {
                button.set_sensitive(false);
                let (ari, skill, action, values, changed, failed) = (
                    ari.clone(),
                    skill.clone(),
                    action.clone(),
                    values.clone(),
                    changed.clone(),
                    failed.clone(),
                );
                let button = button.downgrade();
                glib::spawn_future_local(async move {
                    let result = ari.engine.settings_action(&skill, &action, values).await;
                    if let Some(button) = button.upgrade() {
                        button.set_sensitive(true);
                    }
                    match result {
                        Ok(result) if result.ok => {
                            if let Some(message) = result.message {
                                (changed.said)(message);
                            }
                            if result.refresh {
                                (changed.saved)();
                            }
                        }
                        Ok(result) => (changed.said)(result.error.unwrap_or(failed)),
                        Err(_) => (changed.said)(failed),
                    }
                });
            });
            with_help(button.upcast(), field)
        }
        "dynamic_select" => {
            let combo = adw::ComboRow::builder()
                .title(&field.label)
                .use_markup(false)
                .build();
            whole_labels(&combo);
            // One that depends on nothing is asked for at once.
            let values = if field.depends_on.is_empty() {
                Some(HashMap::new())
            } else {
                dependencies(field, fields)
            };
            match values {
                Some(values) => choices(ari, skill, field, values, &combo, keep, changed),
                None => {
                    combo.set_subtitle(&gettext("Enter the fields above first."));
                    combo.set_sensitive(false);
                }
            }
            combo.upcast()
        }
        kind @ ("device_calendar" | "device_task_list") => {
            let dav = &ari.engine.calendar;
            let lists = if kind == "device_calendar" {
                dav.calendars()
            } else {
                dav.task_lists()
            };
            if lists.is_empty() {
                let why = if dav.account().is_none() {
                    gettext("Set up the calendar account below, under On This Computer.")
                } else {
                    gettext("None found on the calendar account.")
                };
                return adw::ActionRow::builder()
                    .title(&field.label)
                    .subtitle(why)
                    .build()
                    .upcast();
            }
            let labels: Vec<&str> = lists.iter().map(|(_, name)| name.as_str()).collect();
            let combo = adw::ComboRow::builder()
                .title(&field.label)
                .model(&gtk4::StringList::new(&labels))
                .build();
            if let Some(subtitle) = &field.help_text {
                combo.set_subtitle(subtitle);
            }
            whole_labels(&combo);
            // With none chosen, or the chosen one gone, the skill takes the
            // first.
            let values: Vec<String> = lists.iter().map(|(id, _)| id.to_string()).collect();
            let chosen = field
                .current_value
                .as_ref()
                .and_then(|value| values.iter().position(|v| v == value))
                .unwrap_or(0);
            combo.set_selected(chosen as u32);
            combo.connect_selected_notify(move |combo| {
                if let Some(value) = values.get(combo.selected() as usize) {
                    keep(value.clone());
                }
            });
            combo.upcast()
        }
        _ => adw::ActionRow::builder()
            .title(&field.label)
            .subtitle(gettext("Ari for Linux can't set this up yet."))
            .build()
            .upcast(),
    }
}

/// Ask the skill for `field`'s choices and put them in `combo`, saying it's
/// asking meanwhile.
fn choices(
    ari: &Rc<Ari>,
    skill: &str,
    field: &SettingField,
    values: HashMap<String, String>,
    combo: &adw::ComboRow,
    keep: impl Fn(String) + 'static,
    changed: Rc<Changed>,
) {
    let spinner = adw::Spinner::new();
    combo.add_suffix(&spinner);
    combo.set_subtitle(&gettext("Checking…"));
    combo.set_sensitive(false);
    let (ari, skill, key) = (ari.clone(), skill.to_string(), field.key.clone());
    let (current, help) = (field.current_value.clone(), field.help_text.clone());
    let combo = combo.downgrade();
    glib::spawn_future_local(async move {
        let result = ari.engine.settings_query(&skill, &key, values).await;
        let Some(combo) = combo.upgrade() else {
            return;
        };
        combo.remove(&spinner);
        let options = match result {
            Ok(result) if result.ok => result.options,
            Ok(result) => return cannot_choose(&combo, result.error, changed),
            Err(_) => return cannot_choose(&combo, None, changed),
        };
        if options.is_empty() {
            combo.set_subtitle(&gettext("No options found."));
            return;
        }
        let labels: Vec<&str> = options.iter().map(|o| o.label.as_str()).collect();
        combo.set_model(Some(&gtk4::StringList::new(&labels)));
        combo.set_subtitle(help.as_deref().unwrap_or_default());
        let chosen = current.and_then(|value| options.iter().position(|o| o.value == value));
        combo.set_selected(chosen.map_or(gtk4::INVALID_LIST_POSITION, |i| i as u32));
        combo.set_sensitive(true);
        let values: Vec<String> = options.into_iter().map(|o| o.value).collect();
        combo.connect_selected_notify(move |combo| {
            if let Some(value) = values.get(combo.selected() as usize) {
                keep(value.clone());
            }
        });
    });
}

/// Why the skill gave no choices, with a button that redraws the settings,
/// which asks again. The row has nothing to open, so only the button works.
fn cannot_choose(combo: &adw::ComboRow, error: Option<String>, changed: Rc<Changed>) {
    combo.set_subtitle(&error.unwrap_or_else(|| gettext("That didn't work. Try again.")));
    combo.set_activatable(false);
    combo.set_sensitive(true);
    let retry = gtk4::Button::builder()
        .icon_name("view-refresh-symbolic")
        .tooltip_text(gettext("Retry"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    retry.connect_clicked(move |_| (changed.saved)());
    combo.add_suffix(&retry);
}

/// A row saying whether `field`'s value works, as its skill sees it, such as
/// a token the server accepts.
fn verdict(
    ari: &Rc<Ari>,
    skill: &str,
    field: &SettingField,
    values: HashMap<String, String>,
) -> gtk4::Widget {
    let row = adw::ActionRow::builder()
        .title(gettext("Checking…"))
        .use_markup(false)
        .build();
    let spinner = adw::Spinner::new();
    row.add_prefix(&spinner);
    let (ari, skill, key) = (ari.clone(), skill.to_string(), field.key.clone());
    let weak = row.downgrade();
    glib::spawn_future_local(async move {
        let result = ari.engine.settings_query(&skill, &key, values).await;
        let Some(row) = weak.upgrade() else {
            return;
        };
        row.remove(&spinner);
        let failed = gettext("That didn't work. Try again.");
        let (icon, style, text) = match result {
            Ok(result) if result.ok => match result.message {
                Some(message) => ("emblem-ok-symbolic", "success", message),
                None => return row.set_visible(false),
            },
            Ok(result) => (
                "dialog-warning-symbolic",
                "error",
                result.error.unwrap_or(failed),
            ),
            Err(_) => ("dialog-warning-symbolic", "error", failed),
        };
        let image = gtk4::Image::from_icon_name(icon);
        image.add_css_class(style);
        row.add_prefix(&image);
        row.set_title(&text);
    });
    row.upcast()
}

/// The most of a chosen choice the closed row shows before an ellipsis.
const SHOWN_CHARS: usize = 30;

/// Skills' choices run past the 20 characters libadwaita's combo row shows
/// before cutting them off. The row shows the chosen one on one line up to
/// [`SHOWN_CHARS`]; the list shows each in full, with a tick by the chosen
/// one.
fn whole_labels(combo: &adw::ComboRow) {
    let shown = gtk4::SignalListItemFactory::new();
    shown.connect_setup(|_, item| {
        let label = gtk4::Label::builder()
            .ellipsize(gtk4::pango::EllipsizeMode::End)
            .xalign(1.0)
            .build();
        list_item(item).set_child(Some(&label));
    });
    shown.connect_bind(|_, item| {
        let item = list_item(item);
        if let Some(label) = item.child().and_downcast::<gtk4::Label>() {
            let text = choice_text(item);
            // An ellipsized label asks for no width of its own: this is it.
            label.set_width_chars(text.chars().count().min(SHOWN_CHARS) as i32);
            label.set_label(&text);
        }
    });
    combo.set_factory(Some(&shown));

    let listed = gtk4::SignalListItemFactory::new();
    listed.connect_setup(glib::clone!(
        #[weak]
        combo,
        move |_, item| {
            let item = list_item(item);
            let label = gtk4::Label::builder()
                .wrap(true)
                .wrap_mode(gtk4::pango::WrapMode::WordChar)
                .max_width_chars(40)
                .xalign(0.0)
                .hexpand(true)
                .build();
            let tick = gtk4::Image::from_icon_name("object-select-symbolic");
            let row = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
            row.append(&label);
            row.append(&tick);
            item.set_child(Some(&row));
            let item = item.downgrade();
            combo.connect_selected_notify(move |combo| {
                if let Some(item) = item.upgrade() {
                    show_tick(&item, combo.selected());
                }
            });
        }
    ));
    listed.connect_bind(glib::clone!(
        #[weak]
        combo,
        move |_, item| {
            let item = list_item(item);
            if let Some(label) = item
                .child()
                .and_then(|row| row.first_child())
                .and_downcast::<gtk4::Label>()
            {
                label.set_label(&choice_text(item));
            }
            show_tick(item, combo.selected());
        }
    ));
    combo.set_list_factory(Some(&listed));
}

fn list_item(object: &glib::Object) -> &gtk4::ListItem {
    object
        .downcast_ref::<gtk4::ListItem>()
        .expect("a combo row's factory gets list items")
}

fn choice_text(item: &gtk4::ListItem) -> glib::GString {
    item.item()
        .and_downcast::<gtk4::StringObject>()
        .map(|choice| choice.string())
        .unwrap_or_default()
}

/// The tick keeps its space when hidden, so the list doesn't shift.
fn show_tick(item: &gtk4::ListItem, selected: u32) {
    if let Some(tick) = item.child().and_then(|row| row.last_child()) {
        tick.set_opacity(if item.position() == selected {
            1.0
        } else {
            0.0
        });
    }
}

/// An entry row has no subtitle, so its help goes in a tooltip.
fn with_help(row: gtk4::Widget, field: &SettingField) -> gtk4::Widget {
    if let Some(help) = &field.help_text {
        row.set_tooltip_text(Some(help));
    }
    row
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
