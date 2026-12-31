//! The bug reports this computer has filed: kept in the settings as the
//! engine's list (`ari_voice::bug_report::filed`), shown on the Debug page
//! as My Reports, and checked for replies twice a day.
//!
//! Local only, and deliberately so: the list holds the delete tokens, the
//! one thing that can withdraw a report, and nothing on the server can
//! rebuild it. The settings backup leaves it out.

use std::rc::Rc;
use std::time::Duration;

use ari_voice::bug_report::filed::{self, FiledReport};
use ari_voice::bug_report::send::Withdrawal;
use tracing::{info, warn};

use crate::ari::Ari;
use crate::i18n::gettext;
use crate::main_loop::background;
use crate::now_ms;
use crate::platform::{Action, Notification, Priority};
use crate::settings::Settings;

pub const KEY: &str = "filed-bug-reports";

/// How often replies are looked for, while Ari runs.
const CHECK_EVERY: Duration = Duration::from_secs(12 * 60 * 60);

/// Long enough after starting that the check doesn't add to it.
const FIRST_CHECK: Duration = Duration::from_secs(2 * 60);

pub fn load(settings: &Settings) -> Vec<FiledReport> {
    filed::decode(&settings.string(KEY))
}

fn save(settings: &Settings, reports: &[FiledReport]) {
    settings.set_string(KEY, &filed::encode(reports));
}

/// Keep a report just filed, at the top of the list.
pub(super) fn remember(settings: &Settings, report: FiledReport) {
    save(settings, &filed::remember(&load(settings), report));
}

/// Look for replies a couple of minutes after Ari starts, and twice a day
/// after that, telling the user about new ones.
pub fn follow(ari: &Rc<Ari>) {
    let weak = Rc::downgrade(ari);
    ari.main_loop.every(FIRST_CHECK, CHECK_EVERY, move || {
        if let Some(ari) = weak.upgrade() {
            check_replies(&ari);
        }
    });
}

fn check_replies(ari: &Rc<Ari>) {
    let reports = load(&ari.settings);
    if reports.is_empty() {
        return;
    }
    let checking = ari.clone();
    ari.main_loop.spawn(async move {
        let ari = checking;
        let checked = background(move || filed::check_replies(&reports, now_ms())).await;
        let Ok(check) = checked else {
            warn!("the bug report reply check panicked");
            return;
        };
        let mut reports = load(&ari.settings);
        for report in &check.changed {
            reports = filed::set_seen(&reports, &report.report_id, report.seen_replies);
        }
        if !check.changed.is_empty() {
            save(&ari.settings, &reports);
        }
        for report in &check.replied {
            ari.system.notify(
                Some(&format!("bug-report-reply-{}", report.report_id)),
                Notification {
                    title: gettext("Someone Replied to Your Bug Report"),
                    body: Some(title(report)),
                    priority: Priority::Normal,
                    buttons: Vec::new(),
                    clicked: Some(Action::OpenLink(report.issue_url.clone())),
                },
            );
        }
        if check.retry {
            info!("couldn't finish the bug report reply check; trying again at the next");
        }
    });
}

pub fn title(report: &FiledReport) -> String {
    if report.title.trim().is_empty() {
        gettext("Bug report")
    } else {
        report.title.clone()
    }
}

/// `report`'s number and dates, and whether its files are still there.
pub fn describe(ari: &Ari, report: &FiledReport) -> String {
    let words = if report.is_expired(now_ms()) {
        gettext("#{number} · sent {sent} · files already deleted")
    } else {
        gettext("#{number} · sent {sent} · files deleted {deleted}")
            .replace("{deleted}", &ari.system.date(report.expires_at_ms()))
    };
    words
        .replace("{number}", &report.issue_number.to_string())
        .replace("{sent}", &ari.system.date(report.filed_at_ms))
}

/// Withdraw `report`. Whether it went, and what to tell the user.
pub async fn withdraw(settings: &Settings, report: &FiledReport) -> (bool, String) {
    let asked = report.clone();
    match background(move || filed::withdraw(&asked, now_ms())).await {
        Ok(Withdrawal::Withdrawn) => {
            save(settings, &filed::forget(&load(settings), &report.report_id));
            (true, gettext("Report withdrawn"))
        }
        // It stays in the list: taking it out here would strand a report the
        // server still holds, with the only token that could withdraw it
        // thrown away.
        outcome => {
            warn!(?outcome, "the bug report wasn't withdrawn");
            let words = gettext(
                "Couldn't reach Ari's server, so nothing was withdrawn. Check your connection and try again.",
            );
            (false, words)
        }
    }
}
