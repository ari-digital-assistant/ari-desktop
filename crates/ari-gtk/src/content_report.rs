//! Reporting one of Ari's answers, or a skill, to the people who make Ari:
//! the dialog, and the engine's call (`ari_voice::content_report`) made in
//! the background.
//!
//! The dialog says nothing more once Send is pressed. The report goes on
//! trying for a while if there's no connection, as Android's does, but only
//! while Ari runs.

use std::time::Duration;

use ari_voice::content_report::{self, Category, ContentReport, Delivery, ReportKind};
use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::{info, warn};

/// How long to wait before each new try, while there's no getting through.
const RETRIES: [u64; 6] = [30, 60, 120, 300, 600, 1800];

const CATEGORIES: [Category; 4] = [
    Category::Offensive,
    Category::Harmful,
    Category::Wrong,
    Category::Other,
];

fn category_label(category: Category) -> String {
    match category {
        Category::Offensive => gettext("Offensive or upsetting"),
        Category::Harmful => gettext("Dangerous or harmful"),
        Category::Wrong => gettext("Wrong or misleading"),
        Category::Other => gettext("Something else"),
    }
}

/// Ask what's wrong with `text`, then send the report. `prompt` is what the
/// user said just before, offered to go too; `skill_id` is the skill
/// reported, for a skill.
pub fn open(
    parent: &impl IsA<gtk4::Widget>,
    kind: ReportKind,
    text: String,
    prompt: Option<String>,
    skill_id: Option<String>,
) {
    let heading = match kind {
        ReportKind::Response => gettext("Report This Answer"),
        ReportKind::Skill => gettext("Report This Skill"),
    };
    let dialog = adw::AlertDialog::new(
        Some(&heading),
        Some(&gettext(
            "This goes to the people who make Ari. Nothing is sent until you press Send, and only what you see here leaves your computer.",
        )),
    );

    let column = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .build();
    let mut first: Option<gtk4::CheckButton> = None;
    let choices: Vec<(Category, gtk4::CheckButton)> = CATEGORIES
        .into_iter()
        .map(|category| {
            let choice = gtk4::CheckButton::with_label(&category_label(category));
            match &first {
                Some(first) => choice.set_group(Some(first)),
                None => {
                    choice.set_active(true);
                    first = Some(choice.clone());
                }
            }
            column.append(&choice);
            (category, choice)
        })
        .collect();

    let note = gtk4::Entry::builder()
        .placeholder_text(gettext("Anything to add? (optional)"))
        .margin_top(6)
        .build();
    column.append(&note);

    column.append(
        &gtk4::Label::builder()
            .label(match kind {
                ReportKind::Response => gettext("What gets sent"),
                ReportKind::Skill => gettext("Which skill gets reported"),
            })
            .xalign(0.0)
            .margin_top(12)
            .css_classes(["heading"])
            .build(),
    );
    let reported = gtk4::Label::builder()
        .label(&text)
        .wrap(true)
        .wrap_mode(gtk4::pango::WrapMode::WordChar)
        .xalign(0.0)
        .selectable(true)
        .margin_top(6)
        .margin_bottom(6)
        .margin_start(10)
        .margin_end(10)
        .build();
    // Capped and scrolled: a long answer mustn't push Send off the screen.
    column.append(
        &gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .max_content_height(160)
            .propagate_natural_height(true)
            .child(&reported)
            .css_classes(["card"])
            .build(),
    );
    let include_prompt = prompt.as_ref().map(|said| {
        let check = gtk4::CheckButton::builder()
            .label(gettext("Also send what I said: {said}").replace("{said}", said))
            .active(true)
            .build();
        if let Some(label) = check.child().and_downcast::<gtk4::Label>() {
            label.set_wrap(true);
        }
        column.append(&check);
        check
    });
    dialog.set_extra_child(Some(&column));

    dialog.add_responses(&[("cancel", &gettext("Cancel")), ("send", &gettext("Send"))]);
    dialog.set_response_appearance("send", adw::ResponseAppearance::Suggested);
    dialog.set_close_response("cancel");
    dialog.connect_response(Some("send"), move |_, _| {
        let category = choices
            .iter()
            .find(|(_, choice)| choice.is_active())
            .map_or(Category::Other, |(category, _)| *category);
        let report = ContentReport {
            kind,
            category,
            text: text.clone(),
            prompt: prompt
                .clone()
                .filter(|_| include_prompt.as_ref().is_some_and(|c| c.is_active())),
            note: Some(note.text().to_string()).filter(|n| !n.trim().is_empty()),
            skill_id: skill_id.clone(),
            app_version: Some(format!("{} (Linux)", env!("CARGO_PKG_VERSION"))),
        };
        glib::spawn_future_local(deliver(report));
    });
    dialog.present(Some(parent));
}

/// Send `report`, trying again a few times while there's no getting through.
async fn deliver(report: ContentReport) {
    for wait in std::iter::once(0).chain(RETRIES) {
        if wait > 0 {
            glib::timeout_future(Duration::from_secs(wait)).await;
        }
        let sending = report.clone();
        match gio::spawn_blocking(move || content_report::send(&sending)).await {
            Ok(Delivery::Delivered) => {
                info!("content report delivered");
                return;
            }
            Ok(Delivery::Refused) => {
                warn!("content report refused; not trying again");
                return;
            }
            Ok(Delivery::Retry) | Err(_) => {
                info!(wait, "content report not sent yet; trying again")
            }
        }
    }
    warn!("content report couldn't be sent; giving up");
}
