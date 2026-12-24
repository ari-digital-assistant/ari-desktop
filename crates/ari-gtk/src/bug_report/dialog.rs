//! Report a Bug: what happened, what goes with it, a review of exactly what
//! leaves the computer, and the issue it became.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use ari_voice::bug_report::filed::FiledReport;
use ari_voice::bug_report::send::{self, SendOutcome};
use ari_voice::bug_report::{
    self as bug, Attachment, AttachmentKind, BugReport, Gathered as Staged, Offer, Platform,
};
use gettextrs::{gettext, ngettext};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use super::{Facts, Gathered};
use crate::ari::Ari;

const WIDTH: i32 = 640;
const HEIGHT: i32 = 820;

/// Open the form over Ari's window. `stack_trace` is the last run's panic,
/// when the crash prompt opened it.
pub fn open(ari: &Rc<Ari>, stack_trace: Option<String>) {
    let Some(app) = crate::ari::app() else { return };
    let window = ari.present(&app);
    let ari = ari.clone();
    glib::spawn_future_local(async move {
        let (facts, gathered) = super::collect(&ari).await;
        let form = Form::new(&ari, facts, gathered, stack_trace);
        form.dialog.present(Some(window.gtk()));
    });
}

fn staging_dir() -> PathBuf {
    glib::user_cache_dir().join("ari").join("bug-report")
}

fn now_ms() -> i64 {
    glib::real_time() / 1000
}

fn label(kind: AttachmentKind) -> String {
    match kind {
        AttachmentKind::Log => gettext("Scrubbed Log"),
        AttachmentKind::Screenshot => gettext("Screenshot"),
        AttachmentKind::Conversation => gettext("This Conversation"),
        AttachmentKind::Commands => gettext("Command Recordings"),
        AttachmentKind::WakeAudio => gettext("Wake Word Recordings"),
        AttachmentKind::AllAudio => gettext("All Recordings"),
    }
}

fn size(bytes: u64) -> String {
    glib::format_size(bytes).to_string()
}

/// "3 recordings · 1.1 MB": a reporter deciding whether to hand over their
/// own voice deserves to know how much of it there is.
fn summary(offer: &Offer) -> String {
    let count = |n: u64| u32::try_from(n).unwrap_or(u32::MAX);
    let with_size = |what: String| {
        gettext("{what} · {size}")
            .replace("{what}", &what)
            .replace("{size}", &size(offer.bytes))
    };
    match offer.kind {
        AttachmentKind::Log => with_size(gettext("Keys and addresses removed")),
        AttachmentKind::Screenshot => gettext("The window as it looks now"),
        AttachmentKind::Conversation => ngettext("{n} message", "{n} messages", count(offer.files))
            .replace("{n}", &offer.files.to_string()),
        _ => with_size(
            ngettext("{n} recording", "{n} recordings", count(offer.files))
                .replace("{n}", &offer.files.to_string()),
        ),
    }
}

/// A text field of a few lines.
fn text_area(lines: i32) -> (gtk4::ScrolledWindow, gtk4::TextView) {
    let text = gtk4::TextView::builder()
        .wrap_mode(gtk4::WrapMode::WordChar)
        .top_margin(10)
        .bottom_margin(10)
        .left_margin(12)
        .right_margin(12)
        .accepts_tab(false)
        .build();
    let scrolled = gtk4::ScrolledWindow::builder()
        .hscrollbar_policy(gtk4::PolicyType::Never)
        .min_content_height(lines * 24)
        .child(&text)
        .css_classes(["card"])
        .build();
    (scrolled, text)
}

fn text_of(view: &gtk4::TextView) -> String {
    let buffer = view.buffer();
    buffer
        .text(&buffer.start_iter(), &buffer.end_iter(), false)
        .to_string()
}

fn page(title: &str, content: &impl IsA<gtk4::Widget>) -> adw::NavigationPage {
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(content));
    adw::NavigationPage::builder()
        .title(title)
        .child(&toolbar)
        .build()
}

fn pill(label: &str, suggested: bool) -> gtk4::Button {
    let button = gtk4::Button::builder()
        .label(label)
        .halign(gtk4::Align::Center)
        .css_classes(["pill"])
        .build();
    if suggested {
        button.add_css_class("suggested-action");
    }
    button
}

struct Form {
    ari: Rc<Ari>,
    facts: Facts,
    gathered: Gathered,
    stack_trace: Option<String>,
    dialog: adw::Dialog,
    pages: adw::NavigationView,
    description: gtk4::TextView,
    private_note: gtk4::TextView,
    consent: adw::SwitchRow,
    ticked: RefCell<Vec<AttachmentKind>>,
    checks: RefCell<Vec<(AttachmentKind, gtk4::CheckButton)>>,
    /// Set while the ticks are put right, so doing it isn't a tick.
    ticking: Cell<bool>,
    staged: RefCell<Vec<Attachment>>,
}

impl Form {
    fn new(
        ari: &Rc<Ari>,
        facts: Facts,
        gathered: Gathered,
        stack_trace: Option<String>,
    ) -> Rc<Self> {
        let (description_box, description) = text_area(5);
        let (private_box, private_note) = text_area(3);
        let consent = adw::SwitchRow::builder()
            .title(gettext("Send the Files I Tick Below"))
            .subtitle(gettext(
                "They're stored privately on Ari's server, encrypted in transit and at rest, and only Ari's maintainers can see them. They're deleted automatically after 90 days. You can delete them sooner in Settings, Debug, My Reports, but only from this computer: if you remove Ari, the 90-day deletion is what's left.",
            ))
            .build();
        let pages = adw::NavigationView::new();
        let dialog = adw::Dialog::builder()
            .title(gettext("Report a Bug"))
            .content_width(WIDTH)
            .content_height(HEIGHT)
            .child(&pages)
            .build();
        let form = Rc::new(Self {
            ari: ari.clone(),
            facts,
            gathered,
            stack_trace,
            dialog,
            pages,
            description,
            private_note,
            consent,
            ticked: RefCell::default(),
            checks: RefCell::default(),
            ticking: Cell::new(false),
            staged: RefCell::default(),
        });
        let editing = form.editing_page(&description_box, &private_box);
        form.pages.add(&editing);
        // The form lives as long as its dialog: its buttons hold it only
        // weakly, so without this it would be gone once the dialog showed.
        let held = RefCell::new(Some(form.clone()));
        form.dialog.connect_closed(move |_| {
            bug::clear_staging(&staging_dir());
            held.borrow_mut().take();
        });
        form
    }

    fn editing_page(
        self: &Rc<Self>,
        description: &gtk4::ScrolledWindow,
        private_note: &gtk4::ScrolledWindow,
    ) -> adw::NavigationPage {
        let content = adw::PreferencesPage::new();

        let what = adw::PreferencesGroup::builder()
            .title(gettext("What Happened?"))
            .description(gettext(
                "Posted publicly on GitHub, where anyone can read it.",
            ))
            .build();
        what.add(description);
        content.add(&what);

        let private = adw::PreferencesGroup::builder()
            .title(gettext("Anything You'd Rather Not Make Public?"))
            .description(gettext(
                "Optional. Only Ari's maintainers can see this, and it's deleted after 90 days.",
            ))
            .build();
        private.add(private_note);
        content.add(&private);

        content.add(
            &adw::PreferencesGroup::builder()
                .title(gettext("Always Included"))
                .description(gettext(
                    "Your Ari and system versions, your computer's model, which assistant and models you use, and which skills you have installed. None of it identifies you, and Ari can't diagnose anything without it.",
                ))
                .build(),
        );

        let files = adw::PreferencesGroup::builder()
            .title(gettext("Diagnostic Files"))
            .description(gettext("Optional, and never posted publicly."))
            .build();
        files.add(&self.consent);
        let messages = self.gathered.conversation.len() as u64;
        let offers = bug::offers(
            self.gathered.log.len() as u64,
            self.gathered.screenshot.is_some(),
            messages,
            Some(&self.gathered.captures),
        );
        *self.ticked.borrow_mut() = offers.iter().filter(|o| o.ticked).map(|o| o.kind).collect();
        for offer in &offers {
            let check = gtk4::CheckButton::builder()
                .active(offer.ticked)
                .valign(gtk4::Align::Center)
                .build();
            let row = adw::ActionRow::builder()
                .title(label(offer.kind))
                .subtitle(summary(offer))
                .activatable_widget(&check)
                .build();
            row.add_prefix(&check);
            self.consent
                .bind_property("active", &row, "sensitive")
                .sync_create()
                .build();
            let kind = offer.kind;
            check.connect_toggled(glib::clone!(
                #[weak(rename_to = form)]
                self,
                move |_| form.toggle(kind)
            ));
            self.checks.borrow_mut().push((kind, check));
            files.add(&row);
        }
        content.add(&files);

        let review = pill(&gettext("Review and Send"), true);
        review.set_sensitive(false);
        self.description.buffer().connect_changed(glib::clone!(
            #[weak]
            review,
            move |buffer| review.set_sensitive(
                !buffer
                    .text(&buffer.start_iter(), &buffer.end_iter(), false)
                    .trim()
                    .is_empty()
            )
        ));
        review.connect_clicked(glib::clone!(
            #[weak(rename_to = form)]
            self,
            move |_| form.review()
        ));
        let actions = adw::PreferencesGroup::new();
        actions.add(&review);
        content.add(&actions);

        page(&gettext("Report a Bug"), &content)
    }

    /// The engine's rule: All Recordings and the two it covers untick each
    /// other, so no clip goes twice.
    fn toggle(&self, kind: AttachmentKind) {
        if self.ticking.get() {
            return;
        }
        let ticked = bug::toggle(&self.ticked.borrow(), kind);
        self.ticking.set(true);
        for (kind, check) in self.checks.borrow().iter() {
            check.set_active(ticked.contains(kind));
        }
        self.ticking.set(false);
        *self.ticked.borrow_mut() = ticked;
    }

    /// Write the chosen files out, then show exactly what goes.
    fn review(self: &Rc<Self>) {
        let kinds = bug::sending(self.consent.is_active(), &self.ticked.borrow());
        let log = self.gathered.log.clone();
        let screenshot = self.gathered.screenshot.clone();
        let conversation = self.gathered.conversation.clone();
        let captures = self.gathered.captures.clone();
        let form = self.clone();
        glib::spawn_future_local(async move {
            let staged = gio::spawn_blocking(move || {
                let gathered = Staged {
                    log: &log,
                    screenshot: screenshot.as_deref(),
                    conversation: &conversation,
                    captures: Some(&captures),
                };
                bug::stage(&staging_dir(), &kinds, &gathered)
            })
            .await
            .unwrap_or_default();
            *form.staged.borrow_mut() = staged;
            let review = form.review_page();
            form.pages.push(&review);
        });
    }

    fn review_page(self: &Rc<Self>) -> adw::NavigationPage {
        let content = adw::PreferencesPage::builder()
            .description(gettext(
                "This is exactly what leaves your computer. Nothing else goes with it.",
            ))
            .build();

        let public = adw::PreferencesGroup::builder()
            .title(gettext("Goes on GitHub"))
            .description(gettext("Anyone can read this, forever."))
            .build();
        public.add(
            &adw::ActionRow::builder()
                .title(gettext("What Happened"))
                .subtitle(glib::markup_escape_text(text_of(&self.description).trim()))
                .subtitle_lines(0)
                .css_classes(["property"])
                .build(),
        );
        let device = &self.facts.device;
        public.add(
            &adw::ActionRow::builder()
                .title(gettext("This Computer"))
                .subtitle(glib::markup_escape_text(&format!(
                    "{} · {}\nAri {} · {}",
                    device.model, device.system, self.facts.app.version, self.facts.app.build_type
                )))
                .subtitle_lines(0)
                .css_classes(["property"])
                .build(),
        );
        if let Some(trace) = &self.stack_trace {
            public.add(
                &adw::ActionRow::builder()
                    .title(gettext("What Crashed"))
                    .subtitle(glib::markup_escape_text(
                        trace.lines().next().unwrap_or_default(),
                    ))
                    .subtitle_lines(0)
                    .css_classes(["property"])
                    .build(),
            );
        }
        content.add(&public);

        let private = adw::PreferencesGroup::builder()
            .title(gettext("Sent Privately"))
            .description(gettext(
                "Only Ari's maintainers can see these, and they're deleted after 90 days.",
            ))
            .build();
        let staged = self.staged.borrow();
        let note = text_of(&self.private_note).trim().to_string();
        for attachment in staged.iter() {
            private.add(
                &adw::ActionRow::builder()
                    .title(label(attachment.kind))
                    .subtitle(size(attachment.bytes()))
                    .css_classes(["property"])
                    .build(),
            );
        }
        if !note.is_empty() {
            private.add(
                &adw::ActionRow::builder()
                    .title(gettext("Your Private Note"))
                    .subtitle(glib::markup_escape_text(&note))
                    .subtitle_lines(0)
                    .css_classes(["property"])
                    .build(),
            );
        }
        if staged.is_empty() && note.is_empty() {
            private.add(
                &adw::ActionRow::builder()
                    .title(gettext("Nothing private is being sent."))
                    .build(),
            );
        } else if !staged.is_empty() {
            let total: u64 = staged.iter().map(Attachment::bytes).sum();
            private.add(
                &adw::ActionRow::builder()
                    .title(gettext("Upload"))
                    .subtitle(size(total))
                    .css_classes(["property"])
                    .build(),
            );
        }
        content.add(&private);

        let error = gtk4::Label::builder()
            .wrap(true)
            .visible(false)
            .css_classes(["error"])
            .build();
        let send = pill(&gettext("Send Report"), true);
        let spinner = adw::Spinner::builder().visible(false).build();
        let actions = adw::PreferencesGroup::new();
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .build();
        column.append(&error);
        column.append(&send);
        column.append(&spinner);
        actions.add(&column);
        content.add(&actions);
        send.connect_clicked(glib::clone!(
            #[weak(rename_to = form)]
            self,
            #[weak]
            error,
            #[weak]
            spinner,
            move |send| form.send(send, &spinner, &error)
        ));

        page(&gettext("Before You Send"), &content)
    }

    fn report(&self) -> BugReport {
        let note = text_of(&self.private_note).trim().to_string();
        BugReport {
            install_id: super::install_id(&self.ari.settings),
            platform: Platform::Linux,
            description: text_of(&self.description).trim().to_string(),
            private_note: Some(note).filter(|n| !n.is_empty()),
            stack_trace: self.stack_trace.clone(),
            app: self.facts.app.clone(),
            setup: self.facts.setup.clone(),
            device: self.facts.device.clone(),
            skills: self.facts.skills.clone(),
            attachments: self.staged.borrow().clone(),
        }
    }

    fn send(self: &Rc<Self>, button: &gtk4::Button, spinner: &adw::Spinner, error: &gtk4::Label) {
        let report = self.report();
        button.set_sensitive(false);
        spinner.set_visible(true);
        error.set_visible(false);
        let form = self.clone();
        let (button, spinner, error) = (button.clone(), spinner.clone(), error.clone());
        glib::spawn_future_local(async move {
            let description = report.description.clone();
            let outcome = gio::spawn_blocking(move || send::send(&report))
                .await
                .unwrap_or_else(|_| SendOutcome::Failed("sending panicked".into()));
            spinner.set_visible(false);
            button.set_sensitive(true);
            match outcome {
                SendOutcome::Filed(filed) => {
                    bug::clear_staging(&staging_dir());
                    // Kept before the page changes: the delete token exists
                    // nowhere else.
                    let record = FiledReport::new(filed, &description, now_ms());
                    super::filed::remember(&form.ari.settings, record.clone());
                    let sent = form.sent_page(&record);
                    form.pages.replace(&[sent]);
                }
                SendOutcome::Rejected(reason) => {
                    warn!(reason, "the bug report was refused");
                    error.set_label(
                        &gettext("That report wasn't accepted: {reason}. Change it and try again.")
                            .replace("{reason}", &reason),
                    );
                    error.set_visible(true);
                }
                SendOutcome::Failed(reason) => {
                    warn!(reason, "the bug report couldn't be sent");
                    error.set_label(&gettext(
                        "Couldn't reach Ari's server. Check your connection and try again.",
                    ));
                    error.set_visible(true);
                }
            }
        });
    }

    fn sent_page(self: &Rc<Self>, report: &FiledReport) -> adw::NavigationPage {
        let open = pill(&gettext("Open on GitHub"), true);
        let url = report.issue_url.clone();
        open.connect_clicked(move |button| {
            let window = button.root().and_downcast::<gtk4::Window>();
            gtk4::UriLauncher::new(&url).launch(
                window.as_ref(),
                gio::Cancellable::NONE,
                |result| {
                    if let Err(error) = result {
                        warn!(%error, "couldn't open the bug report's issue");
                    }
                },
            );
        });
        let done = pill(&gettext("Done"), false);
        done.connect_clicked(glib::clone!(
            #[weak(rename_to = dialog)]
            self.dialog,
            move |_| {
                dialog.close();
            }
        ));
        let note = gtk4::Label::builder()
            .label(gettext(
                "Your diagnostic files are stored privately and deleted automatically after 90 days. To remove them sooner, or to find this report again, go to Settings, Debug, My Reports.",
            ))
            .wrap(true)
            .justify(gtk4::Justification::Center)
            .css_classes(["dim-label"])
            .build();
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .build();
        column.append(&open);
        column.append(&done);
        column.append(&note);
        let status = adw::StatusPage::builder()
            .icon_name("emblem-ok-symbolic")
            .title(gettext("Thanks, That Helps"))
            .description(
                gettext("Your report is on GitHub as issue #{number}. You can follow it there without an account.")
                    .replace("{number}", &report.issue_number.to_string()),
            )
            .child(&adw::Clamp::builder().maximum_size(420).child(&column).build())
            .build();
        page(&gettext("Report Sent"), &status)
    }
}
