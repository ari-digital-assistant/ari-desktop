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
use ari_voice::wake_model::{self, WakeSensitivity};
use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::info;

use super::{Ari, app};
use crate::cards::now_ms;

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
        let mut recent = false_wake::prune(&self.settings.get::<Vec<i64>>("false-wakes"), now);
        recent.push(now);
        let _ = self.settings.set("false-wakes", &recent);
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
        let Some(app) = gio::Application::default() else {
            return;
        };
        let notification = gio::Notification::new(&gettext("Ari keeps waking up on its own"));
        notification.set_body(Some(
            &ngettext(
                "It woke up once today with nobody talking to it.",
                "It woke up {} times today with nobody talking to it.",
                count as u32,
            )
            .replace("{}", &count.to_string()),
        ));
        notification.add_button(&gettext("Show Details"), "app.false-wakes");
        app.send_notification(Some("false-wakes"), &notification);
        // The false wakes are kept: the offer counts them.
        let _ = self.settings.set_int64("false-wakes-offered-at", now);
    }

    /// Offer the one fix there is for waking with nobody talking to Ari, over
    /// the window. Its notification's button.
    pub fn offer_false_wake_fix(self: &Rc<Self>) {
        let Some(app) = app() else {
            return;
        };
        let window = self.present(&app);
        let count =
            false_wake::prune(&self.settings.get::<Vec<i64>>("false-wakes"), now_ms()).len();
        let (level, ladder) = self.wake_setting();
        // From the ladder in force, which may have been tuned or made
        // stricter before.
        let remedy = FalseWakeRemedy::for_level(
            level,
            &wake_model::default_model().with_ladder(ladder.as_ref()),
        );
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
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Waking Up Too Easily"))
            .body(format!("{woke}\n\n{advice}"))
            .close_response("leave")
            .build();
        match fix {
            Some(fix) => {
                dialog.add_responses(&[("leave", &gettext("Leave It as It Is")), ("fix", &fix)]);
                dialog.set_response_appearance("fix", adw::ResponseAppearance::Suggested);
                dialog.set_default_response(Some("fix"));
            }
            None => dialog.add_response("leave", &gettext("Close")),
        }
        dialog.connect_response(
            Some("fix"),
            glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |_, _| ari.fix_false_wakes(&remedy)
            ),
        );
        dialog.present(Some(window.gtk()));
    }

    fn fix_false_wakes(self: &Rc<Self>, remedy: &FalseWakeRemedy) {
        let done = match remedy {
            FalseWakeRemedy::StepDown { to } => {
                let _ = self
                    .settings
                    .set_string("wake-sensitivity", &to.name().to_ascii_lowercase());
                gettext("Ari is now set to {}.").replace("{}", &label(*to))
            }
            FalseWakeRemedy::Tighten { ladder } => {
                // Kept for undoing it, which can't be worked out again: what
                // was there may itself have been tuned.
                let before = self.settings.string("wake-ladder");
                let _ = self
                    .settings
                    .set_string("wake-ladder-before-tightening", &before);
                let level = self.settings.string("wake-sensitivity");
                let _ = self
                    .settings
                    .set_string("wake-sensitivity-before-tightening", &level);
                let _ = self.settings.set_string("wake-ladder", &ladder.format());
                let _ = self.settings.set_string("wake-sensitivity", "medium");
                let _ = self.settings.set_int64("wake-tightened-at", now_ms());
                self.follow_review();
                gettext("Ari is now a little less sensitive.")
            }
            FalseWakeRemedy::Exhausted => return,
        };
        // The dialog has closed: without this the only sign of the change
        // would be Ari waking less.
        if let Some(window) = self.window() {
            window.toast(&done);
        }
    }

    /// Ask whether the wake word Ari made stricter still hears everyone, once
    /// that's due, at most once while Ari runs.
    pub(super) fn follow_review(self: &Rc<Self>) {
        if let Some(id) = self.review.take() {
            id.remove();
        }
        let at = self.settings.int64("wake-tightened-at");
        if at == 0 {
            return;
        }
        let left = at + REVIEW_DELAY_MS - now_ms();
        if left <= 0 {
            ask_review();
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(
            Duration::from_millis(left.min(REVIEW_CHECK_MS) as u64),
            move || {
                if let Some(ari) = weak.upgrade() {
                    // It has run, so there's nothing left to remove.
                    ari.review.take();
                    ari.follow_review();
                }
            },
        );
        *self.review.borrow_mut() = Some(id);
    }

    /// Ask, over the window, whether the wake word Ari made stricter still
    /// hears everyone. Its notification's click.
    pub fn review_tightening(self: &Rc<Self>) {
        let at = self.settings.int64("wake-tightened-at");
        // Answered already, or tuning has replaced what was made stricter.
        if at == 0 {
            return;
        }
        let Some(app) = app() else {
            return;
        };
        let window = self.present(&app);
        let day = glib::DateTime::from_unix_local(at / 1000)
            .and_then(|day| day.format("%x"))
            .map(String::from)
            .unwrap_or_default();
        let dialog = adw::AlertDialog::builder()
            .heading(gettext("Is Ari Still Hearing You?"))
            .body(gettext("Ari made itself a little less sensitive on {}, because it kept waking up when nobody was talking to it. Is it still hearing everyone?").replace("{}", &day))
            .default_response("keep")
            .build();
        dialog.add_responses(&[
            ("undo", &gettext("No, Put It Back")),
            ("keep", &gettext("Yes, It's Fine")),
        ]);
        dialog.set_response_appearance("keep", adw::ResponseAppearance::Suggested);
        dialog.connect_response(
            None,
            glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |_, response| {
                    let settings = &ari.settings;
                    match response {
                        "undo" => {
                            let before = settings.string("wake-ladder-before-tightening");
                            let _ = settings.set_string("wake-ladder", &before);
                            let level = settings.string("wake-sensitivity-before-tightening");
                            let _ = settings.set_string("wake-sensitivity", &level);
                        }
                        "keep" => {}
                        // Closed without an answer: asked again when Ari next starts.
                        _ => return,
                    }
                    let _ = settings.set_string("wake-ladder-before-tightening", "");
                    settings.reset("wake-sensitivity-before-tightening");
                    let _ = settings.set_int64("wake-tightened-at", 0);
                }
            ),
        );
        dialog.present(Some(window.gtk()));
    }
}

fn ask_review() {
    let Some(app) = gio::Application::default() else {
        return;
    };
    let notification = gio::Notification::new(&gettext("Is Ari still hearing you?"));
    notification.set_body(Some(&gettext(
        "It made itself less sensitive a couple of days ago. Is it still hearing everyone?",
    )));
    notification.add_button(&gettext("Answer"), "app.review-wake-word");
    app.send_notification(Some("wake-review"), &notification);
}

/// A sensitivity's name in Preferences.
fn label(level: WakeSensitivity) -> String {
    match level {
        WakeSensitivity::High => gettext("High"),
        WakeSensitivity::Medium => gettext("Medium"),
        WakeSensitivity::Low => gettext("Low"),
    }
}
