//! The engine in this process: the runtime with its skills, the skill store
//! and assistants, and the voice pipeline whose session runs typed and spoken
//! turns. The session calls its host on threads of its own, so [`Host`] hands
//! each call to the main loop as an [`Event`], and waits for the answer to
//! those that return one.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use ari_core::SettingsQueryResult;
use ari_core::llm_models::LlmModel;
use ari_devices::Network;
use ari_engine::ConversationLength;
use ari_runtime::assistants::AssistantRegistry;
use ari_runtime::contacts::PairedContacts;
use ari_runtime::handoff;
use ari_runtime::settings::SettingsStore;
use ari_runtime::skills::{SkillRegistry, SkillRegistryError};
use ari_runtime::vote::PairedVote;
use ari_runtime::{Providers, Reply, Runtime};
use ari_skill_loader::{Capability, HostCapabilities, LoadOptions, LocaleProvider};
use ari_voice::cloud_stt::CloudSttService;
use ari_voice::ladder::TunedLadder;
use ari_voice::pipeline::{LogLevel, VoiceHost, VoicePipeline, WakeConfig};
use ari_voice::session::{
    ActionOutcome, CaptureMode, CardPressed, InterceptTargets, LoggedTurn, Phrase, SessionConfig,
    SessionHost, SessionState, TypedFinish,
};
use ari_voice::stt_models;
use ari_voice::wake_log::WakeLog;
use ari_voice::wake_model::{WakeSensitivity, WakeWordModel};
use gettextrs::gettext;
use gtk4::gio;
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tracing::{debug, info, warn};

use crate::calendar::Dav;
use crate::llm_models;
use crate::location::Location;
use crate::loft::Loft;
use crate::mic::Mic;
use crate::music::MusicApps;
use crate::presence::Presence;
use crate::providers::{Clock, Locale, SkillLog};
use crate::signin::SignIn;
use crate::skill_settings::SkillSettings;
use crate::speech_models;

/// What Ari for Linux can run so far. Each stage of backlog.md adds what it
/// builds; a skill needing anything more isn't offered or suggested.
fn host_capabilities() -> HostCapabilities {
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

/// Where the main loop sends the answer to a call the session waits on.
pub type Answer<T> = oneshot::Sender<T>;

/// What the session told the host, for the main loop.
#[derive(Debug)]
pub enum Event {
    /// Typed turn `turn` has gone to the engine.
    Thinking(u64),
    /// An answer to typed turn `turn` while it is written: the words so far.
    Answer {
        turn: u64,
        text: String,
        markdown: Option<String>,
    },
    Finished {
        turn: u64,
        finish: TypedFinish,
    },
    /// A spoken turn, for the log.
    Logged(LoggedTurn),
    /// A remember or forget command changed the engine's facts.
    FactsChanged,
    /// Say `text`, cutting off what's playing when `flush`, else after it,
    /// then tell [`Engine::speech_finisher`]'s function `id`.
    Speak {
        id: u64,
        text: String,
        flush: bool,
    },
    /// Stop speaking, and say nothing of what was waiting.
    StopSpeaking,
    /// Run skill `skill_id`'s action envelope.
    Action {
        json: String,
        skill_id: String,
        done: Answer<ActionOutcome>,
    },
    /// What the words of a turn could answer instead of the engine: the
    /// sounding alerts and the cards with their buttons.
    Targets(Answer<InterceptTargets>),
    /// Press a card's button, the words of a turn having named it.
    Press {
        card: String,
        button: String,
        done: Answer<CardPressed>,
    },
    /// Stop a sounding alert, its stop having been said.
    StopAlert(String),
    /// Where a voice turn is.
    State(SessionState),
    /// Play the "your turn" cue at this volume (0 to 1).
    Cue(f32),
    /// A conversation the user can talk over Ari in has begun
    /// (`Conversation`) or ended (`Normal`).
    CaptureMode(CaptureMode),
    /// What a dictation heard, in full.
    Dictated(String),
    /// The wake word was heard.
    Wake,
    /// A wake's turn heard Ari's name: show it.
    Reveal,
    /// A wake's turn heard nobody call Ari.
    FalseWake,
}

/// How the user wants speech transcribed, as Settings sets it.
#[derive(Debug, Clone, Default)]
pub struct Speech {
    /// The cloud service, or None for on this computer.
    pub cloud: Option<CloudSttService>,
    /// The cloud service's key, from the keyring.
    pub key: Option<String>,
    /// The on-device model picked, when it isn't the recommended one.
    pub model: Option<String>,
}

/// Which recordings the voice session keeps, as Settings says.
#[derive(Debug, Clone, Copy)]
pub struct KeepAudio {
    pub false_wakes: bool,
    pub wakes: bool,
    pub commands: bool,
}

/// The `conversation-length` setting's value as the engine's.
pub fn conversation_length(name: &str) -> ConversationLength {
    match name {
        "medium" => ConversationLength::Medium,
        "long" => ConversationLength::Long,
        _ => ConversationLength::Short,
    }
}

/// How the engine starts: what the user set, and where its files go.
pub struct Setup<'a> {
    pub dir: &'a Path,
    /// Where the voice session keeps the recordings Settings ask for.
    pub recordings: PathBuf,
    pub facts: Vec<String>,
    pub language: String,
    pub conversation_memory: bool,
    pub conversation_length: ConversationLength,
    /// How assistant answers should sound, in the user's words.
    pub personality: String,
    /// Whether the user may talk over Ari in a conversation.
    pub barge_in: bool,
    /// Whether the on-device assistant offers to ask a cloud assistant.
    pub handoff: bool,
    /// The cloud assistant that answered last, which that offer names first.
    pub last_cloud_assistant: Option<String>,
    /// The music services the user switched on or off.
    pub music_services: HashMap<String, bool>,
    /// Runs the keyring's calls.
    pub tokio: Handle,
}

pub struct Engine {
    runtime: Arc<Runtime>,
    host: Arc<Host>,
    pipeline: Arc<VoicePipeline>,
    pub skills: Arc<SkillRegistry>,
    pub assistants: Arc<AssistantRegistry>,
    pub settings: Arc<SkillSettings>,
    /// The values the engine reads settings from, the built-in assistant's
    /// `model_tier` among them.
    config: Arc<SettingsStore>,
    /// The on-device assistant's id.
    builtin: Option<String>,
    /// The calendars and task lists on the CalDAV account, for skills.
    pub calendar: Arc<Dav>,
    /// Where the user is, for skills and for searching a map near them.
    pub location: Arc<Location>,
    /// What sends messages from this computer.
    pub loft: Arc<Loft>,
    /// Skills' sign-in, which a launch of Ari with the redirect finishes.
    pub sign_in: Arc<SignIn>,
    /// The music services this computer plays, for skills.
    pub music: Arc<MusicApps>,
    /// The paired phones' contacts, for skills.
    contacts: Arc<PairedContacts>,
    locale: Arc<Locale>,
    skill_dir: PathBuf,
    options: LoadOptions,
    /// What the voice session was last told. It takes all of it at once, so
    /// a change to one part sends the rest again.
    session: Mutex<SessionConfig>,
}

impl Engine {
    /// Start the engine with the built-in skills. The installed ones follow
    /// with [`Self::reload_skills`]. What it says arrives on the receiver.
    pub fn start(setup: Setup) -> Result<(Self, UnboundedReceiver<Event>), SkillRegistryError> {
        let dir = setup.dir;
        let skill_dir = dir.join("skills");
        let options = ari_runtime::load_options(&dir.join("skill-storage"), host_capabilities());
        let store = Arc::new(SettingsStore::new());
        let settings = SkillSettings::open(
            store.clone(),
            dir.join("skill-settings.json"),
            setup.tokio.clone(),
        );
        let locale = Arc::new(Locale::new(setup.language));
        let calendar = Dav::new();
        let location = Arc::new(Location::new(setup.tokio.clone()));
        let loft = Loft::new(setup.tokio.clone());
        let music = Arc::new(MusicApps::new(setup.tokio.clone(), setup.music_services));
        let sign_in = SignIn::new();
        let contacts = Arc::new(PairedContacts::default());
        let runtime = Arc::new(Runtime::new(Providers {
            log_sink: Arc::new(SkillLog),
            local_clock: Arc::new(Clock),
            locale: locale.clone(),
            config_store: store.clone(),
            setting_writer: settings.clone(),
            tasks: calendar.clone(),
            calendar: calendar.clone(),
            location: location.clone(),
            authorize: sign_in.clone(),
            media_services: music.clone(),
            contacts: contacts.clone(),
            ..Providers::default()
        }));
        runtime.engine().set_connected_apps(Some(loft.clone()));
        // On a thread of its own: the lists are read again while a skill
        // runs, and the skill holds the engine until it's done.
        let weak = Arc::downgrade(&runtime);
        calendar.on_lists_changed(move |names| {
            let weak = weak.clone();
            std::thread::spawn(move || {
                if let Some(runtime) = weak.upgrade() {
                    runtime.engine().set_vocabulary("tasks.lists".into(), names);
                }
            });
        });
        // With the music services the engine has: a skill's settings leave
        // out those for a service this computer can't play.
        let skills = Arc::new(SkillRegistry::open(
            skill_dir.clone(),
            LoadOptions {
                media_services_provider: music.clone(),
                ..options.clone()
            },
            store.clone(),
        )?);
        let assistants = Arc::new(AssistantRegistry::new(
            skill_dir.clone(),
            options.clone(),
            store.clone(),
        ));
        let builtin = assistants
            .list_assistants()
            .into_iter()
            .find(|a| a.provider == "builtin")
            .map(|a| a.id);
        {
            let mut engine = runtime.engine();
            engine.set_remembered_facts(setup.facts);
            engine.set_conversation_memory_enabled(setup.conversation_memory);
            engine.set_conversation_length(setup.conversation_length);
            engine.set_personality(&setup.personality);
            engine.set_handoff_enabled(setup.handoff);
            engine.set_last_cloud_assistant(setup.last_cloud_assistant);
            engine.set_skill_suggestions_path(skills.index_cache_path(), host_capabilities());
        }

        let (events, receiver) = unbounded_channel();
        let installed = installed();
        if let Some(installed) = &installed {
            // Beside the binary, ONNX Runtime with them: the voice library
            // opens it by name, which the library's own RUNPATH finds.
            ari_voice::native::set_library_path(installed.libraries.join("libari_voice_native.so"));
            ari_voice::sherpa::set_library_path(
                installed.libraries.join("libsherpa-onnx-c-api.so"),
            );
            // espeak-ng, for the voice's phonemes: the one `just voice` puts
            // beside the binary, else the loader's. Its data likewise, else
            // espeak-ng's own default.
            let espeak = installed.libraries.join("libespeak-ng.so.1");
            if espeak.is_file() {
                ari_voice::espeak::set_library_path(espeak);
            }
            if installed.espeak_data.is_dir() {
                ari_voice::espeak::set_data_path(installed.espeak_data.clone());
            }
            // LiteRT-LM, for the on-device assistant: `just litert` puts it
            // beside the binary too.
            ari_llm::set_library_path(installed.libraries.join("liblitert-lm.so"));
        }
        let host = Arc::new(Host {
            events,
            voice: installed.map(|installed| installed.voice),
            locale: locale.clone(),
            speech: RwLock::default(),
            pipeline: OnceLock::new(),
            presence: Presence::start(setup.tokio),
        });
        let pipeline = VoicePipeline::new(
            host.clone(),
            Arc::new(WakeLog::new(dir.join("wake-log.txt"))),
        );
        let _ = host.pipeline.set(Arc::downgrade(&pipeline));
        pipeline.attach_session_host(host.clone());
        pipeline.attach_engine(runtime.clone());
        let session = SessionConfig {
            barge_in_enabled: setup.barge_in,
            // PipeWire's, when the user runs it, or else the engine's, told
            // what Ari plays.
            echo_canceller: true,
            captures_dir: Some(setup.recordings),
            ..SessionConfig::default()
        };
        pipeline.configure_session(session.clone());
        let engine = Self {
            runtime,
            host,
            pipeline,
            skills,
            assistants,
            settings,
            config: store,
            builtin,
            calendar,
            location,
            loft,
            sign_in,
            music,
            contacts,
            locale,
            skill_dir,
            options,
            session: Mutex::new(session),
        };
        Ok((engine, receiver))
    }

    /// Run `call` on the runtime off the main loop: the engine is held for
    /// as long as a turn takes, which can be a while for a cloud assistant.
    fn off_main<T: Send + 'static>(
        &self,
        call: impl FnOnce(&Runtime) -> T + Send + 'static,
    ) -> gio::JoinHandle<T> {
        let runtime = self.runtime.clone();
        gio::spawn_blocking(move || call(&runtime))
    }

    /// Run `skill_id`'s settings action `action`, such as signing in, with
    /// the values of its other settings. It can wait on the user for minutes.
    pub fn settings_action(
        &self,
        skill_id: &str,
        action: &str,
        values: HashMap<String, String>,
    ) -> gio::JoinHandle<SettingsQueryResult> {
        let (skill_id, action) = (skill_id.to_string(), action.to_string());
        self.off_main(move |runtime| runtime.settings_action(&skill_id, &action, values))
    }

    /// Ask `skill_id` about its setting `field`, given the values it depends
    /// on: the choices of a dropdown the skill fills, or whether the value
    /// works. Either can wait on a server.
    pub fn settings_query(
        &self,
        skill_id: &str,
        field: &str,
        values: HashMap<String, String>,
    ) -> gio::JoinHandle<SettingsQueryResult> {
        let (skill_id, field) = (skill_id.to_string(), field.to_string());
        self.off_main(move |runtime| runtime.query_skill_setting(&skill_id, &field, values))
    }

    /// Load the installed skills and assistants into the engine again, after
    /// an install, update or removal, and at start.
    pub fn reload_skills(&self) -> gio::JoinHandle<()> {
        let assistants = self.assistants.clone();
        let (dir, options) = (self.skill_dir.clone(), self.options.clone());
        self.off_main(move |runtime| {
            let loaded = runtime.reload_community_skills(&dir, options);
            assistants.reload_community_assistants();
            assistants.apply_to(runtime);
            info!(loaded, "installed skills loaded");
        })
    }

    /// Choose the assistant that answers when no skill does, or none. The
    /// on-device one answers with `model` once it's downloaded, loading it
    /// when it's first asked; until then nobody answers.
    pub fn set_assistant(
        &self,
        id: Option<String>,
        model: Option<LlmModel>,
    ) -> gio::JoinHandle<()> {
        let on_device = id.is_some() && id == self.builtin;
        self.assistants.set_active_assistant(id);
        let (assistants, config, builtin) = (
            self.assistants.clone(),
            self.config.clone(),
            self.builtin.clone().unwrap_or_default(),
        );
        self.off_main(move |runtime| {
            let model = model.filter(|model| on_device && llm_models::downloaded(model));
            // The tier is what makes the on-device assistant answer: without
            // one, `apply_to` leaves no assistant active.
            match model {
                Some(model) if runtime.load_llm_model(&llm_models::file(&model), false) => {
                    config.set(&builtin, "model_tier", model.tier);
                }
                _ => {
                    runtime.engine().set_llm_none();
                    config.set(&builtin, "model_tier", "");
                }
            }
            assistants.apply_to(runtime);
        })
    }

    /// Whether the chosen assistant can answer now. Waits for any answer in
    /// progress.
    pub fn can_answer(&self) -> gio::JoinHandle<bool> {
        let assistants = self.assistants.clone();
        self.off_main(move |runtime| assistants.can_answer(runtime))
    }

    /// The on-device assistant's id.
    pub fn builtin_assistant(&self) -> Option<&str> {
        self.builtin.as_deref()
    }

    pub fn set_language(&self, code: String) {
        self.locale.set(code);
    }

    pub fn language(&self) -> String {
        self.locale.current_locale()
    }

    pub fn set_conversation_memory(&self, enabled: bool) {
        self.off_main(move |runtime| runtime.engine().set_conversation_memory_enabled(enabled));
    }

    pub fn set_conversation_length(&self, length: ConversationLength) {
        self.off_main(move |runtime| runtime.engine().set_conversation_length(length));
    }

    pub fn set_personality(&self, personality: String) {
        self.off_main(move |runtime| runtime.engine().set_personality(&personality));
    }

    pub fn set_handoff_enabled(&self, enabled: bool) {
        self.off_main(move |runtime| runtime.engine().set_handoff_enabled(enabled));
    }

    /// The cloud assistants the on-device assistant could offer to ask, those
    /// with an API key, the one it offers first leading.
    pub async fn handoff_assistants(&self) -> Vec<String> {
        self.off_main(|runtime| runtime.engine().handoff_assistants())
            .await
            .unwrap_or_default()
    }

    /// The cloud assistant that answered last.
    pub async fn last_cloud_assistant(&self) -> Option<String> {
        self.off_main(|runtime| runtime.engine().last_cloud_assistant())
            .await
            .ok()
            .flatten()
    }

    /// The paired devices, once they're running: wakes go to the vote with
    /// those in touch, the conversation can be handed to them, and skills
    /// find the contacts on the phones.
    pub fn attach_devices(&self, network: &Arc<Network>) {
        self.pipeline
            .attach_vote(Some(Arc::new(PairedVote::new(network))));
        handoff::attach(network, &self.runtime);
        self.contacts.attach(network);
    }

    /// Whether someone is using this computer: unlocked, with input in the
    /// last 30 seconds.
    pub fn in_use(&self) -> bool {
        self.host.presence.in_use()
    }

    /// A turn typed into the chat. The chat shows the words itself.
    pub fn submit(&self, text: String) {
        self.pipeline.submit_text(text, false);
    }

    /// The engine's reply to `text`, outside the conversation's turns: the
    /// words a card's button or a notification's sends.
    pub async fn respond(&self, text: String) -> Option<Reply> {
        let reply = self.off_main(move |runtime| runtime.reply(&text, None, true, None).0);
        reply.await.ok()
    }

    /// The file a skill's `asset:` reference names, if it has one.
    pub fn asset(&self, skill_id: &str, reference: &str) -> Option<PathBuf> {
        self.skills.asset_path(skill_id, reference)
    }

    /// Forget the conversation: typed turns still running say nothing more.
    pub fn new_conversation(&self) {
        self.pipeline.cancel_typed();
        self.off_main(|runtime| runtime.engine().clear_conversation());
    }

    pub async fn facts(&self) -> Vec<String> {
        self.off_main(|runtime| runtime.engine().remembered_facts())
            .await
            .unwrap_or_else(|_| panic!("reading the remembered facts panicked"))
    }

    pub fn set_facts(&self, facts: Vec<String>) {
        self.off_main(move |runtime| runtime.engine().set_remembered_facts(facts));
    }

    /// What to tell once speech the session asked for has finished, been
    /// stopped, or couldn't start.
    pub fn speech_finisher(&self) -> impl Fn(u64) + 'static {
        let pipeline = self.pipeline.clone();
        move |id| pipeline.speech_finished(id)
    }

    /// Where Ari's voice goes as it plays, 16 kHz mono, so the engine can
    /// take it out of what the microphone hears.
    pub fn speech_player(&self) -> impl Fn(&[i16]) + Send + Sync + 'static {
        let pipeline = self.pipeline.clone();
        move |samples| pipeline.push_playback(samples)
    }

    /// Transcribe as `speech` says from the next listen on.
    pub fn set_speech(&self, speech: Speech) {
        self.pipeline.set_cloud_mode(speech.cloud.is_some());
        *self.host.speech.write().expect("speech lock poisoned") = speech;
    }

    /// Let go of speech model `id` if it's the one loaded, as its files are
    /// deleted.
    pub fn unload_speech_model(&self, id: &str) {
        if self.pipeline.stt_model_id().as_deref() == Some(id) {
            self.pipeline.unload_stt();
        }
    }

    /// Load the on-device speech model for Ari's language, if it's been
    /// downloaded, so the first voice turn doesn't wait for it.
    pub fn warm_speech(&self) -> gio::JoinHandle<bool> {
        let host = self.host.clone();
        gio::spawn_blocking(move || host.load_speech_model())
    }

    /// Start reading the source named `device`, or the default microphone,
    /// into the voice pipeline. What it heard the last time it was open is
    /// never taken for the user's words.
    pub fn open_mic(&self, device: Option<&str>) -> Result<Mic, gtk4::glib::Error> {
        self.pipeline.mic_opened();
        let pipeline = self.pipeline.clone();
        Mic::open(device, move |samples| pipeline.push_audio(samples))
    }

    fn configure_session(&self, change: impl FnOnce(&mut SessionConfig)) {
        let mut session = self.session.lock().expect("session config lock poisoned");
        change(&mut session);
        self.pipeline.configure_session(session.clone());
    }

    /// Whether the user may talk over Ari in a conversation.
    pub fn set_barge_in(&self, enabled: bool) {
        self.configure_session(|session| session.barge_in_enabled = enabled);
    }

    /// Keep the recordings `keep` says from the next voice turn on.
    pub fn keep_audio(&self, keep: KeepAudio) {
        self.configure_session(|session| {
            session.keep_false_trigger_audio = keep.false_wakes;
            session.keep_wake_audio = keep.wakes;
            session.keep_utterance_audio = keep.commands;
        });
    }

    /// Begin a voice turn, which says where it is through [`Event::State`].
    /// One that `continues` the conversation on screen can answer a question
    /// Ari asked there. False when one is already running.
    pub async fn start_turn(&self, continues: bool) -> bool {
        let pipeline = self.pipeline.clone();
        gio::spawn_blocking(move || {
            if continues {
                pipeline.continue_by_voice()
            } else {
                pipeline.start_turn(false, false)
            }
        })
        .await
        .unwrap_or(false)
    }

    /// Ready the wake word for the microphone: `model` at `sensitivity`, on
    /// the ladder tuned to this household if there is one for it, a wake
    /// with no speech before it dropped when `speech_check` says, and a
    /// wake's turn hidden until it hears the name. Replaces the one
    /// listening. Loads the models off the main loop.
    pub async fn configure_wake(
        &self,
        model: WakeWordModel,
        sensitivity: WakeSensitivity,
        ladder: Option<TunedLadder>,
        speech_check: bool,
    ) -> Result<(), String> {
        let pipeline = self.pipeline.clone();
        gio::spawn_blocking(move || {
            pipeline.configure_wake(WakeConfig {
                model: model.with_ladder(ladder.as_ref()),
                sensitivity,
                speech_check,
                quiet_wake: true,
            })
        })
        .await
        .unwrap_or_else(|_| Err("loading the wake word panicked".into()))
    }

    /// The microphone is open: listen for the wake word.
    pub fn start_wake(&self) {
        self.pipeline.start_wake();
    }

    pub fn stop_wake(&self) {
        self.pipeline.stop_wake();
    }

    /// Begin the turn a wake starts, hidden until it hears Ari's name, so a
    /// false wake shows nothing. False when one is already running.
    pub async fn start_wake_turn(&self) -> bool {
        let pipeline = self.pipeline.clone();
        gio::spawn_blocking(move || pipeline.start_turn(true, true))
            .await
            .unwrap_or(false)
    }

    /// What the microphone hears from now on, for tuning the wake word, which
    /// doesn't wake meanwhile. None while a turn is listening.
    pub fn hear(&self) -> Option<Receiver<Vec<i16>>> {
        self.pipeline.arm(0.0)
    }

    /// Stop handing on what the microphone hears.
    pub fn stop_hearing(&self) {
        self.pipeline.disarm();
    }

    /// The microphone was open before the user asked: a turn starting now
    /// mustn't take what it heard before for their first words.
    pub fn forget_heard(&self) {
        self.pipeline.mic_opened();
    }

    /// Begin a dictation: the words heard, with no turn. They arrive through
    /// [`Event::State`] while heard and [`Event::Dictated`] in full. False
    /// when a voice turn is already running.
    pub async fn start_dictation(&self) -> bool {
        let pipeline = self.pipeline.clone();
        gio::spawn_blocking(move || pipeline.start_dictation())
            .await
            .unwrap_or(false)
    }

    /// Stop a dictation, keeping what it heard so far.
    pub fn stop_dictation(&self) {
        self.pipeline.stop_dictation();
    }

    /// End the voice turn: its window was closed.
    pub fn dismiss(&self) {
        self.pipeline.dismiss();
    }
}

/// Where this copy of Ari keeps what it ships beside its code.
pub struct Installed {
    /// The native voice libraries and LiteRT-LM: beside the binary.
    libraries: PathBuf,
    /// The wake word and speech detector models: `share/ari/voice` under the
    /// prefix the binary is installed in, `/usr` or `/app`, or `target/` in
    /// development, where `just voice` puts them.
    voice: PathBuf,
    /// Ari's own sounds, `share/ari/sounds` under the prefix.
    pub sounds: PathBuf,
    /// espeak-ng's data, `share/espeak-ng-data` under the prefix.
    espeak_data: PathBuf,
}

/// One of the wake word and speech detector models Ari ships, by name.
pub fn voice_model(name: &str) -> Result<Vec<u8>, String> {
    let path = installed()
        .ok_or("can't tell where Ari is installed")?
        .voice
        .join(name);
    std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn installed() -> Option<Installed> {
    let exe = std::env::current_exe().ok()?;
    let libraries = exe.parent()?.to_path_buf();
    let share = libraries.parent()?.join("share");
    Some(Installed {
        libraries,
        voice: share.join("ari/voice"),
        sounds: share.join("ari/sounds"),
        espeak_data: share.join("espeak-ng-data"),
    })
}

struct Host {
    events: UnboundedSender<Event>,
    /// Where [`Installed::voice`] is, if Ari could tell.
    voice: Option<PathBuf>,
    locale: Arc<Locale>,
    speech: RwLock<Speech>,
    /// For loading the speech model the session asks for.
    pipeline: OnceLock<Weak<VoicePipeline>>,
    /// Whether someone is using this computer, for the wake vote.
    presence: Arc<Presence>,
}

impl Host {
    fn send(&self, event: Event) {
        // Only fails once the main loop has gone, as the app quits.
        let _ = self.events.send(event);
    }

    /// Hand the main loop a call and wait for its answer. None once the main
    /// loop has gone.
    fn ask<T>(&self, call: impl FnOnce(Answer<T>) -> Event) -> Option<T> {
        let (done, answer) = oneshot::channel();
        self.send(call(done));
        answer.blocking_recv().ok()
    }
}

impl VoiceHost for Host {
    /// A model shipped in [`Installed::voice`].
    fn load_model(&self, name: &str) -> Option<Vec<u8>> {
        let path = self.voice.as_ref()?.join(name);
        std::fs::read(&path)
            .inspect_err(|error| warn!(%error, path = %path.display(), "a voice model won't read"))
            .ok()
    }

    fn wake_detected(&self) {
        self.send(Event::Wake);
    }

    fn log(&self, level: LogLevel, message: &str) {
        match level {
            LogLevel::Debug => debug!(target: "ari_voice", "{message}"),
            LogLevel::Info => info!(target: "ari_voice", "{message}"),
            LogLevel::Warn => warn!(target: "ari_voice", "{message}"),
        }
    }

    fn locale(&self) -> String {
        self.locale.current_locale()
    }

    fn cloud_stt(&self) -> Option<(CloudSttService, Option<String>)> {
        let speech = self.speech.read().expect("speech lock poisoned");
        Some((speech.cloud.clone()?, speech.key.clone()))
    }
}

impl SessionHost for Host {
    fn state(&self, state: SessionState) {
        debug!(?state, "voice session");
        self.send(Event::State(state));
    }

    fn reveal(&self) {
        self.send(Event::Reveal);
    }

    fn play_cue(&self, volume: f32) {
        self.send(Event::Cue(volume));
    }

    fn speak(&self, id: u64, text: &str, flush: bool) {
        self.send(Event::Speak {
            id,
            text: text.to_string(),
            flush,
        });
    }

    fn stop_speaking(&self) {
        self.send(Event::StopSpeaking);
    }

    fn phrase(&self, phrase: Phrase) -> String {
        match phrase {
            Phrase::PleaseWait => gettext("One moment…"),
            Phrase::PleaseRepeat => gettext("Sorry, what was that?"),
        }
    }

    fn capture_mode(&self, mode: CaptureMode) {
        self.send(Event::CaptureMode(mode));
    }

    /// The downloaded on-device model for Ari's language: the one picked in
    /// Settings while it serves the language, else the recommended one.
    fn load_speech_model(&self) -> bool {
        let Some(pipeline) = self.pipeline.get().and_then(Weak::upgrade) else {
            return false;
        };
        let picked = self
            .speech
            .read()
            .expect("speech lock poisoned")
            .model
            .clone();
        let model = stt_models::on_device_for(&self.locale.current_locale(), picked.as_deref());
        if pipeline.stt_model_id().as_deref() == Some(model.id) {
            return true;
        }
        let dir = speech_models::dir(&model);
        if !speech_models::downloaded(&model, &dir) {
            info!(model = model.id, "the speech model isn't downloaded");
            return false;
        }
        pipeline
            .load_stt(&model.spec(dir))
            .inspect_err(|error| warn!(%error, model = model.id, "the speech model won't load"))
            .is_ok()
    }

    fn intercept_targets(&self) -> InterceptTargets {
        self.ask(Event::Targets).unwrap_or_default()
    }

    fn stop_alert(&self, alert_id: &str) {
        self.send(Event::StopAlert(alert_id.to_string()));
    }

    fn press_card_button(&self, card_id: &str, button_id: &str) -> CardPressed {
        self.ask(|done| Event::Press {
            card: card_id.to_string(),
            button: button_id.to_string(),
            done,
        })
        .unwrap_or(CardPressed::Gone)
    }

    fn handle_action(&self, json: &str, skill_id: &str) -> ActionOutcome {
        self.ask(|done| Event::Action {
            json: json.to_string(),
            skill_id: skill_id.to_string(),
            done,
        })
        .unwrap_or(ActionOutcome {
            text: String::new(),
            display_text: None,
            markdown: None,
            cards: false,
            attachments: false,
        })
    }

    fn turn_logged(&self, turn: LoggedTurn) {
        self.send(Event::Logged(turn));
    }

    fn facts_changed(&self) {
        self.send(Event::FactsChanged);
    }

    fn false_wake(&self) {
        self.send(Event::FalseWake);
    }

    fn in_use(&self) -> bool {
        let in_use = self.presence.in_use();
        debug!(in_use, "claiming a wake");
        in_use
    }

    fn dictated(&self, text: &str) {
        self.send(Event::Dictated(text.to_string()));
    }

    fn typed_thinking(&self, turn: u64) {
        self.send(Event::Thinking(turn));
    }

    fn answer_text(&self, turn: u64, so_far: &str, markdown: Option<&str>) {
        self.send(Event::Answer {
            turn,
            text: so_far.to_string(),
            markdown: markdown.map(str::to_string),
        });
    }

    fn typed_finished(&self, turn: u64, finish: TypedFinish) {
        self.send(Event::Finished { turn, finish });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    /// The events a session sends, with a deadline, so a turn that never
    /// finishes fails the test rather than hanging it. Nothing is on screen,
    /// so the words of every turn go to the engine.
    fn events(mut receiver: UnboundedReceiver<Event>) -> mpsc::Receiver<Event> {
        let (sender, events) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some(event) = receiver.blocking_recv() {
                if let Event::Targets(done) = event {
                    let _ = done.send(InterceptTargets::default());
                    continue;
                }
                if sender.send(event).is_err() {
                    break;
                }
            }
        });
        events
    }

    /// Every event up to and including the turn's end.
    fn until_finished(events: &mpsc::Receiver<Event>) -> (Vec<Event>, TypedFinish) {
        let mut before = Vec::new();
        loop {
            match events.recv_timeout(Duration::from_secs(10)) {
                Ok(Event::Finished { finish, .. }) => return (before, finish),
                Ok(event) => before.push(event),
                Err(error) => panic!("the turn never finished: {error}"),
            }
        }
    }

    fn reply_text(finish: TypedFinish) -> String {
        finish.reply.expect("an answer").text
    }

    /// An engine with its files in `dir`, its events, and the runtime its
    /// keyring calls would run on, which has to outlive it.
    fn start(
        dir: &tempfile::TempDir,
        facts: Vec<String>,
    ) -> (Engine, mpsc::Receiver<Event>, tokio::runtime::Runtime) {
        let tokio = tokio::runtime::Runtime::new().unwrap();
        let (engine, receiver) = Engine::start(Setup {
            dir: dir.path(),
            recordings: dir.path().join("recordings"),
            facts,
            language: "en".into(),
            conversation_memory: true,
            conversation_length: ConversationLength::Short,
            personality: String::new(),
            barge_in: true,
            handoff: false,
            last_cloud_assistant: None,
            music_services: HashMap::new(),
            tokio: tokio.handle().clone(),
        })
        .unwrap();
        (engine, events(receiver), tokio)
    }

    #[test]
    fn a_typed_sum_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, events, _tokio) = start(&dir, Vec::new());

        engine.submit("what's 12 times 7".into());
        let (before, finish) = until_finished(&events);

        assert!(matches!(before[..], [Event::Thinking(1)]), "{before:?}");
        assert_eq!(reply_text(finish), "84");
    }

    #[test]
    fn a_typed_time_question_is_answered() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, events, _tokio) = start(&dir, Vec::new());

        engine.submit("what time is it".into());
        let (_, finish) = until_finished(&events);

        let text = reply_text(finish);
        assert!(text.starts_with("It's "), "{text}");
    }

    #[test]
    fn remembering_says_the_facts_changed_and_the_engine_has_it() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, events, _tokio) = start(&dir, vec!["I'm vegetarian".into()]);

        engine.submit("remember that my name is Keith".into());
        let (before, _) = until_finished(&events);

        assert!(
            before.iter().any(|e| matches!(e, Event::FactsChanged)),
            "{before:?}"
        );
        let facts = gtk4::glib::MainContext::new().block_on(engine.facts());
        // The engine keeps a fact as it normalised the words: lower case.
        assert_eq!(facts, ["I'm vegetarian", "my name is keith"]);
    }

    /// Against the live registry, so not run by default:
    /// `cargo test -- --ignored from_the_registry`.
    #[test]
    #[ignore]
    fn a_skill_installed_from_the_registry_answers() {
        let dir = tempfile::tempdir().unwrap();
        let (engine, events, _tokio) = start(&dir, Vec::new());

        let browse = engine.skills.browse_registry().unwrap();
        let message = browse
            .iter()
            .find(|e| e.id == "dev.heyari.message")
            .unwrap();
        assert_eq!(message.missing_capabilities, Vec::<String>::new());

        engine
            .skills
            .install_skill_by_id("dev.heyari.coinflip")
            .unwrap();
        // Spawned inside, as the job reports to the main context it was
        // started from.
        gtk4::glib::MainContext::new()
            .block_on(async { engine.reload_skills().await })
            .unwrap();
        engine.submit("flip a coin".into());
        let answer = reply_text(until_finished(&events).1);
        assert!(
            answer.contains("Heads") || answer.contains("Tails"),
            "{answer}"
        );
    }
}
