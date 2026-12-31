//! Settings: the pages the sidebar lists once its Settings row is picked,
//! under Android's section headings, and where those pages show.

use ari_desktop_core::i18n::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Section {
    App,
    Listening,
    Ai,
    Debug,
}

impl Section {
    pub fn title(self) -> String {
        match self {
            Section::App => gettext("App Settings"),
            Section::Listening => gettext("Listening & Speech"),
            Section::Ai => gettext("AI"),
            Section::Debug => gettext("Debug"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsPage {
    General,
    Devices,
    Calendar,
    WakeWord,
    Voice,
    Conversation,
    SpeechToText,
    Assistant,
    AutoUpdate,
    Developer,
    Debug,
}

impl SettingsPage {
    /// In the order the sidebar lists them.
    pub const ALL: [SettingsPage; 11] = [
        SettingsPage::General,
        SettingsPage::Devices,
        SettingsPage::Calendar,
        SettingsPage::WakeWord,
        SettingsPage::Voice,
        SettingsPage::Conversation,
        SettingsPage::SpeechToText,
        SettingsPage::Assistant,
        SettingsPage::AutoUpdate,
        SettingsPage::Developer,
        SettingsPage::Debug,
    ];

    pub fn section(self) -> Section {
        match self {
            SettingsPage::General | SettingsPage::Devices | SettingsPage::Calendar => Section::App,
            SettingsPage::WakeWord | SettingsPage::Voice | SettingsPage::Conversation => {
                Section::Listening
            }
            SettingsPage::SpeechToText | SettingsPage::Assistant | SettingsPage::AutoUpdate => {
                Section::Ai
            }
            SettingsPage::Developer | SettingsPage::Debug => Section::Debug,
        }
    }

    pub fn title(self) -> String {
        match self {
            SettingsPage::General => gettext("General"),
            SettingsPage::Devices => gettext("Devices"),
            SettingsPage::Calendar => gettext("Calendar & Tasks"),
            SettingsPage::WakeWord => gettext("Wake Word"),
            SettingsPage::Voice => gettext("Voice"),
            SettingsPage::Conversation => gettext("Conversation"),
            SettingsPage::SpeechToText => gettext("Speech to Text"),
            SettingsPage::Assistant => gettext("Assistant"),
            SettingsPage::AutoUpdate => gettext("Auto-Update"),
            SettingsPage::Developer => gettext("Developer"),
            SettingsPage::Debug => gettext("Debug"),
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            SettingsPage::General => "preferences-system-symbolic",
            SettingsPage::Devices => "phone-symbolic",
            SettingsPage::Calendar => "x-office-calendar-symbolic",
            SettingsPage::WakeWord => "microphone-sensitivity-high-symbolic",
            SettingsPage::Voice => "audio-speakers-symbolic",
            SettingsPage::Conversation => "chat-message-new-symbolic",
            SettingsPage::SpeechToText => "media-view-subtitles-symbolic",
            SettingsPage::Assistant => "starred-symbolic",
            SettingsPage::AutoUpdate => "software-update-available-symbolic",
            SettingsPage::Developer => "applications-engineering-symbolic",
            SettingsPage::Debug => "dialog-information-symbolic",
        }
    }
}

/// Where settings show: the main window, or a dialog such as first run's.
/// Pages ask it for a toast or to open a page of their own. It holds its
/// widgets weakly, so a page keeping it doesn't keep them alive.
#[derive(Clone)]
pub enum SettingsHost {
    Dialog(glib::WeakRef<adw::PreferencesDialog>),
    Window {
        toasts: glib::WeakRef<adw::ToastOverlay>,
        pages: glib::WeakRef<adw::NavigationView>,
    },
}

impl SettingsHost {
    pub fn dialog(dialog: &adw::PreferencesDialog) -> Self {
        SettingsHost::Dialog(dialog.downgrade())
    }

    pub fn window(toasts: &adw::ToastOverlay, pages: &adw::NavigationView) -> Self {
        SettingsHost::Window {
            toasts: toasts.downgrade(),
            pages: pages.downgrade(),
        }
    }

    pub fn toast(&self, text: &str) {
        let toast = adw::Toast::new(text);
        match self {
            SettingsHost::Dialog(dialog) => {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.add_toast(toast);
                }
            }
            SettingsHost::Window { toasts, .. } => {
                if let Some(toasts) = toasts.upgrade() {
                    toasts.add_toast(toast);
                }
            }
        }
    }

    /// Show `page` over the settings, with a way back.
    pub fn push(&self, page: &adw::NavigationPage) {
        match self {
            SettingsHost::Dialog(dialog) => {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.push_subpage(page);
                }
            }
            SettingsHost::Window { pages, .. } => {
                if let Some(pages) = pages.upgrade() {
                    pages.push(page);
                }
            }
        }
    }

    /// Go back from the page pushed last.
    pub fn pop(&self) {
        match self {
            SettingsHost::Dialog(dialog) => {
                if let Some(dialog) = dialog.upgrade() {
                    dialog.pop_subpage();
                }
            }
            SettingsHost::Window { pages, .. } => {
                if let Some(pages) = pages.upgrade() {
                    pages.pop();
                }
            }
        }
    }
}
