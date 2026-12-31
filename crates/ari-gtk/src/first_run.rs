//! First run: pages over the window, the first time it opens on a fresh
//! install, that get Ari listening and answering, and again from the main
//! menu. They hold the same groups as Settings, where all of it can be
//! changed later.

use std::cell::RefCell;
use std::rc::Rc;

use ari_desktop_core::APP_ID;
use ari_desktop_core::ari::Ari;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::microphone::Check;
use ari_desktop_core::settings::CLOUD_PENDING;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::app::App;
use crate::hyprland::{self, Block};
use crate::settings::SettingsHost;
use crate::{preferences, shortcut};

/// Set once first run has shown, or when the install was in use before it.
const SET_UP: &str = "set-up";

/// Show first run over `window` if it hasn't shown before, and say whether it
/// did. An install already in use, with a setting changed or something said to
/// Ari, counts as set up.
pub fn present_if_due(window: &impl IsA<gtk4::Widget>, app: &Rc<App>) -> bool {
    let settings = &app.settings;
    if settings.boolean(SET_UP) {
        return false;
    }
    let fresh = !changed(settings) && !app.ari().has_history();
    let _ = settings.set_boolean(SET_UP, true);
    if fresh {
        present(window, app);
    }
    fresh
}

fn changed(settings: &gio::Settings) -> bool {
    settings.settings_schema().is_some_and(|schema| {
        schema
            .list_keys()
            .iter()
            .any(|key| settings.user_value(key).is_some())
    })
}

pub fn present(window: &impl IsA<gtk4::Widget>, app: &Rc<App>) {
    let dialog = adw::PreferencesDialog::builder()
        .title(gettext("Set Up Ari"))
        .content_width(preferences::WIDTH)
        .content_height(preferences::HEIGHT)
        .build();
    dialog.add(&welcome(&dialog, app));
    dialog.present(Some(window));
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Step {
    Language,
    Speech,
    Assistant,
    Microphone,
    Shortcut,
    Done,
}

impl Step {
    fn next(self) -> Option<Step> {
        Some(match self {
            Step::Language => Step::Speech,
            Step::Speech => Step::Assistant,
            Step::Assistant => Step::Microphone,
            Step::Microphone => Step::Shortcut,
            Step::Shortcut => Step::Done,
            Step::Done => return None,
        })
    }

    fn title(self) -> String {
        match self {
            Step::Language => gettext("Language"),
            Step::Speech => gettext("Speech"),
            Step::Assistant => gettext("Assistant"),
            Step::Microphone => gettext("Microphone"),
            Step::Shortcut => gettext("Shortcut and Startup"),
            Step::Done => gettext("Done"),
        }
    }
}

fn welcome(dialog: &adw::PreferencesDialog, app: &Rc<App>) -> adw::PreferencesPage {
    let start = pill(&gettext("Get Started"));
    start.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        app,
        move |_| push(&dialog, &app, Step::Language)
    ));
    let group = adw::PreferencesGroup::new();
    group.add(&banner(
        APP_ID,
        &gettext("Welcome to Ari"),
        &gettext(
            "Ari is an open-source assistant. A few steps get it listening and answering. You can change any of it later in Settings.",
        ),
        &start,
    ));
    let page = adw::PreferencesPage::new();
    page.add(&group);
    page
}

/// Show `step` after the page showing now.
fn push(dialog: &adw::PreferencesDialog, app: &Rc<App>, step: Step) {
    let (ari, settings) = (app.ari(), &app.settings);
    let host = SettingsHost::dialog(dialog);
    let page = adw::NavigationPage::builder().title(step.title()).build();
    let content: gtk4::Widget = match step {
        Step::Language => {
            let content = adw::PreferencesPage::new();
            content.add(&preferences::language_group(settings));
            content.upcast()
        }
        Step::Speech => {
            let content = adw::PreferencesPage::new();
            preferences::add_recognition(&content, settings, ari, &host);
            content.add(&preferences::voice_group(settings, ari));
            content.upcast()
        }
        Step::Assistant => preferences::assistant_page(app, &host, true).upcast(),
        Step::Microphone => microphone(dialog, &page, ari, settings).upcast(),
        Step::Shortcut => {
            let content = adw::PreferencesPage::new();
            content.add(&preferences::shortcut_group(app, &host));
            content.add(&preferences::startup_group(&host, settings));
            content.upcast()
        }
        Step::Done => done(dialog, app).upcast(),
    };
    let next = pill(&match step {
        Step::Done => gettext("Start Using Ari"),
        _ => gettext("Next"),
    });
    next.set_margin_top(12);
    next.set_margin_bottom(12);
    next.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        app,
        move |_| match step.next() {
            Some(step) => push(&dialog, &app, step),
            None => {
                dialog.close();
            }
        }
    ));
    let view = adw::ToolbarView::new();
    view.add_top_bar(&adw::HeaderBar::new());
    view.set_content(Some(&content));
    view.add_bottom_bar(&next);
    page.set_child(Some(&view));
    dialog.push_subpage(&page);
}

/// A level that moves while the microphone hears something, for as long as
/// `page` shows, and the wake word's switch.
fn microphone(
    dialog: &adw::PreferencesDialog,
    page: &adw::NavigationPage,
    ari: &Rc<Ari>,
    settings: &gio::Settings,
) -> adw::PreferencesPage {
    let silent =
        gettext("Ari can't hear the microphone. Check that one is connected and not muted.");
    let level = gtk4::LevelBar::builder()
        .min_value(0.0)
        .max_value(1.0)
        .margin_top(6)
        .build();
    let problem = gtk4::Label::builder()
        .wrap(true)
        .xalign(0.0)
        .visible(false)
        .css_classes(["error"])
        .build();
    let check = adw::PreferencesGroup::builder()
        .title(gettext("Microphone"))
        .description(gettext("Say something. The bar moves when Ari hears you."))
        .build();
    check.add(&level);
    check.add(&problem);
    let wake = adw::PreferencesGroup::new();
    wake.add(&preferences::wake_switch(settings));
    let content = adw::PreferencesPage::new();
    content.add(&check);
    content.add(&wake);

    // Dropped to stop the level, and the microphone with it.
    let checking: Rc<RefCell<Option<Check>>> = Rc::default();
    page.connect_shown(glib::clone!(
        #[weak]
        ari,
        #[weak]
        level,
        #[weak]
        problem,
        #[strong]
        checking,
        move |_| {
            problem.set_visible(false);
            let silent = silent.clone();
            let check = Check::start(
                &ari,
                glib::clone!(
                    #[weak]
                    level,
                    #[weak]
                    problem,
                    move |heard| match heard {
                        Some(heard) => {
                            problem.set_visible(false);
                            level.set_value(f64::from(heard));
                        }
                        None => {
                            level.set_value(0.0);
                            show_problem(&problem, &silent);
                        }
                    }
                ),
            );
            match check {
                Ok(check) => *checking.borrow_mut() = Some(check),
                Err(busy) => show_problem(&problem, &busy),
            }
        }
    ));
    page.connect_hidden(glib::clone!(
        #[strong]
        checking,
        move |_| {
            checking.take();
        }
    ));
    // A dialog closed on this page doesn't hide it first.
    dialog.connect_closed(move |_| {
        checking.take();
    });
    content
}

fn show_problem(label: &gtk4::Label, text: &str) {
    label.set_label(text);
    label.set_visible(true);
}

/// How to ask the first question, and with Cloud picked, a way to the
/// assistants to install.
fn done(dialog: &adw::PreferencesDialog, app: &Rc<App>) -> adw::StatusPage {
    let keys = if hyprland::running() {
        hyprland::Config::find()
            .is_some_and(|config| config.has(Block::Shortcut).unwrap_or(false))
            .then(|| "Super+A".to_string())
    } else {
        match app.shortcuts.state() {
            shortcut::State::Bound { keys, .. } if !keys.is_empty() => Some(keys),
            _ => None,
        }
    };
    let mut how = match keys {
        // Translators: {} is the keyboard shortcut, such as Super+A.
        Some(keys) => gettext("Press {} anywhere and ask “What time is it?”").replace("{}", &keys),
        None => gettext("Press the button beside the message field and ask “What time is it?”"),
    };
    if app.settings.boolean("wake-word") {
        how.push(' ');
        how.push_str(&gettext("Or say “Hey Ari, what time is it?”"));
    }
    let page = adw::StatusPage::builder()
        .icon_name("object-select-symbolic")
        .title(gettext("Ari Is Ready"))
        .description(how)
        .build();
    if app.settings.boolean(CLOUD_PENDING) {
        let browse = gtk4::Button::builder()
            .label(gettext("Browse Assistants"))
            .halign(gtk4::Align::Center)
            .css_classes(["pill"])
            .build();
        browse.connect_clicked(glib::clone!(
            #[weak]
            dialog,
            #[weak]
            app,
            move |_| {
                dialog.close();
                app.present().browse_assistants();
            }
        ));
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .build();
        column.append(
            &gtk4::Label::builder()
                .label(gettext(
                    "You picked a cloud assistant. Install one to have it answer.",
                ))
                .wrap(true)
                .justify(gtk4::Justification::Center)
                .build(),
        );
        column.append(&browse);
        page.set_child(Some(&column));
    }
    page
}

/// A logo, a heading, a line or two, and a button, centred.
fn banner(icon: &str, title: &str, text: &str, button: &gtk4::Button) -> gtk4::Box {
    let column = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(18)
        .margin_top(36)
        .build();
    column.append(
        &gtk4::Image::builder()
            .icon_name(icon)
            .pixel_size(96)
            .build(),
    );
    column.append(
        &gtk4::Label::builder()
            .label(title)
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .css_classes(["title-1"])
            .build(),
    );
    column.append(
        &gtk4::Label::builder()
            .label(text)
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .build(),
    );
    button.set_margin_top(12);
    column.append(button);
    column
}

fn pill(label: &str) -> gtk4::Button {
    gtk4::Button::builder()
        .label(label)
        .halign(gtk4::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build()
}
