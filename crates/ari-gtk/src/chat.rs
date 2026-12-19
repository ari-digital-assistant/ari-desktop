//! The Conversation page: the messages, and the composer to type to Ari.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;

use ari_engine::welcome::{DayPart, Face, Suggestion, Welcome};
use tokio::sync::watch;

use crate::APP_ID;
use crate::ari::Download;
use crate::conversation::{Attachment, Input, Message};
use crate::markdown;

/// A card drawn as it is now, by its id, or None once it has gone.
pub type CardWidget = Box<dyn Fn(&str) -> Option<gtk4::Widget>>;

/// Where the conversation sends the user besides Ari.
pub struct Offers {
    /// Ask for the empty conversation's welcome, which comes back through
    /// [`ChatPage::show_welcome`].
    pub welcome: Rc<dyn Fn()>,
    pub browse_skills: Rc<dyn Fn()>,
    pub browse_assistants: Rc<dyn Fn()>,
    /// Ari's typed commands, described in the language it speaks now.
    pub commands: Rc<dyn Fn() -> Vec<Command>>,
    /// Say a message's words in Ari's voice, cutting off what's playing.
    pub read_aloud: Rc<dyn Fn(&str)>,
}

/// A message's words as they are now, for its menu: as shown, and as the
/// assistant wrote them, if it did.
type Words = Rc<RefCell<HashMap<u64, (String, Option<String>)>>>;

/// One of Ari's typed commands, as the composer lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// What follows the `/`.
    pub name: &'static str,
    pub description: &'static str,
    /// Whether words go after it ("/remember I like tea").
    pub takes_argument: bool,
}

/// How the conversation draws what shows under an answer.
pub struct Attachments {
    pub card: CardWidget,
    /// Show a skill from the store.
    pub open_skill: Rc<dyn Fn(&str)>,
}

pub struct ChatPage {
    pub root: gtk4::Box,
    /// What shows before anything is said: a greeting and things to ask.
    empty: gtk4::Box,
    send: Rc<dyn Fn(String)>,
    offers: Offers,
    /// The reminder to install the cloud assistant picked in first run.
    cloud: gtk4::Box,
    /// The downloads under way, each with its bar.
    downloads: gtk4::Box,
    download_rows: gtk4::Box,
    messages: gtk4::Box,
    /// Each message's box, whose content is drawn again when it changes.
    contents: RefCell<HashMap<u64, gtk4::Box>>,
    words: Words,
    drawer: Drawer,
    history: RefCell<History>,
    /// The row under the messages saying what Ari is doing.
    thinking: gtk4::Box,
    status: gtk4::Label,
    /// What Ari has heard so far, while it listens.
    listening: RefCell<Option<String>>,
    /// A typed turn is waiting on the engine.
    waiting: Cell<bool>,
    composer: gtk4::Box,
    entry: gtk4::Entry,
    button: gtk4::Button,
    /// A voice turn is under way.
    talking: Rc<Cell<bool>>,
    /// What the field held when a dictation began, the words heard going
    /// after it; None when there's no dictation.
    dictating: RefCell<Option<String>>,
    /// Keep the newest message in view: true until the user scrolls up.
    follow: Rc<Cell<bool>>,
}

impl ChatPage {
    /// `send` gets what the user typed, trimmed and never empty; `talk`
    /// starts a voice turn, or stops the one under way; `dictate` starts or
    /// stops typing what the user says into the field.
    pub fn new(
        send: impl Fn(String) + 'static,
        talk: impl Fn() + 'static,
        dictate: impl Fn() + 'static,
        attachments: Attachments,
        offers: Offers,
    ) -> Rc<Self> {
        let send: Rc<dyn Fn(String)> = Rc::new(send);
        let empty = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(18)
            .margin_top(64)
            .build();
        // On each showing, so it's up to date with the skills and the time.
        empty.connect_map(glib::clone!(
            #[strong(rename_to = welcome)]
            offers.welcome,
            move |_| welcome()
        ));
        let messages = gtk4::Box::new(gtk4::Orientation::Vertical, 20);
        let thinking = gtk4::Box::builder().spacing(12).visible(false).build();
        thinking.append(&avatar());
        let status = gtk4::Label::builder()
            .label(gettext("Thinking…"))
            .wrap(true)
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build();
        thinking.append(&status);
        let column = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(20)
            .margin_top(28)
            .margin_bottom(16)
            .margin_start(24)
            .margin_end(24)
            .build();
        column.append(&empty);
        column.append(&messages);
        column.append(&thinking);
        let scroller = gtk4::ScrolledWindow::builder()
            .hscrollbar_policy(gtk4::PolicyType::Never)
            .vexpand(true)
            .child(
                &adw::Clamp::builder()
                    .maximum_size(760)
                    .child(&column)
                    .build(),
            )
            .build();

        let follow = Rc::new(Cell::new(true));
        // The height the view last followed to. A move away from the bottom
        // with the height unchanged is the user scrolling up; one that comes
        // with a new height is the conversation growing, which mustn't stop
        // the following.
        let followed = Rc::new(Cell::new(0.0));
        let adjustment = scroller.vadjustment();
        adjustment.connect_value_changed(glib::clone!(
            #[strong]
            follow,
            #[strong]
            followed,
            move |a| {
                if a.value() >= a.upper() - a.page_size() - 1.0 {
                    follow.set(true);
                } else if a.upper() == followed.get() {
                    follow.set(false);
                }
            }
        ));
        // The height changes while GTK lays the view out, and a scroll made
        // then isn't drawn until something lays it out again: a spoken turn's
        // words and answer, which arrive together, would wait for the user
        // to scroll. So the scroll waits for the layout to finish.
        let stick = glib::clone!(
            #[strong]
            follow,
            move |a: &gtk4::Adjustment| {
                followed.set(a.upper());
                if follow.get() {
                    let a = a.clone();
                    glib::idle_add_local_once(move || a.set_value(a.upper() - a.page_size()));
                }
            }
        );
        adjustment.connect_upper_notify(stick.clone());
        adjustment.connect_page_size_notify(stick);

        let talking = Rc::new(Cell::new(false));
        let (composer, entry, button) = composer(talking.clone());
        let cloud = cloud_reminder(offers.browse_assistants.clone());
        let (downloads, download_rows) = downloads();
        let notices = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(12)
            .build();
        notices.append(&cloud);
        notices.append(&downloads);
        let root = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
        root.append(
            &adw::Clamp::builder()
                .maximum_size(760)
                .margin_top(12)
                .margin_start(24)
                .margin_end(24)
                .child(&notices)
                .build(),
        );
        root.append(&scroller);
        root.append(
            &adw::Clamp::builder()
                .maximum_size(760)
                .margin_top(8)
                .margin_bottom(18)
                .margin_start(24)
                .margin_end(24)
                .child(&composer)
                .build(),
        );

        let page = Rc::new(Self {
            root,
            empty,
            send: send.clone(),
            offers,
            cloud,
            downloads,
            download_rows,
            messages,
            contents: RefCell::default(),
            words: Words::default(),
            drawer: Drawer::new(attachments),
            history: RefCell::default(),
            thinking,
            status,
            listening: RefCell::default(),
            waiting: Cell::new(false),
            composer,
            entry: entry.clone(),
            button: button.clone(),
            talking,
            dictating: RefCell::default(),
            follow,
        });
        let send = Rc::new(move |entry: &gtk4::Entry| {
            let text = entry.text().trim().to_string();
            if !text.is_empty() {
                entry.set_text("");
                send(text);
            }
        });
        entry.connect_activate(glib::clone!(
            #[strong]
            send,
            move |entry| send(entry)
        ));
        entry.connect_icon_press(move |_, position| {
            if position == gtk4::EntryIconPosition::Secondary {
                dictate();
            }
        });
        button.connect_clicked(glib::clone!(
            #[weak]
            entry,
            #[strong]
            send,
            move |_| {
                if entry.text().trim().is_empty() {
                    talk();
                } else {
                    send(&entry);
                }
            }
        ));

        // Typing `/` lists the commands. Taking one that needs words after it
        // fills it in; any other is sent at once.
        let menu = Rc::new(CommandMenu::new(&page.composer));
        let commands = page.offers.commands.clone();
        entry.connect_changed(glib::clone!(
            #[strong]
            menu,
            move |entry| {
                let typed = entry.text();
                if typed.starts_with('/') {
                    menu.follow(&typed, &commands());
                } else {
                    menu.close();
                }
            }
        ));
        let take = Rc::new(glib::clone!(
            #[weak]
            entry,
            #[strong]
            send,
            move |command: Command| {
                if command.takes_argument {
                    entry.set_text(&format!("/{} ", command.name));
                    entry.set_position(-1);
                } else {
                    entry.set_text(&format!("/{}", command.name));
                    send(&entry);
                }
            }
        ));
        let weak_menu = Rc::downgrade(&menu);
        menu.list.connect_row_activated(glib::clone!(
            #[strong]
            take,
            move |_, _| {
                if let Some(command) = weak_menu.upgrade().and_then(|menu| menu.take()) {
                    take(command);
                }
            }
        ));
        page.composer.connect_unmap(glib::clone!(
            #[strong]
            menu,
            move |_| menu.close()
        ));

        // Up and Down step through what was sent before, as in a shell. They
        // never move focus out of the field: past the oldest message, Up
        // would otherwise land in the conversation above. While the commands
        // are listed, they move through those instead.
        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak]
            page,
            #[weak]
            entry,
            #[strong]
            menu,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| {
                use gtk4::gdk::Key;
                if menu.is_open() && modifiers.is_empty() {
                    match key {
                        Key::Up => menu.step(-1),
                        Key::Down => menu.step(1),
                        Key::Return | Key::KP_Enter | Key::Tab => {
                            if let Some(command) = menu.take() {
                                take(command);
                            }
                        }
                        Key::Escape => menu.close(),
                        _ => return glib::Propagation::Proceed,
                    }
                    return glib::Propagation::Stop;
                }
                if !modifiers.is_empty() {
                    return glib::Propagation::Proceed;
                }
                let recalled = match key {
                    gtk4::gdk::Key::Up => page.history.borrow_mut().back(&entry.text()),
                    gtk4::gdk::Key::Down => page.history.borrow_mut().forward(),
                    _ => return glib::Propagation::Proceed,
                };
                if let Some(text) = recalled {
                    entry.set_text(&text);
                    entry.set_position(-1);
                }
                glib::Propagation::Stop
            }
        ));
        entry.add_controller(keys);
        page
    }

    /// Show `messages` in place of everything shown.
    pub fn show(&self, messages: &[Message]) {
        while let Some(child) = self.messages.first_child() {
            self.messages.remove(&child);
        }
        self.contents.borrow_mut().clear();
        self.words.borrow_mut().clear();
        self.drawer.clear();
        self.history.borrow_mut().clear();
        self.follow.set(true);
        for message in messages {
            self.add(message);
        }
        self.show_empty();
    }

    pub fn add(&self, message: &Message) {
        // What the user sends is always brought into view.
        if message.from_user {
            self.follow.set(true);
            self.history.borrow_mut().push(message.text.clone());
        }
        if let Some(from) = &message.handed_from {
            let handed = gtk4::Label::builder()
                // Translators: above a conversation handed to this computer
                // by another of the user's devices; {} is that device's name.
                .label(gettext("From {}").replace("{}", from))
                .css_classes(["dim-label", "caption"])
                .halign(gtk4::Align::Center)
                .build();
            self.messages.append(&handed);
        }
        let content = gtk4::Box::new(gtk4::Orientation::Vertical, 10);
        self.drawer.fill(&content, message);
        self.keep_words(message);
        self.add_menu(&content, message.id, !message.from_user);
        let row: gtk4::Widget = if message.from_user {
            content.add_css_class("user-message");
            let row = gtk4::Box::builder()
                .spacing(8)
                .halign(gtk4::Align::End)
                .build();
            row.append(&content);
            if let Some(input) = message.input {
                row.append(&input_icon(input));
            }
            row.upcast()
        } else {
            let row = gtk4::Box::builder()
                .spacing(12)
                .halign(gtk4::Align::Start)
                .build();
            row.append(&avatar());
            row.append(&content);
            row.upcast()
        };
        self.messages.append(&row);
        self.contents.borrow_mut().insert(message.id, content);
        self.show_empty();
    }

    pub fn replace(&self, message: &Message) {
        if let Some(content) = self.contents.borrow().get(&message.id) {
            self.drawer.fill(content, message);
        }
        self.keep_words(message);
    }

    fn keep_words(&self, message: &Message) {
        self.words
            .borrow_mut()
            .insert(message.id, (message.text.clone(), message.markdown.clone()));
    }

    /// Right-clicking message `id`, or pressing and holding it, opens its
    /// menu: Copy, Copy as Markdown when the assistant wrote some, and on
    /// Ari's, Read Aloud.
    fn add_menu(&self, content: &gtk4::Box, id: u64, from_ari: bool) {
        let actions = gio::SimpleActionGroup::new();
        let words = self.words.clone();
        let read_aloud = self.offers.read_aloud.clone();
        let copy = gio::SimpleAction::new("copy", None);
        copy.connect_activate(glib::clone!(
            #[weak]
            content,
            #[strong]
            words,
            move |_, _| {
                if let Some((text, _)) = words.borrow().get(&id) {
                    content.clipboard().set_text(text);
                }
            }
        ));
        let copy_markdown = gio::SimpleAction::new("copy-markdown", None);
        copy_markdown.connect_activate(glib::clone!(
            #[weak]
            content,
            #[strong]
            words,
            move |_, _| {
                if let Some((_, Some(markdown))) = words.borrow().get(&id) {
                    content.clipboard().set_text(markdown);
                }
            }
        ));
        let read = gio::SimpleAction::new("read-aloud", None);
        read.connect_activate(glib::clone!(
            #[strong]
            words,
            move |_, _| {
                let text = words.borrow().get(&id).map(|(text, _)| text.clone());
                if let Some(text) = text {
                    read_aloud(&text);
                }
            }
        ));
        actions.add_action(&copy);
        actions.add_action(&copy_markdown);
        actions.add_action(&read);
        content.insert_action_group("message", Some(&actions));

        let open = Rc::new(glib::clone!(
            #[weak]
            content,
            move |x: f64, y: f64| {
                let markdown = words
                    .borrow()
                    .get(&id)
                    .is_some_and(|(_, markdown)| markdown.is_some());
                popup_menu(&content, x, y, &message_menu(markdown, from_ari));
            }
        ));
        // Caught on the way down, ahead of the text's own menu of Cut, Copy
        // and Paste, which selectable words would otherwise open.
        let click = gtk4::GestureClick::builder()
            .button(gtk4::gdk::BUTTON_SECONDARY)
            .propagation_phase(gtk4::PropagationPhase::Capture)
            .build();
        click.connect_pressed(glib::clone!(
            #[strong]
            open,
            move |gesture, _, x, y| {
                gesture.set_state(gtk4::EventSequenceState::Claimed);
                open(x, y);
            }
        ));
        content.add_controller(click);
        let hold = gtk4::GestureLongPress::builder()
            .touch_only(true)
            .propagation_phase(gtk4::PropagationPhase::Capture)
            .build();
        hold.connect_pressed(move |gesture, x, y| {
            gesture.set_state(gtk4::EventSequenceState::Claimed);
            open(x, y);
        });
        content.add_controller(hold);
    }

    /// Draw card `id` again wherever it shows, or nothing once it has gone.
    pub fn refresh_card(&self, id: &str) {
        self.drawer.refresh_card(id);
    }

    pub fn set_thinking(&self, thinking: bool) {
        self.waiting.set(thinking);
        if thinking {
            self.composer.add_css_class("thinking");
        } else {
            self.composer.remove_css_class("thinking");
        }
        self.show_status();
    }

    /// Show what Ari has heard so far, or None once it has stopped listening.
    pub fn set_listening(&self, heard: Option<String>) {
        *self.listening.borrow_mut() = heard;
        self.show_status();
    }

    /// A voice turn has started or ended: the mic button stops it meanwhile.
    pub fn set_talking(&self, talking: bool) {
        self.talking.set(talking);
        show_button(&self.button, !self.entry.text().trim().is_empty(), talking);
    }

    /// A dictation has started or ended. What it hears goes after what the
    /// field held when it started, and stays there when it ends.
    pub fn set_dictating(&self, dictating: bool) {
        *self.dictating.borrow_mut() = dictating.then(|| self.entry.text().trim_end().to_string());
        show_dictation(&self.entry, dictating);
        if dictating {
            self.entry.grab_focus();
        }
    }

    /// What the dictation has heard so far, in the field.
    pub fn dictated(&self, words: &str) {
        let Some(before) = self.dictating.borrow().clone() else {
            return;
        };
        let words = words.trim();
        let text = match (before.is_empty(), words.is_empty()) {
            (true, _) => words.to_string(),
            (false, true) => before,
            (false, false) => format!("{before} {words}"),
        };
        self.entry.set_text(&text);
        self.entry.set_position(-1);
    }

    fn show_status(&self) {
        match &*self.listening.borrow() {
            Some(heard) => {
                self.status.set_label(heard);
                self.thinking.set_visible(true);
            }
            None => {
                self.status.set_label(&gettext("Thinking…"));
                self.thinking.set_visible(self.waiting.get());
            }
        }
        self.show_empty();
    }

    /// Whether the empty conversation is on screen.
    pub fn welcome_showing(&self) -> bool {
        self.empty.is_mapped()
    }

    fn show_empty(&self) {
        self.empty
            .set_visible(self.messages.first_child().is_none() && !self.thinking.is_visible());
    }

    /// Draw the empty conversation's `welcome`. Bare, it says so and offers
    /// the skills; ready, it greets the user and offers things to ask.
    pub fn show_welcome(&self, welcome: &Welcome) {
        while let Some(child) = self.empty.first_child() {
            self.empty.remove(&child);
        }
        self.empty.append(
            &gtk4::Image::builder()
                .icon_name(APP_ID)
                .pixel_size(64)
                .build(),
        );
        let (title, line) = match welcome.face {
            // No emoji: many Linux systems have no font to draw one.
            Face::Bare => (
                gettext("Hi, I'm Ari"),
                gettext(
                    "I'm pretty bare-bones right now. Add a few skills and I'll actually be useful.",
                ),
            ),
            Face::Ready => (greeting(welcome), gettext("Ask me anything, or try…")),
        };
        self.empty.append(&centred(&title, "title-1"));
        self.empty.append(&centred(&line, "dim-label"));
        match welcome.face {
            Face::Bare => {
                let browse = gtk4::Button::builder()
                    .label(gettext("Browse Skills"))
                    .halign(gtk4::Align::Center)
                    .css_classes(["pill", "suggested-action"])
                    .build();
                let open = self.offers.browse_skills.clone();
                browse.connect_clicked(move |_| open());
                self.empty.append(&browse);
                self.empty.append(&centred(
                    &gettext("…or just type below. I can chat and answer questions right away."),
                    "dim-label",
                ));
            }
            Face::Ready => {
                let chips = gtk4::FlowBox::builder()
                    .selection_mode(gtk4::SelectionMode::None)
                    .halign(gtk4::Align::Center)
                    .column_spacing(10)
                    .row_spacing(10)
                    .build();
                for suggestion in &welcome.suggestions {
                    let text = match suggestion {
                        Suggestion::RememberName => gettext("Remember my name"),
                        Suggestion::Example(text) => text.clone(),
                    };
                    let chip = gtk4::Button::builder()
                        .label(&text)
                        .css_classes(["pill"])
                        .build();
                    let send = self.send.clone();
                    chip.connect_clicked(move |_| send(text.clone()));
                    chips.append(&chip);
                }
                self.empty.append(&chips);
            }
        }
    }

    /// Remind the user to install the cloud assistant they picked, or not.
    pub fn show_cloud_reminder(&self, shown: bool) {
        self.cloud.set_visible(shown);
    }

    /// Show the download `label` names until it ends.
    pub fn follow_download(&self, label: &str, mut progress: watch::Receiver<Download>) {
        let bar = gtk4::ProgressBar::new();
        let row = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(6)
            .build();
        row.append(
            &gtk4::Label::builder()
                .label(label)
                .xalign(0.0)
                .wrap(true)
                .build(),
        );
        row.append(&bar);
        self.download_rows.append(&row);
        self.downloads.set_visible(true);
        let (downloads, rows) = (self.downloads.clone(), self.download_rows.clone());
        glib::spawn_future_local(async move {
            loop {
                let state = progress.borrow_and_update().clone();
                let Download::Running(done, total) = state else {
                    break;
                };
                if total > 0 {
                    bar.set_fraction((done as f64 / total as f64).clamp(0.0, 1.0));
                }
                if progress.changed().await.is_err() {
                    break;
                }
            }
            rows.remove(&row);
            downloads.set_visible(rows.first_child().is_some());
        });
    }
}

/// The greeting: by name and part of the day once Ari knows the name.
fn greeting(welcome: &Welcome) -> String {
    let Some(name) = &welcome.name else {
        return gettext("Hi, I'm Ari");
    };
    match welcome.day_part {
        // Translators: {} is the user's name.
        DayPart::Morning => gettext("Good morning, {}"),
        // Translators: {} is the user's name.
        DayPart::Afternoon => gettext("Good afternoon, {}"),
        // Translators: {} is the user's name.
        DayPart::Evening => gettext("Good evening, {}"),
    }
    .replace("{}", name)
}

fn centred(text: &str, class: &str) -> gtk4::Label {
    gtk4::Label::builder()
        .label(text)
        .wrap(true)
        .justify(gtk4::Justification::Center)
        .css_classes([class])
        .build()
}

/// A card above the conversation, with a heading.
fn notice(title: &str) -> gtk4::Box {
    let card = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .css_classes(["card", "notice"])
        .visible(false)
        .build();
    card.append(
        &gtk4::Label::builder()
            .label(title)
            .xalign(0.0)
            .wrap(true)
            .css_classes(["heading"])
            .build(),
    );
    card
}

fn cloud_reminder(browse: Rc<dyn Fn()>) -> gtk4::Box {
    let card = notice(&gettext("Choose a Cloud Assistant"));
    card.append(
        &gtk4::Label::builder()
            .label(gettext(
                "You picked a cloud assistant during setup but haven't installed one yet. Install ChatGPT, Claude or Gemini to start using it. Until then, Ari answers only what a skill does.",
            ))
            .xalign(0.0)
            .wrap(true)
            .build(),
    );
    let button = gtk4::Button::builder()
        .label(gettext("Browse Assistants"))
        .halign(gtk4::Align::Start)
        .css_classes(["pill", "suggested-action"])
        .build();
    button.connect_clicked(move |_| browse());
    card.append(&button);
    card
}

/// The card listing the downloads under way, and where their rows go.
fn downloads() -> (gtk4::Box, gtk4::Box) {
    let card = notice(&gettext("Downloading in the Background"));
    let rows = gtk4::Box::builder()
        .orientation(gtk4::Orientation::Vertical)
        .spacing(10)
        .build();
    card.append(&rows);
    (card, rows)
}

/// Beside what the user sent: whether they typed it or said it.
fn input_icon(input: Input) -> gtk4::Image {
    let (icon, what) = match input {
        Input::Typed => ("input-keyboard-symbolic", gettext("Typed message")),
        Input::Spoken => ("audio-input-microphone-symbolic", gettext("Voice message")),
    };
    let image = gtk4::Image::builder()
        .icon_name(icon)
        .pixel_size(16)
        .valign(gtk4::Align::End)
        .tooltip_text(&what)
        .css_classes(["dim-label"])
        .build();
    image.update_property(&[gtk4::accessible::Property::Label(&what)]);
    image
}

/// A message's words, as markdown when the assistant wrote some.
/// Draws a message: its words, then its cards and suggestions, keeping
/// where each card shows so it can be drawn again when it changes. The
/// conversation and the command bar each have one.
pub struct Drawer {
    attachments: Attachments,
    /// Where each card shows, drawn again when it changes.
    card_slots: RefCell<HashMap<String, Vec<glib::WeakRef<gtk4::Box>>>>,
}

impl Drawer {
    pub fn new(attachments: Attachments) -> Self {
        Self {
            attachments,
            card_slots: RefCell::default(),
        }
    }

    /// Forget where cards showed: what showed them is gone.
    pub fn clear(&self) {
        self.card_slots.borrow_mut().clear();
    }

    /// Draw card `id` again wherever it shows, or nothing once it has gone.
    pub fn refresh_card(&self, id: &str) {
        let mut slots = self.card_slots.borrow_mut();
        let Some(shown) = slots.get_mut(id) else {
            return;
        };
        shown.retain(|slot| slot.upgrade().is_some());
        for slot in shown.iter().filter_map(|slot| slot.upgrade()) {
            self.fill_card(&slot, id);
        }
    }

    fn fill_card(&self, slot: &gtk4::Box, id: &str) {
        while let Some(child) = slot.first_child() {
            slot.remove(&child);
        }
        if let Some(card) = (self.attachments.card)(id) {
            slot.append(&card);
        }
    }

    /// Draw `message` into `content`, in place of what it held.
    pub fn fill(&self, content: &gtk4::Box, message: &Message) {
        while let Some(child) = content.first_child() {
            content.remove(&child);
        }
        if !message.text.is_empty() || message.attachments.is_empty() {
            content.append(&words(message));
        }
        for attachment in &message.attachments {
            match attachment {
                Attachment::Card { id } => {
                    let slot = gtk4::Box::builder().halign(gtk4::Align::Start).build();
                    self.fill_card(&slot, id);
                    self.card_slots
                        .borrow_mut()
                        .entry(id.clone())
                        .or_default()
                        .push(slot.downgrade());
                    content.append(&slot);
                }
                Attachment::Suggestion { id, name } => {
                    let button = gtk4::Button::builder()
                        .label(gettext("Get {}").replace("{}", name))
                        .halign(gtk4::Align::Start)
                        .css_classes(["pill", "suggested-action"])
                        .build();
                    let (open, id) = (self.attachments.open_skill.clone(), id.clone());
                    button.connect_clicked(move |_| open(&id));
                    content.append(&button);
                }
            }
        }
    }
}

fn words(message: &Message) -> gtk4::Widget {
    let width = if message.from_user { 56 } else { 72 };
    match &message.markdown {
        Some(markdown) => markdown::widget(markdown, width).upcast(),
        None => gtk4::Label::builder()
            .label(&message.text)
            .wrap(true)
            .wrap_mode(gtk4::pango::WrapMode::WordChar)
            .xalign(0.0)
            .selectable(true)
            .max_width_chars(width)
            .build()
            .upcast(),
    }
}

/// What the user has sent, for Up and Down in the composer.
#[derive(Default)]
struct History {
    sent: Vec<String>,
    /// The message shown in the composer, if it's one from here.
    at: Option<usize>,
    /// What was typed before stepping back, for stepping forward past the end.
    draft: String,
}

impl History {
    fn push(&mut self, text: String) {
        self.sent.push(text);
        self.at = None;
    }

    fn clear(&mut self) {
        *self = Self::default();
    }

    /// The message before the one shown, keeping `typed` for later. None at
    /// the oldest.
    fn back(&mut self, typed: &str) -> Option<String> {
        let at = match self.at {
            None if self.sent.is_empty() => return None,
            None => {
                self.draft = typed.to_string();
                self.sent.len() - 1
            }
            Some(0) => return None,
            Some(at) => at - 1,
        };
        self.at = Some(at);
        Some(self.sent[at].clone())
    }

    /// The message after the one shown, or past the newest what was typed.
    /// None when not stepping through.
    fn forward(&mut self) -> Option<String> {
        let at = self.at?;
        if at + 1 < self.sent.len() {
            self.at = Some(at + 1);
            return Some(self.sent[at + 1].clone());
        }
        self.at = None;
        Some(std::mem::take(&mut self.draft))
    }
}

fn avatar() -> gtk4::Image {
    gtk4::Image::builder()
        .icon_name(APP_ID)
        .pixel_size(28)
        .valign(gtk4::Align::Start)
        .build()
}

/// The text field in its ring, with a button in it for dictating, and
/// the button beside it: the microphone to talk while there's nothing typed,
/// Send once there is, and Stop while Ari listens.
fn composer(talking: Rc<Cell<bool>>) -> (gtk4::Box, gtk4::Entry, gtk4::Button) {
    let entry = gtk4::Entry::builder()
        .hexpand(true)
        .has_frame(false)
        .placeholder_text(gettext("Ask Ari something"))
        .build();
    entry.update_property(&[gtk4::accessible::Property::Label(&gettext("Message Ari"))]);
    show_dictation(&entry, false);
    let button = gtk4::Button::builder()
        .valign(gtk4::Align::Center)
        .css_classes(["circular", "suggested-action"])
        .build();
    show_button(&button, false, false);
    entry.connect_changed(glib::clone!(
        #[weak]
        button,
        move |entry| show_button(&button, !entry.text().trim().is_empty(), talking.get())
    ));

    let composer = gtk4::Box::builder()
        .spacing(10)
        .css_classes(["composer"])
        .build();
    composer.append(&entry);
    composer.append(&button);
    (composer, entry, button)
}

/// A message's menu, as [`ChatPage::add_menu`] describes it.
fn message_menu(markdown: bool, from_ari: bool) -> gio::Menu {
    let menu = gio::Menu::new();
    menu.append(Some(&gettext("Copy")), Some("message.copy"));
    if markdown {
        menu.append(
            Some(&gettext("Copy as Markdown")),
            Some("message.copy-markdown"),
        );
    }
    if from_ari {
        menu.append(Some(&gettext("Read Aloud")), Some("message.read-aloud"));
    }
    menu
}

/// Open `menu` at `x`, `y` in `widget`, letting it go once it closes.
fn popup_menu(widget: &impl IsA<gtk4::Widget>, x: f64, y: f64, menu: &gio::Menu) {
    let popover = gtk4::PopoverMenu::from_model(Some(menu));
    popover.set_parent(widget);
    popover.set_has_arrow(false);
    popover.set_halign(gtk4::Align::Start);
    popover.set_pointing_to(Some(&gtk4::gdk::Rectangle::new(x as i32, y as i32, 1, 1)));
    // Once it has closed, which is after its item's action has run.
    popover.connect_closed(|popover| {
        let popover = popover.clone();
        glib::idle_add_local_once(move || popover.unparent());
    });
    popover.popup();
}

/// The commands typing `/` lists above the composer, narrowed as the name is
/// typed. The field keeps the keyboard: its keys move through the list.
struct CommandMenu {
    popover: gtk4::Popover,
    list: gtk4::ListBox,
    shown: RefCell<Vec<Command>>,
}

impl CommandMenu {
    fn new(parent: &impl IsA<gtk4::Widget>) -> Self {
        let list = gtk4::ListBox::builder()
            .selection_mode(gtk4::SelectionMode::Browse)
            .focusable(false)
            .css_classes(["navigation-sidebar"])
            .build();
        let popover = gtk4::Popover::builder()
            .child(&list)
            .position(gtk4::PositionType::Top)
            .autohide(false)
            .has_arrow(false)
            .width_request(360)
            .build();
        popover.set_parent(parent);
        Self {
            popover,
            list,
            shown: RefCell::default(),
        }
    }

    /// List what `typed` could be the start of, or close.
    fn follow(&self, typed: &str, commands: &[Command]) {
        let matching = matching(typed, commands);
        if matching.is_empty() {
            self.close();
            return;
        }
        self.list.remove_all();
        for command in &matching {
            let row = gtk4::Box::builder()
                .orientation(gtk4::Orientation::Vertical)
                .spacing(2)
                .margin_top(4)
                .margin_bottom(4)
                .build();
            row.append(
                &gtk4::Label::builder()
                    .label(format!("/{}", command.name))
                    .xalign(0.0)
                    .build(),
            );
            row.append(
                &gtk4::Label::builder()
                    .label(command.description)
                    .xalign(0.0)
                    .wrap(true)
                    .css_classes(["dim-label", "caption"])
                    .build(),
            );
            self.list.append(&row);
        }
        let mut row = self.list.first_child();
        while let Some(widget) = row {
            widget.set_focusable(false);
            row = widget.next_sibling();
        }
        self.list.select_row(self.list.row_at_index(0).as_ref());
        *self.shown.borrow_mut() = matching.into_iter().cloned().collect();
        self.popover.popup();
    }

    fn is_open(&self) -> bool {
        self.popover.is_visible()
    }

    /// Move the highlight `by` rows, staying in the list.
    fn step(&self, by: i32) {
        let last = self.shown.borrow().len() as i32 - 1;
        let at = self.list.selected_row().map_or(0, |row| row.index());
        let to = (at + by).clamp(0, last.max(0));
        self.list.select_row(self.list.row_at_index(to).as_ref());
    }

    /// The highlighted command, closing the list.
    fn take(&self) -> Option<Command> {
        let at = self.list.selected_row()?.index();
        let command = self.shown.borrow().get(at as usize).cloned();
        self.close();
        command
    }

    fn close(&self) {
        self.popover.popdown();
    }
}

/// The commands to offer while `typed` is a `/` and the start of a
/// command's name. Once a space follows the name, the user is past choosing.
fn matching<'a>(typed: &str, commands: &'a [Command]) -> Vec<&'a Command> {
    let Some(name) = typed.strip_prefix('/') else {
        return Vec::new();
    };
    if name.chars().any(char::is_whitespace) {
        return Vec::new();
    }
    let name = name.to_lowercase();
    commands
        .iter()
        .filter(|command| command.name.starts_with(&name))
        .collect()
}

/// The field's dictation button: it types what the user says into the field.
fn show_dictation(entry: &gtk4::Entry, dictating: bool) {
    let (icon, tooltip) = if dictating {
        ("media-playback-stop-symbolic", gettext("Stop Dictating"))
    } else {
        // Not the microphone: the button beside the field is one already.
        ("media-view-subtitles-symbolic", gettext("Dictate"))
    };
    entry.set_secondary_icon_name(Some(icon));
    entry.set_secondary_icon_tooltip_text(Some(&tooltip));
}

fn show_button(button: &gtk4::Button, typed: bool, talking: bool) {
    let (icon, tooltip) = if typed {
        ("go-up-symbolic", gettext("Send"))
    } else if talking {
        ("media-playback-stop-symbolic", gettext("Stop Listening"))
    } else {
        ("audio-input-microphone-symbolic", gettext("Talk to Ari"))
    };
    button.set_icon_name(icon);
    button.set_tooltip_text(Some(&tooltip));
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commands() -> Vec<Command> {
        ["clear", "remember", "forget", "forget-all", "recall"]
            .into_iter()
            .map(|name| Command {
                name,
                description: "",
                takes_argument: false,
            })
            .collect()
    }

    fn names(typed: &str) -> Vec<&'static str> {
        matching(typed, &commands())
            .into_iter()
            .map(|command| command.name)
            .collect()
    }

    #[test]
    fn a_slash_lists_every_command() {
        assert_eq!(names("/").len(), 5);
    }

    #[test]
    fn typing_narrows_the_list_whatever_the_case() {
        assert_eq!(names("/re"), ["remember", "recall"]);
        assert_eq!(names("/FOR"), ["forget", "forget-all"]);
        assert!(names("/x").is_empty());
    }

    #[test]
    fn a_space_after_the_name_or_no_slash_lists_nothing() {
        assert!(names("/remember ").is_empty());
        assert!(names("/remember I like tea").is_empty());
        assert!(names("remember").is_empty());
        assert!(names("").is_empty());
    }

    fn history(sent: &[&str]) -> History {
        let mut history = History::default();
        for text in sent {
            history.push(text.to_string());
        }
        history
    }

    #[test]
    fn up_steps_back_from_the_newest_and_stops_at_the_oldest() {
        let mut h = history(&["one", "two", "three"]);
        assert_eq!(h.back("").as_deref(), Some("three"));
        assert_eq!(h.back("").as_deref(), Some("two"));
        assert_eq!(h.back("").as_deref(), Some("one"));
        assert_eq!(h.back(""), None);
    }

    #[test]
    fn down_steps_forward_and_past_the_newest_gives_back_what_was_typed() {
        let mut h = history(&["one", "two"]);
        h.back("half a thou");
        h.back("");
        assert_eq!(h.forward().as_deref(), Some("two"));
        assert_eq!(h.forward().as_deref(), Some("half a thou"));
        assert_eq!(h.forward(), None);
    }

    #[test]
    fn nothing_sent_means_nothing_to_step_through() {
        let mut h = History::default();
        assert_eq!(h.back("typing"), None);
        assert_eq!(h.forward(), None);
    }

    #[test]
    fn sending_starts_again_from_the_newest() {
        let mut h = history(&["one", "two"]);
        h.back("");
        h.back("");
        h.push("three".into());
        assert_eq!(h.back("").as_deref(), Some("three"));
    }
}
