//! Tuning the wake word's sensitivity, a page in Settings
//! ([`ari_desktop_core::tuning`]).

use std::rc::Rc;

use ari_desktop_core::ari::Ari;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::tuning::{Shown, TAKES, Tuning};
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;

struct Page {
    tuning: Rc<Tuning>,
    intro: gtk4::Box,
    stage: gtk4::Box,
    caption: gtk4::Label,
    prompt: gtk4::Label,
    count: gtk4::Label,
    level: gtk4::LevelBar,
    scoring: gtk4::ProgressBar,
    result: gtk4::Box,
    result_detail: gtk4::Label,
    overlapping: gtk4::Label,
    problem: gtk4::Label,
    start: gtk4::Button,
}

pub fn page(ari: &Rc<Ari>) -> adw::NavigationPage {
    let wrapped = |text: &str| {
        gtk4::Label::builder()
            .label(text)
            .wrap(true)
            .xalign(0.0)
            .build()
    };
    let intro = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    intro.append(&wrapped(&gettext(
        "Ari will ask you to say a few things: sometimes the wake phrase, sometimes not. The ones that aren't the wake phrase are the important half: they show Ari what to ignore. Do it once for everyone who uses this computer.",
    )));
    let advice = wrapped(&gettext(
        "Somewhere reasonably quiet. A dishwasher or people talking in the next room is fine; music playing in this one is not.",
    ));
    advice.add_css_class("dim-label");
    intro.append(&advice);

    let caption = gtk4::Label::builder().css_classes(["dim-label"]).build();
    let prompt = gtk4::Label::builder()
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .css_classes(["title-1"])
        .build();
    let count = gtk4::Label::builder().css_classes(["dim-label"]).build();
    let level = gtk4::LevelBar::builder()
        .min_value(0.0)
        .max_value(1.0)
        .build();
    let scoring = gtk4::ProgressBar::builder().visible(false).build();
    let stage = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .visible(false)
        .build();
    for widget in [
        caption.upcast_ref::<gtk4::Widget>(),
        prompt.upcast_ref(),
        count.upcast_ref(),
        level.upcast_ref(),
        scoring.upcast_ref(),
    ] {
        stage.append(widget);
    }

    let result_title = gtk4::Label::builder()
        .label(gettext("Sensitivity tuned for this computer"))
        .xalign(0.0)
        .css_classes(["heading"])
        .build();
    let result_detail = wrapped("");
    let overlapping = wrapped(&gettext(
        "Ari can't reliably tell your wake phrase from ordinary speech. It has set the strictest sensitivity it can justify, but this is a limit of the wake word itself, not the setting.",
    ));
    overlapping.add_css_class("warning");
    let result = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(6)
        .visible(false)
        .build();
    result.append(&result_title);
    result.append(&result_detail);
    result.append(&overlapping);

    let problem = wrapped("");
    problem.add_css_class("error");
    problem.set_visible(false);
    let start = gtk4::Button::builder()
        .label(gettext("Start"))
        .halign(gtk4::Align::Center)
        .css_classes(["pill", "suggested-action"])
        .build();

    let content = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(24)
        .margin_top(24)
        .margin_bottom(24)
        .margin_start(12)
        .margin_end(12)
        .build();
    for widget in [
        intro.upcast_ref::<gtk4::Widget>(),
        stage.upcast_ref(),
        result.upcast_ref(),
        problem.upcast_ref(),
        start.upcast_ref(),
    ] {
        content.append(widget);
    }
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(
        &gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(560)
                    .child(&content)
                    .build(),
            )
            .build(),
    ));
    let navigation = adw::NavigationPage::builder()
        .title(gettext("Tune Sensitivity"))
        .child(&toolbar)
        .build();

    let page = Rc::new(Page {
        tuning: Tuning::new(ari),
        intro,
        stage,
        caption,
        prompt,
        count,
        level,
        scoring,
        result,
        result_detail,
        overlapping,
        problem,
        start: start.clone(),
    });
    start.connect_clicked(glib::clone!(
        #[weak]
        page,
        move |_| page.begin()
    ));
    // Leaving the page stops a session under way. The page holds its state
    // through this handler, so the state goes, stopping one too, when the
    // page does.
    navigation.connect_hidden(move |_| page.tuning.end());
    navigation
}

impl Page {
    fn begin(self: &Rc<Self>) {
        self.problem.set_visible(false);
        let page = Rc::downgrade(self);
        let begun = self.tuning.begin(move |shown| {
            if let Some(page) = page.upgrade() {
                page.show(shown);
            }
        });
        if let Err(problem) = begun {
            self.show_problem(&problem);
            return;
        }
        self.intro.set_visible(false);
        self.result.set_visible(false);
        self.start.set_visible(false);
        self.stage.set_visible(true);
        self.level.set_visible(true);
        self.scoring.set_visible(false);
        self.prompt.set_visible(false);
        self.count.set_label("");
        self.caption.set_label(&gettext("Listening to the room…"));
    }

    fn show(&self, shown: Shown) {
        match shown {
            Shown::RunIn { seconds_left } => self
                .caption
                .set_label(&gettext("Starting in {}").replace("{}", &seconds_left.to_string())),
            Shown::Take { at, now, prompt } => {
                self.caption.set_label(&if now {
                    gettext("Say it now")
                } else {
                    gettext("Get ready to say…")
                });
                self.prompt.set_label(prompt);
                self.prompt.set_visible(true);
                self.count.set_label(
                    &gettext("{} of {}")
                        .replacen("{}", &(at + 1).to_string(), 1)
                        .replacen("{}", &TAKES.to_string(), 1),
                );
            }
            Shown::Level(level) => self.level.set_value(f64::from(level)),
            Shown::Recorded => {
                self.caption.set_label(&gettext("Working it out…"));
                self.prompt.set_visible(false);
                self.count.set_label("");
                self.level.set_visible(false);
                self.scoring.set_fraction(0.0);
                self.scoring.set_visible(true);
            }
            Shown::Scoring { done } => self.scoring.set_fraction(done as f64 / TAKES as f64),
            Shown::Tuned(tuned) => {
                if let Some(tuned) = tuned {
                    self.result_detail.set_label(&tuned.detail);
                    self.overlapping.set_visible(tuned.overlapping);
                    self.result.set_visible(true);
                }
                self.idle();
                self.start.set_label(&gettext("Add Someone Else"));
            }
            Shown::Failed(problem) => {
                self.idle();
                if let Some(problem) = problem {
                    self.show_problem(&problem);
                }
            }
        }
    }

    fn idle(&self) {
        self.stage.set_visible(false);
        self.intro.set_visible(true);
        self.start.set_visible(true);
    }

    fn show_problem(&self, text: &str) {
        self.problem.set_label(text);
        self.problem.set_visible(true);
    }
}
