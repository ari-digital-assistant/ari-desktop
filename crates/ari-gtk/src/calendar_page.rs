//! Preferences' Calendar & Tasks page: the CalDAV account, such as the
//! user's Nextcloud, whose calendars and task lists skills add to.
//!
//! The words shown stay out of `glib::clone!`, where xgettext can't find
//! them.

use std::cell::RefCell;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::ari::Ari;
use crate::caldav::{Account, Client, Collection, Error};
use crate::calendar::PASSWORD_KEY;
use crate::skills::saving_failed;

/// Shown in place of a saved password, which is never handed out.
pub const SAVED: &str = "••••••••";

/// The page's rows that change, and the rows of what's on the server, to
/// take out when it's shown again.
#[derive(Clone)]
struct Form {
    server: adw::EntryRow,
    username: adw::EntryRow,
    password: adw::PasswordEntryRow,
    found: adw::PreferencesGroup,
    removal: adw::PreferencesGroup,
    shown: Rc<RefCell<Vec<adw::ActionRow>>>,
}

pub fn page(ari: &Rc<Ari>, dialog: &adw::PreferencesDialog) -> adw::PreferencesPage {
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
    let form = Form {
        server: adw::EntryRow::builder()
            .title(gettext("Server Address"))
            .text(ari.settings.string("caldav-server"))
            .build(),
        username: adw::EntryRow::builder()
            .title(gettext("Username"))
            .text(ari.settings.string("caldav-username"))
            .build(),
        password: adw::PasswordEntryRow::builder()
            .title(gettext("App Password"))
            .build(),
        found: adw::PreferencesGroup::builder()
            .title(gettext("On the Server"))
            .build(),
        removal: adw::PreferencesGroup::new(),
        shown: Rc::default(),
    };
    show_saved(&form.password, saved_password(ari).is_some());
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
        found,
        removal,
        shown,
    } = form;
    connect.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[weak]
        dialog,
        #[weak]
        server,
        #[weak]
        username,
        #[weak]
        password,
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
                found,
                removal,
                shown: shown.clone(),
            };
            connect_account(&ari, &dialog, form, connect);
        }
    ));
    remove.connect_activated(glib::clone!(
        #[weak]
        ari,
        #[weak]
        dialog,
        #[weak]
        server,
        #[weak]
        username,
        #[weak]
        password,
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
                found,
                removal,
                shown: shown.clone(),
            };
            confirm_removal(&ari, &dialog, form, button);
        }
    ));
    page
}

/// Show the dots in `row` when there's a `saved` secret behind it. Typing
/// or pasting into the dots replaces them.
pub fn show_saved(row: &adw::PasswordEntryRow, saved: bool) {
    if saved {
        row.set_text(SAVED);
    }
    row.connect_changed(|entry| {
        let text = entry.text();
        if text != SAVED && text.contains(SAVED) {
            entry.set_text(&text.replace(SAVED, ""));
            entry.set_position(-1);
        }
    });
}

fn saved_password(ari: &Ari) -> Option<String> {
    let (skill, key) = PASSWORD_KEY;
    ari.engine
        .settings
        .get(skill, key)
        .filter(|saved| !saved.is_empty())
}

/// Find the calendars on the account typed in, then keep the account and
/// show what's there, or say why not.
fn connect_account(
    ari: &Rc<Ari>,
    dialog: &adw::PreferencesDialog,
    form: Form,
    connect: &adw::ButtonRow,
) {
    let typed = form.password.text();
    let password = if typed == SAVED {
        saved_password(ari).unwrap_or_default()
    } else {
        typed.trim().to_string()
    };
    let account = Account {
        server: form.server.text().trim().to_string(),
        username: form.username.text().trim().to_string(),
        password,
    };
    if account.server.is_empty() || account.username.is_empty() || account.password.is_empty() {
        dialog.add_toast(adw::Toast::new(&gettext(
            "Fill in the server address, username and app password.",
        )));
        return;
    }
    connect.set_sensitive(false);
    connect.set_title(&gettext("Connecting…"));
    let (ari, dialog, connect) = (ari.clone(), dialog.clone(), connect.clone());
    let title = gettext("Connect");
    glib::spawn_future_local(async move {
        let tried = account.clone();
        let discovered = gio::spawn_blocking(move || Client::new(&tried)?.discover())
            .await
            .unwrap_or(Err(Error::Unreachable));
        connect.set_sensitive(true);
        connect.set_title(&title);
        let collections = match discovered {
            Ok(collections) => collections,
            Err(error) => {
                dialog.add_toast(adw::Toast::new(&describe(error)));
                return;
            }
        };
        if let Err(error) = keep(&ari, &account).await {
            dialog.add_toast(adw::Toast::new(&saving_failed(&error)));
        }
        show_found(&form, Some(&collections));
        form.removal.set_visible(true);
        ari.engine.calendar.set_account(Some(account), collections);
    });
}

/// Keep `account`: the server and username in settings, the password in
/// the keyring.
async fn keep(ari: &Ari, account: &Account) -> Result<(), String> {
    ari.settings
        .set_string("caldav-server", &account.server)
        .and_then(|()| {
            ari.settings
                .set_string("caldav-username", &account.username)
        })
        .map_err(|error| error.to_string())?;
    let (skill, key) = PASSWORD_KEY;
    ari.engine
        .settings
        .set(skill, key, &account.password, true)
        .await
}

fn confirm_removal(
    ari: &Rc<Ari>,
    dialog: &adw::PreferencesDialog,
    form: Form,
    button: &adw::ButtonRow,
) {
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
            #[weak]
            dialog,
            move |_, _| remove_account(&ari, &dialog, &form)
        ),
    );
    confirm.present(Some(button));
}

fn remove_account(ari: &Rc<Ari>, dialog: &adw::PreferencesDialog, form: &Form) {
    ari.engine.calendar.set_account(None, Vec::new());
    let _ = ari.settings.set_string("caldav-server", "");
    let _ = ari.settings.set_string("caldav-username", "");
    form.server.set_text("");
    form.username.set_text("");
    form.password.set_text("");
    show_found(form, None);
    form.removal.set_visible(false);
    let (ari, dialog) = (ari.clone(), dialog.clone());
    glib::spawn_future_local(async move {
        let (skill, key) = PASSWORD_KEY;
        if let Err(error) = ari.engine.settings.set(skill, key, "", true).await {
            dialog.add_toast(adw::Toast::new(&saving_failed(&error)));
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
                let what = match (collection.events, collection.tasks) {
                    (true, true) => gettext("Calendar and task list"),
                    (true, false) => gettext("Calendar"),
                    _ => gettext("Task list"),
                };
                adw::ActionRow::builder()
                    .title(&collection.name)
                    .subtitle(what)
                    .build()
            })
            .collect()
    };
    for row in &rows {
        form.found.add(row);
    }
    *form.shown.borrow_mut() = rows;
}

fn describe(error: Error) -> String {
    match error {
        Error::Address => gettext("That isn't a server address."),
        Error::Unreachable => {
            gettext("Couldn't reach the server. Check the address and your connection.")
        }
        Error::SignIn => gettext("The server turned down that username and app password."),
        Error::NotCalDav => {
            gettext("Couldn't find calendars at that address. Try the server's CalDAV address.")
        }
        Error::Status(code) => {
            gettext("The server answered with error {}.").replace("{}", &code.to_string())
        }
        Error::Unreadable => gettext("Couldn't read the server's answer."),
    }
}
