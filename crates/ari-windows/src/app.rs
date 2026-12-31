//! Ari's app on Windows: what the shared crate's [`Ari`] says, passed to the
//! windows, and this computer's services for it to use.

use std::cell::{Cell, OnceCell, RefCell};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use ari_desktop_core::alarms::Alarm;
use ari_desktop_core::ari::Ari;
use ari_desktop_core::cards::Cards;
use ari_desktop_core::chat::greeting;
use ari_desktop_core::conversation::Message as Said;
use ari_desktop_core::downloads::Download;
use ari_desktop_core::main_loop::MainLoop;
use ari_desktop_core::pages::{Page, SettingsPage};
use ari_desktop_core::platform::{Choice, Place, Platform, Question, Screen, Services};
use ari_desktop_core::settings::Settings;
use ari_desktop_core::settings_file::SettingsFile;
use ari_engine::welcome::Welcome;
use ari_runtime::Providers;
use ari_skill_loader::{Capability, HostCapabilities};
use futures_util::future::{LocalBoxFuture, ready};
use tokio::runtime::Handle;
use tokio::sync::watch;
use windows_reactor::{LocalSender, WindowPlacement};

use crate::audio::Silent;
use crate::credentials::CredentialManager;
use crate::system::{self, Desktop, NoMusic};
use crate::window::Message;
use crate::{autostart, ui_thread};

const ICON: &[u8] = include_bytes!("../../../packaging/windows/ari.ico");

pub struct App {
    ari: OnceCell<Rc<Ari>>,
    /// Tells the windows what to show, once WinUI has started.
    windows: OnceCell<LocalSender<Message>>,
    /// Ari's icon, for the taskbar and its corner, which take only a file.
    pub icon: PathBuf,
    /// The empty conversation is on screen.
    pub welcome_showing: Cell<bool>,
    /// What's typed and not sent yet, kept while the window is closed.
    pub draft: RefCell<Rc<str>>,
    /// Where the window was when it closed.
    pub placement: Cell<Option<WindowPlacement>>,
}

/// The app, as each part of a window is given it.
#[derive(Clone)]
pub struct Shared(pub Rc<App>);

impl PartialEq for Shared {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Deref for Shared {
    type Target = App;

    fn deref(&self) -> &App {
        &self.0
    }
}

impl App {
    /// Start Ari, which keeps its files in `data`, with no window open yet.
    /// `tokio` runs what the UI thread doesn't.
    pub fn start(data: &Path, tokio: Handle) -> Result<Rc<Self>, String> {
        let icon = data.join("ari.ico");
        std::fs::write(&icon, ICON).map_err(|error| format!("{}: {error}", icon.display()))?;
        let settings = Settings::new(SettingsFile::open(data.join("settings.json")));
        autostart::follow(&settings);
        let app = Rc::new(Self {
            ari: OnceCell::new(),
            windows: OnceCell::new(),
            icon,
            welcome_showing: Cell::default(),
            draft: RefCell::new("".into()),
            placement: Cell::default(),
        });
        let changed = Rc::downgrade(&app);
        settings.on_change(autostart::KEY, move || {
            if let Some(app) = changed.upgrade() {
                let on = app.ari().settings.boolean(autostart::KEY);
                app.tell(Message::StartAtLogin(on));
            }
        });
        let ari = Ari::start(Platform {
            main_loop: MainLoop::new(ui_thread::spawn),
            settings,
            secrets: Arc::new(CredentialManager::default()),
            screen: app.clone(),
            system: Rc::new(Desktop),
            audio: Rc::new(Silent),
            services: services(),
            // The voice and the on-device assistant don't come with Ari for
            // Windows yet.
            installed: None,
            computer: system::computer(),
            tokio,
        })
        .map_err(|error| error.to_string())?;
        let _ = app.ari.set(ari);
        Ok(app)
    }

    pub fn ari(&self) -> &Rc<Ari> {
        self.ari
            .get()
            .expect("Ari starts before anything of the app's shows")
    }

    /// Show everything through `windows` from now on.
    pub fn connect(&self, windows: LocalSender<Message>) {
        let _ = self.windows.set(windows);
        self.ari().show_all();
    }

    /// Tell the windows. Before there are any there's nothing to change:
    /// [`Self::connect`] shows it all.
    pub fn tell(&self, message: Message) {
        if let Some(windows) = self.windows.get() {
            // Only fails as Ari quits.
            let _ = windows.send(message);
        }
    }
}

/// The parts of Ari with no page or window here yet do nothing: nothing in
/// Ari for Windows starts them.
impl Screen for App {
    fn conversation(&self, messages: &[Said]) {
        self.tell(Message::Conversation(messages.to_vec()));
    }

    fn message_added(&self, message: &Said) {
        self.tell(Message::Added(message.clone()));
    }

    fn message_changed(&self, message: &Said) {
        self.tell(Message::Changed(message.clone()));
    }

    fn thinking(&self, thinking: bool) {
        self.tell(Message::Thinking(thinking));
    }

    fn card_changed(&self, _: &str) {}

    fn downloading(&self, _: &str, _: watch::Receiver<Download>) {}

    fn listening(&self, _: Option<&str>) {}

    fn talking(&self, _: bool) {}

    fn dictating(&self, _: bool) {}

    fn dictated(&self, _: &str) {}

    fn welcome_showing(&self) -> bool {
        self.welcome_showing.get()
    }

    fn welcome(&self, welcome: &Welcome, can_chat: bool) {
        self.tell(Message::Welcome(greeting(welcome, can_chat)));
    }

    fn key_notices(&self, _: Option<&str>, _: bool) {}

    fn cloud_reminder(&self, _: bool) {}

    fn timers(&self, _: &Cards, _: &[Alarm]) {}

    fn facts(&self, _: &[String]) {}

    fn open_bar(&self, _: u64) -> bool {
        false
    }

    fn close_bar(&self) {}

    fn bar_conversation(&self, _: &[Said], _: bool) {}

    fn bar_listening(&self, _: Option<&str>) {}

    fn bar_turn_over(&self, _: Option<Instant>) {}

    fn open(&self, place: Place) {
        self.tell(Message::Open);
        self.tell(match place {
            Place::Conversation => Message::Page(Page::Conversation),
            Place::Timers => Message::Page(Page::Timers),
            Place::InstalledSkills | Place::SkillUpdates => Message::Page(Page::Skills),
            Place::ModelUpdates => Message::Settings(SettingsPage::General),
        });
    }

    fn ask(&self, _: Question) -> LocalBoxFuture<'static, Choice> {
        Box::pin(ready(Choice::Closed))
    }

    fn toast(&self, _: &str) {}

    fn signing_in(&self, _: Box<dyn Fn()>) {}

    fn signed_in(&self, _: bool) {}
}

fn services() -> Services {
    Services {
        capabilities: HostCapabilities::none()
            .with(Capability::Http)
            .with(Capability::StorageKv)
            .with(Capability::Clipboard),
        location: Providers::default().location,
        // Only the wake word and the phones ask, and Ari for Windows has
        // neither yet.
        in_use: Arc::new(|| false),
        music: Arc::new(NoMusic),
        messenger: None,
        // Paired devices open the network to this computer, which Windows
        // asks the user about: not before Ari can pair one.
        radio: None,
    }
}
