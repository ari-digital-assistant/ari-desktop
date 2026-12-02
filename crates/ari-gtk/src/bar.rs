//! The command bar: a panel in the top right corner of the screen that the
//! shortcut opens, listening. It shows the words as they're heard, then the answer
//! with its cards, which work there. Typing instead of speaking, or after an
//! answer, asks Ari in writing. "Open in Ari" carries on in the window, Esc
//! closes it, and it closes itself a while after an answer unless the pointer
//! is on it. Where the compositor has layer-shell (KDE, Hyprland, Sway) it
//! floats above everything; GNOME has none, so there it's a small ordinary
//! window.
//!
//! It shows the conversation from when it opened, as the window does: the
//! words while Ari listens, then the newest exchange in the log, so a spoken
//! turn, a typed one and a card that changes all show the same way.

use std::cell::{Cell, RefCell};
use std::f64::consts::TAU;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gdk, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;

use crate::APP_ID;
use crate::ari::Ari;
use crate::chat::Drawer;
use crate::conversation::Message;

/// Room round the panel for its shadow.
const SHADOW: i32 = 24;
/// The panel's distance from the top and right edges of the screen.
const FROM_EDGE: i32 = 24;
const WIDTH: i32 = 620;
/// How long an answer stays once Ari has finished saying it.
const CLOSE_AFTER_SPEAKING: Duration = Duration::from_secs(5);
/// How long a written answer stays: it has to be read.
const CLOSE_AFTER_READING: Duration = Duration::from_secs(10);

pub struct CommandBar {
    window: gtk4::Window,
    mark: gtk4::DrawingArea,
    levels: gtk4::DrawingArea,
    /// What was heard, or what's being typed.
    entry: gtk4::Entry,
    answer: gtk4::Box,
    reply: gtk4::Box,
    thinking: gtk4::Label,
    hint: gtk4::Label,
    open: gtk4::Button,
    esc: gtk4::Button,
    drawer: Drawer,
    ari: Weak<Ari>,
    listening: Cell<bool>,
    /// The entry holds what the user is typing, not what was heard.
    typing: Cell<bool>,
    /// The first message this opening shows.
    since: Cell<u64>,
    closing: RefCell<Option<glib::SourceId>>,
    /// How long from the turn's end, or the pointer leaving, to closing.
    close_after: Cell<Duration>,
    hovered: Cell<bool>,
    ticking: RefCell<Vec<gtk4::TickCallbackId>>,
}

impl CommandBar {
    /// A bar showing the conversation from message `since` on.
    pub fn new(app: &adw::Application, ari: &Rc<Ari>, since: u64) -> Rc<Self> {
        let window = gtk4::Window::builder()
            .application(app)
            .title(gettext("Ari"))
            .decorated(false)
            .resizable(false)
            .default_width(WIDTH + 2 * SHADOW)
            .default_height(1)
            .css_classes(["ari-bar"])
            .build();
        if gtk4_layer_shell::is_supported() {
            window.init_layer_shell();
            window.set_layer(Layer::Top);
            window.set_namespace(Some("ari"));
            window.set_anchor(Edge::Top, true);
            window.set_anchor(Edge::Right, true);
            window.set_margin(Edge::Top, FROM_EDGE - SHADOW);
            window.set_margin(Edge::Right, FROM_EDGE - SHADOW);
            // The keyboard when it opens and when it's clicked; clicking
            // another window takes it back.
            window.set_keyboard_mode(KeyboardMode::OnDemand);
        }

        let mark = gtk4::DrawingArea::builder()
            .content_width(38)
            .content_height(38)
            .build();
        let icon = gtk4::Image::builder()
            .icon_name(APP_ID)
            .pixel_size(22)
            .build();
        let marked = gtk4::Overlay::builder()
            .child(&mark)
            .valign(gtk4::Align::Center)
            .build();
        marked.add_overlay(&icon);
        let entry = gtk4::Entry::builder()
            .hexpand(true)
            .editable(false)
            .placeholder_text(gettext("Listening…"))
            .css_classes(["ask"])
            .build();
        let levels = gtk4::DrawingArea::builder()
            .content_width(21)
            .content_height(22)
            .valign(gtk4::Align::Center)
            .build();
        let header = gtk4::Box::builder()
            .spacing(14)
            .css_classes(["header"])
            .build();
        header.append(&marked);
        header.append(&entry);
        header.append(&levels);

        let reply = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
        let thinking = gtk4::Label::builder()
            .label(gettext("Thinking…"))
            .xalign(0.0)
            .css_classes(["dim-label"])
            .build();
        let answer = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .spacing(14)
            .visible(false)
            .css_classes(["answer"])
            .build();
        answer.append(&thinking);
        answer.append(&reply);

        let hint = gtk4::Label::builder()
            .hexpand(true)
            .xalign(0.0)
            .css_classes(["dim-label", "hint"])
            .build();
        let open = gtk4::Button::builder()
            .label(gettext("Open in Ari"))
            .visible(false)
            .css_classes(["suggested-action", "small"])
            .build();
        let esc = gtk4::Button::builder()
            .label(gettext("Esc"))
            .tooltip_text(gettext("Close"))
            .css_classes(["key"])
            .build();
        let footer = gtk4::Box::builder()
            .spacing(12)
            .css_classes(["footer"])
            .build();
        footer.append(&hint);
        footer.append(&open);
        footer.append(&esc);

        let panel = gtk4::Box::builder()
            .orientation(gtk4::Orientation::Vertical)
            .width_request(WIDTH)
            .halign(gtk4::Align::Center)
            .valign(gtk4::Align::Start)
            .css_classes(["panel"])
            .build();
        panel.append(&header);
        panel.append(&answer);
        panel.append(&footer);
        window.set_child(Some(&panel));

        let weak = Rc::downgrade(ari);
        let bar = Rc::new(Self {
            window,
            mark,
            levels,
            entry,
            answer,
            reply,
            thinking,
            hint,
            open,
            esc,
            drawer: Drawer::new(ari.attachments()),
            ari: weak,
            listening: Cell::new(false),
            typing: Cell::new(false),
            since: Cell::new(since),
            closing: RefCell::default(),
            close_after: Cell::new(CLOSE_AFTER_READING),
            hovered: Cell::new(false),
            ticking: RefCell::default(),
        });
        bar.connect();
        bar
    }

    fn connect(self: &Rc<Self>) {
        self.mark.set_draw_func(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |area, cr, width, height| bar.draw_mark(area, cr, width, height)
        ));
        self.levels.set_draw_func(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |area, cr, width, height| bar.draw_levels(area, cr, width, height)
        ));

        let keys = gtk4::EventControllerKey::new();
        keys.set_propagation_phase(gtk4::PropagationPhase::Capture);
        keys.connect_key_pressed(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_, key, _, modifiers| bar.key(key, modifiers)
        ));
        self.window.add_controller(keys);

        let pointer = gtk4::EventControllerMotion::new();
        pointer.connect_enter(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_, _, _| {
                bar.hovered.set(true);
                bar.stay();
            }
        ));
        pointer.connect_leave(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| {
                bar.hovered.set(false);
                bar.close_in(bar.close_after.get());
            }
        ));
        self.window.add_controller(pointer);

        self.entry.connect_activate(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |entry| {
                let text = entry.text().trim().to_string();
                if !bar.typing.get() || text.is_empty() {
                    return;
                }
                let Some(ari) = bar.ari.upgrade() else { return };
                bar.typing.set(false);
                bar.entry.set_editable(false);
                bar.since.set(ari.next_message_id());
                ari.submit(text);
            }
        ));
        self.open.connect_clicked(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| {
                if let Some(ari) = bar.ari.upgrade() {
                    ari.close_bar(false);
                    if let Some(app) = crate::ari::app() {
                        ari.present(&app);
                    }
                }
            }
        ));
        self.esc.connect_clicked(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            move |_| bar.close()
        ));
        self.window.connect_close_request(glib::clone!(
            #[weak(rename_to = bar)]
            self,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                bar.close();
                glib::Propagation::Proceed
            }
        ));
    }

    pub fn present(&self) {
        self.window.present();
        self.entry.grab_focus();
    }

    /// Close the bar, ending the voice turn if one is under way.
    fn close(&self) {
        if let Some(ari) = self.ari.upgrade() {
            ari.close_bar(true);
        }
    }

    /// Take the bar down: [`Ari::close_bar`] calls this.
    pub fn destroy(&self) {
        self.stay();
        self.window.destroy();
    }

    /// Esc closes; a printable key while words are shown starts typing, and
    /// stops the voice turn.
    fn key(&self, key: gdk::Key, modifiers: gdk::ModifierType) -> glib::Propagation {
        if key == gdk::Key::Escape {
            self.close();
            return glib::Propagation::Stop;
        }
        let command =
            modifiers.intersects(gdk::ModifierType::CONTROL_MASK | gdk::ModifierType::ALT_MASK);
        let printable = key.to_unicode().is_some_and(|c| !c.is_control());
        if !self.typing.get() && printable && !command {
            self.start_typing();
        }
        glib::Propagation::Proceed
    }

    fn start_typing(&self) {
        self.stay();
        if let Some(ari) = self.ari.upgrade() {
            ari.stop_talking();
        }
        self.typing.set(true);
        self.set_listening(None);
        self.entry.set_editable(true);
        self.entry.set_text("");
        self.entry.remove_css_class("heard");
        self.entry.set_placeholder_text(Some(&gettext("Ask Ari")));
        self.entry.grab_focus();
        self.hint.set_label(&gettext("Enter to ask."));
    }

    /// What Ari has heard so far while it listens, or None once it doesn't.
    pub fn set_listening(&self, heard: Option<&str>) {
        let listening = heard.is_some();
        if let Some(heard) = heard
            && !self.typing.get()
        {
            self.stay();
            self.entry.set_text(heard);
            self.entry.remove_css_class("heard");
            self.entry
                .set_placeholder_text(Some(&gettext("Listening…")));
            self.hint.set_label(&gettext("Listening. Or just type."));
        }
        // Its own flag: is_visible() would also ask whether its parents are.
        self.esc.set_visible(listening || !self.open.get_visible());
        if listening == self.listening.replace(listening) {
            return;
        }
        self.levels.set_visible(listening);
        self.fit();
        let mut ticking = self.ticking.borrow_mut();
        for tick in ticking.drain(..) {
            tick.remove();
        }
        if listening {
            for area in [&self.mark, &self.levels] {
                ticking.push(area.add_tick_callback(|area, _| {
                    area.queue_draw();
                    glib::ControlFlow::Continue
                }));
            }
        }
        self.mark.queue_draw();
    }

    /// Show the exchange in `messages`, the log from [`Self::since`] on:
    /// the user's words, and the answer as far as it's come. `thinking`
    /// while it's still to come.
    pub fn show(&self, messages: &[Message], thinking: bool) {
        let shown: Vec<&Message> = messages
            .iter()
            .filter(|m| m.id >= self.since.get())
            .collect();
        let asked = shown.iter().rposition(|m| m.from_user);
        let reply = shown
            .iter()
            .skip(asked.map_or(0, |at| at + 1))
            .rev()
            .find(|m| !m.from_user);
        // While Ari listens the words being heard show instead, and while
        // the user types, what they're typing.
        if let Some(at) = asked
            && !self.typing.get()
            && !self.listening.get()
        {
            self.entry.set_text(&shown[at].text);
            self.entry.add_css_class("heard");
        }
        let waiting = thinking && reply.is_none();
        self.thinking.set_visible(waiting);
        self.reply.set_visible(reply.is_some());
        if let Some(reply) = reply {
            self.drawer.clear();
            self.drawer.fill(&self.reply, reply);
        }
        self.answer.set_visible(waiting || reply.is_some());
        self.fit();
        if reply.is_some() {
            self.open.set_visible(true);
            if !self.listening.get() && !self.typing.get() {
                self.esc.set_visible(false);
                self.hint.set_label(&gettext("Type to follow up."));
            }
        }
    }

    pub fn refresh_card(&self, id: &str) {
        self.drawer.refresh_card(id);
    }

    /// The turn is over: close the bar a while after Ari stopped speaking
    /// (`spoke_until`), or a longer while after an answer there to be read.
    /// Counted from the speech, not from now: the voice session keeps a
    /// short answer up for a few seconds after it's been said.
    pub fn turn_over(&self, spoke_until: Option<Instant>) {
        let (after, gone) = match spoke_until {
            Some(at) => (CLOSE_AFTER_SPEAKING, at.elapsed()),
            None => (CLOSE_AFTER_READING, Duration::ZERO),
        };
        self.close_after.set(after);
        self.close_in(after.saturating_sub(gone));
    }

    /// Close the bar `wait` from now, unless the pointer is on it or the
    /// user is typing.
    fn close_in(&self, wait: Duration) {
        self.stay();
        if self.hovered.get() || self.typing.get() || self.listening.get() {
            return;
        }
        let ari = self.ari.clone();
        let source = glib::timeout_add_local_once(wait, move || {
            if let Some(ari) = ari.upgrade() {
                ari.close_bar(false);
            }
        });
        *self.closing.borrow_mut() = Some(source);
    }

    /// Fit the window to what it shows now. A layer-shell window keeps the
    /// size it opened at; a height of 1 asks for the least that fits.
    fn fit(&self) {
        self.window.set_default_size(WIDTH + 2 * SHADOW, 1);
    }

    /// Keep the bar open: cancel a close on its way.
    fn stay(&self) {
        if let Some(source) = self.closing.borrow_mut().take() {
            source.remove();
        }
    }

    fn accent(&self) -> gdk::RGBA {
        adw::StyleManager::default().accent_color_rgba()
    }

    fn seconds(area: &gtk4::DrawingArea) -> f64 {
        area.frame_clock()
            .map_or(0.0, |clock| clock.frame_time() as f64 / 1e6)
    }

    /// A ring turning round Ari's mark while it listens.
    fn draw_mark(
        &self,
        area: &gtk4::DrawingArea,
        cr: &gtk4::cairo::Context,
        width: i32,
        height: i32,
    ) {
        if !self.listening.get() {
            return;
        }
        let (x, y) = (f64::from(width) / 2.0, f64::from(height) / 2.0);
        let radius = x.min(y) - 2.0;
        let start = Self::seconds(area) * TAU / 2.0;
        let accent = self.accent();
        cr.set_line_width(3.0);
        cr.set_line_cap(gtk4::cairo::LineCap::Round);
        cr.set_source_rgba(
            f64::from(accent.red()),
            f64::from(accent.green()),
            f64::from(accent.blue()),
            1.0,
        );
        cr.arc(x, y, radius, start, start + TAU * 0.7);
        let _ = cr.stroke();
    }

    /// Four bars rising and falling while Ari listens.
    fn draw_levels(
        &self,
        area: &gtk4::DrawingArea,
        cr: &gtk4::cairo::Context,
        _: i32,
        height: i32,
    ) {
        let t = Self::seconds(area);
        let accent = self.accent();
        cr.set_source_rgba(
            f64::from(accent.red()),
            f64::from(accent.green()),
            f64::from(accent.blue()),
            1.0,
        );
        for bar in 0..4 {
            let phase = (t - f64::from(bar) * 0.15) * TAU;
            let tall = 6.0 + 14.0 * (0.5 - 0.5 * phase.cos());
            let x = f64::from(bar) * 6.0;
            let y = (f64::from(height) - tall) / 2.0;
            cr.rectangle(x, y, 3.0, tall);
        }
        let _ = cr.fill();
    }
}
