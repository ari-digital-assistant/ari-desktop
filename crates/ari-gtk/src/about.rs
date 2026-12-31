//! The About dialog, with the credit each voice's licence asks for, and the
//! wake word's.

use ari_desktop_core::APP_ID;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::voices;
use ari_voice::tts_voices::{self, PiperVoice};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

pub fn present(app: &adw::Application) {
    let dialog = adw::AboutDialog::builder()
        .application_name("Ari")
        .application_icon(APP_ID)
        .version(env!("CARGO_PKG_VERSION"))
        .website("https://heyari.dev")
        .issue_url("https://github.com/ari-digital-assistant/ari-desktop/issues")
        .license_type(gtk4::License::Gpl30Only)
        .build();
    for voice in tts_voices::ALL {
        let (name, _) = voices::describe(&voice);
        dialog.add_legal_section(
            &gettext("{} voice").replace("{}", &name),
            None,
            gtk4::License::Custom,
            Some(&credit(&voice)),
        );
    }
    dialog.add_legal_section(
        "openWakeWord",
        Some("© 2022 David Scripka"),
        gtk4::License::Apache20,
        None,
    );
    dialog.add_legal_section(
        &gettext("Hey Ari wake word"),
        None,
        gtk4::License::Custom,
        Some(&format!(
            "{}
{}",
            gettext("Trained on {}").replace(
                "{}",
                "<a href=\"https://openwakeword.com\">openwakeword.com</a>"
            ),
            gettext("For personal and non-commercial use"),
        )),
    );
    dialog.present(app.active_window().as_ref());
}

/// Whose recordings `voice` was trained on, linked to them, and its licence,
/// linked to its text where it has one: markup, which only a legal section's
/// licence takes.
fn credit(voice: &PiperVoice) -> String {
    let link = |url: &str, text: &str| {
        format!(
            "<a href=\"{}\">{}</a>",
            glib::markup_escape_text(url),
            glib::markup_escape_text(text)
        )
    };
    let licence = match voice.licence_url {
        Some(url) => link(url, voice.licence),
        None => glib::markup_escape_text(voice.licence).to_string(),
    };
    format!("{}\n{licence}", link(voice.source, voice.credit))
}
