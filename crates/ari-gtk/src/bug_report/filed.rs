//! My Reports, on the Debug page: the bug reports filed from this computer.

use std::cell::RefCell;
use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::bug_report::filed::{self, KEY};
use ari_desktop_core::i18n::gettext;
use ari_voice::bug_report::filed::FiledReport;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use crate::settings::SettingsHost;

/// My Reports, on the Debug page: each report filed from this computer, to
/// view on GitHub or withdraw.
pub fn group(
    ari: &Rc<Ari>,
    settings: &gio::Settings,
    host: &SettingsHost,
) -> adw::PreferencesGroup {
    let group = adw::PreferencesGroup::builder()
        .title(gettext("My Reports"))
        .description(gettext(
            "Bug reports you've sent from this computer. This list lives here only: if you remove Ari, you can't withdraw them any more, and their files are deleted 90 days after you sent them.",
        ))
        .build();
    let rows: Rc<RefCell<Vec<gtk4::Widget>>> = Rc::default();
    // Worded out here: xgettext doesn't look inside glib::clone!.
    let none_sent = gettext("You haven't sent any bug reports from this computer.");
    let fill = Rc::new(glib::clone!(
        #[weak]
        group,
        #[weak]
        ari,
        #[strong]
        host,
        #[strong]
        rows,
        move || {
            for row in rows.borrow_mut().drain(..) {
                group.remove(&row);
            }
            let reports = filed::load(&ari.settings);
            if reports.is_empty() {
                let empty = adw::ActionRow::builder()
                    .title(none_sent.as_str())
                    .css_classes(["dim-label"])
                    .build();
                group.add(&empty);
                rows.borrow_mut().push(empty.upcast());
            }
            for report in reports {
                let row = report_row(&report, &ari, &host);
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

fn report_row(report: &FiledReport, ari: &Rc<Ari>, host: &SettingsHost) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(filed::title(report))
        .subtitle(filed::describe(ari, report))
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
        #[weak]
        ari,
        #[strong]
        host,
        move |button| confirm_withdrawal(button, &report, &ari, &host)
    ));
    row.add_suffix(&withdraw);
    row
}

fn confirm_withdrawal(
    button: &gtk4::Button,
    report: &FiledReport,
    ari: &Rc<Ari>,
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
    dialog.connect_response(
        Some("withdraw"),
        glib::clone!(
            #[weak]
            button,
            #[strong]
            report,
            #[weak]
            ari,
            #[strong]
            host,
            move |_, _| {
                button.set_sensitive(false);
                let (report, host) = (report.clone(), host.clone());
                glib::spawn_future_local(async move {
                    let (withdrawn, words) = filed::withdraw(&ari.settings, &report).await;
                    // Withdrawn, its row goes with it.
                    button.set_sensitive(!withdrawn);
                    host.toast(&words);
                });
            }
        ),
    );
    dialog.present(Some(button));
}
