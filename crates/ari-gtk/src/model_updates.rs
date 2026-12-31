//! Settings' Auto-Update page: whether Ari looks for newer models, and the
//! ones it found (`ari_desktop_core::model_updates`).

use std::cell::RefCell;
use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::model_updates::{
    self, CHECKED_AT, ENABLED, Model, ModelUpdate, ON_METERED, TOLD, check, in_use, pending, told,
};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::info;

use crate::chat;
use crate::preferences::{download_state, on_setting_changed};
use crate::settings::SettingsHost;

/// The Auto-Update page: whether to look, what can be updated, and the
/// models in use with their versions.
pub fn page(ari: &Rc<Ari>, settings: &gio::Settings, host: &SettingsHost) -> adw::PreferencesPage {
    let look = adw::PreferencesGroup::new();
    let enabled = adw::SwitchRow::builder()
        .title(gettext("Look for Model Updates"))
        .subtitle(gettext(
            "Once a day, Ari looks for newer versions of the speech and assistant models it uses. A notification tells you, and nothing downloads until you say so.",
        ))
        .build();
    settings.bind(ENABLED, &enabled, "active").build();
    let metered = adw::SwitchRow::builder()
        .title(gettext("Use Metered Connections"))
        .subtitle(gettext(
            "Leave this off to look only when the connection isn't metered.",
        ))
        .build();
    settings.bind(ON_METERED, &metered, "active").build();
    settings.bind(ENABLED, &metered, "sensitive").get().build();
    let checked = adw::ActionRow::builder()
        .title(gettext("Last Checked"))
        .build();
    let check_now = gtk4::Button::builder()
        .label(gettext("Check Now"))
        .valign(gtk4::Align::Center)
        .build();
    checked.add_suffix(&check_now);
    look.add(&enabled);
    look.add(&metered);
    look.add(&checked);

    let updates = adw::PreferencesGroup::builder()
        .title(gettext("Available Updates"))
        .build();
    let models = adw::PreferencesGroup::builder()
        .title(gettext("Models in Use"))
        .build();
    let skips = adw::PreferencesGroup::new();
    let reset = adw::ButtonRow::builder()
        .title(gettext("Reset Skipped Versions"))
        .build();
    reset.connect_activated(glib::clone!(
        #[weak]
        ari,
        move |_| model_updates::forget_skipped(&ari)
    ));
    skips.add(&reset);

    let page = adw::PreferencesPage::new();
    for group in [&look, &updates, &models, &skips] {
        page.add(group);
    }

    let rows: Rc<RefCell<Vec<(adw::PreferencesGroup, adw::ActionRow)>>> = Rc::default();
    let show = Rc::new(glib::clone!(
        #[weak]
        ari,
        #[weak]
        checked,
        #[weak]
        check_now,
        #[weak]
        updates,
        #[weak]
        models,
        #[weak]
        skips,
        move || {
            for (group, row) in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let add = |group: &adw::PreferencesGroup, row: adw::ActionRow| {
                group.add(&row);
                rows.borrow_mut().push((group.clone(), row));
            };
            let pending = pending(&ari);
            updates.set_visible(!pending.is_empty());
            for update in &pending {
                add(&updates, update_row(&ari, update));
            }
            let in_use = in_use(&ari);
            check_now.set_sensitive(ari.settings.boolean(ENABLED) && !in_use.is_empty());
            if in_use.is_empty() {
                add(&models, no_models_row());
            }
            for model in &in_use {
                add(&models, model_row(model));
            }
            skips.set_visible(model_updates::any_skipped(&ari));
            checked.set_subtitle(&last_checked(&ari));
        }
    ));
    show();
    on_setting_changed(
        settings,
        ENABLED,
        &page,
        glib::clone!(
            #[weak]
            ari,
            #[strong]
            show,
            move |_| {
                told(&ari);
                show();
            }
        ),
    );
    for key in [TOLD, CHECKED_AT] {
        let show = show.clone();
        on_setting_changed(settings, key, &page, move |_| show());
    }
    // Worded out here: xgettext doesn't look inside glib::clone!.
    let (label, checking) = (gettext("Check Now"), gettext("Checking…"));
    let up_to_date = gettext("Your models are up to date");
    let failed = gettext("Couldn't check for updates. Check your connection and try again.");
    check_now.connect_clicked(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        move |button| {
            button.set_sensitive(false);
            button.set_label(&checking);
            let (label, up_to_date, failed) = (label.clone(), up_to_date.clone(), failed.clone());
            let host = host.clone();
            glib::spawn_future_local(glib::clone!(
                #[weak]
                button,
                async move {
                    match check(&ari).await {
                        Ok(()) => {
                            told(&ari);
                            if pending(&ari).is_empty() {
                                host.toast(&up_to_date);
                            }
                        }
                        Err(error) => {
                            info!(error, "couldn't check for model updates");
                            host.toast(&failed);
                        }
                    }
                    button.set_label(&label);
                    button.set_sensitive(true);
                }
            ));
        }
    ));
    page
}

fn last_checked(ari: &Ari) -> String {
    match ari.settings.int64(CHECKED_AT) {
        0 => gettext("Never"),
        at => chat::ago(at),
    }
}

/// An update to have or to skip.
fn update_row(ari: &Rc<Ari>, update: &ModelUpdate) -> adw::ActionRow {
    let ModelUpdate { model, manifest } = update;
    let model = *model;
    let versions = match model.version() {
        Some(installed) => format!("{installed} → {}", manifest.version),
        None => manifest.version.clone(),
    };
    let size = glib::format_size(manifest.total_size_bytes());
    let released = manifest
        .released_at
        .as_deref()
        .and_then(|at| glib::DateTime::from_iso8601(at, None).ok())
        .and_then(|at| at.to_local().ok()?.format("%x").ok());
    let about = match released {
        Some(date) => gettext("{size}, released {date}")
            .replace("{size}", &size)
            .replace("{date}", &date),
        None => size.to_string(),
    };
    let row = adw::ActionRow::builder()
        .title(model.name())
        .subtitle(format!("{versions}\n{about}"))
        .build();
    let skip = gtk4::Button::builder()
        .label(gettext("Skip This Version"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let skipped = update.clone();
    skip.connect_clicked(glib::clone!(
        #[weak]
        ari,
        move |_| model_updates::skip(&ari, &skipped)
    ));
    row.add_suffix(&skip);
    row.add_suffix(&download_state(
        ari,
        model.id(),
        false,
        gettext("Update"),
        None,
        None,
        move |ari| model.download(ari),
    ));
    row
}

fn model_row(model: &Model) -> adw::ActionRow {
    let subtitle = match model.version() {
        Some(version) => gettext("Version {}").replace("{}", &version),
        None => gettext("Version not known until Ari checks"),
    };
    adw::ActionRow::builder()
        .title(model.name())
        .subtitle(subtitle)
        .build()
}

fn no_models_row() -> adw::ActionRow {
    adw::ActionRow::builder()
        .title(gettext("No models downloaded yet"))
        .css_classes(["dim-label"])
        .build()
}
