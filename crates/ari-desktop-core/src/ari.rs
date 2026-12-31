//! Ari while it runs, window or no window: the engine, the conversation log,
//! the remembered facts, and what skills keep on screen and ringing. The app
//! shows them ([`crate::platform::Screen`]) and tells Ari what the user does.

mod command_bar;
mod false_wake;
mod presentation;
#[cfg(test)]
mod tests;
mod voice;
mod welcome;

pub use voice::SPEECH_KEY;

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ari_core::envelope::Card;
use ari_core::llm_models::LlmModel;
use ari_devices::handoff::Exchange;
use ari_devices::standby::Item;
use ari_runtime::skills::SkillRegistryError;
use ari_voice::session::{ActionOutcome, CardPressed, SessionState};
use tokio::runtime::Handle;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::alarms::Alarms;
use crate::alerts::Sounding;
use crate::caldav::Account;
use crate::cards::Cards;
use crate::conversation::{Attachment, Input, Log, Message};
use crate::devices::{Devices, Told};
use crate::downloads::Download;
use crate::engine::{Engine, Event, KeepAudio, Setup, conversation_length};
use crate::i18n::{gettext, ngettext};
use crate::main_loop::{MainLoop, Timer, background};
use crate::model_updates::ModelUpdate;
use crate::platform::{
    Action, Audio, Held, Installed, Notification, Opened, Place, Platform, Player, Priority, Radio,
    Screen, System,
};
use crate::secrets::Secrets;
use crate::settings::{self, Settings, Value};
use crate::speech_out::SpeechOut;
use crate::{
    bug_report, calendar, llm_models, model_updates, providers, recordings, sharing, store,
};
use presentation::Pressed;

/// How long deadlines wait for the paired devices to start.
const DEVICES_START: Duration = Duration::from_secs(10);

/// The cloud assistant that answered last, kept for the next start.
const LAST_CLOUD_ASSISTANT: &str = "last-cloud-assistant";

pub struct Ari {
    pub engine: Engine,
    pub settings: Settings,
    pub installed: Option<Installed>,
    pub(crate) main_loop: MainLoop,
    screen: Rc<dyn Screen>,
    pub(crate) system: Rc<dyn System>,
    pub(crate) audio: Rc<dyn Audio>,
    log: RefCell<Log>,
    facts: RefCell<Vec<String>>,
    facts_path: PathBuf,
    /// Typed turns whose answer is shown while it's written: turn → message.
    answers: RefCell<HashMap<u64, u64>>,
    /// Typed turns gone to the engine that haven't answered yet.
    thinking: RefCell<HashSet<u64>>,
    cards: RefCell<Cards>,
    alarms: RefCell<Alarms>,
    /// The alerts sounding, by id.
    sounding: RefCell<HashMap<String, Sounding>>,
    /// What shows under the answer to the turn being answered: the cards and
    /// suggestions of its action, or of the card button it pressed.
    held: RefCell<Vec<Attachment>>,
    /// Wakes Ari for the soonest card deadline or alarm.
    deadline: RefCell<Option<Timer>>,
    /// What was last put on standby on the phones.
    standby: RefCell<Option<Vec<Item>>>,
    /// Items come due whose ringer is still being decided. The list on
    /// standby waits for them: without one, the phone no longer holds it,
    /// and can't be asked to ring it.
    deciding: Cell<usize>,
    /// Deadlines wait while the paired devices start, so one the phone rang
    /// while Ari wasn't running isn't reported missed.
    devices_starting: Cell<bool>,
    /// The microphone, open while Ari listens.
    mic: RefCell<Option<Held>>,
    /// In a conversation the user can talk over Ari in, which keeps the
    /// microphone open.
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
    review: RefCell<Option<Timer>>,
    /// The turn under way was started by the wake word and hasn't heard
    /// Ari's name yet: nothing shows. Its latest state, to show once it does.
    hidden: RefCell<Option<Option<SessionState>>>,
    /// A voice turn has been heard and waits on its answer.
    voice_thinking: Cell<bool>,
    /// The keys and installed skills are in, so a missing key is missing.
    keys_loaded: Cell<bool>,
    /// The "your turn" cue while it plays.
    cue: RefCell<Option<Box<dyn Player>>>,
    /// Ari's voice.
    speech_out: SpeechOut,
    /// When Ari last stopped speaking.
    spoke_at: Rc<Cell<Option<Instant>>>,
    /// When a voice turn last listened.
    listened_at: Cell<Option<Instant>>,
    /// A voice's preview while it plays.
    preview: RefCell<Option<Box<dyn Player>>>,
    /// This computer among the user's paired devices, once its identity is
    /// read from where secrets are kept.
    pub devices: OnceCell<Rc<Devices>>,
    /// The downloads under way, by id, with what the conversation calls them.
    downloads: RefCell<HashMap<&'static str, (String, watch::Receiver<Download>)>>,
    /// What cancels each download under way.
    download_stops: RefCell<HashMap<&'static str, Arc<AtomicBool>>>,
    /// The model updates the last look found.
    pub(crate) model_updates: RefCell<Vec<ModelUpdate>>,
}

impl Ari {
    /// Use the calendar account Settings keep, and find its calendars,
    /// again every ten minutes: the task lists' names are what Ari hears.
    fn follow_calendar(&self) {
        let server = self.settings.string("caldav-server");
        let username = self.settings.string("caldav-username");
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
        let every = Duration::from_secs(10 * 60);
        self.main_loop
            .every(every, every, move || dav.refresh_later());
    }

    /// Start Ari on `platform`, as its settings say.
    pub fn start(platform: Platform) -> Result<Rc<Self>, SkillRegistryError> {
        let Platform {
            main_loop,
            tokio,
            settings,
            secrets,
            screen,
            system,
            audio,
            services,
            installed,
            computer,
        } = platform;
        let dir = store::dir();
        let facts_path = dir.join("facts.json");
        let facts: Vec<String> = store::load(&facts_path);
        let radio = services.radio.clone();
        let (engine, mut events) = Engine::start(Setup {
            dir: &dir,
            recordings: recordings::dir(),
            facts: facts.clone(),
            language: providers::language(&settings.string("language")),
            conversation_memory: settings.boolean("conversation-memory"),
            conversation_length: conversation_length(&settings.string("conversation-length")),
            personality: settings.string(settings::PERSONALITY),
            barge_in: settings.boolean(settings::BARGE_IN),
            handoff: settings.boolean(settings::HANDOFF),
            last_cloud_assistant: settings.chosen(LAST_CLOUD_ASSISTANT),
            music_services: settings.switches("music-services"),
            tokio: tokio.clone(),
            secrets: secrets.clone(),
            services,
            installed: installed.clone(),
        })?;
        engine.set_assistant(settings.chosen("assistant"), on_device_model(&settings));
        let spoke_at = Rc::new(Cell::new(None));
        let finished = engine.speech_finisher();
        let spoke = spoke_at.clone();
        let speech_out = SpeechOut::new(
            main_loop.clone(),
            audio.clone(),
            move |id| {
                spoke.set(Some(Instant::now()));
                finished(id);
            },
            engine.speech_player(),
        );
        let ari = Rc::new(Self {
            engine,
            settings,
            installed,
            main_loop,
            screen,
            system,
            audio,
            log: RefCell::new(Log::open(dir.join("conversation.json"))),
            facts: RefCell::new(facts),
            facts_path,
            answers: RefCell::default(),
            thinking: RefCell::default(),
            cards: RefCell::new(Cards::open(dir.join("cards.json"))),
            alarms: RefCell::new(Alarms::open(dir.join("alarms.json"))),
            sounding: RefCell::default(),
            held: RefCell::default(),
            deadline: RefCell::default(),
            standby: RefCell::default(),
            deciding: Cell::default(),
            devices_starting: Cell::new(true),
            mic: RefCell::default(),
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
        ari.main_loop.spawn(async move {
            while let Some(event) = events.recv().await {
                let Some(ari) = weak.upgrade() else { break };
                ari.handle(event);
            }
        });
        // The installed skills, once their API keys are in: an assistant
        // loaded before its key would answer that it has none.
        let loading = ari.clone();
        ari.main_loop.spawn(async move {
            loading.engine.settings.load_secrets().await;
            // With the cloud transcription key, now it's in.
            loading.follow_speech();
            // With the calendar account's password likewise.
            loading.follow_calendar();
            if loading.engine.reload_skills().await.is_err() {
                warn!("loading the installed skills panicked");
            }
            loading.keys_loaded.set(true);
            loading.show_key_notices();
        });
        let starting = ari.clone();
        ari.main_loop.spawn(async move {
            if let Some(radio) = radio {
                starting
                    .start_devices(tokio, secrets, radio, computer)
                    .await;
            }
            starting.devices_started();
        });
        ari.follow();
        ari.follow_recordings();
        sharing::follow(&ari);
        ari.follow_voice();
        ari.follow_wake();
        ari.follow_review();
        // What came while Ari wasn't running is reported missed, unless the
        // phone had it: once the paired devices have started, or a little
        // later, should reading this computer's identity keep them waiting.
        let waiting = ari.clone();
        ari.main_loop.spawn(async move {
            tokio::time::sleep(DEVICES_START).await;
            waiting.devices_started();
        });
        ari.watch_updates();
        model_updates::follow(&ari);
        bug_report::filed::follow(&ari);
        Ok(ari)
    }

    /// Link this computer to the paired devices.
    async fn start_devices(
        self: &Rc<Self>,
        tokio: Handle,
        secrets: Arc<dyn Secrets>,
        radio: Arc<dyn Radio>,
        computer: String,
    ) {
        let weak = Rc::downgrade(self);
        let told = move |told| {
            if let Some(ari) = weak.upgrade() {
                ari.told(told);
            }
        };
        match Devices::start(&self.main_loop, &tokio, secrets, radio, &computer, told).await {
            Ok(devices) => {
                self.engine.attach_devices(devices.network());
                self.system.warn_before_sleep(devices.network());
                let _ = self.devices.set(devices);
                // What's on standby, now there's a phone to tell.
                self.schedule();
            }
            Err(error) => warn!(error, "paired devices won't start"),
        }
    }

    /// Look for skill updates a minute after starting, then daily. Fetching
    /// the registry's list also keeps the store suggestions current.
    fn watch_updates(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.main_loop.every(
            Duration::from_secs(60),
            Duration::from_secs(24 * 60 * 60),
            move || {
                if let Some(ari) = weak.upgrade() {
                    ari.check_updates();
                }
            },
        );
    }

    fn check_updates(self: &Rc<Self>) {
        let ari = self.clone();
        self.main_loop.spawn(async move {
            let skills = ari.engine.skills.clone();
            let updates = match background(move || skills.check_for_updates()).await {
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
            if updates.is_empty() {
                return;
            }
            let count = updates.len();
            ari.system.notify(
                Some("skill-updates"),
                Notification {
                    title: gettext("Skill Updates"),
                    body: Some(
                        ngettext(
                            "{} skill can be updated.",
                            "{} skills can be updated.",
                            count as u32,
                        )
                        .replace("{}", &count.to_string()),
                    ),
                    priority: Priority::Normal,
                    buttons: vec![
                        (gettext("Show Skills"), Action::Open(Place::InstalledSkills)),
                        (gettext("Update All"), Action::Open(Place::SkillUpdates)),
                    ],
                    clicked: None,
                },
            );
        });
    }

    /// Hand the engine each setting as Settings changes it.
    fn follow(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.settings.on_any_change(move |key| {
            let Some(ari) = weak.upgrade() else { return };
            let (engine, settings) = (&ari.engine, &ari.settings);
            match key {
                "language" => {
                    engine.set_language(providers::language(&settings.string(key)));
                    // Each language has its own speech model and voice.
                    ari.follow_speech();
                    ari.follow_voice();
                }
                "voice" => ari.follow_voice(),
                "wake-word" => ari.follow_wake(),
                "wake-sensitivity" | "wake-ladder" | "wake-phrase" | "wake-speech-check"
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
                "speech-model" | "speech-server" | "speech-server-model" => ari.follow_speech(),
                "conversation-memory" => engine.set_conversation_memory(settings.boolean(key)),
                "conversation-length" => {
                    engine.set_conversation_length(conversation_length(&settings.string(key)))
                }
                settings::BARGE_IN => engine.set_barge_in(settings.boolean(key)),
                settings::PERSONALITY => engine.set_personality(settings.string(key)),
                settings::HANDOFF => engine.set_handoff_enabled(settings.boolean(key)),
                "assistant" | "assistant-model" => {
                    ari.follow_assistant();
                    ari.show_cloud_reminder();
                    ari.show_key_notices();
                }
                settings::CLOUD_PENDING => ari.show_cloud_reminder(),
                _ => {}
            }
        });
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
            self.settings.chosen("assistant"),
            on_device_model(&self.settings),
        );
        let ari = self.clone();
        self.main_loop.spawn(async move {
            if set.await.is_err() {
                warn!("choosing the assistant panicked");
            }
            if ari.screen.welcome_showing() {
                ari.welcome();
            }
        });
    }

    /// Download the on-device assistant's `model`, as
    /// [`Self::download_speech`] does a speech model.
    pub fn download_on_device_model(self: &Rc<Self>, model: LlmModel) -> watch::Receiver<Download> {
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

    /// Show everything in a window just opened.
    pub fn show_all(&self) {
        let screen = &self.screen;
        screen.conversation(self.log.borrow().messages());
        screen.thinking(!self.thinking.borrow().is_empty());
        screen.facts(&self.facts.borrow());
        for (label, progress) in self.downloads.borrow().values() {
            screen.downloading(label, progress.clone());
        }
        self.show_cloud_reminder();
        self.show_key_notices();
        self.show_timers();
    }

    /// Do what a notification's button asks.
    pub fn act(self: &Rc<Self>, action: Action) {
        match action {
            Action::StopAlert(id) => {
                self.stop_alert(&id);
            }
            Action::Send(utterance) => self.send(utterance),
            Action::DismissNotification(id) => self.dismiss_notification(&id),
            Action::OpenLink(url) => {
                let opening = self.system.open_link(&url);
                self.main_loop.spawn(async move {
                    if let Opened::Failed(error) = opening.await {
                        warn!(error, "couldn't open a notification's link");
                    }
                });
            }
            Action::Open(place) => self.screen.open(place),
            Action::OfferFalseWakeFix => self.offer_false_wake_fix(),
            Action::ReviewTightening => self.review_tightening(),
        }
    }

    /// The conversation so far, for a bug report.
    pub fn messages(&self) -> Vec<Message> {
        self.log.borrow().messages().to_vec()
    }

    /// Ari's message `id`, with what the user said just before it, for
    /// reporting it.
    pub fn answer(&self, id: u64) -> Option<(String, Option<String>)> {
        let log = self.log.borrow();
        let messages = log.messages();
        let at = messages.iter().position(|m| m.id == id)?;
        let prompt = messages[..at]
            .last()
            .filter(|m| m.from_user)
            .map(|m| m.text.clone());
        Some((messages[at].text.clone(), prompt))
    }

    /// Whether the microphone is open for the wake word.
    pub fn wake_listening(&self) -> bool {
        self.wake.get()
    }

    /// Something has been said to Ari, or it was asked to remember something.
    pub fn has_history(&self) -> bool {
        !self.log.borrow().messages().is_empty() || !self.facts.borrow().is_empty()
    }

    /// Card `id`, with the label of the Stop button standing in for its
    /// buttons while its alert rings. None once it has gone.
    pub fn card(&self, id: &str) -> Option<(Card, Option<String>)> {
        let card = self.cards.borrow().get(id).cloned()?;
        let ringing = self.ringing(&card);
        Some((card, ringing))
    }

    /// Show what's counting down and the alarms on the Timers page.
    fn show_timers(&self) {
        self.screen
            .timers(&self.cards.borrow(), self.alarms.borrow().all());
    }

    /// Say `utterance` to the engine, as a notification's button does: its
    /// answer shows in the conversation.
    pub fn send(self: &Rc<Self>, utterance: String) {
        let ari = self.clone();
        self.main_loop.spawn(async move {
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
        for message in &added {
            self.screen.message_added(message);
        }
        self.screen.open(Place::Conversation);
    }

    pub fn submit(&self, text: String) {
        let message = self
            .log
            .borrow_mut()
            .add_said(text.clone(), Input::Typed)
            .clone();
        self.log.borrow().save();
        self.screen.message_added(&message);
        self.show_in_bar();
        self.engine.submit(text);
    }

    pub fn new_conversation(self: &Rc<Self>) {
        // An empty conversation on screen stays there, so nothing asks for a
        // new welcome: ask here, or the same suggestions stay.
        let welcome_showing = self.screen.welcome_showing();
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

    pub fn choose_music(&self, service: &str, on: bool) {
        let mut chosen = self.settings.switches("music-services");
        chosen.insert(service.to_string(), on);
        self.settings.set("music-services", Value::Switches(chosen));
        self.engine.music.choose(service, on);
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
        let ari = self.clone();
        self.main_loop.spawn(async move {
            let Some(id) = ari.engine.last_cloud_assistant().await else {
                return;
            };
            if ari.settings.string(LAST_CLOUD_ASSISTANT) != id {
                ari.settings.set_string(LAST_CLOUD_ASSISTANT, &id);
            }
        });
    }

    fn handle(self: &Rc<Self>, event: Event) {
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
                self.screen.bar_turn_over(None);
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
                let ari = self.clone();
                self.main_loop.spawn(async move {
                    let facts = ari.engine.facts().await;
                    ari.keep_facts(facts);
                });
            }
            Event::Speak { id, text, flush } => self.speech_out.speak(id, text, flush),
            Event::StopSpeaking => self.speech_out.stop(),
            Event::Action {
                json,
                skill_id,
                done,
            } => {
                let ari = self.clone();
                self.main_loop.spawn(async move {
                    let ran = ari.run_envelope(&json, &skill_id).await;
                    let (cards, attachments) = ari.hold(ran.attachments);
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
                let ari = self.clone();
                self.main_loop.spawn(async move {
                    let pressed = match ari.press(&card, &button).await {
                        None => CardPressed::Gone,
                        Some(Pressed::Silent) => CardPressed::Silent,
                        Some(Pressed::Spoken { text, attachments }) => {
                            let (cards, attachments) = ari.hold(attachments);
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
            Event::Dictated(text) => self.screen.dictated(&text),
            Event::SigningIn(url) => self.sign_in(&url),
            Event::SignedIn { back } => self.screen.signed_in(back),
        }
    }

    /// Open a skill's sign-in page at `url`, with a way to call it off.
    fn sign_in(self: &Rc<Self>, url: &str) {
        let opening = self.system.open_link(url);
        let ari = self.clone();
        self.main_loop.spawn(async move {
            let opened = opening.await;
            if opened != Opened::Yes {
                warn!(?opened, "the browser didn't open to sign in");
                ari.engine.sign_in.no_browser();
            }
        });
        let sign_in = self.engine.sign_in.clone();
        self.screen.signing_in(Box::new(move || sign_in.cancel()));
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
        self.screen.message_added(&message);
        self.show_in_bar();
    }

    fn add(&self, from_user: bool, text: String, markdown: Option<String>) -> u64 {
        let message = self.log.borrow_mut().add(from_user, text, markdown).clone();
        self.screen.message_added(&message);
        self.show_in_bar();
        message.id
    }

    /// Show `attachments` under message `id`.
    fn attach(&self, id: u64, attachments: Vec<Attachment>) {
        if attachments.is_empty() {
            return;
        }
        let attached = self.log.borrow_mut().attach(id, attachments).cloned();
        if let Some(message) = attached {
            self.screen.message_changed(&message);
        }
        self.show_in_bar();
    }

    fn replace(&self, id: u64, text: String, markdown: Option<String>) {
        let replaced = self.log.borrow_mut().replace(id, text, markdown).cloned();
        if let Some(message) = replaced {
            self.screen.message_changed(&message);
        }
        self.show_in_bar();
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
        self.screen.conversation(&[]);
        self.show_in_bar();
    }

    fn show_thinking(&self) {
        self.screen.thinking(!self.thinking.borrow().is_empty());
        self.show_in_bar();
    }

    fn keep_facts(&self, facts: Vec<String>) {
        if let Err(error) = store::save(&self.facts_path, &facts) {
            warn!(%error, path = %self.facts_path.display(), "couldn't save the remembered facts");
        }
        self.screen.facts(&facts);
        *self.facts.borrow_mut() = facts;
    }
}

/// The model the on-device assistant answers with.
fn on_device_model(settings: &Settings) -> Option<LlmModel> {
    ari_core::llm_models::by_id(&settings.string("assistant-model"))
}
