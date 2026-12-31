//! Tuning the wake word's sensitivity to the people who use it. Ari listens
//! to the room, then asks for the wake phrase and for things that aren't it,
//! in turn, with a cue before each. The engine works out where each take sits
//! (`ari_voice::tuning`) and fits the household's ladder to the sessions
//! (`ari_voice::ladder::fit`), which Ari then listens on, at Medium.

use std::cell::RefCell;
use std::f64::consts::PI;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use ari_voice::ladder::{self, LadderFit, TunedSession};
use ari_voice::tuning::{self, SessionTake, TakeKind};
use ari_voice::wake_model::WakeWordModel;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tracing::warn;
use uuid::Uuid;

use crate::ari::Ari;
use crate::i18n::gettext;
use crate::microphone::{self, Hearing, SAMPLES_PER_MS, level};
use crate::platform::{Audio, Installed, VoicePlaying};

pub use ari_voice::tuning::TAKES;

/// The cues: soft-edged, so a sine cut off mid-cycle doesn't click.
const CUE_MS: u64 = 150;
const CUE_RATE: u32 = 48_000;
const GET_READY_HZ: f64 = 440.0;
const SAY_IT_HZ: f64 = 880.0;

/// What a session has come to, for the page to show.
pub enum Shown<'a> {
    /// Listening to the room.
    RunIn { seconds_left: usize },
    /// Take `at` of [`TAKES`], from 0: say `prompt` `now`, or get ready to.
    Take {
        at: usize,
        now: bool,
        prompt: &'a str,
    },
    /// How loud the microphone is, 0 to 1.
    Level(f32),
    /// Everything is said: working it out.
    Recorded,
    /// This many takes are worked out.
    Scoring { done: usize },
    /// The session is over, with what it set, if it told Ari enough.
    Tuned(Option<Tuned>),
    /// The session is over, with why in words for the user, unless they left.
    Failed(Option<String>),
}

pub struct Tuned {
    pub detail: String,
    /// The household's takes overlap the decoys: this is the strictest the
    /// sensitivity can be, and it isn't strict enough.
    pub overlapping: bool,
}

/// What a session tells the main loop.
enum Step {
    RunIn { seconds_left: usize },
    Take { at: usize, now: bool },
    Level(f32),
    Recorded,
    Scoring { done: usize },
    Scored(TunedSession),
    Failed(Trouble),
}

enum Trouble {
    /// The user left.
    Stopped,
    /// Nothing came from the microphone.
    Silent,
    Scoring(String),
}

/// A household's tuning: a session each. Dropping it stops the one under way.
pub struct Tuning {
    ari: Rc<Ari>,
    sessions: RefCell<Vec<TunedSession>>,
    /// Set to stop the session under way.
    stop: RefCell<Option<Arc<AtomicBool>>>,
    hearing: RefCell<Option<Hearing>>,
    cue: RefCell<Option<VoicePlaying>>,
}

impl Tuning {
    pub fn new(ari: &Rc<Ari>) -> Rc<Self> {
        Rc::new(Self {
            ari: ari.clone(),
            sessions: RefCell::default(),
            stop: RefCell::default(),
            hearing: RefCell::default(),
            cue: RefCell::default(),
        })
    }

    /// Run a session for one person, telling `show` how it goes. Fails with
    /// words for the user.
    pub fn begin(self: &Rc<Self>, show: impl Fn(Shown) + 'static) -> Result<(), String> {
        let (hearing, heard) = Hearing::start(&self.ari)?;
        *self.hearing.borrow_mut() = Some(hearing);
        let kinds = tuning::take_kinds();
        let model = self.ari.wake_model();
        let prompts = prompts(&kinds, &model.display_name);
        let stop = Arc::new(AtomicBool::new(false));
        *self.stop.borrow_mut() = Some(stop.clone());

        let id = self.sessions.borrow().len() as i32 + 1;
        let (steps, mut received) = unbounded_channel();
        let installed = self.ari.installed.clone();
        std::thread::spawn(move || {
            run(id, &model, installed.as_ref(), heard, &kinds, &stop, &steps);
        });
        let tuning = Rc::downgrade(self);
        self.ari.main_loop.spawn(async move {
            while let Some(step) = received.recv().await {
                let Some(tuning) = tuning.upgrade() else {
                    break;
                };
                tuning.follow(step, &prompts, &show);
            }
        });
        Ok(())
    }

    fn follow(&self, step: Step, prompts: &[String], show: &impl Fn(Shown)) {
        show(match step {
            Step::RunIn { seconds_left } => Shown::RunIn { seconds_left },
            Step::Take { at, now } => {
                let hz = if now { SAY_IT_HZ } else { GET_READY_HZ };
                *self.cue.borrow_mut() = play_cue(&*self.ari.audio, hz);
                Shown::Take {
                    at,
                    now,
                    prompt: &prompts[at],
                }
            }
            Step::Level(level) => Shown::Level(level),
            Step::Recorded => {
                self.hearing.take();
                Shown::Recorded
            }
            Step::Scoring { done } => Shown::Scoring { done },
            Step::Scored(session) => {
                self.stop.take();
                self.sessions.borrow_mut().push(session);
                let fit = ladder::fit(&self.sessions.borrow(), &self.ari.wake_model());
                Shown::Tuned(fit.map(|fit| self.apply(&fit)))
            }
            Step::Failed(trouble) => {
                self.stop.take();
                self.hearing.take();
                Shown::Failed(match trouble {
                    Trouble::Stopped => None,
                    Trouble::Silent => Some(microphone::silent()),
                    Trouble::Scoring(error) => {
                        warn!(error, "a tuning session couldn't be scored");
                        Some(gettext("Ari couldn't work it out. Try again."))
                    }
                })
            }
        });
    }

    /// Write the ladder through and put Ari on its middle rung: it has just
    /// been rebuilt around these voices, so the old rung refers to a number
    /// that no longer exists. A fit whose sets overlap is still written: it is
    /// the strictest ladder the decoys justify, and the page says what it
    /// isn't.
    fn apply(&self, fit: &LadderFit) -> Tuned {
        let settings = &self.ari.settings;
        settings.set_string("wake-ladder", &fit.ladder.format());
        settings.set_string("wake-sensitivity", "medium");
        // Tuning answers what Ari would ask about a wake word it made
        // stricter, which this replaces.
        settings.set_int64("wake-tightened-at", 0);
        settings.set_string("wake-ladder-before-tightening", "");
        settings.reset("wake-sensitivity-before-tightening");
        Tuned {
            detail: gettext("Ari heard the wake phrase {} times out of {} at the new setting, and ignored everything else you said. One setting serves everyone who uses this computer: add the rest of the household and Ari will keep whichever is strict enough for all of you.")
                .replacen("{}", &fit.phrases_heard.to_string(), 1)
                .replacen("{}", &fit.phrases_total.to_string(), 1),
            overlapping: fit.overlapping,
        }
    }

    /// Stop the session under way, and the microphone with it.
    pub fn end(&self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.hearing.take();
    }
}

impl Drop for Tuning {
    fn drop(&mut self) {
        self.end();
    }
}

/// The prompts for `kinds`: the wake phrase, and decoys drawn fresh, never
/// twice, since a repeated decoy measures one sentence twice.
fn prompts(kinds: &[TakeKind], phrase: &str) -> Vec<String> {
    let mut decoys = decoys();
    // Fisher-Yates, each step taking its share of one random number.
    let mut random = Uuid::new_v4().as_u128();
    for at in (1..decoys.len()).rev() {
        let left = at as u128 + 1;
        decoys.swap(at, (random % left) as usize);
        random /= left;
    }
    let mut decoys = decoys.into_iter();
    kinds
        .iter()
        .map(|kind| match kind {
            TakeKind::Phrase => phrase.to_string(),
            TakeKind::Decoy => decoys.next().unwrap_or_default(),
        })
        .collect()
}

/// Four near-misses and four ordinary sentences.
fn decoys() -> Vec<String> {
    vec![
        // Translators: said while tuning the wake word, which must not wake
        // Ari. Use something that sounds close to the wake phrase in your
        // language rather than a word-for-word translation.
        gettext("Hey Harry"),
        // Translators: said while tuning the wake word; sounds close to it.
        gettext("Hey there"),
        // Translators: said while tuning the wake word; sounds close to it.
        gettext("Okay, already"),
        // Translators: said while tuning the wake word; sounds close to it.
        gettext("Hey, are you ready?"),
        // Translators: an everyday sentence said while tuning the wake word.
        gettext("What's the time?"),
        // Translators: an everyday sentence said while tuning the wake word.
        gettext("Put the kettle on"),
        // Translators: an everyday sentence said while tuning the wake word.
        gettext("See you tomorrow"),
        // Translators: an everyday sentence said while tuning the wake word.
        gettext("Where did I put my keys?"),
    ]
}

/// Record a session on the engine's schedule, timed by what the microphone
/// delivers, then score it. Runs on its own thread.
fn run(
    id: i32,
    model: &WakeWordModel,
    installed: Option<&Installed>,
    heard: Receiver<Vec<i16>>,
    kinds: &[TakeKind],
    stop: &AtomicBool,
    steps: &UnboundedSender<Step>,
) {
    let send = |step| {
        let _ = steps.send(step);
    };
    let session = record(&heard, kinds, stop, &send).and_then(|(pcm, run_in, takes)| {
        send(Step::Recorded);
        tuning::score(
            id,
            model,
            &|name| {
                installed
                    .ok_or("can't tell where Ari is installed")?
                    .voice_model(name)
            },
            &pcm,
            0..run_in,
            &takes,
            &mut |done| send(Step::Scoring { done }),
        )
        .map_err(Trouble::Scoring)
    });
    send(match session {
        Ok(session) => Step::Scored(session),
        Err(trouble) => Step::Failed(trouble),
    });
}

type Recording = (Vec<i16>, usize, Vec<SessionTake>);

fn record(
    heard: &Receiver<Vec<i16>>,
    kinds: &[TakeKind],
    stop: &AtomicBool,
    send: &dyn Fn(Step),
) -> Result<Recording, Trouble> {
    let mut pcm = Vec::new();
    // Until `ms` more is recorded, telling `tick` how many samples are left.
    let collect = |pcm: &mut Vec<i16>, ms: u64, tick: &mut dyn FnMut(usize)| {
        let end = pcm.len() + ms as usize * SAMPLES_PER_MS;
        while pcm.len() < end {
            if stop.load(Ordering::Relaxed) {
                return Err(Trouble::Stopped);
            }
            let chunk = heard
                .recv_timeout(Duration::from_secs(1))
                .map_err(|_| Trouble::Silent)?;
            send(Step::Level(level(&chunk)));
            pcm.extend_from_slice(&chunk);
            tick(end.saturating_sub(pcm.len()));
        }
        Ok(())
    };
    let mut shown = 0;
    collect(&mut pcm, tuning::RUN_IN_MS, &mut |left| {
        let seconds_left = left.div_ceil(1000 * SAMPLES_PER_MS).max(1);
        if seconds_left != shown {
            shown = seconds_left;
            send(Step::RunIn { seconds_left });
        }
    })?;
    // The room, with nobody saying the phrase: every take is scored after it.
    let run_in = pcm.len();
    let mut takes = Vec::with_capacity(kinds.len());
    for (at, kind) in kinds.iter().enumerate() {
        send(Step::Take { at, now: false });
        collect(&mut pcm, tuning::GET_READY_MS, &mut |_| {})?;
        send(Step::Take { at, now: true });
        // The take starts once the cue is out of the room.
        collect(&mut pcm, CUE_MS + tuning::CUE_CLEARANCE_MS, &mut |_| {})?;
        let start = pcm.len();
        collect(&mut pcm, tuning::TAKE_MS, &mut |_| {})?;
        takes.push(SessionTake {
            kind: *kind,
            samples: start..pcm.len(),
        });
    }
    Ok((pcm, run_in, takes))
}

/// Play a cue at `hz`, cut off when what comes back is dropped.
fn play_cue(audio: &dyn Audio, hz: f64) -> Option<VoicePlaying> {
    match audio.play_voice(CUE_RATE, Arc::new(|_| {}), Box::new(|| {})) {
        Ok(mut cue) => {
            cue.feed.push(&cue_samples(hz));
            cue.feed.end();
            Some(cue)
        }
        Err(error) => {
            warn!(error, "a tuning cue won't play");
            None
        }
    }
}

fn cue_samples(hz: f64) -> Vec<f32> {
    let rate = CUE_RATE as usize;
    let samples = rate * CUE_MS as usize / 1000;
    let fade = rate / 100;
    (0..samples)
        .map(|i| {
            let edge = i.min(samples - 1 - i);
            let envelope = if edge < fade {
                0.5 - 0.5 * (PI * edge as f64 / fade as f64).cos()
            } else {
                1.0
            };
            let value = (2.0 * PI * hz * i as f64 / rate as f64).sin() * envelope * 0.5;
            value as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_decoy_in_a_session_is_a_different_sentence() {
        let kinds = tuning::take_kinds();
        let prompts = prompts(&kinds, "Hey Ari");
        assert_eq!(prompts.len(), TAKES);
        let decoys: Vec<&String> = kinds
            .iter()
            .zip(&prompts)
            .filter(|(kind, _)| **kind == TakeKind::Decoy)
            .map(|(_, prompt)| prompt)
            .collect();
        let mut distinct = decoys.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(decoys.len(), distinct.len());
        assert!(
            decoys
                .iter()
                .all(|decoy| !decoy.is_empty() && *decoy != "Hey Ari")
        );
    }

    /// The microphone's reads, as the pipeline hands them on.
    const READ: usize = 480;

    fn microphone(reads: usize) -> Receiver<Vec<i16>> {
        let (sender, heard) = std::sync::mpsc::channel();
        for _ in 0..reads {
            sender.send(vec![0; READ]).unwrap();
        }
        heard
    }

    #[test]
    fn a_session_records_the_room_then_each_take_on_the_engines_schedule() {
        let kinds = tuning::take_kinds();
        let take = tuning::TAKE_MS as usize * SAMPLES_PER_MS;
        let between =
            (tuning::GET_READY_MS + CUE_MS + tuning::CUE_CLEARANCE_MS) as usize * SAMPLES_PER_MS;
        let room = tuning::RUN_IN_MS as usize * SAMPLES_PER_MS;
        let enough = (room + TAKES * (between + take)) / READ + 3 * TAKES + 2;
        let steps = std::cell::RefCell::new(Vec::new());
        let (pcm, run_in, takes) = match record(
            &microphone(enough),
            &kinds,
            &AtomicBool::new(false),
            &|step| steps.borrow_mut().push(step),
        ) {
            Ok(recording) => recording,
            Err(_) => panic!("the session didn't finish"),
        };

        // Each stretch runs to the read that completes it.
        assert!((room..room + READ).contains(&run_in), "{run_in}");
        assert_eq!(takes.len(), TAKES);
        for (recorded, kind) in takes.iter().zip(kinds) {
            assert_eq!(recorded.kind, kind);
            let length = recorded.samples.len();
            assert!((take..take + READ).contains(&length), "{length}");
        }
        assert!(
            takes
                .windows(2)
                .all(|pair| pair[0].samples.end < pair[1].samples.start)
        );
        assert_eq!(takes.last().unwrap().samples.end, pcm.len());
        let cues: Vec<(usize, bool)> = steps
            .borrow()
            .iter()
            .filter_map(|step| match step {
                Step::Take { at, now } => Some((*at, *now)),
                _ => None,
            })
            .collect();
        let expected: Vec<(usize, bool)> = (0..TAKES)
            .flat_map(|at| [(at, false), (at, true)])
            .collect();
        assert_eq!(cues, expected);
    }

    #[test]
    fn a_microphone_that_goes_quiet_ends_the_session() {
        let ended = record(
            &microphone(10),
            &tuning::take_kinds(),
            &AtomicBool::new(false),
            &|_| {},
        );
        assert!(matches!(ended, Err(Trouble::Silent)));
    }

    #[test]
    fn leaving_the_page_ends_the_session() {
        let ended = record(
            &microphone(10),
            &tuning::take_kinds(),
            &AtomicBool::new(true),
            &|_| {},
        );
        assert!(matches!(ended, Err(Trouble::Stopped)));
    }

    #[test]
    fn a_cue_is_soft_at_both_ends_and_half_as_loud_as_it_can_be() {
        let cue = cue_samples(440.0);
        assert_eq!(cue.len(), 7_200);
        assert_eq!(cue[0], 0.0);
        assert_eq!(cue[cue.len() - 1], 0.0);
        let loudest = cue.iter().fold(0.0f32, |most, s| most.max(s.abs()));
        assert!((loudest - 0.5).abs() < 0.001, "{loudest}");
    }
}
