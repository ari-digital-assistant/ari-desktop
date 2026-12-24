//! What's new in this release, shown once, the first time the window opens
//! after an update, as on Android.

use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use crate::APP_ID;

/// The release [`notes`] are written for. Rewrite them for each release: a
/// few lines a user cares about, not the changelog. They show only when this
/// is Ari's version, so a release that forgets to rewrite them shows nothing
/// rather than the last one's news.
const NOTES_VERSION: &str = "0.1.0";

/// Every change in every release.
const CHANGELOG: &str =
    "https://github.com/ari-digital-assistant/ari-desktop/blob/main/CHANGELOG.md";

/// The version whose notes have been dealt with. Empty before there were any.
const SEEN: &str = "whats-new-seen";

struct Note {
    icon: &'static str,
    title: String,
    body: String,
}

fn notes() -> [Note; 4] {
    [
        Note {
            icon: "audio-input-microphone-symbolic",
            title: gettext("Talk over Ari"),
            body: gettext(
                "In a conversation, start talking to cut Ari off. It no longer needs PipeWire's echo canceller.",
            ),
        },
        Note {
            icon: "emblem-system-symbolic",
            title: gettext("Settings in the sidebar"),
            body: gettext(
                "Settings open in Ari's own window, with the same page names as on your phone.",
            ),
        },
        Note {
            icon: "software-update-available-symbolic",
            title: gettext("Models stay up to date"),
            body: gettext(
                "Ari checks daily for newer speech and assistant models, and asks before it downloads one.",
            ),
        },
        Note {
            icon: "document-save-symbolic",
            title: gettext("Back up your settings"),
            body: gettext(
                "In Settings, General, save your settings to a file and load them on another computer or your phone.",
            ),
        },
    ]
}

/// Whether to show the notes: once per version, never on a `fresh` install,
/// which gets first run instead, and only those written for `version`.
fn due(seen: &str, version: &str, notes_version: &str, fresh: bool) -> bool {
    !fresh && seen != version && version == notes_version
}

/// Show the notes over `window` if this version's haven't been.
pub fn present_if_due(window: &impl IsA<gtk4::Widget>, settings: &gio::Settings, fresh: bool) {
    let version = env!("CARGO_PKG_VERSION");
    let seen = settings.string(SEEN);
    if due(&seen, version, NOTES_VERSION, fresh) {
        present(window);
    }
    if seen != version {
        let _ = settings.set_string(SEEN, version);
    }
}

fn present(window: &impl IsA<gtk4::Widget>) {
    let list = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(24)
        .margin_top(12)
        .margin_bottom(24)
        .margin_start(30)
        .margin_end(30)
        .build();
    list.append(
        &gtk4::Image::builder()
            .icon_name(APP_ID)
            .pixel_size(72)
            .build(),
    );
    list.append(
        &gtk4::Label::builder()
            .label(gettext("What's new in Ari {}").replace("{}", NOTES_VERSION))
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .css_classes(["title-1"])
            .build(),
    );
    for note in notes() {
        list.append(&row(&note));
    }

    let changelog = gtk4::Button::builder()
        .label(gettext("Full Changelog"))
        .css_classes(["pill"])
        .build();
    // Leaves the notes open, to come back to.
    changelog.connect_clicked(|button| {
        let window = button.root().and_downcast::<gtk4::Window>();
        gtk4::UriLauncher::new(CHANGELOG).launch(
            window.as_ref(),
            gio::Cancellable::NONE,
            |result| {
                if let Err(error) = result {
                    warn!(%error, "couldn't open the changelog");
                }
            },
        );
    });
    let close = gtk4::Button::builder()
        .label(gettext("Got It"))
        .css_classes(["pill", "suggested-action"])
        .build();
    let buttons = gtk4::Box::builder()
        .spacing(12)
        .halign(gtk4::Align::Center)
        .margin_top(12)
        .margin_bottom(18)
        .build();
    buttons.append(&changelog);
    buttons.append(&close);

    let content = adw::ToolbarView::new();
    content.add_top_bar(&adw::HeaderBar::builder().show_title(false).build());
    content.set_content(Some(
        &gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(&list)
            .build(),
    ));
    content.add_bottom_bar(&buttons);
    let dialog = adw::Dialog::builder()
        .title(gettext("What's New"))
        .content_width(600)
        .content_height(760)
        .child(&content)
        .default_widget(&close)
        .build();
    close.connect_clicked(glib::clone!(
        #[weak]
        dialog,
        move |_| {
            dialog.close();
        }
    ));
    dialog.present(Some(window));
}

fn row(note: &Note) -> gtk4::Box {
    let text = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(4)
        .hexpand(true)
        .build();
    text.append(
        &gtk4::Label::builder()
            .label(&note.title)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build(),
    );
    text.append(
        &gtk4::Label::builder()
            .label(&note.body)
            .xalign(0.0)
            .wrap(true)
            .build(),
    );
    let row = gtk4::Box::builder().spacing(18).build();
    row.append(
        &gtk4::Image::builder()
            .icon_name(note.icon)
            .pixel_size(24)
            .valign(gtk4::Align::Start)
            .css_classes(["accent"])
            .build(),
    );
    row.append(&text);
    row
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notes_show_once_after_an_update() {
        // From a build without them, and from an older release.
        assert!(due("", "0.2.0", "0.2.0", false));
        assert!(due("0.1.0", "0.2.0", "0.2.0", false));
        assert!(!due("0.2.0", "0.2.0", "0.2.0", false));
    }

    #[test]
    fn a_fresh_install_and_another_release_s_notes_show_nothing() {
        assert!(!due("", "0.2.0", "0.2.0", true));
        assert!(!due("0.1.0", "0.2.0", "0.1.0", false));
    }
}
