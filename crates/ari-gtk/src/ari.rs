//! Ari's state in this process, window or no window: the engine, the
//! conversation log, the remembered facts, and what skills keep on screen and
//! ringing. The window shows them while it's open.

mod command_bar;
mod false_wake;
mod presentation;
mod voice;
mod welcome;

pub use presentation::dismiss_notification;
pub use voice::{Download, SPEECH_KEY};

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use ari_core::llm_models::LlmModel;
use ari_devices::handoff::Exchange;
use ari_devices::standby::Item;
use ari_runtime::skills::SkillRegistryError;
use ari_voice::session::{ActionOutcome, CardPressed, SessionState};
use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use tokio::runtime::Handle;
use tracing::{info, warn};

use crate::alarms::Alarms;
use crate::alerts::{Player, Sounding};
use crate::bar::CommandBar;
use crate::caldav::Account;
use crate::calendar;
use crate::cards::Cards;
use crate::conversation::{Attachment, Input, Log};
use crate::devices::{Devices, Told};
use crate::echo_cancel::EchoCanceller;
use crate::engine::{Engine, Event, KeepAudio, Setup, conversation_length};
use crate::mic::Mic;
use crate::model_updates::ModelUpdate;
use crate::settings::SettingsPage;
use crate::shortcut::{self, Shortcuts};
use crate::speech_out::SpeechOut;
use crate::window::{Page, Window};
use crate::{
    first_run, llm_models, model_updates, preferences, providers, recordings, sleep, store,
    whats_new,
};
use presentation::Pressed;

/// The cloud assistant that answered last, kept for the next start.
const LAST_CLOUD_ASSISTANT: &str = "last-cloud-assistant";

pub struct Ari {
    pub engine: Engine,
    pub settings: gio::Settings,
    log: RefCell<Log>,
    facts: RefCell<Vec<String>>,
    facts_path: PathBuf,
    /// Typed turns whose answer is shown while it's written: turn → message.
    answers: RefCell<HashMap<u64, u64>>,
    /// Typed turns gone to the engine that haven't answered yet.
    thinking: RefCell<HashSet<u64>>,
    window: RefCell<Option<Rc<Window>>>,
    cards: RefCell<Cards>,
    alarms: RefCell<Alarms>,
    /// The alerts sounding, by id.
    sounding: RefCell<HashMap<String, Sounding>>,
    /// What shows under the answer to the turn being answered: the cards and
    /// suggestions of its action, or of the card button it pressed.
    held: RefCell<Vec<Attachment>>,
    /// Wakes Ari for the soonest card deadline or alarm.
    deadline: RefCell<Option<glib::SourceId>>,
    /// What was last put on standby on the phones.
    standby: RefCell<Option<Vec<Item>>>,
    /// Items come due whose ringer is still being decided. The list on
    /// standby waits for them: without one, the phone no longer holds it,
    /// and can't be asked to ring it.
    deciding: Cell<usize>,
    /// Deadlines wait while the paired devices start, so one the phone rang
    /// while Ari wasn't running isn't reported missed.
    devices_starting: Cell<bool>,
    /// The volume a mute of the media player left behind.
    muted: Cell<Option<f64>>,
    /// The microphone, open while Ari listens.
    mic: RefCell<Option<Mic>>,
    /// PipeWire's echo canceller, watched for.
    echo: OnceCell<EchoCanceller>,
    /// In a conversation the user can talk over Ari in, which keeps the
    /// microphone open, listening through the echo canceller.
    conversation: Cell<bool>,
    /// A voice turn is under way.
    talking: Cell<bool>,
    /// The voice turn under way is a dictation into the conversation's field.
    dictating: Cell<bool>,
    /// Ari listens for the wake word, with the microphone open all the time.
    wake: Cell<bool>,
    /// The wake word is loading.
    wake_loading: Cell<bool>,
    /// Its settings changed while it loaded: load it again.
    wake_stale: Cell<bool>,
    /// Wakes Ari to ask whether the wake word it made stricter still hears
    /// everyone.
    review: RefCell<Option<glib::SourceId>>,
    /// The turn under way was started by the wake word and hasn't heard
    /// Ari's name yet: nothing shows. Its latest state, to show once it does.
    hidden: RefCell<Option<Option<SessionState>>>,
    /// A voice turn has been heard and waits on its answer.
    voice_thinking: Cell<bool>,
    /// The keys and installed skills are in, so a missing key is missing.
    keys_loaded: Cell<bool>,
    /// The command bar, while it's open.
    bar: RefCell<Option<Rc<CommandBar>>>,
    /// The shortcut that opens it.
    pub shortcuts: Shortcuts,
    /// The "your turn" cue while it plays.
    cue: RefCell<Option<Player>>,
    /// Ari's voice.
    speech_out: SpeechOut,
    /// When Ari last stopped speaking.
    spoke_at: Rc<Cell<Option<Instant>>>,
    /// When a voice turn last listened.
    listened_at: Cell<Option<Instant>>,
    /// A voice's preview while it plays.
    preview: RefCell<Option<Player>>,
    /// This computer among the user's paired devices, once its identity is
    /// read from the keyring.
    pub devices: OnceCell<Rc<Devices>>,
    /// The downloads under way, by id, with what the conversation calls them.
    downloads: RefCell<HashMap<&'static str, (String, tokio::sync::watch::Receiver<Download>)>>,
    /// What cancels each download under way.
    download_stops: RefCell<HashMap<&'static str, Arc<AtomicBool>>>,
    /// The model updates the last look found.
    pub model_updates: RefCell<Vec<ModelUpdate>>,
}

impl Ari {
    /// Use the calendar account Settings keep, and find its calendars,
    /// again every ten minutes: the task lists' names are what Ari hears.
    fn follow_calendar(&self) {
        let server = self.settings.string("caldav-server").to_string();
        let username = self.settings.string("caldav-username").to_string();
        let (skill, key) = calendar::PASSWORD_KEY;
        let password = self.engine.settings.get(skill, key).unwrap_or_default();
        let dav = self.engine.calendar.clone();
        if server.is_empty() || username.is_empty() || password.is_empty() {
            dav.set_account(None, Vec::new());
        } else {
            dav.set_account_unfetched(Account {
                server,
                username,
                password,
            });
            dav.refresh_later();
        }
        glib::timeout_add_seconds_local(10 * 60, move || {
            dav.refresh_later();
            glib::ControlFlow::Continue
        });
    }

    /// Start the engine as `settings` say. `tokio` runs the keyring's calls.
    pub fn start(settings: &gio::Settings, tokio: Handle) -> Result<Rc<Self>, SkillRegistryError> {
        let dir = store::dir();
        let facts_path = dir.join("facts.json");
        let facts: Vec<String> = store::load(&facts_path);
        let devices_tokio = tokio.clone();
        let (engine, mut events) = Engine::start(Setup {
            dir: &dir,
            recordings: recordings::dir(),
            facts: facts.clone(),
            language: providers::language(&settings.string("language")),
            conversation_memory: settings.boolean("conversation-memory"),
            conversation_length: conversation_length(&settings.string("conversation-length")),
            personality: settings.string(preferences::PERSONALITY).to_string(),
            barge_in: settings.boolean(preferences::BARGE_IN),
            handoff: settings.boolean(preferences::HANDOFF),
            last_cloud_assistant: Some(settings.string(LAST_CLOUD_ASSISTANT).to_string())
                .filter(|id| !id.is_empty()),
            music_services: settings.get("music-services"),
            tokio,
        })?;
        engine.set_assistant(assistant(settings, "assistant"), on_device_model(settings));
        let spoke_at = Rc::new(Cell::new(None));
        let finished = engine.speech_finisher();
        let speech_out = SpeechOut::new(
            glib::clone!(
                #[strong]
                spoke_at,
                move |id| {
                    spoke_at.set(Some(Instant::now()));
                    finished(id);
                }
            ),
            engine.speech_player(),
        );
        let ari = Rc::new(Self {
            engine,
            settings: settings.clone(),
            log: RefCell::new(Log::open(dir.join("conversation.json"))),
            facts: RefCell::new(facts),
            facts_path,
            answers: RefCell::default(),
            thinking: RefCell::default(),
            window: RefCell::default(),
            cards: RefCell::new(Cards::open(dir.join("cards.json"))),
            alarms: RefCell::new(Alarms::open(dir.join("alarms.json"))),
            sounding: RefCell::default(),
            held: RefCell::default(),
            deadline: RefCell::default(),
            standby: RefCell::default(),
            deciding: Cell::default(),
            devices_starting: Cell::new(true),
            muted: Cell::default(),
            mic: RefCell::default(),
            echo: OnceCell::new(),
            conversation: Cell::default(),
            talking: Cell::default(),
            dictating: Cell::default(),
            wake: Cell::default(),
            wake_loading: Cell::default(),
            wake_stale: Cell::default(),
            review: RefCell::default(),
            hidden: RefCell::default(),
            voice_thinking: Cell::default(),
            keys_loaded: Cell::default(),
            bar: RefCell::default(),
            shortcuts: Shortcuts::default(),
            cue: RefCell::default(),
            speech_out,
            spoke_at,
            listened_at: Cell::default(),
            preview: RefCell::default(),
            downloads: RefCell::default(),
            download_stops: RefCell::default(),
            model_updates: RefCell::default(),
            devices: OnceCell::new(),
        });
        let weak = Rc::downgrade(&ari);
        glib::spawn_future_local(async move {
            while let Some(event) = events.recv().await {
                let Some(ari) = weak.upgrade() else { break };
                ari.handle(event);
            }
        });
        // The installed skills, once their API keys are in: an assistant
        // loaded before its key would answer that it has none.
        glib::spawn_future_local(glib::clone!(
            #[weak]
            ari,
            async move {
                ari.engine.settings.load_secrets().await;
                // With the cloud transcription key, now it's in.
                ari.follow_speech();
                // With the calendar account's password likewise.
                ari.follow_calendar();
                if ari.engine.reload_skills().await.is_err() {
                    warn!("loading the installed skills panicked");
                }
                ari.keys_loaded.set(true);
                ari.show_key_notices();
            }
        ));
        glib::spawn_future_local(glib::clone!(
            #[weak]
            ari,
            async move {
                let told = glib::clone!(
                    #[weak]
                    ari,
                    move |told| ari.told(told)
                );
                match Devices::start(devices_tokio.clone(), told).await {
                    Ok(devices) => {
                        ari.engine.attach_devices(devices.network());
                        sleep::follow(&devices_tokio, devices.network());
                        let _ = ari.devices.set(devices);
                        // What's on standby, now there's a phone to tell.
                        ari.schedule();
                    }
                    Err(error) => warn!(error, "paired devices won't start"),
                }
                ari.devices_started();
            }
        ));
        ari.follow(settings);
        ari.follow_recordings();
        crate::sharing::follow(&ari);
        ari.follow_voice();
        ari.follow_wake();
        ari.follow_review();
        ari.watch_echo_canceller();
        glib::spawn_future_local(shortcut::run(Rc::downgrade(&ari)));
        // What came while Ari wasn't running is reported missed, unless the
        // phone had it: once the paired devices have started, or 10 seconds
        // on, should the keyring keep them waiting.
        glib::timeout_add_seconds_local_once(
            10,
            glib::clone!(
                #[weak]
                ari,
                move || ari.devices_started()
            ),
        );
        ari.watch_updates();
        model_updates::follow(&ari);
        Ok(ari)
    }

    /// Look for skill updates a minute after starting, then daily. Fetching
    /// the registry's list also keeps the store suggestions current.
    fn watch_updates(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        let check = move || {
            if let Some(ari) = weak.upgrade() {
                ari.check_updates();
            }
        };
        glib::timeout_add_seconds_local_once(60, check.clone());
        glib::timeout_add_seconds_local(24 * 60 * 60, move || {
            check();
            glib::ControlFlow::Continue
        });
    }

    fn check_updates(&self) {
        let skills = self.engine.skills.clone();
        glib::spawn_future_local(async move {
            let updates = match gio::spawn_blocking(move || skills.check_for_updates()).await {
                Ok(Ok(updates)) => updates,
                Ok(Err(error)) => {
                    info!(%error, "couldn't check for skill updates");
                    return;
                }
                Err(_) => {
                    warn!("checking for skill updates panicked");
                    return;
                }
            };
            let Some(app) = gio::Application::default().filter(|_| !updates.is_empty()) else {
                return;
            };
            let count = updates.len();
            let notification = gio::Notification::new(&gettext("Skill Updates"));
            notification.set_body(Some(
                &ngettext(
                    "{} skill can be updated.",
                    "{} skills can be updated.",
                    count as u32,
                )
                .replace("{}", &count.to_string()),
            ));
            // Buttons rather than a click action, which some shells, such as
            // Caelestia, draw as a button with no label.
            notification.add_button(&gettext("Show Skills"), "app.show-skills");
            notification.add_button(&gettext("Update All"), "app.update-skills");
            app.send_notification(Some("skill-updates"), &notification);
        });
    }

    /// Hand the engine each setting as Settings changes it.
    fn follow(self: &Rc<Self>, settings: &gio::Settings) {
        settings.connect_changed(
            None,
            glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |settings, key| {
                    let engine = &ari.engine;
                    match key {
                        "language" => {
                            engine.set_language(providers::language(&settings.string(key)));
                            // Each language has its own speech model and voice.
                            ari.follow_speech();
                            ari.follow_voice();
                        }
                        "voice" => ari.follow_voice(),
                        "wake-word" => ari.follow_wake(),
                        "wake-sensitivity" | "wake-ladder" | "wake-phrase"
                        | "wake-speech-check"
                            if ari.wake.get() =>
                        {
                            ari.listen_for_wake()
                        }
                        "keep-false-wake-audio" | "keep-wake-audio" | "keep-command-audio" => {
                            ari.follow_recordings()
                        }
                        "speech-recognition" => {
                            ari.follow_speech();
                            ari.show_key_notices();
                        }
                        "speech-model" | "speech-server" | "speech-server-model" => {
                            ari.follow_speech()
                        }
                        "conversation-memory" => {
                            engine.set_conversation_memory(settings.boolean(key))
                        }
                        "conversation-length" => engine
                            .set_conversation_length(conversation_length(&settings.string(key))),
                        preferences::BARGE_IN => engine.set_barge_in(settings.boolean(key)),
                        preferences::PERSONALITY => {
                            engine.set_personality(settings.string(key).to_string())
                        }
                        preferences::HANDOFF => engine.set_handoff_enabled(settings.boolean(key)),
                        "assistant" | "assistant-model" => {
                            ari.follow_assistant();
                            ari.show_cloud_reminder();
                            ari.show_key_notices();
                        }
                        preferences::CLOUD_PENDING => ari.show_cloud_reminder(),
                        _ => {}
                    }
                }
            ),
        );
    }

    /// Delete on-device model `model`'s files, to free the room they take.
    /// The assistant stops answering with it.
    pub fn delete_on_device_model(self: &Rc<Self>, model: LlmModel) {
        if let Err(error) = std::fs::remove_dir_all(llm_models::dir(&model)) {
            warn!(%error, id = model.id, "couldn't delete an on-device model");
        }
        self.follow_assistant();
    }

    /// Hand the engine the assistant Settings picks, and the on-device
    /// model if it's that one. An empty conversation on screen says whether
    /// Ari can chat, so it's drawn again.
    fn follow_assistant(self: &Rc<Self>) {
        let set = self.engine.set_assistant(
            assistant(&self.settings, "assistant"),
            on_device_model(&self.settings),
        );
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = ari)]
            self,
            async move {
                if set.await.is_err() {
                    warn!("choosing the assistant panicked");
                }
                if ari.window().is_some_and(|w| w.chat.welcome_showing()) {
                    ari.welcome();
                }
            }
        ));
    }

    /// Download the on-device assistant's `model`, as
    /// [`Self::download_speech`] does a speech model.
    pub fn download_on_device_model(
        self: &Rc<Self>,
        model: LlmModel,
    ) -> tokio::sync::watch::Receiver<Download> {
        self.download(
            model.id,
            gettext("Assistant model"),
            model.total_bytes,
            move |progress| llm_models::download(&model, progress),
            |ari| {
                ari.follow_assistant();
                model_updates::told(ari);
            },
        )
    }

    /// Have the voice session keep the recordings Settings ask for.
    fn follow_recordings(&self) {
        let settings = &self.settings;
        self.engine.keep_audio(KeepAudio {
            false_wakes: settings.boolean("keep-false-wake-audio"),
            wakes: settings.boolean("keep-wake-audio"),
            commands: settings.boolean("keep-command-audio"),
        });
    }

    /// Show the window, building it the first time.
    pub fn present(self: &Rc<Self>, app: &adw::Application) -> Rc<Window> {
        let window = self.window.borrow().clone();
        let window = window.unwrap_or_else(|| {
            let window = Window::new(app, self);
            window.chat.show(self.log.borrow().messages());
            window.chat.set_thinking(!self.thinking.borrow().is_empty());
            window.show_facts(&self.facts.borrow());
            for (label, progress) in self.downloads.borrow().values() {
                window.chat.follow_download(label, progress.clone());
            }
            *self.window.borrow_mut() = Some(window.clone());
            self.show_cloud_reminder();
            self.show_key_notices();
            self.show_timers();
            window
        });
        window.present();
        let fresh = first_run::present_if_due(window.gtk(), self);
        whats_new::present_if_due(window.gtk(), &self.settings, fresh);
        crate::bug_report::crash::offer_report(window.gtk(), self);
        window
    }

    /// The conversation so far, for a bug report.
    pub fn messages(&self) -> Vec<crate::conversation::Message> {
        self.log.borrow().messages().to_vec()
    }

    /// The main window, when it's open.
    pub fn window_widget(&self) -> Option<adw::ApplicationWindow> {
        self.window().map(|window| window.gtk().clone())
    }

    /// Ask what's wrong with Ari's message `id`, with what the user said
    /// just before it, and report it.
    pub fn report_answer(&self, widget: &gtk4::Widget, id: u64) {
        let log = self.log.borrow();
        let messages = log.messages();
        let Some(at) = messages.iter().position(|m| m.id == id) else {
            return;
        };
        let text = messages[at].text.clone();
        let prompt = messages[..at]
            .last()
            .filter(|m| m.from_user)
            .map(|m| m.text.clone());
        drop(log);
        crate::content_report::open(
            widget,
            ari_voice::content_report::ReportKind::Response,
            text,
            prompt,
            None,
        );
    }

    /// Whether the microphone is open for the wake word.
    pub fn wake_listening(&self) -> bool {
        self.wake.get()
    }

    /// Something has been said to Ari, or it was asked to remember something.
    pub fn has_history(&self) -> bool {
        !self.log.borrow().messages().is_empty() || !self.facts.borrow().is_empty()
    }

    /// Show skill `id` from the store, as a suggestion's button does.
    pub fn show_skill(self: &Rc<Self>, id: &str) {
        if let Some(app) = app() {
            self.present(&app).show_skill(id);
        }
    }

    /// Show the installed skills on the Skills page.
    pub fn show_installed_skills(self: &Rc<Self>) {
        if let Some(app) = app() {
            self.present(&app).installed_skills();
        }
    }

    /// Show the installed skills on the Skills page and update them all.
    pub fn update_skills(self: &Rc<Self>) {
        if let Some(app) = app() {
            self.present(&app).update_skills();
        }
    }

    /// Show the registry's skills on the Skills page.
    pub fn browse_skills(self: &Rc<Self>) {
        if let Some(app) = app() {
            self.present(&app).browse_skills();
        }
    }

    /// Show the registry's assistants on the Skills page.
    pub fn browse_assistants(self: &Rc<Self>) {
        if let Some(app) = app() {
            self.present(&app).browse_assistants();
        }
    }

    /// Show the window on Settings' page `page`.
    pub fn open_settings_at(self: &Rc<Self>, page: SettingsPage) {
        if let Some(app) = app() {
            self.present(&app).open_settings_at(page);
        }
    }

    /// Show the window on page `page`.
    pub fn present_page(self: &Rc<Self>, page: Page) {
        if let Some(app) = app() {
            self.present(&app).select(page);
        }
    }

    fn present_timers(self: &Rc<Self>) {
        self.present_page(Page::Timers);
    }

    /// Show what's counting down and the alarms on the Timers page.
    fn show_timers(&self) {
        if let Some(window) = self.window() {
            window
                .timers
                .show(&self.cards.borrow(), self.alarms.borrow().all());
        }
    }

    /// Say `utterance` to the engine, as a notification's button does: its
    /// answer shows in the conversation.
    pub fn send(self: &Rc<Self>, utterance: String) {
        let ari = self.clone();
        glib::spawn_future_local(async move {
            let (text, attachments) = ari.respond(utterance).await;
            if !text.trim().is_empty() || !attachments.is_empty() {
                let id = ari.add(false, text, None);
                ari.attach(id, attachments);
                ari.log.borrow().save();
            }
        });
    }

    /// The paired devices have started, or Ari has waited long enough: deal
    /// with the deadlines that came, and put what's pending on standby.
    fn devices_started(self: &Rc<Self>) {
        if self.devices_starting.replace(false) {
            self.due();
        }
    }

    /// What another device did.
    fn told(self: &Rc<Self>, told: Told) {
        match told {
            Told::HandedOff { from, exchanges } => self.handed_off(from, exchanges),
            Told::Taken { by, ids } => self.taken(&by, &ids),
            Told::Cancel(id) => self.cancelled_there(id),
        }
    }

    /// A paired device handed this computer the conversation: it joins the
    /// end of the Conversation page, which opens. The engine already follows
    /// up on it.
    fn handed_off(self: &Rc<Self>, from: String, exchanges: Vec<Exchange>) {
        info!(
            from,
            exchanges = exchanges.len(),
            "a conversation was handed here"
        );
        let added = self.log.borrow_mut().add_handed(&from, exchanges).to_vec();
        self.log.borrow().save();
        if let Some(window) = self.window() {
            for message in &added {
                window.chat.add(message);
            }
        }
        self.present_page(Page::Conversation);
    }

    fn window(&self) -> Option<Rc<Window>> {
        self.window.borrow().clone()
    }

    pub fn submit(&self, text: String) {
        let message = self
            .log
            .borrow_mut()
            .add_said(text.clone(), Input::Typed)
            .clone();
        self.log.borrow().save();
        if let Some(window) = self.window() {
            window.chat.add(&message);
        }
        self.show_in_bar();
        self.engine.submit(text);
    }

    pub fn new_conversation(self: &Rc<Self>) {
        // An empty conversation on screen stays there, so nothing asks for a
        // new welcome: ask here, or the same suggestions stay.
        let welcome_showing = self.window().is_some_and(|w| w.chat.welcome_showing());
        self.engine.new_conversation();
        self.answers.borrow_mut().clear();
        self.thinking.borrow_mut().clear();
        self.clear_log();
        self.log.borrow().save();
        self.show_thinking();
        if welcome_showing {
            self.welcome();
        }
    }

    pub fn delete_fact(&self, fact: &str) {
        let mut facts = self.facts.borrow().clone();
        facts.retain(|f| f != fact);
        self.engine.set_facts(facts.clone());
        self.keep_facts(facts);
    }

    /// The facts Ari remembers now.
    pub fn facts(&self) -> Vec<String> {
        self.facts.borrow().clone()
    }

    /// Remember `facts` in place of what Ari remembers now, as a settings
    /// backup does.
    pub fn replace_facts(&self, facts: Vec<String>) {
        self.engine.set_facts(facts.clone());
        self.keep_facts(facts);
    }

    pub fn forget_all_facts(&self) {
        self.engine.set_facts(Vec::new());
        self.keep_facts(Vec::new());
    }

    /// Keep the cloud assistant that answered last, so the on-device
    /// assistant still offers it first after a restart. Read after every
    /// turn, since any cloud answer can change it.
    fn remember_cloud_assistant(self: &Rc<Self>) {
        glib::spawn_future_local(glib::clone!(
            #[weak(rename_to = ari)]
            self,
            async move {
                let Some(id) = ari.engine.last_cloud_assistant().await else {
                    return;
                };
                if ari.settings.string(LAST_CLOUD_ASSISTANT) != id {
                    let _ = ari.settings.set_string(LAST_CLOUD_ASSISTANT, &id);
                }
            }
        ));
    }

    fn handle(self: Rc<Self>, event: Event) {
        match event {
            Event::Thinking(turn) => {
                self.thinking.borrow_mut().insert(turn);
                self.show_thinking();
            }
            Event::Answer {
                turn,
                text,
                markdown,
            } => {
                self.thinking.borrow_mut().remove(&turn);
                let shown = self.answers.borrow().get(&turn).copied();
                match shown {
                    Some(id) => self.replace(id, text, markdown),
                    None => {
                        let id = self.add(false, text, markdown);
                        self.answers.borrow_mut().insert(turn, id);
                    }
                }
                self.show_thinking();
            }
            Event::Finished { turn, finish } => {
                self.thinking.borrow_mut().remove(&turn);
                let shown = self.answers.borrow_mut().remove(&turn);
                let held = self.held.take();
                // "Clear history": the engine has forgotten the conversation,
                // so the log goes too, request included, before the reply.
                if finish.clear {
                    self.clear_log();
                }
                if let Some(reply) = finish.reply {
                    let id = match shown {
                        Some(id) if !finish.clear => {
                            self.replace(id, reply.text, reply.markdown);
                            id
                        }
                        _ => self.add(false, reply.text, reply.markdown),
                    };
                    self.attach(id, held);
                }
                self.log.borrow().save();
                self.show_thinking();
                if let Some(bar) = self.bar.borrow().as_ref() {
                    bar.turn_over(None);
                }
                self.remember_cloud_assistant();
            }
            Event::Logged(turn) => {
                let held = self.held.take();
                if turn.clear {
                    self.clear_log();
                } else {
                    self.add_said(turn.heard);
                }
                if let Some(reply) = turn.reply {
                    let id = self.add(false, reply.text, reply.markdown);
                    self.attach(id, held);
                }
                self.log.borrow().save();
                self.remember_cloud_assistant();
            }
            Event::FactsChanged => {
                glib::spawn_future_local(async move {
                    let facts = self.engine.facts().await;
                    self.keep_facts(facts);
                });
            }
            Event::Speak { id, text, flush } => self.speech_out.speak(id, text, flush),
            Event::StopSpeaking => self.speech_out.stop(),
            Event::Action {
                json,
                skill_id,
                done,
            } => {
                glib::spawn_future_local(async move {
                    let ran = self.run_envelope(&json, &skill_id).await;
                    let (cards, attachments) = self.hold(ran.attachments);
                    // Only fails once the session has gone, as Ari quits.
                    let _ = done.send(ActionOutcome {
                        text: ran.text,
                        display_text: ran.display,
                        markdown: ran.markdown,
                        cards,
                        attachments,
                    });
                });
            }
            Event::Targets(done) => {
                let _ = done.send(self.targets());
            }
            Event::Press { card, button, done } => {
                glib::spawn_future_local(async move {
                    let pressed = match self.press(&card, &button).await {
                        None => CardPressed::Gone,
                        Some(Pressed::Silent) => CardPressed::Silent,
                        Some(Pressed::Spoken { text, attachments }) => {
                            let (cards, attachments) = self.hold(attachments);
                            CardPressed::Spoken {
                                text,
                                cards,
                                attachments,
                            }
                        }
                    };
                    let _ = done.send(pressed);
                });
            }
            Event::StopAlert(id) => {
                self.stop_alert(&id);
            }
            Event::State(state) => self.voice_state(state),
            Event::Cue(volume) => self.cue(volume),
            Event::CaptureMode(mode) => self.capture_mode(mode),
            Event::Wake => self.wake(),
            Event::Reveal => self.reveal(),
            Event::FalseWake => self.false_wake(),
            Event::Dictated(text) => {
                if let Some(window) = self.window() {
                    window.chat.dictated(&text);
                }
            }
        }
    }

    /// Keep `attachments` for the answer to the turn. Whether they have a
    /// card, and any at all, as the session asks.
    fn hold(&self, attachments: Vec<Attachment>) -> (bool, bool) {
        let cards = attachments
            .iter()
            .any(|a| matches!(a, Attachment::Card { .. }));
        let any = !attachments.is_empty();
        *self.held.borrow_mut() = attachments;
        (cards, any)
    }

    /// Add what the user said aloud.
    fn add_said(&self, heard: String) {
        let message = self.log.borrow_mut().add_said(heard, Input::Spoken).clone();
        if let Some(window) = self.window() {
            window.chat.add(&message);
        }
        self.show_in_bar();
    }

    fn add(&self, from_user: bool, text: String, markdown: Option<String>) -> u64 {
        let message = self.log.borrow_mut().add(from_user, text, markdown).clone();
        if let Some(window) = self.window() {
            window.chat.add(&message);
        }
        self.show_in_bar();
        message.id
    }

    /// Show `attachments` under message `id`.
    fn attach(&self, id: u64, attachments: Vec<Attachment>) {
        if attachments.is_empty() {
            return;
        }
        let attached = self.log.borrow_mut().attach(id, attachments).cloned();
        if let Some(message) = attached
            && let Some(window) = self.window()
        {
            window.chat.replace(&message);
        }
        self.show_in_bar();
    }

    fn replace(&self, id: u64, text: String, markdown: Option<String>) {
        let replaced = self.log.borrow_mut().replace(id, text, markdown).cloned();
        if let Some(message) = replaced
            && let Some(window) = self.window()
        {
            window.chat.replace(&message);
        }
        self.show_in_bar();
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
        if let Some(window) = self.window() {
            window.chat.show(&[]);
        }
        self.show_in_bar();
    }

    fn show_thinking(&self) {
        if let Some(window) = self.window() {
            window.chat.set_thinking(!self.thinking.borrow().is_empty());
        }
        self.show_in_bar();
    }

    fn keep_facts(&self, facts: Vec<String>) {
        if let Err(error) = store::save(&self.facts_path, &facts) {
            warn!(%error, path = %self.facts_path.display(), "couldn't save the remembered facts");
        }
        if let Some(window) = self.window() {
            window.show_facts(&facts);
        }
        *self.facts.borrow_mut() = facts;
    }
}

/// The running app, for opening the window from outside it.
pub fn app() -> Option<adw::Application> {
    gio::Application::default()?.downcast().ok()
}

fn assistant(settings: &gio::Settings, key: &str) -> Option<String> {
    Some(settings.string(key).to_string()).filter(|id| !id.is_empty())
}

/// The model the on-device assistant answers with.
fn on_device_model(settings: &gio::Settings) -> Option<LlmModel> {
    ari_core::llm_models::by_id(&settings.string("assistant-model"))
}
