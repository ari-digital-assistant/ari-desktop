//! Spoken turns: the microphone, open only while Ari listens unless it
//! listens for the wake word, the turn's state for the window, the "your
//! turn" cue, how speech is transcribed, the voice Ari answers in, and
//! talking over Ari where an echo canceller lets the microphone stay open
//! while it speaks.

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Instant;

use ari_voice::ladder::TunedLadder;
use ari_voice::stt_models::SttModel;
use ari_voice::tts_voices::{self, PiperVoice};
use ari_voice::wake_model::{self, WakeSensitivity, WakeWordModel};
use tokio::sync::watch;

use ari_voice::cloud_stt::CloudSttService;
use ari_voice::session::{CaptureMode, SessionError, SessionState};
use gettextrs::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use tracing::{info, warn};

use super::Ari;
use crate::alerts;
use crate::echo_cancel::EchoCanceller;
use crate::engine::{self, Speech};
use crate::{model_updates, speech_models, voices};

/// Where the cloud transcription key is kept, as on the phone.
pub use ari_runtime::settings::SPEECH_KEY;

impl Ari {
    /// Listen for a spoken turn, or stop the one under way. `continues` as
    /// [`crate::engine::Engine::start_turn`] has it.
    pub fn talk(self: &Rc<Self>, continues: bool) {
        if self.talking.get() {
            self.engine.dismiss();
            return;
        }
        if !self.mic_for_turn() {
            return;
        }
        let ari = self.clone();
        glib::spawn_future_local(async move {
            if !ari.engine.start_turn(continues).await {
                warn!("a voice turn is already under way");
            }
        });
    }

    /// Type what the user says into the conversation's field, or stop. Not
    /// while a spoken turn is under way.
    pub fn dictate(self: &Rc<Self>) {
        if self.dictating.get() {
            self.engine.stop_dictation();
            return;
        }
        if self.talking.get() || !self.mic_for_turn() {
            return;
        }
        self.dictating.set(true);
        if let Some(window) = self.window() {
            window.chat.set_dictating(true);
        }
        let ari = self.clone();
        glib::spawn_future_local(async move {
            if !ari.engine.start_dictation().await {
                warn!("a voice turn is already under way");
                ari.end_dictation();
            }
        });
    }

    fn end_dictation(&self) {
        self.dictating.set(false);
        if let Some(window) = self.window() {
            window.chat.set_dictating(false);
        }
    }

    /// The microphone for a turn the user starts. Already open for the wake
    /// word, it has been hearing the room, which isn't the user's turn.
    fn mic_for_turn(&self) -> bool {
        if self.mic.borrow().is_some() {
            self.engine.forget_heard();
            return true;
        }
        self.open_mic()
    }

    /// Listen for the wake word, or stop, as Settings says. While Ari
    /// listens for it the microphone stays open.
    pub(super) fn follow_wake(self: &Rc<Self>) {
        let on = self.settings.boolean("wake-word");
        if self.wake.replace(on) == on {
            return;
        }
        if on {
            self.listen_for_wake();
        } else {
            self.engine.stop_wake();
            self.close_mic_unless_needed();
        }
    }

    /// Load the wake word at the sensitivity and on the ladder Settings
    /// hold, replacing the one listening, and listen for it. One load at a
    /// time, the latest settings last: two at once can finish in either
    /// order, and the older one's would stay.
    pub(super) fn listen_for_wake(self: &Rc<Self>) {
        if self.wake_loading.replace(true) {
            self.wake_stale.set(true);
            return;
        }
        let (sensitivity, ladder) = self.wake_setting();
        let model = self.wake_model();
        let speech_check = self.settings.boolean("wake-speech-check");
        let ari = self.clone();
        glib::spawn_future_local(async move {
            let loaded = ari
                .engine
                .configure_wake(model, sensitivity, ladder, speech_check)
                .await;
            ari.wake_loading.set(false);
            if ari.wake_stale.replace(false) {
                ari.listen_for_wake();
                return;
            }
            match loaded {
                // Unless it was switched off meanwhile.
                Ok(()) if ari.wake.get() => {
                    if ari.open_mic() {
                        ari.engine.start_wake();
                        info!("listening for the wake word");
                    }
                }
                Ok(()) => {}
                Err(error) => warn!(error, "the wake word won't load"),
            }
        });
    }

    /// The wake word's sensitivity and tuned ladder, as Settings hold them.
    /// The wake phrase Settings hold, Hey Ari unless another was picked.
    pub fn wake_model(&self) -> WakeWordModel {
        let id = self.settings.string("wake-phrase");
        wake_model::by_id(Some(id.as_str()).filter(|id| !id.is_empty()))
    }

    pub(super) fn wake_setting(&self) -> (WakeSensitivity, Option<TunedLadder>) {
        let name = self
            .settings
            .string("wake-sensitivity")
            .to_ascii_uppercase();
        let ladder = TunedLadder::parse(Some(self.settings.string("wake-ladder").as_str()));
        (WakeSensitivity::from_name(Some(&name)), ladder)
    }

    /// What the microphone hears from now on, for tuning the wake word or
    /// first run's microphone check. None when it won't open or a turn is
    /// listening.
    pub fn hear_microphone(&self) -> Option<Receiver<Vec<i16>>> {
        if !self.mic_for_turn() {
            return None;
        }
        let heard = self.engine.hear();
        if heard.is_none() {
            self.close_mic_unless_needed();
        }
        heard
    }

    /// Tuning or the microphone check is over.
    pub fn stop_hearing_microphone(&self) {
        self.engine.stop_hearing();
        self.close_mic_unless_needed();
    }

    /// Close the microphone unless a turn, a conversation or the wake word
    /// needs it.
    fn close_mic_unless_needed(&self) {
        if !self.talking.get() && !self.conversation.get() && !self.wake.get() {
            self.mic.borrow_mut().take();
        }
    }

    /// The wake word was heard: begin a turn, which shows itself once it
    /// hears Ari's name.
    pub(super) fn wake(self: &Rc<Self>) {
        if self.talking.get() {
            return;
        }
        *self.hidden.borrow_mut() = Some(None);
        let ari = self.clone();
        glib::spawn_future_local(async move {
            if !ari.engine.start_wake_turn().await {
                ari.hidden.borrow_mut().take();
            }
        });
    }

    /// The wake's turn heard Ari's name: open the command bar on it.
    pub(super) fn reveal(self: &Rc<Self>) {
        let Some(state) = self.hidden.borrow_mut().take() else {
            return;
        };
        self.open_bar();
        if let Some(state) = state {
            self.voice_state(state);
        }
    }

    /// Open the microphone if it isn't, saying so if it won't.
    fn open_mic(&self) -> bool {
        if self.mic.borrow().is_some() {
            return true;
        }
        let device = self
            .echo
            .get()
            .filter(|_| self.conversation.get())
            .and_then(EchoCanceller::source);
        match self.engine.open_mic(device.as_deref()) {
            Ok(mic) => {
                *self.mic.borrow_mut() = Some(mic);
                true
            }
            Err(error) => {
                warn!(%error, "the microphone won't open");
                self.add(false, gettext("I can't open the microphone."), None);
                self.log.borrow().save();
                false
            }
        }
    }

    /// The turn's state for the window, and the microphone open only while
    /// Ari listens, through a conversation the user can talk over Ari in, or
    /// for the wake word. A dictation's words go into the field instead, and
    /// a wake's turn shows nothing until it hears Ari's name.
    pub(super) fn voice_state(&self, state: SessionState) {
        let talking = !matches!(state, SessionState::Idle { .. } | SessionState::Error(_));
        if let Some(hidden) = self.hidden.borrow_mut().as_mut()
            && talking
        {
            self.talking.set(true);
            *hidden = Some(state);
            return;
        }
        // Turned away unseen, or never hidden.
        self.hidden.borrow_mut().take();
        if self.dictating.get()
            && let Some(window) = self.window()
            && let SessionState::Listening { partial } = &state
        {
            window.chat.dictated(partial);
        }
        let listening = match &state {
            SessionState::Preparing { message } => Some(message.clone()),
            SessionState::Listening { partial } if partial.is_empty() => {
                Some(gettext("Listening…"))
            }
            SessionState::Listening { partial } => Some(partial.clone()),
            _ => None,
        }
        .filter(|_| !self.dictating.get());
        self.talking.set(talking);
        if !talking && self.dictating.get() {
            self.end_dictation();
        }
        self.voice_thinking
            .set(matches!(state, SessionState::Thinking));
        if let Some(bar) = self.bar.borrow().clone() {
            bar.set_listening(match &state {
                SessionState::Preparing { message } => Some(message.as_str()),
                SessionState::Listening { partial } => Some(partial.as_str()),
                _ => None,
            });
            if !talking {
                bar.turn_over(self.spoke_until());
            }
        }
        self.show_in_bar();
        if let Some(window) = self.window() {
            window.chat.set_listening(listening);
            window.chat.set_talking(talking);
        }
        match state {
            SessionState::Preparing { .. } | SessionState::Listening { .. } => {
                self.listened_at.set(Some(Instant::now()));
                self.open_mic();
            }
            SessionState::Error(error) => {
                if !self.wake.get() {
                    self.mic.borrow_mut().take();
                }
                if let Some(said) = trouble(&error) {
                    self.add(false, said, None);
                    self.log.borrow().save();
                }
            }
            _ if self.conversation.get() || self.wake.get() => {}
            _ => {
                self.mic.borrow_mut().take();
            }
        }
    }

    /// When Ari stopped saying the answer to the voice turn just over, if it
    /// said one.
    fn spoke_until(&self) -> Option<Instant> {
        let (spoke, listened) = (self.spoke_at.get()?, self.listened_at.get()?);
        (spoke > listened).then_some(spoke)
    }

    /// Watch for PipeWire's echo canceller, which a conversation listens
    /// through when it's there.
    pub(super) fn watch_echo_canceller(self: &Rc<Self>) {
        let watched = EchoCanceller::watch(|present| info!(present, "echo canceller"));
        match watched {
            Ok(echo) => {
                let _ = self.echo.set(echo);
            }
            Err(error) => warn!(%error, "can't watch for an echo canceller"),
        }
    }

    /// A conversation the user can talk over Ari in begins or ends. Through
    /// it the microphone stays open, on PipeWire's echo canceller's source
    /// if there is one, with Ari speaking into its sink so it knows what to
    /// take out. Otherwise the engine takes Ari's voice out itself.
    pub(super) fn capture_mode(&self, mode: CaptureMode) {
        let conversation = mode == CaptureMode::Conversation;
        self.conversation.set(conversation);
        let echo = self.echo.get().filter(|_| conversation);
        self.speech_out
            .play_through(echo.and_then(EchoCanceller::sink));
        // Opened again on the echo canceller, if any. A conversation ends as the
        // session goes idle, so after one it stays closed until Ari listens,
        // unless it listens for the wake word.
        self.mic.borrow_mut().take();
        if conversation || self.wake.get() {
            self.open_mic();
        }
    }

    pub(super) fn cue(&self, volume: f32) {
        let sound = engine::installed().map(|installed| installed.sounds.join("ready.wav"));
        *self.cue.borrow_mut() = sound.and_then(|sound| alerts::cue(&sound, volume));
    }

    /// Hand the engine how Settings says to transcribe speech, and load
    /// the on-device model if that's what it says.
    pub fn follow_speech(&self) {
        let settings = &self.settings;
        let cloud = match settings.string("speech-recognition").as_str() {
            "openai" => Some(CloudSttService::OpenAi),
            "self-hosted" => Some(CloudSttService::SelfHosted {
                endpoint: settings.string("speech-server").to_string(),
                model: settings.string("speech-server-model").to_string(),
            }),
            _ => None,
        };
        let on_device = cloud.is_none();
        let model = Some(settings.string("speech-model").to_string()).filter(|m| !m.is_empty());
        let (skill, key) = SPEECH_KEY;
        self.engine.set_speech(Speech {
            cloud,
            key: self.engine.settings.get(skill, key),
            model,
        });
        if on_device {
            let warm = self.engine.warm_speech();
            glib::spawn_future_local(async move {
                if warm.await.is_err() {
                    warn!("loading the speech model panicked");
                }
            });
        }
    }

    /// Speak in the voice Settings picks for Ari's language, or the
    /// recommended one, once it's downloaded. Until then Ari answers in
    /// writing only.
    pub fn follow_voice(&self) {
        let picked = Some(self.settings.string("voice").to_string()).filter(|v| !v.is_empty());
        let voice = tts_voices::for_locale(&self.engine.language(), picked.as_deref())
            .filter(|voice| voices::downloaded(voice, &voices::dir(voice)));
        match voice {
            Some(voice) => self.speech_out.load(voice, voices::dir(&voice)),
            None => self.speech_out.unload(),
        }
    }
}

/// Where a speech model's or voice's download is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Download {
    /// Bytes done of the whole.
    Running(u64, u64),
    Failed(String),
    /// Cancelled: starting it again carries on where it stopped.
    Stopped,
    Done,
}

impl Ari {
    /// Download `model`, or follow the download already under way. It goes
    /// on with Settings closed, and its model loads once it's done.
    pub fn download_speech(self: &Rc<Self>, model: SttModel) -> watch::Receiver<Download> {
        self.download(
            model.id,
            gettext("Speech recognition model"),
            model.total_bytes,
            move |progress| speech_models::download(&model, &speech_models::dir(&model), progress),
            move |ari| {
                // An update replaces the files of the one loaded.
                ari.engine.unload_speech_model(model.id);
                ari.follow_speech();
                model_updates::told(ari);
            },
        )
    }

    /// Play `voice`'s preview, fetching it the first time, so it can be
    /// heard before it's downloaded or picked. A preview playing stops.
    pub fn preview_voice(self: &Rc<Self>, voice: PiperVoice) {
        self.preview.borrow_mut().take();
        let ari = self.clone();
        glib::spawn_future_local(async move {
            match gtk4::gio::spawn_blocking(move || voices::preview(&voice)).await {
                Ok(Ok(clip)) => *ari.preview.borrow_mut() = alerts::cue(&clip, 1.0),
                Ok(Err(error)) => warn!(error, voice = voice.id, "the voice's preview won't fetch"),
                Err(_) => warn!(voice = voice.id, "fetching the voice's preview panicked"),
            }
        });
    }

    /// Say `text` in Ari's voice, as a message's Read Aloud does, cutting off
    /// what's playing. Under an id none of the voice session's turns has,
    /// so its finishing means nothing to the session.
    pub fn read_aloud(&self, text: &str) {
        const READ_ALOUD: u64 = u64::MAX;
        self.speech_out.speak(READ_ALOUD, text.to_string(), true);
    }

    /// Delete speech model `model`'s files, to free the room they take.
    /// Speech recognition stops using it.
    pub fn delete_speech_model(&self, model: SttModel) {
        self.engine.unload_speech_model(model.id);
        if let Err(error) = std::fs::remove_dir_all(speech_models::dir(&model)) {
            warn!(%error, id = model.id, "couldn't delete a speech model");
        }
        self.follow_speech();
    }

    /// Download `voice`, as [`Self::download_speech`] does a model.
    pub fn download_voice(self: &Rc<Self>, voice: PiperVoice) -> watch::Receiver<Download> {
        self.download(
            voice.id,
            gettext("Ari's voice"),
            voice.total_bytes(),
            move |progress| voices::download(&voice, &voices::dir(&voice), progress),
            |ari| ari.follow_voice(),
        )
    }

    /// The download of the model or voice `id` under way, if there is one.
    pub fn download_of(&self, id: &str) -> Option<watch::Receiver<Download>> {
        self.downloads
            .borrow()
            .get(id)
            .map(|(_, progress)| progress.clone())
    }

    /// Cancel the download of `id`, if one is under way.
    pub fn stop_download(&self, id: &str) {
        if let Some(stop) = self.download_stops.borrow().get(id) {
            stop.store(true, Ordering::Relaxed);
        }
    }

    /// Run `fetch` off the main loop, or follow the run under `id` already
    /// under way, then `done` once it's fetched. The conversation shows it,
    /// as `label`, meanwhile.
    pub(super) fn download(
        self: &Rc<Self>,
        id: &'static str,
        label: String,
        total: u64,
        fetch: impl FnOnce(&dyn Fn(u64, u64)) -> Result<(), String> + Send + 'static,
        done: impl FnOnce(&Rc<Self>) + 'static,
    ) -> watch::Receiver<Download> {
        if let Some((_, running)) = self.downloads.borrow().get(id) {
            return running.clone();
        }
        let (tell, progress) = watch::channel(Download::Running(0, total));
        if let Some(window) = self.window() {
            window.chat.follow_download(&label, progress.clone());
        }
        self.downloads
            .borrow_mut()
            .insert(id, (label, progress.clone()));
        let stop = Arc::new(AtomicBool::new(false));
        self.download_stops.borrow_mut().insert(id, stop.clone());
        let ari = self.clone();
        glib::spawn_future_local(async move {
            let fetched = gtk4::gio::spawn_blocking(move || {
                crate::downloads::stop_on(stop);
                let fetched = fetch(&|done, total| {
                    let _ = tell.send(Download::Running(done, total));
                });
                (tell, fetched)
            })
            .await;
            ari.downloads.borrow_mut().remove(id);
            ari.download_stops.borrow_mut().remove(id);
            let Ok((tell, fetched)) = fetched else {
                warn!(id, "a download panicked");
                return;
            };
            let _ = tell.send(match fetched {
                Ok(()) => {
                    done(&ari);
                    Download::Done
                }
                Err(error) if error == crate::downloads::STOPPED => Download::Stopped,
                Err(error) => {
                    warn!(error, id, "a download failed");
                    Download::Failed(error)
                }
            });
        });
        progress
    }
}

/// What to tell the user when a voice turn fails, if anything.
fn trouble(error: &SessionError) -> Option<String> {
    match error {
        SessionError::NoSpeechModel => Some(gettext(
            "I need a speech model first. Download one in Settings, under Speech to Text.",
        )),
        // Nothing was said: nothing to say about it.
        SessionError::NoSpeech => None,
        SessionError::Stt(error) => {
            warn!(?error, "speech-to-text failed");
            Some(gettext("I couldn't make out what you said."))
        }
        SessionError::Failed(message) => {
            warn!(message, "a voice turn failed");
            Some(gettext("Something went wrong while I was listening."))
        }
    }
}
