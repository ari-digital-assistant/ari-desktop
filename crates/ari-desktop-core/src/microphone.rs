//! Hearing the microphone outside a turn: first run's check that it works,
//! tuning the wake word, and recording samples of it.

use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::time::Duration;

use tokio::sync::mpsc::unbounded_channel;

use crate::ari::Ari;
use crate::i18n::gettext;

/// The microphone's rate.
pub(crate) const SAMPLES_PER_MS: usize = 16;

/// Below this a level shows as silence.
const FLOOR_DB: f32 = -60.0;

/// The microphone, held until this is dropped.
pub(crate) struct Hearing(Weak<Ari>);

impl Hearing {
    /// What the microphone hears, or why it can't be had now, in words for
    /// the user.
    pub(crate) fn start(ari: &Rc<Ari>) -> Result<(Self, Receiver<Vec<i16>>), String> {
        let heard = ari
            .hear_microphone()
            .ok_or_else(|| gettext("Ari is busy listening. Try again when it has finished."))?;
        Ok((Self(Rc::downgrade(ari)), heard))
    }
}

impl Drop for Hearing {
    fn drop(&mut self) {
        if let Some(ari) = self.0.upgrade() {
            ari.stop_hearing_microphone();
        }
    }
}

/// Showing how loud the microphone is, until this is dropped.
pub struct Check {
    stop: Arc<AtomicBool>,
    _hearing: Hearing,
}

impl Check {
    /// Tell `heard` how loud it is as it changes, or None for each second
    /// with nothing from the microphone. Fails with words for the user.
    pub fn start(ari: &Rc<Ari>, heard: impl Fn(Option<f32>) + 'static) -> Result<Self, String> {
        let (hearing, microphone) = Hearing::start(ari)?;
        let stop = Arc::new(AtomicBool::new(false));
        let stopped = stop.clone();
        let (levels, mut received) = unbounded_channel();
        std::thread::spawn(move || {
            while !stopped.load(Ordering::Relaxed) {
                let read = match microphone.recv_timeout(Duration::from_secs(1)) {
                    Ok(chunk) => Some(level(&chunk)),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => return,
                };
                if levels.send(read).is_err() {
                    return;
                }
            }
        });
        ari.main_loop.spawn(async move {
            while let Some(read) = received.recv().await {
                heard(read);
            }
        });
        Ok(Self {
            stop,
            _hearing: hearing,
        })
    }
}

impl Drop for Check {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// What to say when nothing comes from the microphone.
pub(crate) fn silent() -> String {
    gettext("Ari can't hear the microphone.")
}

/// How loud `chunk` is, 0 for silence to 1 for full scale.
pub(crate) fn level(chunk: &[i16]) -> f32 {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silence_shows_as_nothing_and_full_scale_as_everything() {
        assert_eq!(level(&[0; 480]), 0.0);
        assert_eq!(level(&[i16::MAX; 480]), 1.0);
        // -30 dB, half way down a 60 dB meter.
        let half = (f64::from(i16::MAX) * 10f64.powf(-1.5)) as i16;
        assert!((level(&[half; 480]) - 0.5).abs() < 0.01);
    }
}
