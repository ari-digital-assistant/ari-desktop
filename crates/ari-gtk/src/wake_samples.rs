//! Recording people saying the wake phrase, a page off Settings, Debug
//! ([`ari_desktop_core::wake_samples`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::i18n::{gettext, ngettext};
use ari_desktop_core::wake_samples::{
    self, Recorder, SampleBackground, SampleDistance, SampleProgress, SampleSegment, Shown, Stored,
    background_label, distance_label, elapsed,
};
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

struct Page {
    recorder: Rc<Recorder>,
    /// The set: whose voice, and the phrase.
    name: adw::EntryRow,
    phrase: adw::EntryRow,
    start_set: adw::ButtonRow,
    set_row: adw::ActionRow,
    segments_this_set: Cell<u32>,
    /// Where the segment is recorded.
    conditions: gtk4::Box,
    room: adw::EntryRow,
    distance: RefCell<Option<SampleDistance>>,
    background: RefCell<Option<SampleBackground>>,
    distance_checks: Vec<gtk4::CheckButton>,
    background_checks: Vec<gtk4::CheckButton>,
    /// Recording.
    recording: adw::PreferencesGroup,
    countdown: adw::SwitchRow,
    record: adw::ButtonRow,
    stage: gtk4::Box,
    big: gtk4::Label,
    level: gtk4::LevelBar,
    takes: gtk4::Label,
    loudness: gtk4::Label,
    too_quiet: gtk4::Label,
    hint: gtk4::Label,
    mark: gtk4::Button,
    mark_hint: gtk4::Label,
    stop: gtk4::Button,
    problem: gtk4::Label,
    /// What's been recorded.
    stored: adw::PreferencesGroup,
    stored_rows: RefCell<Vec<adw::ActionRow>>,
}

pub fn page(ari: &Rc<Ari>) -> adw::NavigationPage {
    let prefs = adw::PreferencesPage::new();

    let set = adw::PreferencesGroup::builder()
        .description(gettext(
            "Name the set, say where you are, then record one stretch per spot. Say the phrase several times at your normal speaking volume, pausing between each. Don't shout, and stay away from the keyboard until you're done.",
        ))
        .build();
    let name = adw::EntryRow::builder()
        .title(gettext("Whose Voice"))
        .build();
    let phrase = adw::EntryRow::builder()
        .title(gettext("Phrase Being Recorded"))
        .text(ari.wake_model().display_name)
        .build();
    let start_set = adw::ButtonRow::builder()
        .title(gettext("Start Set"))
        .css_classes(["suggested-action"])
        .sensitive(false)
        .build();
    let end_set = gtk4::Button::builder()
        .label(gettext("End Set"))
        .valign(gtk4::Align::Center)
        .build();
    let set_row = adw::ActionRow::builder().visible(false).build();
    set_row.add_suffix(&end_set);
    set.add(&name);
    set.add(&phrase);
    set.add(&start_set);
    set.add(&set_row);
    prefs.add(&set);

    let room = adw::EntryRow::builder().title(gettext("Room")).build();
    let room_group = adw::PreferencesGroup::new();
    room_group.add(&room);
    let distance_group = adw::PreferencesGroup::builder()
        .title(gettext("How Far from the Computer"))
        .build();
    let distance_checks = radio_rows(&distance_group, SampleDistance::ALL.map(distance_label));
    let background_group = adw::PreferencesGroup::builder()
        .title(gettext("Background Noise"))
        .build();
    let background_checks = radio_rows(
        &background_group,
        SampleBackground::ALL.map(background_label),
    );
    let conditions = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(24)
        .visible(false)
        .build();
    conditions.append(&room_group);
    conditions.append(&distance_group);
    conditions.append(&background_group);
    let conditions_group = adw::PreferencesGroup::new();
    conditions_group.add(&conditions);
    prefs.add(&conditions_group);

    let recording = adw::PreferencesGroup::builder().visible(false).build();
    let countdown = adw::SwitchRow::builder()
        .title(gettext("Count Down Before Recording Starts"))
        .subtitle(gettext("Ten seconds to get into position."))
        .build();
    let record = adw::ButtonRow::builder()
        .title(gettext("Record a Segment"))
        .css_classes(["suggested-action"])
        .build();
    recording.add(&countdown);
    recording.add(&record);

    let wrapped = |text: &str, classes: &[&str]| {
        gtk4::Label::builder()
            .label(text)
            .wrap(true)
            .xalign(0.0)
            .css_classes(classes.to_vec())
            .build()
    };
    let big = gtk4::Label::builder().css_classes(["title-1"]).build();
    let level = gtk4::LevelBar::builder()
        .min_value(0.0)
        .max_value(1.0)
        .height_request(16)
        .build();
    let takes = wrapped("", &[]);
    let loudness = wrapped("", &[]);
    let too_quiet = wrapped(
        &gettext(
            "Too quiet to be worth keeping. Move closer to the computer, or turn the noise up.",
        ),
        &["error"],
    );
    let hint = wrapped(
        &gettext("Say the phrase, pause, say it again. The bar moves when Ari can hear you."),
        &["dim-label"],
    );
    let mark = gtk4::Button::builder().css_classes(["pill"]).build();
    let mark_hint = wrapped(
        &gettext(
            "Optional. Press this just after each time you say the phrase, and the recording will say exactly how many takes it holds.",
        ),
        &["dim-label"],
    );
    let stop = gtk4::Button::builder()
        .css_classes(["pill", "suggested-action"])
        .build();
    let stage = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .visible(false)
        .build();
    for widget in [
        big.upcast_ref::<gtk4::Widget>(),
        level.upcast_ref(),
        takes.upcast_ref(),
        loudness.upcast_ref(),
        too_quiet.upcast_ref(),
        hint.upcast_ref(),
        mark.upcast_ref(),
        mark_hint.upcast_ref(),
        stop.upcast_ref(),
    ] {
        stage.append(widget);
    }
    recording.add(&stage);
    let problem = wrapped("", &["error"]);
    problem.set_visible(false);
    recording.add(&problem);
    prefs.add(&recording);

    let stored = adw::PreferencesGroup::builder().visible(false).build();
    let open = gtk4::Button::builder()
        .icon_name("folder-open-symbolic")
        .tooltip_text(gettext("Open Folder"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let delete = gtk4::Button::builder()
        .icon_name("user-trash-symbolic")
        .tooltip_text(gettext("Delete All"))
        .valign(gtk4::Align::Center)
        .css_classes(["flat"])
        .build();
    let header = gtk4::Box::builder().spacing(6).build();
    header.append(&open);
    header.append(&delete);
    stored.set_header_suffix(Some(&header));
    prefs.add(&stored);

    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&prefs));
    let navigation = adw::NavigationPage::builder()
        .title(gettext("Wake Word Samples"))
        .child(&toolbar)
        .build();

    let page = Rc::new(Page {
        recorder: Recorder::new(ari),
        name,
        phrase,
        start_set,
        set_row,
        segments_this_set: Cell::new(0),
        conditions,
        room,
        distance: RefCell::default(),
        background: RefCell::default(),
        distance_checks,
        background_checks,
        recording,
        countdown,
        record,
        stage,
        big,
        level,
        takes,
        loudness,
        too_quiet,
        hint,
        mark,
        mark_hint,
        stop,
        problem,
        stored,
        stored_rows: RefCell::default(),
    });
    page.connect(&end_set, &open, &delete);
    page.show_stored();
    page.update_buttons();
    // Leaving the page stops a recording under way, which keeps what it
    // recorded. The page holds its state through this handler.
    navigation.connect_hidden(move |_| page.recorder.end());
    navigation
}

/// A radio row per label in `group`, nothing picked: each condition has to
/// be chosen, not left at a default nobody looked at.
fn radio_rows<const N: usize>(
    group: &adw::PreferencesGroup,
    labels: [String; N],
) -> Vec<gtk4::CheckButton> {
    let mut checks: Vec<gtk4::CheckButton> = Vec::with_capacity(N);
    for label in labels {
        let check = gtk4::CheckButton::builder()
            .valign(gtk4::Align::Center)
            .build();
        if let Some(first) = checks.first() {
            check.set_group(Some(first));
        }
        let row = adw::ActionRow::builder()
            .title(label)
            .activatable_widget(&check)
            .build();
        row.add_prefix(&check);
        group.add(&row);
        checks.push(check);
    }
    checks
}

impl Page {
    fn connect(
        self: &Rc<Self>,
        end_set: &gtk4::Button,
        open: &gtk4::Button,
        delete: &gtk4::Button,
    ) {
        let weak = Rc::downgrade(self);
        let on = move |run: fn(&Rc<Page>)| {
            let weak = weak.clone();
            move || {
                if let Some(page) = weak.upgrade() {
                    run(&page);
                }
            }
        };
        for entry in [&self.name, &self.phrase, &self.room] {
            let changed = on(|page| page.update_buttons());
            entry.connect_changed(move |_| changed());
        }
        let start = on(|page| page.start_set());
        self.start_set.connect_activated(move |_| start());
        let end = on(|page| page.end_set());
        end_set.connect_clicked(move |_| end());
        for (index, check) in self.distance_checks.iter().enumerate() {
            let weak = Rc::downgrade(self);
            check.connect_toggled(move |check| {
                if let Some(page) = weak.upgrade().filter(|_| check.is_active()) {
                    *page.distance.borrow_mut() = Some(SampleDistance::ALL[index]);
                    page.update_buttons();
                }
            });
        }
        for (index, check) in self.background_checks.iter().enumerate() {
            let weak = Rc::downgrade(self);
            check.connect_toggled(move |check| {
                if let Some(page) = weak.upgrade().filter(|_| check.is_active()) {
                    *page.background.borrow_mut() = Some(SampleBackground::ALL[index]);
                    page.update_buttons();
                }
            });
        }
        let record = on(|page| page.begin());
        self.record.connect_activated(move |_| record());
        let mark = on(|page| page.recorder.mark());
        self.mark.connect_clicked(move |_| mark());
        let stop = on(|page| page.recorder.end());
        self.stop.connect_clicked(move |_| stop());
        open.connect_clicked(|button| {
            gtk4::FileLauncher::new(Some(&gio::File::for_path(wake_samples::dir()))).launch(
                button.root().and_downcast_ref::<gtk4::Window>(),
                gio::Cancellable::NONE,
                |result| {
                    if let Err(error) = result {
                        warn!(%error, "couldn't open the wake samples folder");
                    }
                },
            );
        });
        let weak = Rc::downgrade(self);
        delete.connect_clicked(move |button| {
            let confirm = adw::AlertDialog::builder()
                .heading(gettext("Delete All Samples?"))
                .body(gettext(
                    "The wake word samples recorded on this computer are deleted.",
                ))
                .close_response("cancel")
                .default_response("cancel")
                .build();
            confirm.add_responses(&[
                ("cancel", &gettext("Cancel")),
                ("delete", &gettext("Delete")),
            ]);
            confirm.set_response_appearance("delete", adw::ResponseAppearance::Destructive);
            let weak = weak.clone();
            confirm.connect_response(Some("delete"), move |_, _| {
                if let Err(error) = wake_samples::delete_all() {
                    warn!(%error, "couldn't delete the wake samples");
                }
                if let Some(page) = weak.upgrade() {
                    page.segments_this_set.set(0);
                    page.show_set();
                    page.show_stored();
                }
            });
            confirm.present(Some(button));
        });
    }

    fn update_buttons(&self) {
        let filled = |entry: &adw::EntryRow| !entry.text().trim().is_empty();
        self.start_set
            .set_sensitive(filled(&self.name) && filled(&self.phrase));
        let ready = filled(&self.room)
            && self.distance.borrow().is_some()
            && self.background.borrow().is_some();
        self.record.set_sensitive(ready && !self.recorder.busy());
        self.recording.set_description(
            (!ready)
                .then(|| gettext("Fill in the room, the distance and the background noise first."))
                .as_deref(),
        );
    }

    fn start_set(&self) {
        self.segments_this_set.set(0);
        for row in [
            self.name.upcast_ref::<gtk4::Widget>(),
            self.phrase.upcast_ref(),
            self.start_set.upcast_ref(),
        ] {
            row.set_visible(false);
        }
        self.set_row.set_visible(true);
        self.conditions.set_visible(true);
        self.recording.set_visible(true);
        self.show_set();
    }

    fn show_set(&self) {
        self.set_row
            .set_title(&glib::markup_escape_text(self.name.text().trim()));
        // Translators: {phrase} is the wake phrase being recorded, {n} how
        // many recordings the set has so far.
        let subtitle = ngettext(
            "{phrase} · {n} segment recorded",
            "{phrase} · {n} segments recorded",
            self.segments_this_set.get(),
        )
        .replace("{phrase}", self.phrase.text().trim())
        .replace("{n}", &self.segments_this_set.get().to_string());
        self.set_row
            .set_subtitle(&glib::markup_escape_text(&subtitle));
    }

    /// Back to naming a set. The phrase and the countdown stay, as they're
    /// how this household records, not part of the set.
    fn end_set(&self) {
        if self.recorder.busy() {
            return;
        }
        self.name.set_text("");
        self.room.set_text("");
        *self.distance.borrow_mut() = None;
        *self.background.borrow_mut() = None;
        for check in self.distance_checks.iter().chain(&self.background_checks) {
            check.set_active(false);
        }
        for row in [
            self.name.upcast_ref::<gtk4::Widget>(),
            self.phrase.upcast_ref(),
            self.start_set.upcast_ref(),
        ] {
            row.set_visible(true);
        }
        self.set_row.set_visible(false);
        self.conditions.set_visible(false);
        self.recording.set_visible(false);
        self.problem.set_visible(false);
        self.update_buttons();
    }

    fn segment(&self) -> Option<SampleSegment> {
        Some(SampleSegment {
            set_name: self.name.text().trim().to_string(),
            phrase: self.phrase.text().trim().to_string(),
            room: self.room.text().trim().to_string(),
            distance: (*self.distance.borrow())?,
            background: (*self.background.borrow())?,
        })
    }

    fn begin(self: &Rc<Self>) {
        let Some(segment) = self.segment().filter(|_| !self.recorder.busy()) else {
            return;
        };
        self.problem.set_visible(false);
        let page = Rc::downgrade(self);
        let begun = self
            .recorder
            .begin(segment, self.countdown.is_active(), move |shown| {
                let Some(page) = page.upgrade() else { return };
                match shown {
                    Shown::Progress(progress) => page.show(progress),
                    Shown::Saved(saved) => {
                        if saved {
                            page.segments_this_set.set(page.segments_this_set.get() + 1);
                        }
                        page.idle();
                    }
                    Shown::Silent(problem) => {
                        page.idle();
                        page.show_problem(&problem);
                    }
                }
            });
        if let Err(problem) = begun {
            self.show_problem(&problem);
            return;
        }
        self.set_editable(false);
        self.countdown.set_visible(false);
        self.record.set_visible(false);
        self.stage.set_visible(true);
        self.show(SampleProgress::CountingDown {
            seconds_left: 0,
            level: 0.0,
        });
    }

    fn show(&self, progress: SampleProgress) {
        match progress {
            SampleProgress::CountingDown {
                seconds_left,
                level,
            } => {
                self.big.set_label(
                    &gettext("Get into position… {}").replace("{}", &seconds_left.to_string()),
                );
                self.big.set_visible(seconds_left > 0);
                self.level.set_value(f64::from(level));
                for widget in [
                    self.takes.upcast_ref::<gtk4::Widget>(),
                    self.loudness.upcast_ref(),
                    self.too_quiet.upcast_ref(),
                    self.hint.upcast_ref(),
                    self.mark.upcast_ref(),
                    self.mark_hint.upcast_ref(),
                ] {
                    widget.set_visible(false);
                }
                self.stop.set_label(&gettext("Cancel"));
            }
            SampleProgress::Recording {
                elapsed_ms,
                level,
                takes,
                marks,
                loud_percent,
                too_quiet,
            } => {
                self.big.set_label(&elapsed(elapsed_ms));
                self.big.set_visible(true);
                self.level.set_value(f64::from(level));
                // Translators: a rough live count of the phrases heard, for
                // reassurance only.
                self.takes
                    .set_label(&gettext("Takes heard: {}").replace("{}", &takes.to_string()));
                self.loudness.set_label(
                    &gettext("Sound at speaking level: {}%")
                        .replace("{}", &loud_percent.to_string()),
                );
                self.too_quiet.set_visible(too_quiet);
                self.mark
                    .set_label(&gettext("Mark a Take ({})").replace("{}", &marks.to_string()));
                for widget in [
                    self.takes.upcast_ref::<gtk4::Widget>(),
                    self.loudness.upcast_ref(),
                    self.hint.upcast_ref(),
                    self.mark.upcast_ref(),
                    self.mark_hint.upcast_ref(),
                ] {
                    widget.set_visible(true);
                }
                self.stop.set_label(&gettext("Stop and Save"));
            }
        }
    }

    /// A recording is over: back to recording another.
    fn idle(&self) {
        self.stage.set_visible(false);
        self.countdown.set_visible(true);
        self.record.set_visible(true);
        self.set_editable(true);
        self.show_set();
        self.show_stored();
        self.update_buttons();
    }

    fn set_editable(&self, editable: bool) {
        self.room.set_sensitive(editable);
        for check in self.distance_checks.iter().chain(&self.background_checks) {
            check.set_sensitive(editable);
        }
        self.set_row.set_sensitive(editable);
    }

    fn show_problem(&self, text: &str) {
        self.problem.set_label(text);
        self.problem.set_visible(true);
    }

    fn show_stored(&self) {
        for row in self.stored_rows.borrow_mut().drain(..) {
            self.stored.remove(&row);
        }
        let samples = wake_samples::stored();
        let n = samples.len() as u32;
        self.stored
            .set_title(&ngettext("{} Recording", "{} Recordings", n).replace("{}", &n.to_string()));
        self.stored.set_visible(n > 0);
        for sample in &samples {
            let row = stored_row(sample);
            self.stored.add(&row);
            self.stored_rows.borrow_mut().push(row);
        }
    }
}

fn stored_row(sample: &Stored) -> adw::ActionRow {
    let row = adw::ActionRow::builder()
        .title(glib::markup_escape_text(&sample.title))
        .subtitle(glib::markup_escape_text(&sample.details))
        .build();
    row.add_suffix(
        &gtk4::Label::builder()
            .label(&sample.length)
            .css_classes(["dim-label", "numeric"])
            .build(),
    );
    row
}
