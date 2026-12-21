//! Tuning the wake word's sensitivity to the people who use it, a page in
//! Settings. Ari listens to the room, then asks for the wake phrase and for
//! things that aren't it, in turn, with a cue before each. The engine works
//! out where each take sits (`ari_voice::tuning`) and fits the household's
//! ladder to the sessions (`ari_voice::ladder::fit`), which Ari then listens
//! on, at Medium.

use std::cell::{Cell, RefCell};
use std::f64::consts::PI;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::time::Duration;

use ari_voice::ladder::{self, LadderFit, TunedSession};
use ari_voice::tuning::{self, SessionTake, TAKES, TakeKind};
use ari_voice::wake_model::WakeWordModel;
use gettextrs::gettext;
use gstreamer as gst;
use gstreamer::prelude::*;
use gstreamer_app as gst_app;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tracing::warn;

use crate::ari::Ari;
use crate::engine;

/// The microphone's rate.
const SAMPLES_PER_MS: usize = 16;

/// The cues: soft-edged, so a sine cut off mid-cycle doesn't click.
const CUE_MS: u64 = 150;
const GET_READY_HZ: f64 = 440.0;
const SAY_IT_HZ: f64 = 880.0;

/// Below this a level shows as silence.
const FLOOR_DB: f32 = -60.0;

/// What a session tells the page.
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
    /// The page went away.
    Stopped,
    /// Nothing came from the microphone.
    Silent,
    Scoring(String),
}

struct Page {
    ari: Rc<Ari>,
    settings: gio::Settings,
    intro: gtk4::Box,
    stage: gtk4::Box,
    caption: gtk4::Label,
    prompt: gtk4::Label,
    count: gtk4::Label,
    level: gtk4::LevelBar,
    scoring: gtk4::ProgressBar,
    result: gtk4::Box,
    result_detail: gtk4::Label,
    overlapping: gtk4::Label,
    problem: gtk4::Label,
    start: gtk4::Button,
    sessions: RefCell<Vec<TunedSession>>,
    /// The session under way's prompts.
    prompts: RefCell<Vec<String>>,
    /// Set to stop the session under way.
    stop: RefCell<Option<Arc<AtomicBool>>>,
    cue: RefCell<Option<Cue>>,
    hearing: Cell<bool>,
}

pub fn page(ari: &Rc<Ari>, settings: &gio::Settings) -> adw::NavigationPage {
    let wrapped = |text: &str| {
        gtk4::Label::builder()
            .label(text)
            .wrap(true)
            .xalign(0.0)
            .build()
    };
    let intro = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    intro.append(&wrapped(&gettext(
        "Ari will ask you to say a few things: sometimes the wake phrase, sometimes not. The ones that aren't the wake phrase are the important half: they show Ari what to ignore. Do it once for everyone who uses this computer.",
    )));
    let advice = wrapped(&gettext(
        "Somewhere reasonably quiet. A dishwasher or people talking in the next room is fine; music playing in this one is not.",
    ));
    advice.add_css_class("dim-label");
    intro.append(&advice);

    let caption = gtk4::Label::builder().css_classes(["dim-label"]).build();
    let prompt = gtk4::Label::builder()
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .css_classes(["title-1"])
        .build();
    let count = gtk4::Label::builder().css_classes(["dim-label"]).build();
    let level = gtk4::LevelBar::builder()
        .min_value(0.0)
        .max_value(1.0)
        .build();
    let scoring = gtk4::ProgressBar::builder().visible(false).build();
    let stage = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .visible(false)
        .build();
    for widget in [
        caption.upcast_ref::<gtk4::Widget>(),
        prompt.upcast_ref(),
        count.upcast_ref(),
        level.upcast_ref(),
        scoring.upcast_ref(),
    ] {
        stage.append(widget);
    }

    let result_title = gtk4::Label::builder()
        .label(gettext("Sensitivity tuned for this computer"))
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let result_detail = wrapped("");
    let overlapping = wrapped(&gettext(
        "Ari can't reliably tell your wake phrase from ordinary speech. It has set the strictest sensitivity it can justify, but this is a limit of the wake word itself, not the setting.",
    ));
    overlapping.add_css_class("warning");
    let result = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .visible(false)
        .build();
    result.append(&result_title);
    result.append(&result_detail);
    result.append(&overlapping);

    let problem = wrapped("");
    problem.add_css_class("error");
    problem.set_visible(false);
    let start = gtk4::Button::builder()
        .label(gettext("Start"))
        .halign(gtk4::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();

    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    for widget in [
        intro.upcast_ref::<gtk4::Widget>(),
        stage.upcast_ref(),
        result.upcast_ref(),
        problem.upcast_ref(),
        start.upcast_ref(),
    ] {
        content.append(widget);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(
        &gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(560)
                    .child(&content)
                    .build(),
            )
            .build(),
    ));
    let navigation = adw::NavigationPage::builder()
        .title(gettext("Tune Sensitivity"))
        .child(&toolbar)
        .build();

    let page = Rc::new(Page {
        ari: ari.clone(),
        settings: settings.clone(),
        intro,
        stage,
        caption,
        prompt,
        count,
        level,
        scoring,
        result,
        result_detail,
        overlapping,
        problem,
        start: start.clone(),
        sessions: RefCell::default(),
        prompts: RefCell::default(),
        stop: RefCell::default(),
        cue: RefCell::default(),
        hearing: Cell::new(false),
    });
    start.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| page.begin()
    ));
    // Leaving the page stops a session under way. The page holds its state
    // through this handler, so the state goes, stopping one too, when the
    // page does.
    navigation.connect_hidden(move |_| page.end());
    navigation
}

impl Page {
    fn begin(self: &Rc<Self>) {
        self.problem.set_visible(false);
        let Some(heard) = self.ari.hear_microphone() else {
            self.show_problem(&gettext(
                "Ari is busy listening. Try again when it has finished.",
            ));
            return;
        };
        self.hearing.set(true);
        let kinds = tuning::take_kinds();
        *self.prompts.borrow_mut() = prompts(&kinds, &self.ari.wake_model().display_name);
        let stop = Arc::new(AtomicBool::new(false));
        *self.stop.borrow_mut() = Some(stop.clone());
        self.intro.set_visible(false);
        self.result.set_visible(false);
        self.start.set_visible(false);
        self.stage.set_visible(true);
        self.level.set_visible(true);
        self.scoring.set_visible(false);
        self.prompt.set_visible(false);
        self.count.set_label("");
        self.caption.set_label(&gettext("Listening to the room…"));

        let id = self.sessions.borrow().len() as i32 + 1;
        let (steps, mut received) = unbounded_channel();
        let model = self.ari.wake_model();
        std::thread::spawn(move || run(id, &model, heard, &kinds, &stop, &steps));
        let page = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            while let Some(step) = received.recv().await {
                let Some(page) = page.upgrade() else { break };
                page.show(step);
            }
        });
    }

    fn show(&self, step: Step) {
        match step {
            Step::RunIn { seconds_left } => self
                .caption
                .set_label(&gettext("Starting in {}").replace("{}", &seconds_left.to_string())),
            Step::Take { at, now } => {
                let (caption, hz) = if now {
                    (gettext("Say it now"), SAY_IT_HZ)
                } else {
                    (gettext("Get ready to say…"), GET_READY_HZ)
                };
                self.caption.set_label(&caption);
                self.prompt.set_label(&self.prompts.borrow()[at]);
                self.prompt.set_visible(true);
                self.count.set_label(
                    &gettext("{} of {}")
                        .replacen("{}", &(at + 1).to_string(), 1)
                        .replacen("{}", &TAKES.to_string(), 1),
                );
                *self.cue.borrow_mut() = Cue::play(hz);
            }
            Step::Level(level) => self.level.set_value(f64::from(level)),
            Step::Recorded => {
                self.stop_hearing();
                self.caption.set_label(&gettext("Working it out…"));
                self.prompt.set_visible(false);
                self.count.set_label("");
                self.level.set_visible(false);
                self.scoring.set_fraction(0.0);
                self.scoring.set_visible(true);
            }
            Step::Scoring { done } => self.scoring.set_fraction(done as f64 / TAKES as f64),
            Step::Scored(session) => {
                self.sessions.borrow_mut().push(session);
                let fit = ladder::fit(&self.sessions.borrow(), &self.ari.wake_model());
                if let Some(fit) = fit {
                    self.apply(&fit);
                }
                self.idle();
            }
            Step::Failed(trouble) => {
                self.stop_hearing();
                self.idle();
                match trouble {
                    Trouble::Stopped => {}
                    Trouble::Silent => {
                        self.show_problem(&gettext("Ari can't hear the microphone."))
                    }
                    Trouble::Scoring(error) => {
                        warn!(error, "a tuning session couldn't be scored");
                        self.show_problem(&gettext("Ari couldn't work it out. Try again."));
                    }
                }
            }
        }
    }

    /// Write the ladder through and put Ari on its middle rung: it has just
    /// been rebuilt around these voices, so the old rung refers to a number
    /// that no longer exists. A fit whose sets overlap is still written: it is
    /// the strictest ladder the decoys justify, and the page says what it
    /// isn't.
    fn apply(&self, fit: &LadderFit) {
        let _ = self
            .settings
            .set_string("wake-ladder", &fit.ladder.format());
        let _ = self.settings.set_string("wake-sensitivity", "medium");
        // Tuning answers what Ari would ask about a wake word it made
        // stricter, which this replaces.
        let _ = self.settings.set_int64("wake-tightened-at", 0);
        let _ = self
            .settings
            .set_string("wake-ladder-before-tightening", "");
        self.settings.reset("wake-sensitivity-before-tightening");
        self.result_detail.set_label(
            &gettext("Ari heard the wake phrase {} times out of {} at the new setting, and ignored everything else you said. One setting serves everyone who uses this computer: add the rest of the household and Ari will keep whichever is strict enough for all of you.")
                .replacen("{}", &fit.phrases_heard.to_string(), 1)
                .replacen("{}", &fit.phrases_total.to_string(), 1),
        );
        self.overlapping.set_visible(fit.overlapping);
        self.result.set_visible(true);
    }

    fn idle(&self) {
        self.stop.borrow_mut().take();
        self.stage.set_visible(false);
        self.intro.set_visible(true);
        self.start.set_visible(true);
        if !self.sessions.borrow().is_empty() {
            self.start.set_label(&gettext("Add Someone Else"));
        }
    }

    fn show_problem(&self, text: &str) {
        self.problem.set_label(text);
        self.problem.set_visible(true);
    }

    fn stop_hearing(&self) {
        if self.hearing.replace(false) {
            self.ari.stop_hearing_microphone();
        }
    }

    /// The page went away: stop the session, and the microphone with it.
    fn end(&self) {
        if let Some(stop) = self.stop.borrow_mut().take() {
            stop.store(true, Ordering::Relaxed);
        }
        self.stop_hearing();
    }
}

impl Drop for Page {
    fn drop(&mut self) {
        self.end();
    }
}

/// The prompts for `kinds`: the wake phrase, and decoys drawn fresh, never
/// twice, since a repeated decoy measures one sentence twice.
fn prompts(kinds: &[TakeKind], phrase: &str) -> Vec<String> {
    let mut decoys = decoys();
    // Fisher-Yates.
    for at in (1..decoys.len()).rev() {
        let other = glib::random_int_range(0, at as i32 + 1) as usize;
        decoys.swap(at, other);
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
            &engine::voice_model,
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

/// How loud `chunk` is, 0 for silence to 1 for full scale.
pub fn level(chunk: &[i16]) -> f32 {
    if chunk.is_empty() {
        return 0.0;
    }
    let mean = chunk.iter().map(|&s| f64::from(s).powi(2)).sum::<f64>() / chunk.len() as f64;
    let rms = mean.sqrt() / f64::from(i16::MAX);
    if rms <= 0.0 {
        return 0.0;
    }
    let db = 20.0 * rms.log10() as f32;
    ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0)
}

/// A cue playing.
struct Cue(gst::Pipeline);

impl Cue {
    fn play(hz: f64) -> Option<Cue> {
        let played = || -> Result<Cue, String> {
            gst::init().map_err(|e| e.to_string())?;
            let pipeline = gst::parse::launch(
                "appsrc name=src format=time ! audioconvert ! audioresample ! autoaudiosink",
            )
            .map_err(|e| e.to_string())?
            .downcast::<gst::Pipeline>()
            .map_err(|_| "not a pipeline")?;
            let src = pipeline
                .by_name("src")
                .and_then(|src| src.downcast::<gst_app::AppSrc>().ok())
                .ok_or("no appsrc")?;
            const RATE: usize = 48_000;
            src.set_caps(Some(
                &gst::Caps::builder("audio/x-raw")
                    .field("format", "F32LE")
                    .field("rate", RATE as i32)
                    .field("channels", 1i32)
                    .field("layout", "interleaved")
                    .build(),
            ));
            let samples = RATE * CUE_MS as usize / 1000;
            let fade = RATE / 100;
            let bytes: Vec<u8> = (0..samples)
                .flat_map(|i| {
                    let edge = i.min(samples - 1 - i);
                    let envelope = if edge < fade {
                        0.5 - 0.5 * (PI * edge as f64 / fade as f64).cos()
                    } else {
                        1.0
                    };
                    let value = (2.0 * PI * hz * i as f64 / RATE as f64).sin() * envelope * 0.5;
                    (value as f32).to_le_bytes()
                })
                .collect();
            let mut buffer = gst::Buffer::from_mut_slice(bytes);
            if let Some(buffer) = buffer.get_mut() {
                buffer.set_pts(gst::ClockTime::ZERO);
                buffer.set_duration(gst::ClockTime::from_mseconds(CUE_MS));
            }
            pipeline
                .set_state(gst::State::Playing)
                .map_err(|e| e.to_string())?;
            src.push_buffer(buffer).map_err(|e| e.to_string())?;
            let _ = src.end_of_stream();
            Ok(Cue(pipeline))
        };
        played()
            .inspect_err(|error| warn!(error, "a tuning cue won't play"))
            .ok()
    }
}

impl Drop for Cue {
    fn drop(&mut self) {
        let _ = self.0.set_state(gst::State::Null);
    }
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
    fn silence_shows_as_nothing_and_full_scale_as_everything() {
        assert_eq!(level(&[0; 480]), 0.0);
        assert_eq!(level(&[i16::MAX; 480]), 1.0);
        // -30 dB, half way down a 60 dB meter.
        let half = (f64::from(i16::MAX) * 10f64.powf(-1.5)) as i16;
        assert!((level(&[half; 480]) - 0.5).abs() < 0.01);
    }
}
