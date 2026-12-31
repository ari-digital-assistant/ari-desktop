//! Settings' Calendar & Tasks page: the CalDAV account, such as the
//! user's Nextcloud, whose calendars and task lists skills add to.
//!
//! The words shown stay out of `glib::clone!`, where xgettext can't find
//! them.

use std::cell::RefCell;
use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::caldav::Collection;
use ari_desktop_core::calendar;
use ari_desktop_core::i18n::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::fields;
use crate::settings::SettingsHost;

/// The page's rows that change, and the rows of what's on the server, to
/// take out when it's shown again.
#[derive(Clone)]
struct Form {
    server: adw::EntryRow,
    username: adw::EntryRow,
    password: adw::PasswordEntryRow,
    /// "Saved" beside the password while one is kept.
    saved: gtk4::Label,
    found: adw::PreferencesGroup,
    removal: adw::PreferencesGroup,
    shown: Rc<RefCell<Vec<adw::ActionRow>>>,
}

pub fn page(ari: &Rc<Ari>, host: &SettingsHost) -> adw::PreferencesPage {
    let page = adw::PreferencesPage::builder()
        .title(gettext("Calendar & Tasks"))
        .icon_name("x-office-calendar-symbolic")
        .build();
    let account = adw::PreferencesGroup::builder()
        .title(gettext("Calendar Account"))
        .description(gettext(
            "Ari adds reminders and events to your calendars and task lists on a CalDAV server, such as Nextcloud. On Nextcloud, make an app password for Ari under Settings, Security.",
        ))
        .build();
    let password = adw::PasswordEntryRow::builder()
        .title(gettext("App Password"))
        .build();
    let form = Form {
        server: adw::EntryRow::builder()
            .title(gettext("Server Address"))
            .text(ari.settings.string("caldav-server"))
            .build(),
        username: adw::EntryRow::builder()
            .title(gettext("Username"))
            .text(ari.settings.string("caldav-username"))
            .build(),
        password: password.clone(),
        saved: fields::saved_secret(&password, calendar::saved_password(ari).is_some()),
        found: adw::PreferencesGroup::builder()
            .title(gettext("On the Server"))
            .build(),
        removal: adw::PreferencesGroup::new(),
        shown: Rc::default(),
    };
    let connect = adw::ButtonRow::builder().title(gettext("Connect")).build();
    // Added to the row's own classes: setting them would drop those.
    connect.add_css_class("suggested-action");
    account.add(&form.server);
    account.add(&form.username);
    account.add(&form.password);
    account.add(&connect);

    show_found(&form, ari.engine.calendar.found().as_deref());
    let remove = adw::ButtonRow::builder()
        .title(gettext("Remove Account"))
        .build();
    remove.add_css_class("destructive-action");
    form.removal.add(&remove);
    form.removal
        .set_visible(ari.engine.calendar.account().is_some());

    page.add(&account);
    page.add(&form.found);
    page.add(&form.removal);

    let Form {
        server,
        username,
        password,
        saved,
        found,
        removal,
        shown,
    } = form;
    connect.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        #[weak]
        server,
        #[weak]
        username,
        #[weak]
        password,
        #[weak]
        saved,
        #[weak]
        found,
        #[weak]
        removal,
        #[strong]
        shown,
        move |connect| {
            let form = Form {
                server,
                username,
                password,
                saved,
                found,
                removal,
                shown: shown.clone(),
            };
            connect_account(&ari, &host, form, connect);
        }
    ));
    remove.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[strong]
        host,
        #[weak]
        server,
        #[weak]
        username,
        #[weak]
        password,
        #[weak]
        saved,
        #[weak]
        found,
        #[weak]
        removal,
        #[strong]
        shown,
        move |button| {
            let form = Form {
                server,
                username,
                password,
                saved,
                found,
                removal,
                shown: shown.clone(),
            };
            confirm_removal(&ari, &host, form, button);
        }
    ));
    page
}

/// Find the calendars on the account typed in, then keep the account and
/// show what's there, or say why not.
fn connect_account(ari: &Rc<Ari>, host: &SettingsHost, form: Form, connect: &adw::ButtonRow) {
    connect.set_sensitive(false);
    connect.set_title(&gettext("Connecting…"));
    let (ari, host, connect) = (ari.clone(), host.clone(), connect.clone());
    let title = gettext("Connect");
    glib::spawn_future_local(async move {
        let connected = calendar::connect(
            &ari,
            &form.server.text(),
            &form.username.text(),
            &form.password.text(),
        )
        .await;
        connect.set_sensitive(true);
        connect.set_title(&title);
        let (collections, problem) = match connected {
            Ok(connected) => connected,
            Err(error) => {
                host.toast(&error);
                return;
            }
        };
        match problem {
            None => {
                form.password.set_text("");
                form.saved.set_visible(true);
            }
            Some(problem) => host.toast(&problem),
        }
        show_found(&form, Some(&collections));
        form.removal.set_visible(true);
    });
}

fn confirm_removal(ari: &Rc<Ari>, host: &SettingsHost, form: Form, button: &adw::ButtonRow) {
    let confirm = adw::AlertDialog::builder()
        .heading(gettext("Remove the calendar account?"))
        .body(gettext(
            "Ari stops adding to its calendars and task lists. What's already on the server stays there.",
        ))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    confirm.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("remove", &gettext("Remove")),
    ]);
    confirm.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    confirm.connect_response(
        Some("remove"),
        glib::clone!(
            #[weak]
            ari,
            #[strong]
            host,
            move |_, _| remove_account(&ari, &host, &form)
        ),
    );
    confirm.present(Some(button));
}

fn remove_account(ari: &Rc<Ari>, host: &SettingsHost, form: &Form) {
    form.server.set_text("");
    form.username.set_text("");
    form.password.set_text("");
    form.saved.set_visible(false);
    show_found(form, None);
    form.removal.set_visible(false);
    let (ari, host) = (ari.clone(), host.clone());
    glib::spawn_future_local(async move {
        if let Err(error) = calendar::forget(&ari).await {
            host.toast(&error);
        }
    });
}

/// List what Ari can add to on the server, or hide the list before the
/// server's been asked.
fn show_found(form: &Form, found: Option<&[Collection]>) {
    for row in form.shown.borrow_mut().drain(..) {
        form.found.remove(&row);
    }
    form.found.set_visible(found.is_some());
    let Some(found) = found else {
        return;
    };
    let rows: Vec<adw::ActionRow> = if found.is_empty() {
        vec![
            adw::ActionRow::builder()
                .title(gettext("No calendars or task lists Ari can add to"))
                .build(),
        ]
    } else {
        found
            .iter()
            .map(|collection| {
                adw::ActionRow::builder()
                    .title(&collection.name)
                    .subtitle(calendar::kind(collection))
                    .build()
            })
            .collect()
    };
    for row in &rows {
        form.found.add(row);
    }
    *form.shown.borrow_mut() = rows;
}
