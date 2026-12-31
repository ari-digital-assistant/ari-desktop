//! Waking with nobody talking to Ari: the count kept of it, and, when the
//! user lets Ari offer, the offer to make the wake word stricter once it
//! happens too often. A stricter wake word can stop hearing someone without
//! anything to show for it, so two days after Ari makes itself stricter it
//! asks whether it still hears everyone. What a false wake is, how many are
//! too many and what to do about them are the engine's
//! (`ari_voice::false_wake`, `ari_voice::ladder::FalseWakeRemedy`).

use std::rc::Rc;
use std::time::Duration;

use ari_voice::false_wake;
use ari_voice::ladder::{FalseWakeRemedy, LADDER_REVIEW_DELAY_HOURS};
use ari_voice::wake_model::WakeSensitivity;
use tracing::info;

use super::Ari;
use crate::i18n::{gettext, ngettext};
use crate::now_ms;
use crate::platform::{Action, Choice, Notification, Priority, Question};
use crate::settings::Value;

const REVIEW_DELAY_MS: i64 = LADDER_REVIEW_DELAY_HOURS * 60 * 60 * 1000;

/// The longest Ari waits before looking at the clock again for the question
/// it owes: the main loop's clock stops while the computer sleeps, and the
/// question is due on the wall clock.
const REVIEW_CHECK_MS: i64 = 60 * 60 * 1000;

impl Ari {
    /// A wake's turn heard nobody call Ari: count it, and offer to make the
    /// wake word stricter if they come too often and Ari may offer.
    pub(super) fn false_wake(&self) {
        let now = now_ms();
        let mut recent = false_wake::prune(&self.settings.numbers("false-wakes"), now);
        recent.push(now);
        self.settings
            .set("false-wakes", Value::Numbers(recent.clone()));
        if !false_wake::burst_due(&recent, self.settings.int64("false-wakes-offered-at")) {
            return;
        }
        let count = recent.len();
        if !self.settings.boolean("tune-during-use") {
            info!(
                count,
                "false wakes in the last day, and offering to fix them is off"
            );
            return;
        }
        info!(count, "false wakes in the last day: offering to fix them");
        self.system.notify(
            Some("false-wakes"),
            Notification {
                title: gettext("Ari keeps waking up on its own"),
                body: Some(
                    ngettext(
                        "It woke up once today with nobody talking to it.",
                        "It woke up {} times today with nobody talking to it.",
                        count as u32,
                    )
                    .replace("{}", &count.to_string()),
                ),
                priority: Priority::Normal,
                buttons: vec![(gettext("Show Details"), Action::OfferFalseWakeFix)],
                clicked: None,
            },
        );
        // The false wakes are kept: the offer counts them.
        self.settings.set_int64("false-wakes-offered-at", now);
    }

    /// Offer the one fix there is for waking with nobody talking to Ari, over
    /// the window. Its notification's button.
    pub(super) fn offer_false_wake_fix(self: &Rc<Self>) {
        let count = false_wake::prune(&self.settings.numbers("false-wakes"), now_ms()).len();
        let (level, ladder) = self.wake_setting();
        // From the ladder in force, which may have been tuned or made
        // stricter before.
        let remedy =
            FalseWakeRemedy::for_level(level, &self.wake_model().with_ladder(ladder.as_ref()));
        let woke = ngettext(
            "Ari woke up once in the last day when nobody was talking to it.",
            "Ari woke up {} times in the last day when nobody was talking to it.",
            count as u32,
        )
        .replace("{}", &count.to_string());
        let (advice, fix) = match &remedy {
            FalseWakeRemedy::StepDown { to } => (
                gettext("Ari is set to {} at the moment. Making it less sensitive is the quickest fix, and you can change it back whenever you like.")
                    .replace("{}", &label(level)),
                Some(gettext("Switch to {}").replace("{}", &label(*to))),
            ),
            FalseWakeRemedy::Tighten { .. } => (
                gettext("Ari is already on its strictest setting, so it will make the setting itself a little stricter. If that stops it hearing someone, Ari will ask you about it in a couple of days."),
                Some(gettext("Adjust It for Me")),
            ),
            FalseWakeRemedy::Exhausted => (
                gettext("Ari is as strict as it can usefully go. Going further wouldn't make it more reliable, only deafer: this is a limit of the wake word, not of the setting."),
                None,
            ),
        };
        let asked = self.screen.ask(Question {
            heading: gettext("Waking Up Too Easily"),
            body: format!("{woke}\n\n{advice}"),
            other: match fix {
                Some(_) => gettext("Leave It as It Is"),
                None => gettext("Close"),
            },
            suggested: fix,
        });
        let ari = self.clone();
        self.main_loop.spawn(async move {
            if asked.await == Choice::Suggested {
                ari.fix_false_wakes(&remedy);
            }
        });
    }

    fn fix_false_wakes(self: &Rc<Self>, remedy: &FalseWakeRemedy) {
        let done = match remedy {
            FalseWakeRemedy::StepDown { to } => {
                self.settings
                    .set_string("wake-sensitivity", &to.name().to_ascii_lowercase());
                gettext("Ari is now set to {}.").replace("{}", &label(*to))
            }
            FalseWakeRemedy::Tighten { ladder } => {
                // Kept for undoing it, which can't be worked out again: what
                // was there may itself have been tuned.
                let before = self.settings.string("wake-ladder");
                self.settings
                    .set_string("wake-ladder-before-tightening", &before);
                let level = self.settings.string("wake-sensitivity");
                self.settings
                    .set_string("wake-sensitivity-before-tightening", &level);
                self.settings.set_string("wake-ladder", &ladder.format());
                self.settings.set_string("wake-sensitivity", "medium");
                self.settings.set_int64("wake-tightened-at", now_ms());
                self.follow_review();
                gettext("Ari is now a little less sensitive.")
            }
            FalseWakeRemedy::Exhausted => return,
        };
        // The dialog has closed: without this the only sign of the change
        // would be Ari waking less.
        self.screen.toast(&done);
    }

    /// Ask whether the wake word Ari made stricter still hears everyone, once
    /// that's due, at most once while Ari runs.
    pub(super) fn follow_review(self: &Rc<Self>) {
        self.review.take();
        let at = self.settings.int64("wake-tightened-at");
        if at == 0 {
            return;
        }
        let left = at + REVIEW_DELAY_MS - now_ms();
        if left <= 0 {
            self.ask_review();
            return;
        }
        let weak = Rc::downgrade(self);
        let timer = self.main_loop.after(
            Duration::from_millis(left.min(REVIEW_CHECK_MS) as u64),
            move || {
                if let Some(ari) = weak.upgrade() {
                    ari.follow_review();
                }
            },
        );
        *self.review.borrow_mut() = Some(timer);
    }

    /// Ask, over the window, whether the wake word Ari made stricter still
    /// hears everyone. Its notification's button.
    pub(super) fn review_tightening(self: &Rc<Self>) {
        let at = self.settings.int64("wake-tightened-at");
        // Answered already, or tuning has replaced what was made stricter.
        if at == 0 {
            return;
        }
        let asked = self.screen.ask(Question {
            heading: gettext("Is Ari Still Hearing You?"),
            body: gettext("Ari made itself a little less sensitive on {}, because it kept waking up when nobody was talking to it. Is it still hearing everyone?")
                .replace("{}", &self.system.date(at)),
            suggested: Some(gettext("Yes, It's Fine")),
            other: gettext("No, Put It Back"),
        });
        let settings = self.settings.clone();
        self.main_loop.spawn(async move {
            match asked.await {
                Choice::Other => {
                    let before = settings.string("wake-ladder-before-tightening");
                    settings.set_string("wake-ladder", &before);
                    let level = settings.string("wake-sensitivity-before-tightening");
                    settings.set_string("wake-sensitivity", &level);
                }
                Choice::Suggested => {}
                // Asked again when Ari next starts.
                Choice::Closed => return,
            }
            settings.set_string("wake-ladder-before-tightening", "");
            settings.reset("wake-sensitivity-before-tightening");
            settings.set_int64("wake-tightened-at", 0);
        });
    }

    fn ask_review(&self) {
        self.system.notify(
            Some("wake-review"),
            Notification {
                title: gettext("Is Ari still hearing you?"),
                body: Some(gettext(
                    "It made itself less sensitive a couple of days ago. Is it still hearing everyone?",
                )),
                priority: Priority::Normal,
                buttons: vec![(gettext("Answer"), Action::ReviewTightening)],
                clicked: None,
            },
        );
    }
}

/// A sensitivity's name in Settings.
fn label(level: WakeSensitivity) -> String {
    match level {
        WakeSensitivity::High => gettext("High"),
        WakeSensitivity::Medium => gettext("Medium"),
        WakeSensitivity::Low => gettext("Low"),
    }
}
