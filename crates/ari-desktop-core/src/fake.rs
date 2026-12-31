//! An app with no windows and no system, for the tests: it writes down what
//! Ari has it show, post and play.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use ari_devices::Network;
use ari_engine::welcome::Welcome;
use ari_runtime::Providers;
use ari_skill_loader::{Capability, HostCapabilities};
use futures_util::future::{BoxFuture, LocalBoxFuture};
use tokio::sync::watch;

use crate::alarms::Alarm;
use crate::cards::Cards;
use crate::conversation::Message;
use crate::downloads::Download;
use crate::media::{Command, Outcome};
use crate::platform::{
    Audio, Choice, Connection, Heard, Held, MusicPlayers, Notification, Opened, Place, Played,
    Player, Question, Radio, Screen, Services, System, SystemSound, VoicePlaying,
};
use crate::store;

struct Nothing;

impl MusicPlayers for Nothing {
    fn installed(&self) -> BoxFuture<'static, HashSet<&'static str>> {
        Box::pin(async { HashSet::new() })
    }
}

impl Radio for Nothing {
    fn attach(&self, _: &Arc<Network>) {}
    fn available(&self) -> bool {
        false
    }
    fn advertise(&self, _: Option<Vec<u8>>) {}
    fn scan(&self, _: bool) {}
    fn connect(&self, _: &str) {}
    fn send(&self, _: u64, _: &[u8]) {}
    fn close(&self, _: u64) {}
}

/// Ari's folder for the whole test run, not made yet.
pub fn folder() -> PathBuf {
    let run = format!("ari-tests-{}", std::process::id());
    store::init(std::env::temp_dir().join(run).join("ari"));
    store::dir()
}

/// A system that can do what every desktop app of Ari's does.
pub fn services() -> Services {
    Services {
        capabilities: HostCapabilities::none()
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
            .with(Capability::Reply),
        location: Providers::default().location,
        in_use: Arc::new(|| false),
        music: Arc::new(Nothing),
        messenger: None,
        radio: Some(Arc::new(Nothing)),
    }
}

#[derive(Default)]
pub struct App {
    /// The conversation on screen: who said it, the user or not, and what.
    pub shown: RefCell<Vec<(bool, String)>>,
    pub thinking: RefCell<Vec<bool>>,
    /// The notifications up, by id.
    pub posted: RefCell<Vec<(Option<String>, Notification)>>,
    pub played: RefCell<Vec<PathBuf>>,
}

impl App {
    fn said(message: &Message) -> (bool, String) {
        (message.from_user, message.text.clone())
    }
}

impl Screen for App {
    fn conversation(&self, messages: &[Message]) {
        *self.shown.borrow_mut() = messages.iter().map(Self::said).collect();
    }
    fn message_added(&self, message: &Message) {
        self.shown.borrow_mut().push(Self::said(message));
    }
    fn message_changed(&self, _: &Message) {}
    fn thinking(&self, thinking: bool) {
        self.thinking.borrow_mut().push(thinking);
    }
    fn card_changed(&self, _: &str) {}
    fn downloading(&self, _: &str, _: watch::Receiver<Download>) {}
    fn listening(&self, _: Option<&str>) {}
    fn talking(&self, _: bool) {}
    fn dictating(&self, _: bool) {}
    fn dictated(&self, _: &str) {}
    fn welcome_showing(&self) -> bool {
        false
    }
    fn welcome(&self, _: &Welcome, _: bool) {}
    fn key_notices(&self, _: Option<&str>, _: bool) {}
    fn cloud_reminder(&self, _: bool) {}
    fn timers(&self, _: &Cards, _: &[Alarm]) {}
    fn facts(&self, _: &[String]) {}
    fn open_bar(&self, _: u64) -> bool {
        false
    }
    fn close_bar(&self) {}
    fn bar_conversation(&self, _: &[Message], _: bool) {}
    fn bar_listening(&self, _: Option<&str>) {}
    fn bar_turn_over(&self, _: Option<Instant>) {}
    fn open(&self, _: Place) {}
    fn ask(&self, _: Question) -> LocalBoxFuture<'static, Choice> {
        Box::pin(async { Choice::Closed })
    }
    fn toast(&self, _: &str) {}
    fn signing_in(&self, _: Box<dyn Fn()>) {}
    fn signed_in(&self, _: bool) {}
}

impl System for App {
    fn notify(&self, id: Option<&str>, notification: Notification) {
        self.posted
            .borrow_mut()
            .push((id.map(str::to_string), notification));
    }
    fn withdraw(&self, id: &str) {
        self.posted
            .borrow_mut()
            .retain(|(posted, _)| posted.as_deref() != Some(id));
    }
    fn open_link(&self, _: &str) -> LocalBoxFuture<'static, Opened> {
        Box::pin(async { Opened::Yes })
    }
    fn opens(&self, _: &'static str) -> LocalBoxFuture<'static, bool> {
        Box::pin(async { false })
    }
    fn copy(&self, _: &str) {}
    fn clock(&self, hour: i32, minute: i32) -> String {
        format!("{hour:02}:{minute:02}")
    }
    fn date(&self, at_ms: i64) -> String {
        at_ms.to_string()
    }
    fn control_media(&self, _: Command) -> LocalBoxFuture<'static, Outcome> {
        Box::pin(async { Outcome::NothingPlaying })
    }
    fn connection(&self) -> Connection {
        Connection::Offline
    }
    fn saving_power(&self) -> bool {
        false
    }
    fn warn_before_sleep(&self, _: &Arc<Network>) {}
}

impl Audio for App {
    fn open_mic(&self, _: Heard) -> Result<Held, String> {
        Err("no microphone".into())
    }
    fn conversation(&self, _: bool) {}
    fn system_sound(&self, sound: SystemSound) -> Option<PathBuf> {
        Some(format!("{sound:?}").into())
    }
    fn play(&self, sound: &Path, _: f32, _: Box<dyn Fn()>) -> Option<Box<dyn Player>> {
        self.played.borrow_mut().push(sound.to_path_buf());
        Some(Box::new(Nothing))
    }
    fn play_voice(&self, _: u32, _: Played, _: Box<dyn Fn()>) -> Result<VoicePlaying, String> {
        Err("no speakers".into())
    }
}

impl Player for Nothing {
    fn again(&self) {}
}
