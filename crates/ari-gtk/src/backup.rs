//! Settings backup: Export and Import on Settings, General
//! ([`ari_desktop_core::backup`]).

use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::backup;
use ari_desktop_core::i18n::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use crate::settings::SettingsHost;

/// Settings, General's group: Export and Import.
pub fn group(ari: &Rc<Ari>, host: &SettingsHost) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Back Up Settings"))
        .description(gettext(
            "Save your settings and the skills you use to a file, or load them from one. API keys and sign-ins are left out.",
        ))
        .build();
    let export = adw::ButtonRow::builder().title(gettext("Export…")).build();
    let import = adw::ButtonRow::builder().title(gettext("Import…")).build();
    export.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        move |row| {
            let window = row.root().and_downcast::<gtk4::Window>();
            glib::spawn_future_local(export_to_file(ari, host.clone(), window));
        }
    ));
    import.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        move |row| {
            let window = row.root().and_downcast::<gtk4::Window>();
            glib::spawn_future_local(import_from_file(ari, host.clone(), window));
        }
    ));
    group.add(&export);
    group.add(&import);
    group
}

async fn export_to_file(ari: Rc<Ari>, host: SettingsHost, window: Option<gtk4::Window>) {
    let dialog = gtk4::FileDialog::builder()
        .title(gettext("Export Settings"))
        .initial_name(backup::file_name())
        .build();
    let Ok(file) = dialog.save_future(window.as_ref()).await else {
        return;
    };
    let text = backup::export(&ari).await;
    let saved = file
        .replace_contents_future(
            text.into_bytes(),
            None,
            false,
            gio::FileCreateFlags::REPLACE_DESTINATION,
        )
        .await;
    match saved {
        Ok(_) => host.toast(&gettext("Settings exported")),
        Err((_, error)) => {
            warn!(%error, "couldn't save the settings backup");
            host.toast(&gettext("Couldn't save the settings file"));
        }
    }
}

async fn import_from_file(ari: Rc<Ari>, host: SettingsHost, window: Option<gtk4::Window>) {
    let dialog = gtk4::FileDialog::builder()
        .title(gettext("Import Settings"))
        .build();
    let Ok(file) = dialog.open_future(window.as_ref()).await else {
        return;
    };
    let tell = |heading: String, body: String| {
        let alert = adw::AlertDialog::new(Some(&heading), Some(&body));
        alert.add_response("ok", &gettext("OK"));
        alert.present(window.as_ref());
    };
    let backup = match file.load_contents_future().await {
        Ok((bytes, _)) => backup::parse(&bytes),
        Err(_) => Err(backup::unreadable()),
    };
    match backup {
        Ok(backup) => {
            host.toast(&gettext("Importing settings…"));
            let body = backup::import(&ari, backup).await;
            tell(gettext("Settings Imported"), body);
        }
        Err(error) => tell(gettext("Couldn't Import Settings"), error),
    }
}
