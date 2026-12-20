//! The settings pages, and the groups of them first run asks too.

use std::cell::Cell;
use std::rc::Rc;

use ari_voice::tts_voices;
use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use tracing::warn;

use crate::ari::{Ari, Download, SPEECH_KEY};
use crate::fields::{self, Changed};
use crate::hyprland::Block;
use crate::links::SEARCH_ENGINES;
use crate::providers::{self, LANGUAGES, language_name};
use crate::settings::{SettingsHost, SettingsPage};
use crate::shortcut;
use crate::skills::saving_failed;
use crate::{
    autostart, calendar_page, hyprland, llm_models, pairing, recordings, speech_models, tuning,
    voices,
};

/// Cloud was picked as the assistant, and none is installed yet.
pub const CLOUD_PENDING: &str = "cloud-assistant-pending";

/// Whether the on-device assistant offers to ask a cloud assistant.
pub const HANDOFF: &str = "ask-cloud-assistant";

/// First run's size: tall enough that most pages show whole rather than
/// scrolling. A dialog never grows past the window it's shown on.
pub const WIDTH: i32 = 720;
pub const HEIGHT: i32 = 960;

/// Settings page `page`, built afresh so it shows how things are now.
pub fn page(page: SettingsPage, ari: &Rc<Ari>, host: &SettingsHost) -> adw::PreferencesPage {
    let settings = &ari.settings;
    match page {
        SettingsPage::General => {
            let built = adw::PreferencesPage::new();
            built.add(&startup_group(host, settings));
            built.add(&shortcut_group(ari, host));
            built.add(&language_group(settings));
            built.add(&web_group(settings));
            built
        }
        SettingsPage::Devices => match ari.devices.get() {
            Some(devices) => pairing::page(devices, host),
            None => page_of(
                &adw::PreferencesGroup::builder()
                    .description(gettext(
                        "Pairing hasn't started on this computer. If Ari has only just opened, try again in a moment.",
                    ))
                    .build(),
            ),
        },
        SettingsPage::Calendar => calendar_page::page(ari, host),
        SettingsPage::WakeWord => wake_page(settings, ari, host),
        SettingsPage::Voice => page_of(&voice_group(settings, ari)),
        SettingsPage::Conversation => page_of(&conversation_group(settings)),
        SettingsPage::SpeechToText => {
            let built = adw::PreferencesPage::new();
            add_recognition(&built, settings, ari, host);
            built
        }
        SettingsPage::Assistant => assistant_page(settings, ari, host, false),
        SettingsPage::Developer => page_of(&recordings::group(settings)),
    }
}

fn page_of(group: &adw::PreferencesGroup) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::new();
    page.add(group);
    page
}

/// Run `changed` when setting `key` changes, for as long as `widget` lasts.
fn on_setting_changed(
    settings: &gio::Settings,
    key: &str,
    widget: &impl IsA<gtk4::Widget>,
    changed: impl Fn(&gio::Settings) + 'static,
) {
    let id = settings.connect_changed(Some(key), move |settings, _| changed(settings));
    let id = Cell::new(Some(id));
    let settings = settings.clone();
    widget.connect_destroy(move |_| {
        if let Some(id) = id.take() {
            settings.disconnect(id);
        }
    });
}

/// Start at Login, and on Hyprland the offer to add Ari to its config.
pub fn startup_group(host: &SettingsHost, settings: &gio::Settings) -> adw::PreferencesGroup {
    let start = adw::SwitchRow::builder()
        .title(gettext("Start at Login"))
        .subtitle(gettext(
            "Ari always runs in the background. This also starts it when you log in.",
        ))
        .build();
    settings.bind(autostart::KEY, &start, "active").build();

    let group = adw::PreferencesGroup::builder()
        .title(gettext("Startup"))
        .build();
    group.add(&start);
    if hyprland::running() {
        group.add(&hyprland_row(host, settings));
    }
    group
}

pub fn language_group(settings: &gio::Settings) -> adw::PreferencesGroup {
    let names: Vec<String> = LANGUAGES.iter().map(|code| language_name(code)).collect();
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let combo = adw::ComboRow::builder()
        .title(gettext("Language"))
        .subtitle(gettext("The language Ari understands and answers in."))
        .model(&gtk4::StringList::new(&names))
        .build();
    let current = providers::language(&settings.string("language"));
    if let Some(index) = LANGUAGES.iter().position(|code| *code == current) {
        combo.set_selected(index as u32);
    }
    combo.connect_selected_notify(glib::clone!(
        #[weak]
        settings,
        move |combo| {
            if let Some(code) = LANGUAGES.get(combo.selected() as usize) {
                let _ = settings.set_string("language", code);
            }
        }
    ));
    let group = adw::PreferencesGroup::new();
    group.add(&combo);
    group
}

const LENGTHS: [&str; 3] = ["short", "medium", "long"];

fn conversation_group(settings: &gio::Settings) -> adw::PreferencesGroup {
    let memory = adw::SwitchRow::builder()
        .title(gettext("Remember Conversations"))
        .subtitle(gettext(
            "Ari keeps the last few things said, so it can answer follow-up questions in context.",
        ))
        .build();
    settings
        .bind("conversation-memory", &memory, "active")
        .build();

    let labels = [gettext("Short"), gettext("Medium"), gettext("Long")];
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let length = adw::ComboRow::builder()
        .title(gettext("How Long Ari Remembers"))
        .model(&gtk4::StringList::new(&labels))
        .build();
    settings
        .bind("conversation-memory", &length, "sensitive")
        .get()
        .build();
    let current = settings.string("conversation-length");
    length.set_selected(LENGTHS.iter().position(|l| *l == current).unwrap_or(0) as u32);
    describe_length(&length);
    length.connect_selected_notify(glib::clone!(
        #[weak]
        settings,
        move |length| {
            if let Some(name) = LENGTHS.get(length.selected() as usize) {
                let _ = settings.set_string("conversation-length", name);
            }
            describe_length(length);
        }
    ));

    let group = adw::PreferencesGroup::builder()
        .title(gettext("Memory"))
        .build();
    group.add(&memory);
    group.add(&length);
    group
}

fn describe_length(row: &adw::ComboRow) {
    let blurb = match row.selected() {
        1 => gettext("Ten exchanges, forgotten after 5 minutes of quiet."),
        2 => gettext("Twenty exchanges, forgotten after 15 minutes of quiet."),
        _ => gettext("Five exchanges, forgotten after 90 seconds of quiet."),
    };
    row.set_subtitle(&blurb);
}

/// Where a search Ari opens goes. The map is on the Navigation skill's
/// page, beside its other settings.
fn web_group(settings: &gio::Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Web Search"))
        .build();
    group.add(&choice_combo(
        settings,
        "search-engine",
        &gettext("Search With"),
        &SEARCH_ENGINES,
    ));
    group
}

/// A row choosing setting `key` from `choices`: each its value, its name and
/// its address.
pub fn choice_combo(
    settings: &gio::Settings,
    key: &'static str,
    title: &str,
    choices: &'static [(&'static str, &'static str, &'static str)],
) -> adw::ComboRow {
    let names: Vec<&str> = choices.iter().map(|(_, name, _)| *name).collect();
    let combo = adw::ComboRow::builder()
        .title(title)
        .model(&gtk4::StringList::new(&names))
        .build();
    let current = settings.string(key);
    let at = choices.iter().position(|(value, _, _)| *value == current);
    combo.set_selected(at.unwrap_or(0) as u32);
    combo.connect_selected_notify(glib::clone!(
        #[weak]
        settings,
        move |combo| {
            if let Some((value, _, _)) = choices.get(combo.selected() as usize) {
                let _ = settings.set_string(key, value);
            }
        }
    ));
    combo
}

/// The `speech-recognition` setting's values, in the order offered.
const RECOGNITION: [&str; 3] = ["on-device", "openai", "self-hosted"];

/// How Ari turns speech into words: on this computer, with a model for
/// Ari's language to download, or by a cloud service, with its address and
/// key.
pub fn add_recognition(
    page: &adw::PreferencesPage,
    settings: &gio::Settings,
    ari: &Rc<Ari>,
    host: &SettingsHost,
) {
    let labels = [
        gettext("On This Computer"),
        gettext("OpenAI"),
        gettext("Your Own Server"),
    ];
    let labels: Vec<&str> = labels.iter().map(String::as_str).collect();
    let recognition = adw::ComboRow::builder()
        .title(gettext("Recognise Speech"))
        .model(&gtk4::StringList::new(&labels))
        .build();
    let current = settings.string("speech-recognition");
    recognition.set_selected(RECOGNITION.iter().position(|r| *r == current).unwrap_or(0) as u32);
    let how = adw::PreferencesGroup::new();
    how.add(&recognition);
    page.add(&how);

    let models = model_group(settings, ari);
    let openai = adw::PreferencesGroup::builder()
        .title(gettext("OpenAI"))
        .description(gettext(
            "Paste your OpenAI API key. Nothing else to set up.",
        ))
        .build();
    openai.add(&speech_key(ari, host));
    let server = adw::PreferencesGroup::builder()
        .title(gettext("Your Own Server"))
        .description(gettext(
            "Any OpenAI-compatible transcription endpoint: whisper.cpp, faster-whisper, or Home Assistant's Whisper add-on.",
        ))
        .build();
    for (key, title) in [
        ("speech-server", gettext("Address")),
        ("speech-server-model", gettext("Model")),
    ] {
        let row = adw::EntryRow::builder()
            .title(title)
            .text(settings.string(key).as_str())
            .show_apply_button(true)
            .build();
        row.connect_apply(glib::clone!(
            #[weak]
            settings,
            move |row| {
                let _ = settings.set_string(key, row.text().trim());
            }
        ));
        server.add(&row);
    }
    server.add(&speech_key(ari, host));
    page.add(&models);
    page.add(&openai);
    page.add(&server);

    let show = move |recognition: &adw::ComboRow| {
        let at = recognition.selected() as usize;
        recognition.set_subtitle(&match at {
            1 => gettext("Most accurate. Needs an API key and a connection."),
            2 => gettext("Accurate, and your audio stays on your network."),
            _ => gettext("Transcribes on your computer. Works offline."),
        });
        models.set_visible(at == 0);
        openai.set_visible(at == 1);
        server.set_visible(at == 2);
    };
    show(&recognition);
    recognition.connect_selected_notify(glib::clone!(
        #[weak]
        settings,
        move |recognition| {
            if let Some(value) = RECOGNITION.get(recognition.selected() as usize) {
                let _ = settings.set_string("speech-recognition", value);
            }
            show(recognition);
        }
    ));
}

const SENSITIVITIES: [&str; 3] = ["high", "medium", "low"];

/// Whether Ari listens all the time for its name, which keeps the
/// microphone on, how readily it wakes, and tuning that to the voices of the
/// people who use it.
fn wake_page(settings: &gio::Settings, ari: &Rc<Ari>, host: &SettingsHost) -> adw::PreferencesPage {
    let listen = adw::PreferencesGroup::new();
    listen.add(&wake_switch(settings));

    let tune = adw::ActionRow::builder()
        .title(gettext("Tune to Your Voices"))
        .subtitle(gettext(
            "Say a few things for Ari, so it knows how readily to wake for the people who use this computer.",
        ))
        .activatable(true)
        .build();
    tune.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
    tune.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[weak]
        settings,
        #[strong]
        host,
        move |_| host.push(&tuning::page(&ari, &settings))
    ));

    let during_use = adw::SwitchRow::builder()
        .title(gettext("Tune During Normal Use"))
        .subtitle(gettext(
            "When Ari keeps waking up with nobody talking to it, it offers to make itself less sensitive. It only counts those times: nothing is recorded.",
        ))
        .build();
    settings
        .bind("tune-during-use", &during_use, "active")
        .build();

    let tuning = adw::PreferencesGroup::builder()
        .title(gettext("Tuning"))
        .build();
    tuning.add(&tune);
    tuning.add(&during_use);

    let page = adw::PreferencesPage::new();
    page.add(&listen);
    page.add(&sensitivity_group(settings));
    page.add(&tuning);
    page
}

/// How readily Ari wakes, each choice with what it's for. Tuning changes it
/// too, so the choice follows the setting.
fn sensitivity_group(settings: &gio::Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Sensitivity"))
        .description(gettext(
            "How eagerly Ari responds to your voice. If Ari activates when it shouldn't, lower this. If it doesn't activate when you want it to, raise this.",
        ))
        .build();
    let choices = [
        (
            gettext("High"),
            gettext("Fires much more readily. Use if Ari misses someone in your household."),
        ),
        (
            gettext("Medium"),
            gettext("Recommended. Suits most voices and most rooms."),
        ),
        (
            gettext("Low"),
            gettext("Strictest. Use if Ari wakes when it shouldn't."),
        ),
    ];
    let chosen = |settings: &gio::Settings| {
        let value = settings.string("wake-sensitivity");
        SENSITIVITIES.iter().position(|s| *s == value).unwrap_or(1)
    };
    let at = chosen(settings);
    let mut first = None;
    let mut checks = Vec::new();
    for (index, (value, words)) in SENSITIVITIES.into_iter().zip(choices).enumerate() {
        let row = pick_row(
            settings,
            ("wake-sensitivity", value),
            index == at,
            words,
            &mut first,
        );
        if let Some(check) = row.activatable_widget().and_downcast::<gtk4::CheckButton>() {
            checks.push(check.downgrade());
        }
        group.add(&row);
    }
    on_setting_changed(settings, "wake-sensitivity", &group, move |settings| {
        if let Some(check) = checks.get(chosen(settings)).and_then(|c| c.upgrade()) {
            check.set_active(true);
        }
    });
    group
}

pub fn wake_switch(settings: &gio::Settings) -> adw::SwitchRow {
    let listen = adw::SwitchRow::builder()
        .title(gettext("Listen for “Hey Ari”"))
        .subtitle(gettext(
            "The microphone stays on while Ari listens for its name, which it does on this computer.",
        ))
        .build();
    settings.bind("wake-word", &listen, "active").build();
    listen
}

/// The models for Ari's language, recommended first, each to pick and
/// download.
fn model_group(settings: &gio::Settings, ari: &Rc<Ari>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Speech Model"))
        .description(gettext(
            "Speech models for Ari's language. Each downloads once, then works offline.",
        ))
        .build();
    let choices = ari_voice::stt_models::on_device_choices(&ari.engine.language());
    let picked = settings.string("speech-model");
    let chosen = ari_voice::stt_models::on_device_for(
        &ari.engine.language(),
        Some(picked.as_str()).filter(|p| !p.is_empty()),
    );
    let mut first = None;
    for (index, model) in choices.into_iter().enumerate() {
        let (name, description) = speech_models::describe(&model);
        let row = pick_row(
            settings,
            ("speech-model", model.id),
            model == chosen,
            (recommended(index, name), description),
            &mut first,
        );
        row.add_suffix(&download_state(
            ari,
            model.id,
            speech_models::downloaded(&model, &speech_models::dir(&model)),
            move |ari| ari.download_speech(model),
        ));
        group.add(&row);
    }
    group
}

/// The voices for Ari's language, recommended first, each to pick and
/// download.
pub fn voice_group(settings: &gio::Settings, ari: &Rc<Ari>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Voice"))
        .description(gettext(
            "How Ari sounds when it answers what you said. Each voice downloads once, then works offline.",
        ))
        .build();
    let language = ari.engine.language();
    let picked = settings.string("voice");
    let chosen = tts_voices::for_locale(&language, Some(picked.as_str()).filter(|p| !p.is_empty()));
    let mut first = None;
    for (index, voice) in tts_voices::choices(&language).into_iter().enumerate() {
        let (name, description) = voices::describe(&voice);
        let row = pick_row(
            settings,
            ("voice", voice.id),
            Some(voice) == chosen,
            (recommended(index, name), description),
            &mut first,
        );
        let listen = gtk4::Button::builder()
            .icon_name("media-playback-start-symbolic")
            .tooltip_text(gettext("Listen"))
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        listen.connect_clicked(glib::clone!(
            #[weak]
            ari,
            move |_| ari.preview_voice(voice)
        ));
        row.add_suffix(&listen);
        row.add_suffix(&download_state(
            ari,
            voice.id,
            voices::downloaded(&voice, &voices::dir(&voice)),
            move |ari| ari.download_voice(voice),
        ));
        group.add(&row);
    }
    if first.is_none() {
        group.set_description(Some(&gettext(
            "There's no voice for Ari's language yet, so it answers in writing.",
        )));
    }
    group
}

/// The first choice is the recommended one.
fn recommended(index: usize, name: String) -> String {
    if index == 0 {
        gettext("{} (recommended)").replace("{}", &name)
    } else {
        name
    }
}

/// A row that sets `key` to `value` when picked, a radio button among those
/// sharing `first`'s group: the first row's.
fn pick_row(
    settings: &gio::Settings,
    (key, value): (&'static str, &'static str),
    active: bool,
    (title, subtitle): (String, String),
    first: &mut Option<gtk4::CheckButton>,
) -> adw::ActionRow {
    let check = gtk4::CheckButton::builder()
        .active(active)
        .valign(gtk4::Align::Center)
        .build();
    match first {
        Some(first) => check.set_group(Some(first)),
        None => *first = Some(check.clone()),
    }
    check.connect_toggled(glib::clone!(
        #[weak]
        settings,
        move |check| {
            if check.is_active() {
                let _ = settings.set_string(key, value);
            }
        }
    ));
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable_widget(&check)
        .build();
    row.add_prefix(&check);
    row
}

/// A row's download: a button to start it, its progress, then "Downloaded",
/// or a button to try again. It follows a download already under way.
fn download_state(
    ari: &Rc<Ari>,
    id: &str,
    downloaded: bool,
    start: impl Fn(&Rc<Ari>) -> tokio::sync::watch::Receiver<Download> + 'static,
) -> gtk4::Stack {
    let state = gtk4::Stack::builder().valign(gtk4::Align::Center).build();
    let download = gtk4::Button::builder()
        .label(gettext("Download"))
        .css_classes(["pill"])
        .build();
    let progress = gtk4::ProgressBar::builder().width_request(120).build();
    let done = gtk4::Label::builder()
        .label(gettext("Downloaded"))
        .css_classes(["dim-label"])
        .build();
    let failed = gtk4::Button::builder()
        .label(gettext("Try Again"))
        .css_classes(["pill"])
        .build();
    state.add_named(&download, Some("download"));
    state.add_named(&progress, Some("progress"));
    state.add_named(&done, Some("downloaded"));
    state.add_named(&failed, Some("failed"));
    state.set_visible_child_name(if downloaded { "downloaded" } else { "download" });
    let follow = Rc::new(glib::clone!(
        #[weak]
        state,
        #[weak]
        progress,
        #[weak]
        failed,
        move |mut changes: tokio::sync::watch::Receiver<Download>| {
            glib::spawn_future_local(glib::clone!(
                #[weak]
                state,
                #[weak]
                progress,
                #[weak]
                failed,
                async move {
                    loop {
                        let now = changes.borrow_and_update().clone();
                        match now {
                            Download::Running(done, total) => {
                                state.set_visible_child_name("progress");
                                progress.set_fraction(done as f64 / total.max(1) as f64);
                            }
                            Download::Done => {
                                state.set_visible_child_name("downloaded");
                                return;
                            }
                            Download::Failed(error) => {
                                state.set_visible_child_name("failed");
                                failed.set_tooltip_text(Some(&error));
                                return;
                            }
                        }
                        if changes.changed().await.is_err() {
                            state.set_visible_child_name("failed");
                            return;
                        }
                    }
                }
            ));
        }
    ));
    if let Some(running) = ari.download_of(id) {
        follow(running);
    }
    let start = Rc::new(start);
    for button in [&download, &failed] {
        button.connect_clicked(glib::clone!(
            #[weak]
            ari,
            #[strong]
            follow,
            #[strong]
            start,
            move |_| follow(start(&ari))
        ));
    }
    state
}

/// The cloud transcription key, kept in the keyring. A saved key shows as
/// dots, which typing replaces.
fn speech_key(ari: &Rc<Ari>, host: &SettingsHost) -> adw::PasswordEntryRow {
    const SAVED: &str = "••••••••";
    let (skill, key) = SPEECH_KEY;
    let entry = adw::PasswordEntryRow::builder()
        .title(gettext("API Key"))
        .build();
    let saved = ari
        .engine
        .settings
        .get(skill, key)
        .is_some_and(|k| !k.is_empty());
    if saved {
        entry.set_text(SAVED);
        entry.connect_changed(|entry| {
            let text = entry.text();
            if text != SAVED && text.contains(SAVED) {
                entry.set_text(&text.replace(SAVED, ""));
                entry.set_position(-1);
            }
        });
    }
    // After the text is set, so the dots don't count as an edit.
    entry.set_show_apply_button(true);
    entry.connect_apply(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        move |entry| {
            let text = entry.text().trim().to_string();
            if text == SAVED {
                return;
            }
            let host = host.clone();
            glib::spawn_future_local(async move {
                match ari.engine.settings.set(skill, key, &text, true).await {
                    Ok(()) => ari.follow_speech(),
                    Err(error) => {
                        host.toast(&saving_failed(&error));
                    }
                }
            });
        }
    ));
    entry
}

/// Who answers when no skill does: nobody, a model on this computer, or an
/// installed assistant, with the chosen one's models or settings below.
/// The assistant to answer what no skill does. With `offer_cloud`, as first
/// run asks, and no online assistant installed yet, a Cloud choice stands in
/// for them: picked, the conversation reminds the user to install one.
pub fn assistant_page(
    settings: &gio::Settings,
    ari: &Rc<Ari>,
    host: &SettingsHost,
    offer_cloud: bool,
) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Assistant"))
        .icon_name("assistant-symbolic")
        .build();
    let choices = adw::PreferencesGroup::builder()
        .title(gettext("When No Skill Matches"))
        .build();
    let config = adw::PreferencesGroup::new();
    let config_rows = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    config.add(&config_rows);
    let models = on_device_group(settings, ari);
    let handoff = handoff_group(settings, ari);
    // It only offers while the on-device assistant answers.
    models
        .bind_property("visible", &handoff, "visible")
        .sync_create()
        .build();
    page.add(&choices);
    page.add(&models);
    page.add(&handoff);
    page.add(&config);
    let builtin = ari
        .engine
        .builtin_assistant()
        .unwrap_or_default()
        .to_string();

    let assistants: Vec<_> = ari
        .engine
        .assistants
        .list_assistants()
        .into_iter()
        .filter(|a| a.provider == "api")
        .collect();
    if assistants.is_empty() && !offer_cloud {
        choices.set_description(Some(&gettext(
            "Install an assistant such as ChatGPT from the Skills page to have it answer.",
        )));
    }
    let active = settings.string("assistant").to_string();

    let none = choice_row(
        &gettext("None"),
        &gettext("Ari answers only what a skill does."),
        None,
    );
    choices.add(&none.0);
    let mut buttons = vec![(none.1.clone(), String::new())];
    if !builtin.is_empty() {
        let (row, button) = choice_row(
            &gettext("On This Computer"),
            &gettext("A model on this computer answers. Private, and works offline."),
            Some(&none.1),
        );
        choices.add(&row);
        buttons.push((button, builtin.clone()));
    }
    for assistant in &assistants {
        let subtitle = if assistant.privacy == "cloud" {
            gettext("Your questions are sent to {}.").replace("{}", &assistant.display_name)
        } else {
            assistant.description.clone()
        };
        let (row, button) = choice_row(&assistant.display_name, &subtitle, Some(&none.1));
        choices.add(&row);
        buttons.push((button, assistant.id.clone()));
    }
    let cloud = (offer_cloud && assistants.is_empty()).then(|| {
        let (row, button) = choice_row(
            &gettext("Cloud"),
            &gettext("ChatGPT, Claude or Gemini answers, once you install one. Your questions are sent to it."),
            Some(&none.1),
        );
        choices.add(&row);
        button
    });
    for (button, id) in &buttons {
        button.set_active(*id == active);
    }
    if let Some(button) = &cloud {
        button.set_active(settings.boolean(CLOUD_PENDING) && active.is_empty());
    }
    models.set_visible(!builtin.is_empty() && active == builtin);
    show_assistant_config(ari, &config, &config_rows, &active, host);

    for (button, id) in buttons {
        button.connect_toggled(glib::clone!(
            #[weak]
            settings,
            #[weak]
            ari,
            #[weak]
            config,
            #[weak]
            config_rows,
            #[weak]
            models,
            #[strong]
            host,
            #[strong]
            builtin,
            move |button| {
                if button.is_active() {
                    let _ = settings.set_string("assistant", &id);
                    models.set_visible(!builtin.is_empty() && id == builtin);
                    show_assistant_config(&ari, &config, &config_rows, &id, &host);
                }
            }
        ));
    }
    if let Some(button) = cloud {
        button.connect_toggled(glib::clone!(
            #[weak]
            settings,
            #[weak]
            ari,
            #[weak]
            config,
            #[weak]
            config_rows,
            #[weak]
            models,
            #[strong]
            host,
            move |button| {
                let _ = settings.set_boolean(CLOUD_PENDING, button.is_active());
                if button.is_active() {
                    // Nothing answers until one is installed.
                    let _ = settings.set_string("assistant", "");
                    models.set_visible(false);
                    show_assistant_config(&ari, &config, &config_rows, "", &host);
                }
            }
        ));
    }
    page
}

/// The on-device assistant's models, the recommended one first, each to pick
/// and download.
fn on_device_group(settings: &gio::Settings, ari: &Rc<Ari>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("On-Device Model"))
        .description(gettext(
            "The model that answers. Each downloads once, then works offline. Larger models get more right but take longer.",
        ))
        .build();
    let picked = settings.string("assistant-model");
    let mut first = None;
    for (index, model) in ari_core::llm_models::ALL.into_iter().rev().enumerate() {
        let (name, description) = llm_models::describe(&model);
        let row = pick_row(
            settings,
            ("assistant-model", model.id),
            model.id == picked.as_str(),
            (recommended(index, name), description),
            &mut first,
        );
        row.add_suffix(&download_state(
            ari,
            model.id,
            llm_models::downloaded(&model),
            move |ari| ari.download_on_device_model(model),
        ));
        group.add(&row);
    }
    group
}

/// The on-device assistant's offer to ask a cloud assistant what it can't
/// answer, naming the one it would ask.
fn handoff_group(settings: &gio::Settings, ari: &Rc<Ari>) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::new();
    let row = adw::SwitchRow::builder()
        .title(gettext("Ask a Cloud Assistant"))
        .sensitive(false)
        .build();
    group.add(&row);
    row.connect_active_notify(glib::clone!(
        #[weak]
        settings,
        move |row| {
            // Switched off for want of a key, the setting stays as it was.
            if row.is_sensitive() {
                let _ = settings.set_boolean(HANDOFF, row.is_active());
            }
        }
    ));
    // A key added for one on this page counts once the on-device assistant
    // is picked again.
    group.connect_visible_notify(glib::clone!(
        #[weak]
        row,
        #[weak]
        settings,
        #[weak]
        ari,
        move |group| {
            if group.is_visible() {
                show_handoff(&row, &settings, &ari);
            }
        }
    ));
    show_handoff(&row, settings, ari);
    group
}

fn show_handoff(row: &adw::SwitchRow, settings: &gio::Settings, ari: &Rc<Ari>) {
    let offers = gettext(
        // Translators: {} is the cloud assistant's name, such as ChatGPT.
        "When the on-device assistant doesn't know, or a question needs live information, Ari offers to ask {}.",
    );
    let no_key = gettext(
        "Add an API key to a cloud assistant, such as ChatGPT, Claude or Gemini, to use this.",
    );
    // Both are translated out here because xgettext doesn't look inside
    // glib::clone!.
    glib::spawn_future_local(glib::clone!(
        #[weak]
        row,
        #[weak]
        settings,
        #[weak]
        ari,
        async move {
            let first = ari.engine.handoff_assistants().await.into_iter().next();
            let name = first.and_then(|id| {
                ari.engine
                    .assistants
                    .list_assistants()
                    .into_iter()
                    .find(|assistant| assistant.id == id)
                    .map(|assistant| assistant.display_name)
            });
            match name {
                Some(name) => {
                    row.set_subtitle(&offers.replace("{}", &name));
                    row.set_sensitive(true);
                    row.set_active(settings.boolean(HANDOFF));
                }
                None => {
                    row.set_subtitle(&no_key);
                    row.set_sensitive(false);
                    row.set_active(false);
                }
            }
        }
    ));
}

fn choice_row(
    title: &str,
    subtitle: &str,
    group: Option<&gtk4::CheckButton>,
) -> (adw::ActionRow, gtk4::CheckButton) {
    let button = gtk4::CheckButton::builder()
        .valign(gtk4::Align::Center)
        .build();
    button.set_group(group);
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .use_markup(false)
        .activatable_widget(&button)
        .build();
    row.add_prefix(&button);
    (row, button)
}

/// The chosen assistant's settings, such as its API key, drawn again after
/// each change.
fn show_assistant_config(
    ari: &Rc<Ari>,
    group: &adw::PreferencesGroup,
    list: &gtk4::ListBox,
    id: &str,
    host: &SettingsHost,
) {
    list.remove_all();
    // The on-device assistant's model is picked above, not by its settings.
    let fields = if id.is_empty() || ari.engine.builtin_assistant() == Some(id) {
        Vec::new()
    } else {
        ari.engine.assistants.get_assistant_config(id)
    };
    group.set_visible(!fields.is_empty());
    let changed = Rc::new(Changed {
        failed: Box::new(glib::clone!(
            #[strong]
            host,
            move |error| host.toast(&saving_failed(&error))
        )),
        said: Box::new(glib::clone!(
            #[strong]
            host,
            move |message| host.toast(&message)
        )),
        saved: Box::new(glib::clone!(
            #[weak]
            ari,
            #[weak]
            group,
            #[weak]
            list,
            #[strong]
            host,
            #[to_owned]
            id,
            move || show_assistant_config(&ari, &group, &list, &id, &host)
        )),
    });
    for row in fields::rows(ari, id, &fields, changed) {
        list.append(&row);
    }
}

/// The offer to add Ari to Hyprland's config, which is what starts it at
/// login there. Only while "Start at Login" is on, which also takes it out
/// again when switched off (`autostart`).
fn hyprland_row(host: &SettingsHost, settings: &gio::Settings) -> adw::ActionRow {
    let button = gtk4::Button::builder().valign(gtk4::Align::Center).build();
    let row = adw::ActionRow::builder()
        .title(gettext("Start with Hyprland"))
        .build();
    row.add_suffix(&button);
    settings
        .bind(autostart::KEY, &row, "sensitive")
        .get()
        .build();
    show_hyprland_state(&row, &button);

    button.connect_clicked(glib::clone!(
        #[strong]
        host,
        #[weak]
        row,
        move |button| toggle_hyprland(&host, &row, button, Block::Autostart)
    ));

    // Switching "Start at Login" off takes Ari out of the config; show that
    // once the handler doing it has run.
    on_setting_changed(
        settings,
        autostart::KEY,
        &row,
        glib::clone!(
            #[weak]
            row,
            #[weak]
            button,
            move |_| {
                glib::idle_add_local_once(move || show_hyprland_state(&row, &button));
            }
        ),
    );

    row
}

// Kept out of the `glib::clone!` above: xgettext doesn't look for strings
// inside macro calls.
fn toggle_hyprland(host: &SettingsHost, row: &adw::ActionRow, button: &gtk4::Button, block: Block) {
    if let Some(config) = hyprland::Config::find() {
        let result = match config.has(block) {
            Ok(true) => config.remove(block).map(|_| ()),
            Ok(false) => config.add(block),
            Err(error) => Err(error),
        };
        if let Err(error) = result {
            warn!(%error, path = %config.path().display(), "couldn't change the Hyprland config");
            let message = gettext("Couldn't change your Hyprland config: {}")
                .replace("{}", &error.to_string());
            host.toast(&message);
        }
    }
    match block {
        Block::Autostart => show_hyprland_state(row, button),
        Block::Shortcut => show_hyprland_shortcut(row, button),
    }
}

fn show_hyprland_state(row: &adw::ActionRow, button: &gtk4::Button) {
    let intro = gettext("Hyprland doesn't start apps at login by itself.");
    let Some(config) = hyprland::Config::find() else {
        row.set_subtitle(&format!(
            "{intro} {}",
            gettext("Ari couldn't find your Hyprland config to add itself to.")
        ));
        button.set_visible(false);
        return;
    };
    button.set_visible(true);
    match config.has(Block::Autostart) {
        Ok(true) => {
            row.set_subtitle(&gettext(
                "Ari is in your Hyprland config, so it starts with Hyprland.",
            ));
            button.set_label(&gettext("Remove"));
        }
        Ok(false) => {
            row.set_subtitle(&format!(
                "{intro} {}",
                gettext("Ari can add itself to your Hyprland config.")
            ));
            button.set_label(&gettext("Add"));
        }
        Err(error) => {
            warn!(%error, path = %config.path().display(), "couldn't read the Hyprland config");
            row.set_subtitle(
                &gettext("Couldn't read your Hyprland config: {}")
                    .replace("{}", &error.to_string()),
            );
            button.set_visible(false);
        }
    }
}

/// The shortcut that opens the command bar: on Hyprland a key Ari can add to
/// its config, elsewhere the one the desktop's shortcuts portal holds, or,
/// without the portal, how to bind one by hand.
pub fn shortcut_group(ari: &Rc<Ari>, host: &SettingsHost) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Command Bar"))
        .description(gettext(
            "A bar that listens, wherever you are, and answers there.",
        ))
        .build();
    let button = gtk4::Button::builder().valign(gtk4::Align::Center).build();
    let row = adw::ActionRow::builder()
        .title(gettext("Keyboard Shortcut"))
        .build();
    row.add_suffix(&button);
    group.add(&row);
    if hyprland::running() {
        show_hyprland_shortcut(&row, &button);
        button.connect_clicked(glib::clone!(
            #[strong]
            host,
            #[weak]
            row,
            move |button| toggle_hyprland(&host, &row, button, Block::Shortcut)
        ));
        return group;
    }
    match ari.shortcuts.state() {
        shortcut::State::Bound { keys, changeable } => {
            row.set_subtitle(&if keys.is_empty() {
                gettext("Not set yet.")
            } else {
                keys
            });
            button.set_label(&gettext("Change"));
            button.set_visible(changeable);
            button.connect_clicked(glib::clone!(
                #[weak]
                ari,
                move |_| ari.shortcuts.change()
            ));
        }
        shortcut::State::Unavailable => {
            row.set_subtitle(&gettext(
                "Your desktop can't give Ari a shortcut. Bind “ari-gtk --listen” to a key in its keyboard settings.",
            ));
            button.set_visible(false);
        }
    }
    group
}

fn show_hyprland_shortcut(row: &adw::ActionRow, button: &gtk4::Button) {
    let Some(config) = hyprland::Config::find() else {
        row.set_subtitle(&gettext(
            "Ari couldn't find your Hyprland config. Bind “ari-gtk --listen” to a key in it.",
        ));
        button.set_visible(false);
        return;
    };
    button.set_visible(true);
    match config.has(Block::Shortcut) {
        Ok(true) => {
            row.set_subtitle(&gettext("Super+A, in your Hyprland config."));
            button.set_label(&gettext("Remove"));
        }
        Ok(false) => {
            row.set_subtitle(&gettext(
                "Hyprland binds keys in its config. Ari can add Super+A there.",
            ));
            button.set_label(&gettext("Add"));
        }
        Err(error) => {
            warn!(%error, path = %config.path().display(), "couldn't read the Hyprland config");
            row.set_subtitle(
                &gettext("Couldn't read your Hyprland config: {}")
                    .replace("{}", &error.to_string()),
            );
            button.set_visible(false);
        }
    }
}
