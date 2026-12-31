//! A sounding alert: its sound, played over until it's stopped or its caps
//! run out. The notification that goes with it is posted by Ari.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ari_core::envelope::AlertSpec;

use crate::main_loop::{MainLoop, Timer};
use crate::platform::{Audio, Player, SystemSound};

/// The quiet between one play of an alert's sound and the next, as on the
/// phone: 150 ms after the sound, where its spoken words go, then 900 ms.
const BETWEEN_RINGS: Duration = Duration::from_millis(1050);

/// Dropping it stops it.
pub struct Sounding {
    pub spec: AlertSpec,
    _ringing: Rc<Ringing>,
    /// Ends the alert at `auto_stop_ms`.
    _auto_stop: Option<Timer>,
}

struct Ringing {
    main_loop: MainLoop,
    player: RefCell<Option<Box<dyn Player>>>,
    /// How many more times its sound plays.
    left: Cell<i64>,
    /// Plays its sound again after the quiet.
    next: RefCell<Option<Timer>>,
    over: Box<dyn Fn()>,
}

impl Sounding {
    /// Start sounding `spec` with the sound in `sound`, if any. `over` is
    /// called once, when the alert has gone on as long as `spec` allows.
    pub fn start(
        main_loop: &MainLoop,
        audio: &dyn Audio,
        spec: AlertSpec,
        sound: Option<&Path>,
        over: impl Fn() + 'static,
    ) -> Self {
        let ringing = Rc::new(Ringing {
            main_loop: main_loop.clone(),
            player: RefCell::default(),
            left: Cell::new(spec.max_cycles.max(1) - 1),
            next: RefCell::default(),
            over: Box::new(over),
        });
        let weak = Rc::downgrade(&ringing);
        let ended = move || {
            if let Some(ringing) = weak.upgrade() {
                ringing.ended();
            }
        };
        *ringing.player.borrow_mut() =
            sound.and_then(|sound| audio.play(sound, 1.0, Box::new(ended)));
        let ms = u64::try_from(spec.auto_stop_ms).unwrap_or(0);
        let weak = Rc::downgrade(&ringing);
        let auto_stop = (ms > 0).then(|| {
            main_loop.after(Duration::from_millis(ms), move || {
                if let Some(ringing) = weak.upgrade() {
                    (ringing.over)();
                }
            })
        });
        Self {
            spec,
            _ringing: ringing,
            _auto_stop: auto_stop,
        }
    }
}

impl Ringing {
    /// Its sound has played to the end.
    fn ended(self: &Rc<Self>) {
        if self.left.get() == 0 {
            (self.over)();
            return;
        }
        self.left.set(self.left.get() - 1);
        let weak = Rc::downgrade(self);
        let next = self.main_loop.after(BETWEEN_RINGS, move || {
            if let Some(ringing) = weak.upgrade()
                && let Some(player) = ringing.player.borrow().as_ref()
            {
                player.again();
            }
        });
        *self.next.borrow_mut() = Some(next);
    }
}

/// The file an alert's `sound` names: one of the skill's assets, found by
/// `asset`, or one of the system's, found by `system`. None for silence, or
/// when the file isn't there.
pub fn sound_file(
    sound: &str,
    asset: impl Fn(&str) -> Option<PathBuf>,
    system: impl Fn(SystemSound) -> Option<PathBuf>,
) -> Option<PathBuf> {
    match sound {
        "system.silent" => None,
        "system.alarm" => system(SystemSound::Alarm),
        _ if sound.starts_with("asset:") => {
            asset(sound).or_else(|| system(SystemSound::Notification))
        }
        // `system.notification`, and any token this doesn't know.
        _ => system(SystemSound::Notification),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn system(sound: SystemSound) -> Option<PathBuf> {
        Some(match sound {
            SystemSound::Alarm => PathBuf::from("/sounds/alarm.oga"),
            SystemSound::Notification => PathBuf::from("/sounds/notification.oga"),
        })
    }

    #[test]
    fn silence_has_no_sound() {
        assert_eq!(sound_file("system.silent", |_| None, system), None);
    }

    #[test]
    fn a_skill_s_own_sound_is_its_asset() {
        let asset = |reference: &str| {
            (reference == "asset:timer.mp3")
                .then(|| PathBuf::from("/skills/timer/assets/timer.mp3"))
        };
        assert_eq!(
            sound_file("asset:timer.mp3", asset, system),
            Some(PathBuf::from("/skills/timer/assets/timer.mp3"))
        );
    }

    #[test]
    fn a_sound_that_isn_t_there_or_isn_t_known_is_the_system_s_notification() {
        let notification = system(SystemSound::Notification);
        assert_eq!(sound_file("asset:gone.mp3", |_| None, system), notification);
        assert_eq!(sound_file("system.trumpet", |_| None, system), notification);
        assert_eq!(
            sound_file("system.alarm", |_| None, system),
            system(SystemSound::Alarm)
        );
    }
}
