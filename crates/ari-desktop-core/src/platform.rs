//! What an app hands Ari: its windows, its system's services, and where it
//! keeps things. Everything Ari can only do through one system goes through
//! here.

use std::any::Any;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use ari_devices::Network;
use ari_engine::connected_apps::ConnectedApps;
use ari_engine::welcome::Welcome;
use ari_skill_loader::HostCapabilities;
use ari_skill_loader::platform_capabilities::LocationProvider;
use futures_util::future::{BoxFuture, LocalBoxFuture};
use serde::{Deserialize, Serialize};
use tokio::runtime::Handle;
use tokio::sync::watch;

use crate::alarms::Alarm;
use crate::cards::Cards;
use crate::conversation::Message;
use crate::downloads::Download;
use crate::main_loop::MainLoop;
use crate::media::{Command, Outcome};
use crate::secrets::Secrets;
use crate::settings::Settings;

/// Everything an app hands over as it starts Ari.
pub struct Platform {
    pub main_loop: MainLoop,
    /// Runs what the main loop doesn't: network links and system calls.
    pub tokio: Handle,
    pub settings: Settings,
    pub secrets: Arc<dyn Secrets>,
    pub screen: Rc<dyn Screen>,
    pub system: Rc<dyn System>,
    pub audio: Rc<dyn Audio>,
    pub services: Services,
    /// What Ari ships beside its code, or None when the app can't tell where
    /// it's installed.
    pub installed: Option<Installed>,
    /// This computer's name, for the user's other devices.
    pub computer: String,
}

/// What the engine asks of the system, from threads of its own.
pub struct Services {
    /// What the app can do for skills. One needing more isn't offered.
    pub capabilities: HostCapabilities,
    pub location: Arc<dyn LocationProvider>,
    /// Whether someone is using this computer: unlocked, with input in the
    /// last 30 seconds.
    pub in_use: Arc<dyn Fn() -> bool + Send + Sync>,
    pub music: Arc<dyn MusicPlayers>,
    /// The app here that sends messages in the user's chats, where there is
    /// one.
    pub messenger: Option<Arc<dyn Messenger>>,
    /// This computer's Bluetooth. None in an app that can't pair devices
    /// yet: Ari then doesn't look for any, or open the network to them.
    pub radio: Option<Arc<dyn Radio>>,
}

/// Where a copy of Ari keeps what it ships beside its code.
#[derive(Debug, Clone)]
pub struct Installed {
    /// The native voice libraries and LiteRT-LM.
    pub libraries: PathBuf,
    /// espeak-ng's library, by the name its system gives it.
    pub espeak: PathBuf,
    /// espeak-ng's data.
    pub espeak_data: PathBuf,
    /// The wake word and speech detector models.
    pub voice: PathBuf,
    /// Ari's own sounds.
    pub sounds: PathBuf,
}

impl Installed {
    /// The wake word or speech detector model `name`.
    pub fn voice_model(&self, name: &str) -> Result<Vec<u8>, String> {
        let path = self.voice.join(name);
        std::fs::read(&path).map_err(|error| format!("{}: {error}", path.display()))
    }
}

/// The apps here that play a music service's songs by name.
pub trait MusicPlayers: Send + Sync {
    /// The [`crate::music::SERVICES`] with one, by id.
    fn installed(&self) -> BoxFuture<'static, HashSet<&'static str>>;
}

/// An app on this computer that sends messages in the user's chats.
pub trait Messenger: ConnectedApps {
    /// Send `text` to chat `chat` on `service`. What to tell the user when it
    /// didn't go.
    fn send(
        self: Arc<Self>,
        service: &str,
        chat: String,
        text: String,
    ) -> BoxFuture<'static, Result<(), String>>;
    /// What sending by `service` takes, when this app could send it and no
    /// phone is paired. None when it couldn't.
    fn needs(&self, service: &str) -> Option<String>;
}

/// This computer's Bluetooth, for reaching the paired devices with no network
/// between them. What it asks for, `ari_devices::Host` says.
pub trait Radio: Send + Sync {
    /// The link to hand what arrives to.
    fn attach(&self, network: &Arc<Network>);
    fn available(&self) -> bool;
    fn advertise(&self, data: Option<Vec<u8>>);
    fn scan(&self, on: bool);
    fn connect(&self, device: &str);
    fn send(&self, link: u64, bytes: &[u8]);
    fn close(&self, link: u64);
}

/// What came of opening a link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    Yes,
    /// The user turned it down when asked what to open it with.
    Dismissed,
    Failed(String),
}

/// How a computer is on the network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Connection {
    Offline,
    /// Paid for by how much is used.
    Metered,
    Unmetered,
}

/// How much a notification asks for attention.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Priority {
    Low,
    Normal,
    High,
    Urgent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notification {
    pub title: String,
    pub body: Option<String>,
    pub priority: Priority,
    pub buttons: Vec<(String, Action)>,
    /// What clicking the notification itself does. Some Linux shells, such
    /// as Caelestia, draw it as a button with no label, so prefer `buttons`.
    pub clicked: Option<Action>,
}

/// What a notification's button does, which the app hands back to
/// [`crate::ari::Ari::act`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    StopAlert(String),
    /// Say this to the engine: its answer shows in the conversation.
    Send(String),
    DismissNotification(String),
    OpenLink(String),
    Open(Place),
    OfferFalseWakeFix,
    ReviewTightening,
}

/// Somewhere in the app's window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Place {
    Conversation,
    Timers,
    InstalledSkills,
    /// The installed skills, updating those that can be.
    SkillUpdates,
    ModelUpdates,
}

/// The system's services, on the main loop.
pub trait System {
    /// Post `notification`, in place of the one there with its `id`.
    fn notify(&self, id: Option<&str>, notification: Notification);
    fn withdraw(&self, id: &str);
    fn open_link(&self, url: &str) -> LocalBoxFuture<'static, Opened>;
    /// Whether an app here opens links of type `scheme`. Unsure counts as no.
    fn opens(&self, scheme: &'static str) -> LocalBoxFuture<'static, bool>;
    fn copy(&self, text: &str);
    /// `hour`:`minute` as this computer writes the time.
    fn clock(&self, hour: i32, minute: i32) -> String;
    /// The day of `at_ms`, Unix ms, as this computer writes dates.
    fn date(&self, at_ms: i64) -> String;
    /// Have the media player that's playing, or else a paused one, do
    /// `command`.
    fn control_media(&self, command: Command) -> LocalBoxFuture<'static, Outcome>;
    fn connection(&self) -> Connection;
    /// Whether the computer is saving power.
    fn saving_power(&self) -> bool;
    /// Tell the phones on `network` before each sleep or shutdown.
    fn warn_before_sleep(&self, network: &Arc<Network>);
}

/// Hears what the speakers play as they play it, 16 kHz mono, on any thread.
pub type Played = Arc<dyn Fn(&[i16]) + Send + Sync>;

/// Told what the microphone hears, 16 kHz mono in 30 ms reads, on any thread.
pub type Heard = Box<dyn Fn(&[i16]) + Send>;

/// Something kept open or playing until it's dropped.
pub type Held = Box<dyn Any>;

/// The system's own sounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SystemSound {
    Alarm,
    Notification,
}

/// The microphone and the speakers, on the main loop.
pub trait Audio {
    /// The microphone, open until what comes back is dropped.
    fn open_mic(&self, push: Heard) -> Result<Held, String>;
    /// A conversation the user can talk over Ari in begins or ends. Until it
    /// ends the microphone and Ari's voice go through the system's echo
    /// canceller, where it has one.
    fn conversation(&self, on: bool);
    fn system_sound(&self, sound: SystemSound) -> Option<PathBuf>;
    /// Play the file `sound` at `volume` (1 is as recorded) until what comes
    /// back is dropped, calling `over` each time it ends.
    fn play(&self, sound: &Path, volume: f32, over: Box<dyn Fn()>) -> Option<Box<dyn Player>>;
    /// Play a voice as it's made, mono at `rate`. `played` hears it as it
    /// plays, except through an echo canceller, which hears it itself. `over`
    /// is called once it has all played, or when it fails.
    fn play_voice(
        &self,
        rate: u32,
        played: Played,
        over: Box<dyn Fn()>,
    ) -> Result<VoicePlaying, String>;
}

pub trait Player {
    /// Play it from the start, once it has ended.
    fn again(&self);
}

pub struct VoicePlaying {
    pub feed: Box<dyn VoiceFeed>,
    /// Cuts it off as it's dropped.
    pub playing: Held,
}

/// Where a voice goes as it's made, from a thread of its own.
pub trait VoiceFeed: Send {
    /// False once it has been cut off.
    fn push(&mut self, samples: &[f32]) -> bool;
    /// That was all of it.
    fn end(&mut self);
}

/// A question over the window, with one answer to suggest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub heading: String,
    pub body: String,
    /// The suggested answer's button, when there's one to suggest.
    pub suggested: Option<String>,
    /// The other button.
    pub other: String,
}

/// What the user chose.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Suggested,
    Other,
    /// Neither: it was closed.
    Closed,
}

/// The app's windows. Until one is open, what's shown there goes nowhere:
/// [`crate::ari::Ari::show_all`] fills a window as it opens.
pub trait Screen {
    /// Show `messages`, in place of the conversation there.
    fn conversation(&self, messages: &[Message]);
    fn message_added(&self, message: &Message);
    fn message_changed(&self, message: &Message);
    /// A typed turn is waiting on its answer, or none is.
    fn thinking(&self, thinking: bool);
    /// Draw card `id` again wherever it shows. It may have gone.
    fn card_changed(&self, id: &str);
    /// A download is under way, called `label`.
    fn downloading(&self, label: &str, progress: watch::Receiver<Download>);
    /// What a spoken turn is hearing, or None once it isn't listening.
    fn listening(&self, words: Option<&str>);
    /// A spoken turn is under way, or none is.
    fn talking(&self, talking: bool);
    /// The user is dictating into the conversation's field, or has stopped.
    fn dictating(&self, dictating: bool);
    /// What the dictation has heard so far.
    fn dictated(&self, words: &str);
    /// Whether the conversation is empty, showing its welcome.
    fn welcome_showing(&self) -> bool;
    /// Fill the empty conversation. `can_chat`: an assistant can answer.
    fn welcome(&self, welcome: &Welcome, can_chat: bool);
    /// Ask for the API key the assistant named `assistant` hasn't got, and
    /// cloud transcription's if `speech`.
    fn key_notices(&self, assistant: Option<&str>, speech: bool);
    /// Remind the user to install the cloud assistant they picked, or stop.
    fn cloud_reminder(&self, show: bool);
    /// Show what's counting down and the alarms.
    fn timers(&self, cards: &Cards, alarms: &[Alarm]);
    fn facts(&self, facts: &[String]);

    /// Open the command bar, showing the conversation from message `since`
    /// on, or bring it forward. Whether it was open already.
    fn open_bar(&self, since: u64) -> bool;
    fn close_bar(&self);
    fn bar_conversation(&self, messages: &[Message], thinking: bool);
    /// As [`Self::listening`], with nothing for a turn that has heard no
    /// words yet.
    fn bar_listening(&self, words: Option<&str>);
    /// The turn is over. `spoke`: when Ari stopped saying its answer, if it
    /// said one.
    fn bar_turn_over(&self, spoke: Option<Instant>);

    /// Open the window at `place`.
    fn open(&self, place: Place);
    /// Ask `question` over the window, opening it if it isn't.
    fn ask(&self, question: Question) -> LocalBoxFuture<'static, Choice>;
    /// Say `text` in the window for a moment.
    fn toast(&self, text: &str);
    /// A skill's sign-in is waiting on the browser. `cancel` calls it off.
    fn signing_in(&self, cancel: Box<dyn Fn()>);
    /// The sign-in is over. `back`: the user came back from the browser.
    fn signed_in(&self, back: bool);
}
