//! The window's pages, by the names and in the order every app lists them.

use crate::i18n::gettext;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Page {
    Conversation,
    Timers,
    Skills,
}

impl Page {
    pub const ALL: [Page; 3] = [Page::Conversation, Page::Timers, Page::Skills];

    pub fn title(self) -> String {
        match self {
            Page::Conversation => gettext("Conversation"),
            Page::Timers => gettext("Timers and Alarms"),
            Page::Skills => gettext("Skills"),
        }
    }
}

/// The settings pages' headings, Android's.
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
}
