//! Settings, Developer's sharing of the recordings Ari keeps
//! (`ari_desktop_core::sharing`).

use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::settings::Settings;
use ari_desktop_core::sharing::{self, CODE, HAS_SHARED, KINDS};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::preferences::on_setting_changed;
use crate::settings::SettingsHost;

/// Why share, what, the contributor code, and deleting what's been shared.
pub fn groups(
    ari: &Rc<Ari>,
    settings: &gio::Settings,
    host: &SettingsHost,
) -> Vec<adw::PreferencesGroup> {
    let why = adw::PreferencesGroup::builder()
        .title(gettext("Why Share?"))
        .description(gettext(
            "Ari's wake word was trained on a handful of voices in a handful of rooms. Recordings from real computers, real accents and real rooms are the only thing that will make it better at hearing people it has never heard.\n\nSharing is off by default and entirely optional. Ari works exactly the same with it off. Only the kinds you switch on are sent, never over a metered connection, and only recordings made after you agreed: nothing already on this computer is sent. They go to a private store under an anonymous code, with no account, no name and nothing tying them to your bug reports.\n\nRecordings can carry other people's voices and whatever was being said near your computer. Please only share what you would be comfortable with a stranger hearing.",
        ))
        .build();

    let what = adw::PreferencesGroup::builder()
        .title(gettext("What to Share"))
        .build();
    let needs_keep = gettext(
        "Ari isn't keeping these, so there's nothing to share. Switch on the matching Keep above first.",
    );
    for (key, keep, title) in [
        (KINDS[0].0, KINDS[0].1, gettext("Share Wakes")),
        (KINDS[1].0, KINDS[1].1, gettext("Share False Wakes")),
        (KINDS[2].0, KINDS[2].1, gettext("Share What You Say")),
    ] {
        let row = adw::SwitchRow::builder().title(title).build();
        settings.bind(key, &row, "active").build();
        let show = glib::clone!(
            #[weak]
            row,
            #[strong]
            needs_keep,
            move |settings: &gio::Settings| {
                let allowed = settings.boolean(keep);
                row.set_sensitive(allowed);
                row.set_subtitle(if allowed { "" } else { &needs_keep });
            }
        );
        show(settings);
        on_setting_changed(settings, keep, &row, show);
        what.add(&row);
    }

    let code = adw::PreferencesGroup::builder()
        .title(gettext("Your Contributor Code"))
        .description(gettext(
            "The only name attached to anything you share. Keep a copy somewhere safe: it's how you ask for your recordings to be deleted if you lose this computer or reinstall Ari.",
        ))
        .build();
    let code_row = adw::ActionRow::builder().css_classes(["monospace"]).build();
    let copy = gtk4::Button::builder()
        .label(gettext("Copy"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    code_row.add_suffix(&copy);
    code.add(&code_row);
    let restore = adw::ButtonRow::builder()
        .title(gettext("I Have a Code from a Previous Install"))
        .build();
    code.add(&restore);
    let delete = adw::ButtonRow::builder()
        .title(gettext("Delete My Shared Data"))
        .css_classes(["destructive-action"])
        .build();
    code.add(&delete);

    let show = glib::clone!(
        #[weak]
        code_row,
        #[weak]
        delete,
        move |settings: &gio::Settings| {
            let id = settings.string(CODE);
            code_row.set_title(&id);
            code_row.set_visible(!id.is_empty());
            delete.set_visible(settings.boolean(HAS_SHARED));
        }
    );
    show(settings);
    for key in [CODE, HAS_SHARED] {
        on_setting_changed(settings, key, &code, show.clone());
    }

    let copied = gettext("Contributor code copied");
    copy.connect_clicked(glib::clone!(
        #[weak]
        settings,
        #[strong]
        host,
        move |button| {
            button.clipboard().set_text(&settings.string(CODE));
            host.toast(&copied);
        }
    ));
    restore.connect_activated(glib::clone!(
        #[weak]
        ari,
        move |row| ask_for_code(&ari.settings, row)
    ));
    delete.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        move |row| confirm_delete(&ari, &host, row)
    ));

    vec![why, what, code]
}

/// Take on a contributor code from before, so deleting reaches what was
/// sent under it.
fn ask_for_code(settings: &Settings, parent: &impl IsA<gtk4::Widget>) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Enter Your Contributor Code")),
        Some(&gettext(
            "Paste the code you saved from a previous install. Ari will share under that code from now on, and Delete My Shared Data will reach the recordings you sent before.",
        )),
    );
    let entry = gtk4::Entry::builder().activates_default(true).build();
    let invalid = gtk4::Label::builder()
        .label(gettext("That doesn't look like a contributor code."))
        .wrap(true)
        .xalign(0.0)
        .css_classes(["error", "caption"])
        .visible(false)
        .build();
    let extra = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    extra.append(&entry);
    extra.append(&invalid);
    dialog.set_extra_child(Some(&extra));
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("use", &gettext("Use This Code")),
    ]);
    dialog.set_response_appearance("use", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("use"));
    dialog.set_close_response("cancel");
    dialog.set_response_enabled("use", false);
    entry.connect_changed(glib::clone!(
        #[weak]
        dialog,
        #[weak]
        invalid,
        move |entry| {
            let text = entry.text();
            let valid = sharing::is_code(&text);
            dialog.set_response_enabled("use", valid);
            invalid.set_visible(!valid && !text.trim().is_empty());
        }
    ));
    dialog.connect_response(
        Some("use"),
        glib::clone!(
            #[strong]
            settings,
            #[weak]
            entry,
            move |_, _| sharing::use_code(&settings, &entry.text())
        ),
    );
    dialog.present(Some(parent));
}

/// Ask the server to erase everything shared under the contributor code,
/// then switch sharing off.
fn confirm_delete(ari: &Rc<Ari>, host: &SettingsHost, parent: &impl IsA<gtk4::Widget>) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Delete Your Shared Data?")),
        Some(&gettext(
            "Every recording you have shared will be erased, and sharing will be switched off. Recordings already used to train a model can't be taken back out of it. Nothing on this computer is touched.",
        )),
    );
    dialog.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("delete", &gettext("Delete")),
    ]);
    dialog.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("cancel");
    dialog.set_default_response(Some("cancel"));
    dialog.connect_response(
        Some("delete"),
        glib::clone!(
            #[strong]
            ari,
            #[strong]
            host,
            move |_, _| {
                let (ari, host) = (ari.clone(), host.clone());
                glib::spawn_future_local(async move {
                    host.toast(&sharing::delete_shared(&ari.settings).await);
                });
            }
        ),
    );
    dialog.present(Some(parent));
}
