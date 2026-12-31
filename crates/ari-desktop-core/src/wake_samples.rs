//! Recording people saying the wake phrase, as Android's wake word samples:
//! real voices to test the wake word against. A set is one person; a segment
//! is one continuous recording from one spot, with the phrase said several
//! times. The engine measures the audio and writes the files
//! (`ari_voice::wake_samples`); this drives the microphone into it.

use std::cell::RefCell;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ari_voice::wake_samples::{self, SampleRecording, SampleSummary};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use tracing::warn;

use crate::ari::Ari;
use crate::i18n::{gettext, ngettext};
use crate::microphone::{self, Hearing};
use crate::store;

pub use ari_voice::wake_samples::{
    SampleBackground, SampleDistance, SampleProgress, SampleSegment,
};

/// Where the samples are kept.
pub fn dir() -> PathBuf {
    store::dir().join("wake-samples")
}

pub fn distance_label(distance: SampleDistance) -> String {
    match distance {
        SampleDistance::Near => gettext("Beside It"),
        SampleDistance::Mid => gettext("A Few Steps Away"),
        SampleDistance::AcrossRoom => gettext("Across the Room"),
    }
}

pub fn background_label(background: SampleBackground) -> String {
    match background {
        SampleBackground::Quiet => gettext("Quiet"),
        SampleBackground::Television => gettext("Television"),
        SampleBackground::Kitchen => gettext("Kitchen Noise"),
        SampleBackground::Conversation => gettext("People Talking"),
        SampleBackground::Music => gettext("Music"),
    }
}

/// `ms` as minutes and seconds.
pub fn elapsed(ms: i64) -> String {
    let seconds = ms.max(0) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// What came of recording a segment, for the page to show.
pub enum Shown {
    Progress(SampleProgress),
    /// It's over, and whether a file was written.
    Saved(bool),
    /// It's over: nothing came from the microphone. In words for the user.
    Silent(String),
}

/// What a recording tells the main loop.
enum Step {
    Progress(SampleProgress),
    Saved(bool),
    Silent,
}

/// The recording under way.
struct Running {
    recording: Arc<Mutex<SampleRecording>>,
    stop: Arc<AtomicBool>,
    _hearing: Hearing,
}

/// Records segments, one at a time. Dropping it stops the one under way,
/// which keeps what it recorded.
pub struct Recorder {
    ari: Rc<Ari>,
    running: RefCell<Option<Running>>,
}

impl Recorder {
    pub fn new(ari: &Rc<Ari>) -> Rc<Self> {
        Rc::new(Self {
            ari: ari.clone(),
            running: RefCell::default(),
        })
    }

    pub fn busy(&self) -> bool {
        self.running.borrow().is_some()
    }

    /// Record `segment`, after counting down if `countdown`, telling `show`
    /// how it goes. Fails with words for the user.
    pub fn begin(
        self: &Rc<Self>,
        segment: SampleSegment,
        countdown: bool,
        show: impl Fn(Shown) + 'static,
    ) -> Result<(), String> {
        let (hearing, heard) = Hearing::start(&self.ari)?;
        let recording = Arc::new(Mutex::new(SampleRecording::new(countdown)));
        let stop = Arc::new(AtomicBool::new(false));
        *self.running.borrow_mut() = Some(Running {
            recording: recording.clone(),
            stop: stop.clone(),
            _hearing: hearing,
        });
        let (steps, mut received) = unbounded_channel();
        std::thread::spawn(move || run(&heard, &recording, &segment, &stop, &steps));
        let recorder = Rc::downgrade(self);
        self.ari.main_loop.spawn(async move {
            while let Some(step) = received.recv().await {
                let Some(recorder) = recorder.upgrade() else {
                    break;
                };
                show(match step {
                    Step::Progress(progress) => Shown::Progress(progress),
                    Step::Saved(saved) => {
                        recorder.running.take();
                        Shown::Saved(saved)
                    }
                    Step::Silent => {
                        recorder.running.take();
                        Shown::Silent(microphone::silent())
                    }
                });
            }
        });
        Ok(())
    }

    /// The phrase was just said, by the user's own reckoning.
    pub fn mark(&self) {
        if let Some(running) = &*self.running.borrow() {
            running
                .recording
                .lock()
                .expect("recording lock poisoned")
                .mark();
        }
    }

    /// Stop the recording under way, which saves what it has.
    pub fn end(&self) {
        if let Some(running) = &*self.running.borrow() {
            running.stop.store(true, Ordering::Relaxed);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.end();
    }
}

/// A recording kept, in words: whose voice and where, as that's what tells
/// which spots are still missing.
pub struct Stored {
    pub title: String,
    pub details: String,
    pub length: String,
}

/// The recordings kept, newest first.
pub fn stored() -> Vec<Stored> {
    wake_samples::list_samples(&dir())
        .iter()
        .map(describe)
        .collect()
}

fn describe(sample: &SampleSummary) -> Stored {
    let joined = |parts: &[String]| {
        parts
            .iter()
            .filter(|part| !part.trim().is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join(" · ")
    };
    // A condition a later Ari wrote shows as written, not as a gap.
    let mut details = vec![
        sample
            .distance
            .map_or_else(|| sample.distance_slug.clone(), distance_label),
        sample
            .background
            .map_or_else(|| sample.background_slug.clone(), background_label),
    ];
    if !sample.marks.is_empty() {
        let marks = sample.marks.len() as u32;
        details.push(
            ngettext("{} take marked", "{} takes marked", marks).replace("{}", &marks.to_string()),
        );
    }
    Stored {
        title: joined(&[sample.set_name.clone(), sample.room.clone()]),
        details: joined(&details),
        length: elapsed(sample.duration_ms),
    }
}

pub fn delete_all() -> io::Result<()> {
    match std::fs::remove_dir_all(dir()) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Push what the microphone hears into `recording` until it's stopped or
/// full, then save it. Runs on its own thread.
fn run(
    heard: &Receiver<Vec<i16>>,
    recording: &Mutex<SampleRecording>,
    segment: &SampleSegment,
    stop: &AtomicBool,
    steps: &UnboundedSender<Step>,
) {
    let send = |step| {
        let _ = steps.send(step);
    };
    let mut first = true;
    while !stop.load(Ordering::Relaxed) {
        let Ok(chunk) = heard.recv_timeout(Duration::from_secs(1)) else {
            if first {
                send(Step::Silent);
                return;
            }
            // The microphone went quiet mid-recording: keep what came.
            break;
        };
        first = false;
        let mut recording = recording.lock().expect("recording lock poisoned");
        send(Step::Progress(recording.push(&chunk)));
        if recording.is_full() {
            break;
        }
    }
    let recording = recording.lock().expect("recording lock poisoned");
    let saved = wake_samples::save_sample(
        &dir(),
        recording.pcm(),
        segment,
        recording.marks(),
        env!("CARGO_PKG_VERSION"),
    );
    send(Step::Saved(match saved {
        Ok(path) => path.is_some(),
        Err(error) => {
            warn!(%error, "couldn't save a wake word sample");
            false
        }
    }));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elapsed_time_reads_as_minutes_and_seconds() {
        assert_eq!(elapsed(0), "0:00");
        assert_eq!(elapsed(9_999), "0:09");
        assert_eq!(elapsed(61_000), "1:01");
        assert_eq!(elapsed(600_000), "10:00");
    }
}
