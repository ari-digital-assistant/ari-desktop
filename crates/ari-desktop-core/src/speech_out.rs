//! Ari's voice: the engine's Piper voice (`ari_voice::tts`) saying what the
//! voice session asks, played by the app as each sentence is made. One answer
//! plays at a time and the next waits its turn; a flush or a stop cuts off
//! what's playing and what's waiting. Each answer is reported finished once
//! it has played, been cut off, or couldn't start.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ari_voice::tts::Speaker;
use ari_voice::tts_voices::PiperVoice;
use tracing::{info, warn};

use crate::main_loop::{MainLoop, background};
use crate::platform::{Audio, Held, Played};

/// The voice loaded. Its speaker is held by the thread voicing an answer
/// while it does; the rest is for the main loop.
struct Loaded {
    id: &'static str,
    rate: u32,
    speaker: Mutex<Speaker>,
}

pub struct SpeechOut {
    main_loop: MainLoop,
    inner: Rc<Inner>,
}

struct Inner {
    audio: Rc<dyn Audio>,
    loaded: RefCell<Option<Arc<Loaded>>>,
    waiting: RefCell<VecDeque<(u64, String)>>,
    playing: RefCell<Option<Playing>>,
    /// Tells one answer's end from another's.
    plays: Cell<u64>,
    finished: Box<dyn Fn(u64)>,
    played: Played,
}

/// An answer being voiced and played.
struct Playing {
    play: u64,
    id: u64,
    _sound: Held,
    /// Tells the voicing thread to stop.
    cut: Arc<AtomicBool>,
}

impl Drop for Playing {
    fn drop(&mut self) {
        self.cut.store(true, Ordering::Relaxed);
    }
}

impl SpeechOut {
    /// `finished` hears each answer's id once it's over, and `played` what
    /// plays, as [`Audio::play_voice`] says.
    pub fn new(
        main_loop: MainLoop,
        audio: Rc<dyn Audio>,
        finished: impl Fn(u64) + 'static,
        played: impl Fn(&[i16]) + Send + Sync + 'static,
    ) -> Self {
        Self {
            main_loop,
            inner: Rc::new(Inner {
                audio,
                loaded: RefCell::default(),
                waiting: RefCell::default(),
                playing: RefCell::default(),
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
        self.main_loop.spawn(async move {
            match background(move || voice.load(&dir)).await {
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

    /// Voice `text` on a thread of its own, each sentence playing as it
    /// comes.
    fn play(this: &Rc<Self>, id: u64, text: String) -> Result<Playing, String> {
        let loaded = this.loaded.borrow().clone().ok_or("no voice is loaded")?;
        let play = this.plays.get() + 1;
        this.plays.set(play);
        let weak = Rc::downgrade(this);
        let over = move || {
            if let Some(this) = weak.upgrade() {
                Self::ended(&this, play);
            }
        };
        let sound = this
            .audio
            .play_voice(loaded.rate, this.played.clone(), Box::new(over))?;
        let mut feed = sound.feed;
        let cut = Arc::new(AtomicBool::new(false));
        let stop = cut.clone();
        drop(background(move || {
            let speaker = loaded
                .speaker
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let voiced = speaker.speak(&text, &mut |samples| {
                !stop.load(Ordering::Relaxed) && feed.push(&samples)
            });
            if let Err(error) = voiced {
                warn!(error, "the voice couldn't say it");
            }
            feed.end();
        }));
        Ok(Playing {
            play,
            id,
            _sound: sound.playing,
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
