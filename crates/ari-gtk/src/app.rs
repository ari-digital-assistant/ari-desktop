//! Ari's app on Linux: its window and command bar, showing what the shared
//! crate's [`Ari`] says, and this computer's services for it to use.

use std::cell::{OnceCell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Instant;

use ari_desktop_core::alarms::Alarm;
use ari_desktop_core::ari::Ari;
use ari_desktop_core::cards::Cards;
use ari_desktop_core::composer;
use ari_desktop_core::conversation::Message;
use ari_desktop_core::downloads::Download;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::main_loop::MainLoop;
use ari_desktop_core::pages::{Page, SettingsPage};
use ari_desktop_core::platform::{Choice, Installed, Place, Platform, Question, Screen, Services};
use ari_desktop_core::settings::Settings;
use ari_engine::welcome::Welcome;
use ari_runtime::skills::SkillRegistryError;
use ari_skill_loader::{Capability, HostCapabilities};
use ari_voice::content_report::ReportKind;
use futures_util::future::LocalBoxFuture;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::audio::Sound;
use crate::bar::CommandBar;
use crate::bluetooth::Radio;
use crate::cards::{self, Look};
use crate::chat::{Attachments, Offers};
use crate::gsettings::GSettings;
use crate::keyring::Keyring;
use crate::location::Location;
use crate::loft::Loft;
use crate::presence::Presence;
use crate::shortcut::{self, Shortcuts};
use crate::system::{Desktop, MusicApps};
use crate::window::Window;
use crate::{bug_report, content_report, first_run, whats_new};

pub struct App {
    me: Weak<Self>,
    gtk: adw::Application,
    ari: OnceCell<Rc<Ari>>,
    /// What Ari's own settings are kept in, for the pages that bind to them.
    pub settings: gio::Settings,
    /// The shortcut that opens the command bar.
    pub shortcuts: Shortcuts,
    pub loft: Arc<Loft>,
    window: RefCell<Option<Rc<Window>>>,
    /// The command bar, while it's open.
    bar: RefCell<Option<Rc<CommandBar>>>,
    /// The dialog up while a sign-in waits on the browser.
    signing_in: RefCell<Option<adw::AlertDialog>>,
}

impl App {
    /// Start Ari, with no window open yet. `tokio` runs the system's calls.
    pub fn start(
        gtk: &adw::Application,
        settings: &gio::Settings,
        tokio: Handle,
    ) -> Result<Rc<Self>, SkillRegistryError> {
        let app = Rc::new_cyclic(|me| Self {
            me: me.clone(),
            gtk: gtk.clone(),
            ari: OnceCell::new(),
            settings: settings.clone(),
            shortcuts: Shortcuts::default(),
            loft: Loft::new(tokio.clone()),
            window: RefCell::default(),
            bar: RefCell::default(),
            signing_in: RefCell::default(),
        });
        let ari = Ari::start(Platform {
            main_loop: MainLoop::new(|task| {
                glib::spawn_future_local(task);
            }),
            settings: Settings::new(GSettings(settings.clone())),
            secrets: Arc::new(Keyring::default()),
            screen: app.clone(),
            system: Rc::new(Desktop {
                app: Rc::downgrade(&app),
                tokio: tokio.clone(),
                muted: Rc::default(),
            }),
            audio: Rc::new(Sound::new()),
            services: services(&tokio, app.loft.clone()),
            installed: installed(),
            computer: glib::host_name().to_string(),
            tokio,
        })?;
        let _ = app.ari.set(ari);
        glib::spawn_future_local(shortcut::run(Rc::downgrade(&app)));
        Ok(app)
    }

    pub fn ari(&self) -> &Rc<Ari> {
        self.ari
            .get()
            .expect("Ari starts before anything of the app's shows")
    }

    /// Show the window, building it the first time.
    pub fn present(&self) -> Rc<Window> {
        let app = self.me.upgrade().expect("the app outlives its windows");
        let window = self.window().unwrap_or_else(|| {
            let window = Window::new(&self.gtk, &app);
            *self.window.borrow_mut() = Some(window.clone());
            self.ari().show_all();
            window
        });
        window.present();
        let fresh = first_run::present_if_due(window.gtk(), &app);
        whats_new::present_if_due(window.gtk(), &self.ari().settings, fresh);
        bug_report::offer_crash(window.gtk(), &app);
        window
    }

    fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().clone()
    }

    fn bar(&self) -> Option<Rc<CommandBar>> {
        self.bar.borrow().clone()
    }

    /// The main window, when it's open.
    pub fn window_widget(&self) -> Option<adw::ApplicationWindow> {
        self.window().map(|window| window.gtk().clone())
    }

    /// The window in use, the command bar's included.
    fn front(&self) -> Option<gtk4::Window> {
        self.gtk
            .active_window()
            .or_else(|| self.gtk.windows().into_iter().next())
    }

    /// Ask what's wrong with Ari's message `id`, with what the user said
    /// just before it, and report it.
    fn report_answer(&self, widget: &gtk4::Widget, id: u64) {
        let ari = self.ari();
        if let Some((text, prompt)) = ari.answer(id) {
            content_report::open(widget, ari, ReportKind::Response, text, prompt, None);
        }
    }

    /// How cards and suggestions under an answer are drawn, for the
    /// conversation and the command bar.
    pub fn attachments(&self) -> Attachments {
        let (drawing, opening) = (self.me.clone(), self.me.clone());
        Attachments {
            card: Box::new(move |id| drawing.upgrade()?.card_widget(id)),
            open_skill: Rc::new(move |id| {
                if let Some(app) = opening.upgrade() {
                    app.present().show_skill(id);
                }
            }),
        }
    }

    /// Card `id` as a widget, or None once it has gone.
    fn card_widget(&self, id: &str) -> Option<gtk4::Widget> {
        let ari = self.ari();
        let (card, ringing) = ari.card(id)?;
        let asset = |reference: &str| ari.engine.asset(&card.skill_id, reference);
        let look = Look {
            asset: &asset,
            ringing,
        };
        let card_id = card.id.clone();
        let weak = Rc::downgrade(ari);
        Some(cards::widget(&card, &look, move |button| {
            if let Some(ari) = weak.upgrade() {
                ari.tap(&card_id, button);
            }
        }))
    }

    /// What the conversation offers besides talking.
    pub fn offers(self: &Rc<Self>) -> Offers {
        Offers {
            welcome: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move || app.ari().welcome()
            )),
            browse_skills: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move || app.present().browse_skills()
            )),
            browse_assistants: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move || app.present().browse_assistants()
            )),
            commands: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                #[upgrade_or_default]
                move || composer::commands(&app.ari().engine.language())
            )),
            read_aloud: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |text: &str| app.ari().read_aloud(text)
            )),
            report: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |widget: &gtk4::Widget, id: u64| app.report_answer(widget, id)
            )),
            open_settings: Rc::new(glib::clone!(
                #[weak(rename_to = app)]
                self,
                move |page: SettingsPage| app.present().open_settings_at(page)
            )),
        }
    }
}

impl Screen for App {
    fn conversation(&self, messages: &[Message]) {
        if let Some(window) = self.window() {
            window.chat.show(messages);
        }
    }

    fn message_added(&self, message: &Message) {
        if let Some(window) = self.window() {
            window.chat.add(message);
        }
    }

    fn message_changed(&self, message: &Message) {
        if let Some(window) = self.window() {
            window.chat.replace(message);
        }
    }

    fn thinking(&self, thinking: bool) {
        if let Some(window) = self.window() {
            window.chat.set_thinking(thinking);
        }
    }

    fn card_changed(&self, id: &str) {
        if let Some(window) = self.window() {
            window.chat.refresh_card(id);
        }
        if let Some(bar) = self.bar() {
            bar.refresh_card(id);
        }
    }

    fn downloading(&self, label: &str, progress: watch::Receiver<Download>) {
        if let Some(window) = self.window() {
            window.chat.follow_download(label, progress);
        }
    }

    fn listening(&self, words: Option<&str>) {
        if let Some(window) = self.window() {
            window.chat.set_listening(words.map(str::to_string));
        }
    }

    fn talking(&self, talking: bool) {
        if let Some(window) = self.window() {
            window.chat.set_talking(talking);
        }
    }

    fn dictating(&self, dictating: bool) {
        if let Some(window) = self.window() {
            window.chat.set_dictating(dictating);
        }
    }

    fn dictated(&self, words: &str) {
        if let Some(window) = self.window() {
            window.chat.dictated(words);
        }
    }

    fn welcome_showing(&self) -> bool {
        self.window()
            .is_some_and(|window| window.chat.welcome_showing())
    }

    fn welcome(&self, welcome: &Welcome, can_chat: bool) {
        if let Some(window) = self.window() {
            window.chat.show_welcome(welcome, can_chat);
        }
    }

    fn key_notices(&self, assistant: Option<&str>, speech: bool) {
        if let Some(window) = self.window() {
            window.chat.show_key_notices(assistant, speech);
        }
    }

    fn cloud_reminder(&self, show: bool) {
        if let Some(window) = self.window() {
            window.chat.show_cloud_reminder(show);
        }
    }

    fn timers(&self, cards: &Cards, alarms: &[Alarm]) {
        if let Some(window) = self.window() {
            window.timers.show(cards, alarms);
        }
    }

    fn facts(&self, facts: &[String]) {
        if let Some(window) = self.window() {
            window.show_facts(facts);
        }
    }

    fn open_bar(&self, since: u64) -> bool {
        let open = self.bar();
        let was_open = open.is_some();
        let bar = open.unwrap_or_else(|| {
            let app = self.me.upgrade().expect("the app outlives its windows");
            let bar = CommandBar::new(&self.gtk, &app, since);
            *self.bar.borrow_mut() = Some(bar.clone());
            bar
        });
        bar.present();
        was_open
    }

    fn close_bar(&self) {
        if let Some(bar) = self.bar.take() {
            bar.destroy();
        }
    }

    fn bar_conversation(&self, messages: &[Message], thinking: bool) {
        if let Some(bar) = self.bar() {
            bar.show(messages, thinking);
        }
    }

    fn bar_listening(&self, words: Option<&str>) {
        if let Some(bar) = self.bar() {
            bar.set_listening(words);
        }
    }

    fn bar_turn_over(&self, spoke: Option<Instant>) {
        if let Some(bar) = self.bar() {
            bar.turn_over(spoke);
        }
    }

    fn open(&self, place: Place) {
        let window = self.present();
        match place {
            Place::Conversation => window.select(Page::Conversation),
            Place::Timers => window.select(Page::Timers),
            Place::InstalledSkills => window.installed_skills(),
            Place::SkillUpdates => window.update_skills(),
            Place::ModelUpdates => window.open_settings_at(SettingsPage::AutoUpdate),
        }
    }

    fn ask(&self, question: Question) -> LocalBoxFuture<'static, Choice> {
        ask(self.present().gtk(), &question)
    }

    fn toast(&self, text: &str) {
        if let Some(window) = self.window() {
            window.toast(text);
        }
    }

    fn signing_in(&self, cancel: Box<dyn Fn()>) {
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Finish Signing In"))
            .close_response("cancel")
            .body(gettext(
                "Ari opened your browser. Sign in there, and Ari carries on when you're done.",
            ))
            .build();
        dialog.add_response("cancel", &gettext("Cancel"));
        dialog.connect_response(None, move |_, _| cancel());
        dialog.present(self.front().as_ref());
        if let Some(older) = self.signing_in.replace(Some(dialog)) {
            older.force_close();
        }
    }

    /// Brings Ari back in front of the browser when the user came back from
    /// it.
    fn signed_in(&self, back: bool) {
        if let Some(dialog) = self.signing_in.take() {
            dialog.force_close();
        }
        if back && let Some(window) = self.front() {
            window.present();
        }
    }
}

/// Ask `question` over `window`.
pub fn ask(
    window: &adw::ApplicationWindow,
    question: &Question,
) -> LocalBoxFuture<'static, Choice> {
    const SUGGESTED: &str = "suggested";
    const OTHER: &str = "other";
    let dialog = adw::AlertDialog::new(Some(&question.heading), Some(&question.body));
    dialog.add_response(OTHER, &question.other);
    if let Some(suggested) = &question.suggested {
        dialog.add_response(SUGGESTED, suggested);
        dialog.set_response_appearance(SUGGESTED, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(SUGGESTED));
    }
    let window = window.clone();
    Box::pin(async move {
        match dialog.choose_future(Some(&window)).await.as_str() {
            SUGGESTED => Choice::Suggested,
            OTHER => Choice::Other,
            _ => Choice::Closed,
        }
    })
}

fn services(tokio: &Handle, loft: Arc<Loft>) -> Services {
    let presence = Presence::start(tokio.clone());
    Services {
        capabilities: capabilities(),
        location: Arc::new(Location::new(tokio.clone())),
        in_use: Arc::new(move || presence.in_use()),
        music: Arc::new(MusicApps),
        messenger: Some(loft),
        radio: Some(Radio::new(tokio.clone())),
    }
}

/// What this app can do for skills. One needing more isn't offered.
fn capabilities() -> HostCapabilities {
    HostCapabilities::none()
        .with(Capability::Http)
        .with(Capability::StorageKv)
        .with(Capability::Notifications)
        .with(Capability::Clipboard)
        .with(Capability::CriticalAlert)
        .with(Capability::Alarm)
        .with(Capability::Navigation)
        .with(Capability::MediaControl)
        .with(Capability::Tts)
        .with(Capability::Calendar)
        .with(Capability::Tasks)
        .with(Capability::Authorize)
        .with(Capability::Location)
        .with(Capability::MediaServices)
        .with(Capability::SendMessage)
        .with(Capability::Contacts)
        // Granted with no chats behind it: a skill is told there are none,
        // and Messages needs it to install.
        .with(Capability::Reply)
}

/// What Ari ships, beside the `bin` it runs from: `/usr` or `/app` once
/// installed, and `target/` in development, where `just run` puts it.
fn installed() -> Option<Installed> {
    let exe = std::env::current_exe().ok()?;
    let libraries = exe.parent()?.to_path_buf();
    let share = libraries.parent()?.join("share");
    Some(Installed {
        espeak: libraries.join("libespeak-ng.so.1"),
        espeak_data: share.join("espeak-ng-data"),
        voice: share.join("ari").join("voice"),
        sounds: share.join("ari").join("sounds"),
        libraries,
    })
}
