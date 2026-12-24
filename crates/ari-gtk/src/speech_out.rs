//! Ari's voice on this computer: the engine's Piper voice (`ari_voice::tts`)
//! saying what the voice session asks, played through GStreamer as each
//! sentence is made. One answer plays at a time and the next waits its turn;
//! a flush or a stop cuts off what's playing and what's waiting. Each answer
//! is reported finished once it has played, been cut off, or couldn't start.
//! What plays is handed on as it plays, for the engine to take out of what
//! the microphone hears, except into PipeWire's echo canceller, which does
//! that itself.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ari_voice::tts::Speaker;
use ari_voice::tts_voices::PiperVoice;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gtk4::{gio, glib};
use tracing::{info, warn};

const PIPELINE: &str = "appsrc name=src format=time ! tee name=split ! queue ! audioconvert ! audioresample name=resample";

/// What the speakers play, handed on as they play it: the sink keeps time.
const HEARD: &str = " split. ! queue ! audioconvert ! audioresample \
    ! audio/x-raw,format=S16LE,rate=16000,channels=1,layout=interleaved \
    ! appsink name=heard sync=true";

/// Hears what the speakers play, as they play it.
type Played = Arc<dyn Fn(&[i16]) + Send + Sync>;

/// The voice loaded. Its speaker is held by the thread voicing an answer
/// while it does; the rest is for the main loop.
struct Loaded {
    id: &'static str,
    rate: u32,
    speaker: Mutex<Speaker>,
}

pub struct SpeechOut {
    inner: Rc<Inner>,
}

struct Inner {
    loaded: RefCell<Option<Arc<Loaded>>>,
    waiting: RefCell<VecDeque<(u64, String)>>,
    playing: RefCell<Option<Playing>>,
    /// The output to play into instead of the default.
    sink: RefCell<Option<String>>,
    /// Tells one pipeline's end from another's.
    plays: Cell<u64>,
    finished: Box<dyn Fn(u64)>,
    played: Played,
}

/// An answer being voiced and played.
struct Playing {
    play: u64,
    id: u64,
    pipeline: gst::Pipeline,
    _watch: gst::bus::BusWatchGuard,
    /// Tells the voicing thread to stop.
    cut: Arc<AtomicBool>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.cut.store(true, Ordering::Relaxed);
        if let Err(error) = self.pipeline.set_state(gst::State::Null) {
            warn!(%error, "the voice wouldn't stop");
        }
    }
}

impl SpeechOut {
    /// `finished` hears each answer's id once it's over, and `played` what
    /// plays as it does, 16 kHz mono, on GStreamer's thread.
    pub fn new(
        finished: impl Fn(u64) + 'static,
        played: impl Fn(&[i16]) + Send + Sync + 'static,
    ) -> Self {
        Self {
            inner: Rc::new(Inner {
                loaded: RefCell::default(),
                waiting: RefCell::default(),
                playing: RefCell::default(),
                sink: RefCell::default(),
                plays: Cell::default(),
                finished: Box::new(finished),
                played: Arc::new(played),
            }),
        }
    }

    /// Speak with `voice`, downloaded into `dir`, once it's loaded, which
    /// happens off the main loop. Until then the voice before it speaks.
    pub fn load(&self, voice: PiperVoice, dir: PathBuf) {
        if self.inner.loaded.borrow().as_ref().map(|loaded| loaded.id) == Some(voice.id) {
            return;
        }
        let inner = Rc::downgrade(&self.inner);
        glib::spawn_future_local(async move {
            match gio::spawn_blocking(move || voice.load(&dir)).await {
                Ok(Ok(speaker)) => {
                    let rate = speaker.sample_rate();
                    info!(voice = voice.id, rate, "voice loaded");
                    if let Some(inner) = inner.upgrade() {
                        *inner.loaded.borrow_mut() = Some(Arc::new(Loaded {
                            id: voice.id,
                            rate,
                            speaker: Mutex::new(speaker),
                        }));
                    }
                }
                Ok(Err(error)) => warn!(error, voice = voice.id, "the voice won't load"),
                Err(_) => warn!(voice = voice.id, "loading the voice panicked"),
            }
        });
    }

    /// Say nothing from now on: there's no voice for Ari's language.
    pub fn unload(&self) {
        self.inner.loaded.borrow_mut().take();
    }

    /// Say `text`, cutting off what's playing and waiting when `flush`, else
    /// after it.
    pub fn speak(&self, id: u64, text: String, flush: bool) {
        if flush {
            self.inner.cut();
        }
        self.inner.waiting.borrow_mut().push_back((id, text));
        Inner::next(&self.inner);
    }

    /// Stop speaking, and say nothing of what was waiting.
    pub fn stop(&self) {
        self.inner.cut();
    }

    /// Play the answers from the next one on into the output named `sink`,
    /// or the default.
    pub fn play_through(&self, sink: Option<String>) {
        *self.inner.sink.borrow_mut() = sink;
    }
}

impl Inner {
    fn cut(&self) {
        let playing = self.playing.borrow_mut().take();
        let waiting: Vec<u64> = self
            .waiting
            .borrow_mut()
            .drain(..)
            .map(|(id, _)| id)
            .collect();
        if let Some(playing) = playing {
            let id = playing.id;
            drop(playing);
            (self.finished)(id);
        }
        for id in waiting {
            (self.finished)(id);
        }
    }

    /// Start the next answer waiting, if nothing's playing.
    fn next(this: &Rc<Self>) {
        loop {
            if this.playing.borrow().is_some() {
                return;
            }
            let Some((id, text)) = this.waiting.borrow_mut().pop_front() else {
                return;
            };
            match Self::play(this, id, text) {
                Ok(playing) => {
                    *this.playing.borrow_mut() = Some(playing);
                    return;
                }
                Err(error) => {
                    warn!(error, "the voice won't play");
                    (this.finished)(id);
                }
            }
        }
    }

    /// Voice `text` on a thread of its own, pushing each sentence into a
    /// pipeline that plays it as it comes.
    fn play(this: &Rc<Self>, id: u64, text: String) -> Result<Playing, String> {
        let loaded = this.loaded.borrow().clone().ok_or("no voice is loaded")?;
        let rate = loaded.rate;
        gst::init().map_err(|e| e.to_string())?;
        let cancelled = this.sink.borrow().is_some();
        let description = if cancelled {
            PIPELINE.to_owned()
        } else {
            format!("{PIPELINE}{HEARD}")
        };
        let pipeline = gst::parse::launch(&description)
            .map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline")?;
        let output = match this.sink.borrow().as_deref() {
            Some(device) => gst::ElementFactory::make("pulsesink")
                .property("device", device)
                .build(),
            None => gst::ElementFactory::make("autoaudiosink").build(),
        }
        .map_err(|e| e.to_string())?;
        let resample = pipeline.by_name("resample").ok_or("no audioresample")?;
        pipeline.add(&output).map_err(|e| e.to_string())?;
        resample.link(&output).map_err(|e| e.to_string())?;
        let src = pipeline
            .by_name("src")
            .and_then(|src| src.downcast::<gst_app::AppSrc>().ok())
            .ok_or("no appsrc")?;
        if !cancelled {
            let heard = pipeline
                .by_name("heard")
                .and_then(|sink| sink.downcast::<gst_app::AppSink>().ok())
                .ok_or("no appsink")?;
            let played = this.played.clone();
            heard.set_callbacks(
                gst_app::AppSinkCallbacks::builder()
                    .new_sample(move |sink| {
                        let sample = sink.pull_sample().map_err(|_| gst::FlowError::Eos)?;
                        let buffer = sample.buffer().ok_or(gst::FlowError::Error)?;
                        let bytes = buffer.map_readable().map_err(|_| gst::FlowError::Error)?;
                        let samples: Vec<i16> = bytes
                            .as_chunks::<2>()
                            .0
                            .iter()
                            .map(|pair| i16::from_le_bytes(*pair))
                            .collect();
                        played(&samples);
                        Ok(gst::FlowSuccess::Ok)
                    })
                    .build(),
            );
        }
        src.set_caps(Some(
            &gst::Caps::builder("audio/x-raw")
                .field("format", "F32LE")
                .field("rate", rate as i32)
                .field("channels", 1i32)
                .field("layout", "interleaved")
                .build(),
        ));
        let play = this.plays.get() + 1;
        this.plays.set(play);
        let weak: Weak<Self> = Rc::downgrade(this);
        let watch = pipeline
            .bus()
            .ok_or("no bus")?
            .add_watch_local(move |_, message| {
                let over = match message.view() {
                    gst::MessageView::Eos(_) => true,
                    gst::MessageView::Error(error) => {
                        warn!(error = %error.error(), debug = ?error.debug(), "the voice failed");
                        true
                    }
                    _ => false,
                };
                if over && let Some(this) = weak.upgrade() {
                    Self::ended(&this, play);
                }
                glib::ControlFlow::Continue
            })
            .map_err(|e| e.to_string())?;
        pipeline
            .set_state(gst::State::Playing)
            .map_err(|e| e.to_string())?;
        let cut = Arc::new(AtomicBool::new(false));
        let stop = cut.clone();
        gio::spawn_blocking(move || {
            let speaker = loaded
                .speaker
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut at = 0u64;
            // 20 ms a buffer: a sentence in one would reach the echo
            // canceller all at once, as its first sample plays.
            let piece = rate as usize / 50;
            let voiced = speaker.speak(&text, &mut |samples| {
                if stop.load(Ordering::Relaxed) {
                    return false;
                }
                samples.chunks(piece).all(|part| {
                    let start = at;
                    at += part.len() as u64;
                    push(&src, part, start, at, rate)
                })
            });
            if let Err(error) = voiced {
                warn!(error, "the voice couldn't say it");
            }
            let _ = src.end_of_stream();
        });
        Ok(Playing {
            play,
            id,
            pipeline,
            _watch: watch,
            cut,
        })
    }

    fn ended(this: &Rc<Self>, play: u64) {
        let over = this
            .playing
            .borrow()
            .as_ref()
            .is_some_and(|p| p.play == play);
        if !over {
            return;
        }
        // Taken before it's reported: what follows looks at `playing` again.
        let playing = this.playing.borrow_mut().take();
        if let Some(playing) = playing {
            let id = playing.id;
            drop(playing);
            (this.finished)(id);
            Self::next(this);
        }
    }
}

/// Samples `start` to `end` of an utterance into `src`. False once the
/// pipeline won't take them, having been stopped.
fn push(src: &gst_app::AppSrc, samples: &[f32], start: u64, end: u64, rate: u32) -> bool {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let mut buffer = gst::Buffer::from_mut_slice(bytes);
    let at = |sample: u64| {
        gst::ClockTime::SECOND
            .mul_div_floor(sample, u64::from(rate))
            .unwrap_or_default()
    };
    if let Some(buffer) = buffer.get_mut() {
        buffer.set_pts(at(start));
        buffer.set_duration(at(end) - at(start));
    }
    src.push_buffer(buffer).is_ok()
}
