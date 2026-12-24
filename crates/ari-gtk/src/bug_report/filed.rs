//! The bug reports this computer has filed: kept in GSettings as the
//! engine's list (`ari_voice::bug_report::filed`), shown on the Debug page
//! as My Reports, and checked for replies twice a day.
//!
//! Local only, and deliberately so: the list holds the delete tokens, the
//! one thing that can withdraw a report, and nothing on the server can
//! rebuild it. The settings backup leaves it out.

use std::rc::Rc;

use ari_voice::bug_report::filed::{self, FiledReport};
use ari_voice::bug_report::send::Withdrawal;
use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::{info, warn};

use crate::settings::SettingsHost;

const KEY: &str = "filed-bug-reports";

/// How often replies are looked for, while Ari runs.
const CHECK_EVERY_SECONDS: u32 = 12 * 60 * 60;

/// Long enough after starting that the check doesn't add to it.
const FIRST_CHECK_SECONDS: u32 = 2 * 60;

pub fn load(settings: &gio::Settings) -> Vec<FiledReport> {
    filed::decode(&settings.string(KEY))
}

fn save(settings: &gio::Settings, reports: &[FiledReport]) {
    if let Err(error) = settings.set_string(KEY, &filed::encode(reports)) {
        warn!(%error, "couldn't keep the filed bug reports");
    }
}

/// Keep a report just filed, at the top of the list.
pub fn remember(settings: &gio::Settings, report: FiledReport) {
    save(settings, &filed::remember(&load(settings), report));
}

fn now_ms() -> i64 {
    glib::real_time() / 1000
}

/// Look for replies a couple of minutes after Ari starts, and twice a day
/// after that, telling the user about new ones.
pub fn check_replies(app: &adw::Application, settings: &gio::Settings) {
    let check = glib::clone!(
        #[weak]
        app,
        #[strong]
        settings,
        move || {
            let reports = load(&settings);
            if reports.is_empty() {
                return;
            }
            glib::spawn_future_local(glib::clone!(
                #[strong]
                app,
                #[strong]
                settings,
                async move {
                    let Ok(check) =
                        gio::spawn_blocking(move || filed::check_replies(&reports, now_ms())).await
                    else {
                        warn!("the bug report reply check panicked");
                        return;
                    };
                    let mut reports = load(&settings);
                    for report in &check.changed {
                        reports = filed::set_seen(&reports, &report.report_id, report.seen_replies);
                    }
                    if !check.changed.is_empty() {
                        save(&settings, &reports);
                    }
                    for report in &check.replied {
                        announce(&app, report);
                    }
                    if check.retry {
                        info!(
                            "couldn't finish the bug report reply check; trying again at the next"
                        );
                    }
                }
            ));
        }
    );
    glib::timeout_add_seconds_local_once(
        FIRST_CHECK_SECONDS,
        glib::clone!(
            #[strong]
            check,
            move || check()
        ),
    );
    glib::timeout_add_seconds_local(CHECK_EVERY_SECONDS, move || {
        check();
        glib::ControlFlow::Continue
    });
}

/// "Someone replied to your bug report", which opens the issue.
fn announce(app: &adw::Application, report: &FiledReport) {
    let notification = gio::Notification::new(&gettext("Someone Replied to Your Bug Report"));
    notification.set_body(Some(&title_of(report)));
    notification
        .set_default_action_and_target_value("app.open-url", Some(&report.issue_url.to_variant()));
    app.send_notification(
        Some(&format!("bug-report-reply-{}", report.report_id)),
        &notification,
    );
}

fn title_of(report: &FiledReport) -> String {
    if report.title.trim().is_empty() {
        gettext("Bug report")
    } else {
        report.title.clone()
    }
}

fn date(ms: i64) -> String {
    glib::DateTime::from_unix_local(ms / 1000)
        .and_then(|d| d.format("%x"))
        .map(|d| d.to_string())
        .unwrap_or_default()
}

/// My Reports, on the Debug page: each report filed from this computer, to
/// view on GitHub or withdraw.
pub fn group(settings: &gio::Settings, host: &SettingsHost) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("My Reports"))
        .description(gettext(
            "Bug reports you've sent from this computer. This list lives here only: if you remove Ari, you can't withdraw them any more, and their files are deleted 90 days after you sent them.",
        ))
        .build();
    let rows: Rc<std::cell::RefCell<Vec<gtk4::Widget>>> = Rc::default();
    // Worded out here: xgettext doesn't look inside glib::clone!.
    let none_sent = gettext("You haven't sent any bug reports from this computer.");
    let fill = Rc::new(glib::clone!(
        #[weak]
        group,
        #[strong]
        settings,
        #[strong]
        host,
        #[strong]
        rows,
        move || {
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let reports = load(&settings);
            if reports.is_empty() {
                let empty = adw::ActionRow::builder()
                    .title(none_sent.as_str())
                    .css_classes(["dim-label"])
                    .build();
                group.add(&empty);
                rows.borrow_mut().push(empty.upcast());
            }
            for report in reports {
                let row = report_row(&report, &settings, &host);
                group.add(&row);
                rows.borrow_mut().push(row.upcast());
            }
        }
    ));
    fill();
    let refill = fill.clone();
    crate::preferences::on_setting_changed(settings, KEY, &group, move |_| refill());
    group
}

fn report_row(
    report: &FiledReport,
    settings: &gio::Settings,
    host: &SettingsHost,
) -> adw::ActionRow {
    let expired = report.is_expired(now_ms());
    let number = report.issue_number.to_string();
    let subtitle = if expired {
        gettext("#{number} · sent {sent} · files already deleted")
            .replace("{number}", &number)
            .replace("{sent}", &date(report.filed_at_ms))
    } else {
        gettext("#{number} · sent {sent} · files deleted {deleted}")
            .replace("{number}", &number)
            .replace("{sent}", &date(report.filed_at_ms))
            .replace("{deleted}", &date(report.expires_at_ms()))
    };
    let row = adw::ActionRow::builder()
        .title(title_of(report))
        .subtitle(subtitle)
        .build();

    let view = gtk4::Button::builder()
        .label(gettext("View on GitHub"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let url = report.issue_url.clone();
    view.connect_clicked(move |button| {
        let window = button.root().and_downcast::<gtk4::Window>();
        gtk4::UriLauncher::new(&url).launch(window.as_ref(), gio::Cancellable::NONE, |result| {
            if let Err(error) = result {
                warn!(%error, "couldn't open the bug report's issue");
            }
        });
    });
    row.add_suffix(&view);

    let withdraw = gtk4::Button::builder()
        .label(gettext("Withdraw"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat", "destructive-action"])
        .build();
    withdraw.connect_clicked(glib::clone!(
        #[strong]
        report,
        #[strong]
        settings,
        #[strong]
        host,
        move |button| confirm_withdrawal(button, &report, &settings, &host)
    ));
    row.add_suffix(&withdraw);
    row
}

fn confirm_withdrawal(
    button: &gtk4::Button,
    report: &FiledReport,
    settings: &gio::Settings,
    host: &SettingsHost,
) {
    let dialog = adw::AlertDialog::new(
        Some(&gettext("Withdraw This Report?")),
        Some(&gettext(
            "Your files are erased for good. Your description is blanked out of the public issue, but GitHub keeps an edit history, so anyone who goes looking can still read it. The issue itself stays: it's part of Ari's bug history, and other people may have replied.",
        )),
    );
    dialog.add_responses(&[
        ("keep", &gettext("Keep It")),
        ("withdraw", &gettext("Withdraw")),
    ]);
    dialog.set_response_appearance("withdraw", adw::ResponseAppearance::Destructive);
    dialog.set_close_response("keep");
    // Worded out here: xgettext doesn't look inside glib::clone!.
    let withdrawn = gettext("Report withdrawn");
    let not_withdrawn = gettext(
        "Couldn't reach Ari's server, so nothing was withdrawn. Check your connection and try again.",
    );
    dialog.connect_response(
        Some("withdraw"),
        glib::clone!(
            #[weak]
            button,
            #[strong]
            report,
            #[strong]
            settings,
            #[strong]
            host,
            #[strong]
            withdrawn,
            #[strong]
            not_withdrawn,
            move |_, _| {
                button.set_sensitive(false);
                let asked = report.clone();
                glib::spawn_future_local(glib::clone!(
                    #[strong]
                    report,
                    #[strong]
                    settings,
                    #[strong]
                    host,
                    #[strong]
                    withdrawn,
                    #[strong]
                    not_withdrawn,
                    async move {
                        let outcome =
                            gio::spawn_blocking(move || filed::withdraw(&asked, now_ms())).await;
                        match outcome {
                            Ok(Withdrawal::Withdrawn) => {
                                save(
                                    &settings,
                                    &filed::forget(&load(&settings), &report.report_id),
                                );
                                host.toast(&withdrawn);
                            }
                            // The row stays: removing it here would strand a
                            // report the server still holds, with the only
                            // token that could withdraw it thrown away.
                            outcome => {
                                warn!(?outcome, "the bug report wasn't withdrawn");
                                button.set_sensitive(true);
                                host.toast(&not_withdrawn);
                            }
                        }
                    }
                ));
            }
        ),
    );
    dialog.present(Some(button));
}
