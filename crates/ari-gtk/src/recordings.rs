//! The recordings the voice session keeps, on Settings, Developer.

use ari_desktop_core::i18n::gettext;
use ari_desktop_core::recordings::{count, delete_all, describe, dir};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

/// The Recordings group of Settings: what to keep, and what's kept.
pub fn group(settings: &gio::Settings) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Recordings"))
        .description(gettext(
            "For finding out why Ari woke by mistake or misheard. Recordings stay on this computer, and only the newest are kept.",
        ))
        .build();
    for (key, title, subtitle) in [
        (
            "keep-false-wake-audio",
            gettext("Keep False Wakes"),
            gettext("When Ari wakes for something nobody said to it, keep the recording."),
        ),
        (
            "keep-wake-audio",
            gettext("Keep Wakes"),
            gettext("When Ari wakes because someone called it, keep that moment."),
        ),
        (
            "keep-command-audio",
            gettext("Keep What You Say"),
            gettext(
                "Keep a recording of everything you say to Ari, with what it heard, so a mishearing can be traced back to the audio.",
            ),
        ),
    ] {
        let row = adw::SwitchRow::builder()
            .title(title)
            .subtitle(subtitle)
            .build();
        settings.bind(key, &row, "active").build();
        group.add(&row);
    }

    let kept = adw::ActionRow::builder().title(gettext("Kept")).build();
    let open = gtk4::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text(gettext("Open Folder"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let delete = gtk4::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(gettext("Delete All"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    kept.add_suffix(&open);
    kept.add_suffix(&delete);
    let show = glib::clone!(
        #[weak]
        kept,
        #[weak]
        open,
        #[weak]
        delete,
        move || {
            let (n, bytes) = count(&dir());
            kept.set_subtitle(&describe(n, bytes));
            open.set_sensitive(n > 0);
            delete.set_sensitive(n > 0);
        }
    );
    show();

    open.connect_clicked(|button| {
        gtk4::FileLauncher::new(Some(&gio::File::for_path(dir()))).launch(
            button.root().and_downcast_ref::<gtk4::Window>(),
            gio::Cancellable::NONE,
            |result| {
                if let Err(error) = result {
                    warn!(%error, "couldn't open the recordings folder");
                }
            },
        );
    });
    delete.connect_clicked(move |button| {
        let confirm = adw::AlertDialog::builder()
            .heading(gettext("Delete All Recordings?"))
            .body(gettext(
                "The recordings Ari kept are deleted from this computer.",
            ))
            .close_response("cancel")
            .default_response("cancel")
            .build();
        confirm.add_responses(&[
            ("cancel", &gettext("Cancel")),
            ("delete", &gettext("Delete")),
        ]);
        confirm.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
        let show = show.clone();
        confirm.connect_response(Some("delete"), move |_, _| {
            if let Err(error) = delete_all(&dir()) {
                warn!(%error, "couldn't delete the recordings");
            }
            show();
        });
        confirm.present(Some(button));
    });
    group.add(&kept);
    group
}
