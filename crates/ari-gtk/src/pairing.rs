//! Settings' Devices page: this computer's name, the devices paired with
//! it, and pairing more: a QR code for a phone to scan, or a short code for
//! another computer to type. Below them, connecting Loft, by a code too.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use ari_devices::{Error, Kind, Member};
use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use libadwaita as adw;
use libadwaita::prelude::*;

use crate::devices::Devices;
use crate::loft::{Loft, Refusal};
use crate::settings::SettingsHost;

/// Pixels a side for each of the QR code's squares, and the white margin
/// around it, in squares, that scanners need.
const MODULE: usize = 8;
const QUIET: usize = 4;

pub fn page(devices: &Rc<Devices>, host: &SettingsHost) -> adw::PreferencesPage {
    let name = adw::EntryRow::builder()
        .title(gettext("This Computer's Name"))
        .text(devices.name())
        .show_apply_button(true)
        .build();
    name.connect_apply(glib::clone!(
        #[weak]
        devices,
        move |row| {
            let name = row.text().trim().to_string();
            if !name.is_empty() {
                devices.rename(name);
            }
        }
    ));
    let this = adw::PreferencesGroup::new();
    this.add(&name);

    let paired = adw::PreferencesGroup::builder()
        .title(gettext("Paired Devices"))
        .description(gettext(
            "Your devices that work together with Ari on this computer. They find each other on the local network.",
        ))
        .build();
    let rows: Rc<RefCell<Vec<adw::ActionRow>>> = Rc::default();
    show_paired(devices, host, &paired, &rows);
    devices.on_change(glib::clone!(
        #[weak]
        paired,
        #[weak]
        devices,
        #[strong]
        host,
        #[upgrade_or]
        glib::ControlFlow::Break,
        move || {
            show_paired(&devices, &host, &paired, &rows);
            glib::ControlFlow::Continue
        }
    ));

    let phone = navigation_row(
        &gettext("Pair a Phone"),
        &gettext("Show a code for Ari on the phone to scan."),
    );
    phone.connect_activated(glib::clone!(
        #[weak]
        devices,
        #[strong]
        host,
        move |_| host.push(&qr_page(&devices, &host))
    ));
    let computer = navigation_row(
        &gettext("Pair Another Computer"),
        &gettext("Show a short code for it to type, or type the one it shows."),
    );
    computer.connect_activated(glib::clone!(
        #[weak]
        devices,
        #[strong]
        host,
        move |_| host.push(&code_page(&devices, &host))
    ));
    let pair = adw::PreferencesGroup::builder()
        .title(gettext("Pair"))
        .build();
    pair.add(&phone);
    pair.add(&computer);

    let page = adw::PreferencesPage::builder()
        .title(gettext("Devices"))
        .icon_name("phone-symbolic")
        .build();
    page.add(&this);
    page.add(&paired);
    page.add(&pair);
    page
}

/// List the paired devices in `group`, replacing `rows`, each with its remove
/// button.
fn show_paired(
    devices: &Rc<Devices>,
    host: &SettingsHost,
    group: &adw::PreferencesGroup,
    rows: &RefCell<Vec<adw::ActionRow>>,
) {
    for row in rows.borrow_mut().drain(..) {
        group.remove(&row);
    }
    let members = devices.paired();
    if members.is_empty() {
        let row = adw::ActionRow::builder()
            .title(gettext("No paired devices yet."))
            .css_classes(["dim-label"])
            .build();
        group.add(&row);
        rows.borrow_mut().push(row);
    }
    for member in members {
        let (icon, kind) = match member.kind {
            Kind::Phone => ("phone-symbolic", gettext("Phone")),
            Kind::Computer => ("computer-symbolic", gettext("Computer")),
        };
        let row = adw::ActionRow::builder()
            .title(&member.name)
            .subtitle(kind)
            .build();
        row.add_prefix(&gtk4::Image::from_icon_name(icon));
        let remove = gtk4::Button::builder()
            .icon_name("user-trash-symbolic")
            .tooltip_text(gettext("Remove"))
            .valign(gtk4::Align::Center)
            .css_classes(["flat"])
            .build();
        remove.connect_clicked(glib::clone!(
            #[weak]
            devices,
            #[strong]
            host,
            move |button| confirm_removal(&devices, &host, button, &member)
        ));
        row.add_suffix(&remove);
        group.add(&row);
        rows.borrow_mut().push(row);
    }
}

fn confirm_removal(
    devices: &Rc<Devices>,
    host: &SettingsHost,
    button: &gtk4::Button,
    member: &Member,
) {
    let confirm = adw::AlertDialog::builder()
        .heading(gettext("Remove {}?").replace("{}", &member.name))
        .body(gettext(
            "It stops working with your other devices until it's paired again.",
        ))
        .close_response("cancel")
        .default_response("cancel")
        .build();
    confirm.add_responses(&[
        ("cancel", &gettext("Cancel")),
        ("remove", &gettext("Remove")),
    ]);
    confirm.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
    let (id, name) = (member.id(), member.name.clone());
    confirm.connect_response(
        Some("remove"),
        glib::clone!(
            #[weak]
            devices,
            #[strong]
            host,
            move |_, _| {
                let (name, host) = (name.clone(), host.clone());
                glib::spawn_future_local(async move {
                    if devices.remove(id).await.is_err() {
                        host.toast(&removal_failed(&name));
                    }
                });
            }
        ),
    );
    confirm.present(Some(button));
}

/// A QR code for a phone to scan, closing once a device has paired.
fn qr_page(devices: &Rc<Devices>, host: &SettingsHost) -> adw::NavigationPage {
    let content = column();
    match devices.invite() {
        Ok(invite) => match qr_texture(&invite.encode()) {
            Some(texture) => {
                let picture = gtk4::Picture::builder()
                    .paintable(&texture)
                    .can_shrink(false)
                    .halign(gtk4::Align::Center)
                    .build();
                content.append(&picture);
                content.append(&wrapped(&gettext(
                    "In Ari on the phone, open Settings, then Devices, and scan this code. It works once, for five minutes.",
                )));
            }
            None => content.append(&wrapped(&gettext("The code is too long to show."))),
        },
        Err(error) => content.append(&wrapped(&failed(&error))),
    }
    let page = subpage(&gettext("Pair a Phone"), &content);
    close_on_pairing(devices, host, &page);
    page
}

/// A short code for another computer to type, and a field to type the one
/// it shows, closing once a device has paired.
fn code_page(devices: &Rc<Devices>, host: &SettingsHost) -> adw::NavigationPage {
    let content = column();
    match devices.offer_code() {
        Ok(code) => {
            let shown = gtk4::Label::builder()
                .label(format!("{} {}", &code[..4], &code[4..]))
                .selectable(true)
                .css_classes(["title-1", "numeric"])
                .build();
            content.append(&shown);
            content.append(&wrapped(&gettext(
                "On the other computer, open Ari's Settings, then Devices, Pair Another Computer, and type this code. It works once, for five minutes.",
            )));
        }
        Err(error) => content.append(&wrapped(&failed(&error))),
    }
    let typed = adw::EntryRow::builder()
        .title(gettext("Or Type the Other Computer's Code"))
        .show_apply_button(true)
        .input_purpose(gtk4::InputPurpose::Digits)
        .build();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&typed);
    content.append(&list);
    let status = wrapped("");
    content.append(&status);
    typed.connect_apply(glib::clone!(
        #[weak]
        devices,
        #[weak]
        status,
        move |row| {
            let code = row.text().to_string();
            row.set_sensitive(false);
            status.remove_css_class("error");
            status.set_label(&looking());
            let row = row.clone();
            glib::spawn_future_local(async move {
                match devices.pair_by_code(code).await {
                    Ok(member) => {
                        status.set_label(&paired_with(&member.name));
                    }
                    Err(error) => {
                        status.add_css_class("error");
                        status.set_label(&failed(&error));
                        row.set_sensitive(true);
                    }
                }
            });
        }
    ));
    let page = subpage(&gettext("Pair Another Computer"), &content);
    close_on_pairing(devices, host, &page);
    page
}

/// The apps on this computer that send messages for Ari: Loft, to connect or
/// disconnect.
pub fn connected_apps(loft: &Arc<Loft>, host: &SettingsHost) -> adw::PreferencesGroup {
    let connect = gtk4::Button::builder()
        .label(gettext("Connect"))
        .valign(gtk4::Align::Center)
        .build();
    connect.connect_clicked(glib::clone!(
        #[strong]
        loft,
        #[strong]
        host,
        move |_| host.push(&loft_page(&loft, &host))
    ));
    let disconnect = gtk4::Button::builder()
        .label(gettext("Disconnect"))
        .valign(gtk4::Align::Center)
        .build();
    let row = adw::ActionRow::builder().title("Loft").build();
    row.add_suffix(&connect);
    row.add_suffix(&disconnect);
    let show = glib::clone!(
        #[strong]
        loft,
        #[weak]
        row,
        #[weak]
        connect,
        #[weak]
        disconnect,
        move || {
            let connected = loft.connected();
            connect.set_visible(!connected);
            disconnect.set_visible(connected);
            row.set_subtitle(&connection(connected));
            if connected {
                glib::spawn_future_local(show_accounts(loft.clone(), row));
            }
        }
    );
    disconnect.connect_clicked(glib::clone!(
        #[strong]
        loft,
        #[strong]
        show,
        move |_| {
            let (loft, show) = (loft.clone(), show.clone());
            glib::spawn_future_local(async move {
                loft.disconnect().await;
                show();
            });
        }
    ));
    // Also on the way back from connecting it.
    row.connect_map(move |_| show());
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Connected Apps"))
        .description(gettext(
            "Loft keeps you signed in to WhatsApp, Telegram, Slack and Messenger, and sends your messages there for Ari. Without it, your phone does. Matrix can go through it too: choose that in the Messages skill's settings.",
        ))
        .build();
    group.add(&row);
    group
}

/// Name on `row` the accounts Ari can send by, once Loft says, if it's open.
async fn show_accounts(loft: Arc<Loft>, row: adw::ActionRow) {
    match loft.accounts_if_open().await {
        Ok(accounts) if accounts.is_empty() => {
            row.set_subtitle(&gettext("Connected, with nothing to send by yet."));
        }
        Ok(accounts) => {
            let names: Vec<_> = accounts.iter().map(|a| a.name.as_str()).collect();
            let sends_by = gettext("Connected: {}").replace("{}", &names.join(", "));
            // An account's name is the user's, and a row's text is markup.
            row.set_subtitle(&glib::markup_escape_text(&sends_by));
        }
        // It dropped the connection. The buttons follow next time.
        Err(Refusal::NotPaired) => row.set_subtitle(&connection(false)),
        Err(_) => {}
    }
}

/// Where to find Loft's code, and a field to type it, closing once they're
/// connected.
fn loft_page(loft: &Arc<Loft>, host: &SettingsHost) -> adw::NavigationPage {
    let content = column();
    content.append(&wrapped(&gettext(
        "In Loft's settings, open Connected Apps, turn on “Let other apps send messages”, and choose “Pair an app”. Type the code it shows here. It works once, for two minutes.",
    )));
    let typed = adw::EntryRow::builder()
        .title(gettext("Code From Loft"))
        .show_apply_button(true)
        .input_purpose(gtk4::InputPurpose::Digits)
        .build();
    let list = gtk4::ListBox::builder()
        .selection_mode(gtk4::SelectionMode::None)
        .css_classes(["boxed-list"])
        .build();
    list.append(&typed);
    content.append(&list);
    let status = wrapped("");
    status.add_css_class("error");
    content.append(&status);
    typed.connect_apply(glib::clone!(
        #[strong]
        loft,
        #[strong]
        host,
        #[weak]
        status,
        move |row| {
            let code = row.text().to_string();
            row.set_sensitive(false);
            status.set_label("");
            let (loft, host, row) = (loft.clone(), host.clone(), row.clone());
            glib::spawn_future_local(async move {
                match loft.connect(code).await {
                    Ok(()) => {
                        host.toast(&loft_connected());
                        if row.is_mapped() {
                            host.pop();
                        }
                    }
                    Err(refusal) => {
                        status.set_label(&not_connected(refusal));
                        row.set_sensitive(true);
                    }
                }
            });
        }
    ));
    subpage(&gettext("Connect Loft"), &content)
}

/// Close `page` when a device pairs while it's open, saying who with: the
/// Devices page it goes back to lists them.
fn close_on_pairing(devices: &Rc<Devices>, host: &SettingsHost, page: &adw::NavigationPage) {
    let before: Vec<_> = devices.paired().iter().map(Member::id).collect();
    devices.on_change(glib::clone!(
        #[weak]
        devices,
        #[strong]
        host,
        #[weak]
        page,
        #[upgrade_or]
        glib::ControlFlow::Break,
        move || {
            let paired = devices.paired();
            let Some(new) = paired.iter().find(|m| !before.contains(&m.id())) else {
                return glib::ControlFlow::Continue;
            };
            host.toast(&paired_with(&new.name));
            if page.is_mapped() {
                host.pop();
            }
            glib::ControlFlow::Break
        }
    ));
}

// Outside the `glib::clone!` blocks that use them: xgettext doesn't look
// inside macros.
fn paired_with(name: &str) -> String {
    gettext("Paired with {}.").replace("{}", name)
}

fn removal_failed(name: &str) -> String {
    gettext("Couldn't remove {}.").replace("{}", name)
}

fn connection(connected: bool) -> String {
    if connected {
        gettext("Connected")
    } else {
        gettext("Not connected")
    }
}

fn loft_connected() -> String {
    gettext("Connected to Loft.")
}

/// What to tell the user when connecting Loft fails.
fn not_connected(refusal: Refusal) -> String {
    match refusal {
        Refusal::BadCode => {
            gettext("That code didn't work. Choose “Pair an app” in Loft again for a new one.")
        }
        Refusal::Disabled => gettext(
            "Turn on “Let other apps send messages” in Loft's settings first, under Connected Apps.",
        ),
        Refusal::Unreachable => {
            gettext("I couldn't find Loft. Open it, version 1.2 or later, and try again.")
        }
        _ => gettext("Loft didn't answer. Try again."),
    }
}

fn looking() -> String {
    gettext("Looking for the other computer…")
}

/// What to tell the user when pairing fails.
fn failed(error: &Error) -> String {
    match error {
        Error::NotACode => gettext("Codes are eight digits."),
        Error::OtherAlreadyPaired => {
            gettext("That device is already paired with other devices. Remove it from them first.")
        }
        _ => gettext(
            "Pairing didn't work. Check the code, and that both devices are on the same network.",
        ),
    }
}

/// `text` as a QR code: dark squares on white, with the margin scanners need.
fn qr_texture(text: &str) -> Option<gdk::MemoryTexture> {
    let (side, pixels) = qr_pixels(text)?;
    let side_i32 = i32::try_from(side).ok()?;
    Some(gdk::MemoryTexture::new(
        side_i32,
        side_i32,
        gdk::MemoryFormat::G8,
        &glib::Bytes::from_owned(pixels),
        side,
    ))
}

/// The QR code for `text` as grey pixels, a byte each: its side, and the rows.
fn qr_pixels(text: &str) -> Option<(usize, Vec<u8>)> {
    let code = qrcode::QrCode::new(text).ok()?;
    let width = code.width();
    let side = (width + 2 * QUIET) * MODULE;
    let mut pixels = vec![255u8; side * side];
    for (index, color) in code.to_colors().iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let x = (index % width + QUIET) * MODULE;
        let y = (index / width + QUIET) * MODULE;
        for row in y..y + MODULE {
            pixels[row * side + x..row * side + x + MODULE].fill(0);
        }
    }
    Some((side, pixels))
}

fn navigation_row(title: &str, subtitle: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(title)
        .subtitle(subtitle)
        .activatable(true)
        .build();
    row.add_suffix(&gtk4::Image::from_icon_name("go-next-symbolic"));
    row
}

fn column() -> gtk4::Box {
    gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(18)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build()
}

fn wrapped(text: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .build()
}

fn subpage(title: &str, content: &gtk4::Box) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(
        &gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(560)
                    .child(content)
                    .build(),
            )
            .build(),
    ));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_qr_code_is_dark_squares_inside_a_white_margin() {
        let (side, pixels) = qr_pixels("ari-pair:1:eyJrIjoiIn0").unwrap();
        let at = |x: usize, y: usize| pixels[y * side + x];
        let edge = QUIET * MODULE;
        // The margin is white all round.
        assert!((0..side).all(|i| at(i, 0) == 255 && at(0, i) == 255));
        assert!((0..side).all(|i| at(i, side - 1) == 255 && at(side - 1, i) == 255));
        // The top-left finder pattern starts dark where the margin ends,
        // a whole square of it.
        assert_eq!(at(edge, edge), 0);
        assert_eq!(at(edge + MODULE - 1, edge + MODULE - 1), 0);
        assert_eq!(at(edge - 1, edge), 255);
        assert_eq!(side % MODULE, 0);
    }
}
