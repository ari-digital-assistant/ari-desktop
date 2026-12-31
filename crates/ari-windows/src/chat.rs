//! The Conversation page: the messages, and the field to type to Ari in.

use std::cell::Cell;
use std::rc::Rc;

use ari_desktop_core::chat::{Greeting, ago, sent};
use ari_desktop_core::conversation::Message as Said;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::pages::Page;
use ari_engine::message_rows::{self, Sent};
use windows_reactor::{
    Border, Button, ButtonStyle, Component, ComponentContext, ElementObservation, ElementRef,
    FontWeight, Grid, GridLength, HorizontalAlignment, Image, KeyedView, LocalSender, Orientation,
    ScrollView, ScrollViewMetrics, StackPanel, Symbol, SymbolIcon, TextBlock, Thickness,
    VerticalAlignment, View, ViewContext,
};

use crate::app::Shared;
use crate::bubble::{Bubble, FACE, Row};
use crate::composer::{Composer, Field};
use crate::system;
use crate::welcome::{Empty, Welcome};
use crate::window::{DIM, face};

/// How many messages show at first, and how many more each time.
const SHOWN: usize = 50;

/// The widest the messages and the field get.
const WIDTH: f64 = 760.0;

/// The conversation, kept while the window is closed.
#[derive(Clone, PartialEq)]
pub struct Chat {
    app: Shared,
    pub messages: Rc<Vec<Rc<Said>>>,
    /// Something typed is waiting on its answer.
    pub thinking: bool,
    /// What the empty conversation says, once it's worked out.
    pub greeting: Option<Rc<Greeting>>,
    /// Goes up each time the field is to take the keyboard.
    pub asked: u32,
}

impl Chat {
    pub fn new(app: Shared) -> Self {
        Self {
            app,
            messages: Rc::default(),
            thinking: false,
            greeting: None,
            asked: 0,
        }
    }

    pub fn show(&mut self, messages: Vec<Said>) {
        self.messages = Rc::new(messages.into_iter().map(Rc::new).collect());
    }

    pub fn add(&mut self, message: Said) {
        Rc::make_mut(&mut self.messages).push(Rc::new(message));
    }

    pub fn change(&mut self, message: Said) {
        let messages = Rc::make_mut(&mut self.messages);
        if let Some(there) = messages.iter_mut().rfind(|there| there.id == message.id) {
            *there = Rc::new(message);
        }
    }
}

pub struct Conversation {
    /// The oldest message on show, by id. Those before it wait for Show
    /// Earlier Messages.
    first: u64,
    /// The newest message there is, by id.
    newest: u64,
    list: ElementRef<ScrollView>,
    scroll: Rc<Scroll>,
    _following: ElementObservation,
}

#[derive(Clone)]
pub enum Change {
    Earlier,
    /// The messages changed height: scroll to where the view belongs.
    Scroll,
    Scrolled,
}

/// Where the view of the messages belongs.
#[derive(Clone, Copy, PartialEq)]
enum Goal {
    /// At the newest message.
    Newest,
    /// Where the user scrolled to.
    There,
    /// This far from the end, while messages are added at the start.
    FromEnd(f64),
}

/// Where the view of the messages is, and where it belongs.
struct Scroll {
    view: Cell<ScrollViewMetrics>,
    goal: Cell<Goal>,
    /// Ari's own scroll is under way, so what the view reports isn't the
    /// user's.
    moving: Cell<bool>,
}

impl Scroll {
    /// How far the view is from the newest message.
    fn left(&self) -> f64 {
        let view = self.view.get();
        view.extent_height - view.viewport_height - view.vertical_offset
    }

    /// How far down the view belongs, when it isn't there.
    fn target(&self) -> Option<f64> {
        let view = self.view.get();
        let to = match self.goal.get() {
            Goal::Newest => view.extent_height - view.viewport_height,
            Goal::There => return None,
            Goal::FromEnd(end) => view.extent_height - end,
        }
        .max(0.0);
        ((to - view.vertical_offset).abs() > 1.0).then_some(to)
    }
}

/// Keep `list` where it belongs as its messages change. It reports while it's
/// being laid out, and scrolling it there and then can start a loop that ends
/// the app, so the scroll waits for a message of its own.
fn follow(
    list: &ElementRef<ScrollView>,
    scroll: Rc<Scroll>,
    sender: LocalSender<Change>,
) -> ElementObservation {
    list.observe_view(move |view| {
        let before = scroll.view.replace(view);
        if scroll.moving.get() {
            return;
        }
        let resized = view.extent_height != before.extent_height
            || view.viewport_height != before.viewport_height;
        if !resized {
            scroll.goal.set(if scroll.left() < 40.0 {
                Goal::Newest
            } else {
                Goal::There
            });
        } else if scroll.target().is_some() {
            scroll.moving.set(true);
            let _ = sender.send(Change::Scroll);
        }
    })
}

impl Component for Conversation {
    type Input = Chat;
    type Message = Change;

    fn create(chat: &Chat, context: &ComponentContext<Self>) -> Self {
        let list = ElementRef::new();
        let scroll = Rc::new(Scroll {
            view: Cell::default(),
            goal: Cell::new(Goal::Newest),
            moving: Cell::new(false),
        });
        let _following = follow(&list, scroll.clone(), context.sender());
        let messages = &chat.messages;
        Self {
            first: id(messages.get(messages.len().saturating_sub(SHOWN))),
            newest: id(messages.last()),
            list,
            scroll,
            _following,
        }
    }

    fn input_changed(&mut self, chat: &Chat, _: &ComponentContext<Self>) {
        // What the user sends is always brought into view.
        if chat
            .messages
            .iter()
            .rev()
            .take_while(|message| message.id > self.newest)
            .any(|message| message.from_user)
        {
            self.scroll.goal.set(Goal::Newest);
        }
        self.newest = self.newest.max(id(chat.messages.last()));
    }

    fn update(&mut self, change: Change, context: &ComponentContext<Self>) {
        match change {
            Change::Earlier => {
                let messages = &context.input().messages;
                let first = self.first_shown(messages).saturating_sub(SHOWN);
                self.first = id(messages.get(first));
                let view = self.scroll.view.get();
                self.scroll
                    .goal
                    .set(Goal::FromEnd(view.extent_height - view.vertical_offset));
            }
            Change::Scroll => {
                let sender = context.sender();
                let moving = self.scroll.target().is_some_and(|to| {
                    self.list.request_scroll_to(0.0, to, false, move |_| {
                        let _ = sender.send(Change::Scrolled);
                    })
                });
                self.scroll.moving.set(moving);
            }
            // Laying out what came into view can change the height again.
            Change::Scrolled if self.scroll.target().is_some() => {
                let _ = context.sender().send(Change::Scroll);
            }
            Change::Scrolled => {
                self.scroll.moving.set(false);
                if let Goal::FromEnd(_) = self.scroll.goal.get() {
                    self.scroll.goal.set(Goal::There);
                }
            }
        }
    }

    fn view(&self, chat: &Chat, context: &mut ViewContext<Self>) -> View {
        let first = self.first_shown(&chat.messages);
        let mut rows = Vec::new();
        if chat.messages.is_empty() && !chat.thinking {
            rows.push(KeyedView::new(
                "welcome",
                View::component::<Welcome>(Empty {
                    app: chat.app.clone(),
                    greeting: chat.greeting.clone(),
                }),
            ));
        }
        if first > 0 {
            rows.push(KeyedView::new(
                "earlier",
                button(Symbol::Up, gettext("Show Earlier Messages"))
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .margin(Thickness::new(0.0, 0.0, 0.0, 12.0))
                    .on_click(context.message(Change::Earlier)),
            ));
        }
        rows.extend(
            self.rows(chat, first)
                .into_iter()
                .map(|row| KeyedView::new(row.message.id, View::component::<Bubble>(row))),
        );
        if chat.thinking {
            rows.push(KeyedView::new("thinking", thinking(rows.is_empty())));
        }
        let messages = ScrollView::new()
            .grid_row(1)
            .element_ref(&self.list)
            .vertical_anchor_ratio(1.0)
            .content(
                StackPanel::new()
                    .max_width(WIDTH)
                    .margin(Thickness::new(24.0, 4.0, 24.0, 20.0))
                    .keyed_children(rows),
            );
        let field = Border::new()
            .grid_row(2)
            .max_width(WIDTH)
            .margin(Thickness::new(24.0, 4.0, 24.0, 20.0))
            .content(View::component::<Composer>(Field {
                app: chat.app.clone(),
                messages: chat.messages.clone(),
                thinking: chat.thinking,
                asked: chat.asked,
            }));
        Grid::new()
            .rows([GridLength::Pixel(56.0), GridLength::STAR, GridLength::Auto])
            .children((header(&chat.app), messages, field))
            .into()
    }
}

impl Conversation {
    /// Where the messages on show start.
    fn first_shown(&self, messages: &[Rc<Said>]) -> usize {
        messages
            .iter()
            .position(|message| message.id >= self.first)
            .unwrap_or(messages.len())
    }

    /// The messages from `first` on, as they sit together.
    fn rows(&self, chat: &Chat, first: usize) -> Vec<Row> {
        let shown = &chat.messages[first..];
        let mut times: Vec<Sent> = Vec::with_capacity(shown.len());
        for message in shown {
            times.push(sent(message, times.last().copied()));
        }
        shown
            .iter()
            .zip(message_rows::rows(&times))
            .enumerate()
            .map(|(index, (message, row))| {
                let divider = message
                    .at_ms
                    .filter(|_| row.divider)
                    .map(|at_ms| ago(at_ms, || system::month_and_day(at_ms)));
                let from = message.handed_from.as_ref().map(|from| {
                    // Translators: above a conversation handed to this computer
                    // by another of the user's devices; {} is that device's name.
                    gettext("From {}").replace("{}", from)
                });
                Row {
                    app: chat.app.clone(),
                    message: message.clone(),
                    gap: match () {
                        _ if index == 0 => 0.0,
                        _ if divider.is_some() || from.is_some() => 18.0,
                        _ if row.first_in_group => 16.0,
                        _ => 3.0,
                    },
                    above: [divider, from].into_iter().flatten().collect(),
                    ends_group: row.last_in_group,
                }
            })
            .collect()
    }
}

fn id(message: Option<&Rc<Said>>) -> u64 {
    message.map_or(0, |message| message.id)
}

fn header(app: &Shared) -> Grid {
    let app = app.clone();
    Grid::new()
        .margin(Thickness::new(24.0, 0.0, 16.0, 0.0))
        .columns([GridLength::STAR, GridLength::Auto])
        .children((
            TextBlock::new()
                .text(Page::Conversation.title())
                .font_size(20.0)
                .font_weight(FontWeight::SEMI_BOLD)
                .vertical_alignment(VerticalAlignment::Center),
            button(Symbol::Edit, gettext("New Conversation"))
                .grid_column(1)
                .vertical_alignment(VerticalAlignment::Center)
                .on_click(move || app.ari().new_conversation()),
        ))
}

/// A quiet button with an icon and its name.
fn button(icon: Symbol, name: String) -> Button {
    Button::new()
        .style(ButtonStyle::Subtle)
        .automation_name(&name)
        .content(
            StackPanel::new()
                .orientation(Orientation::Horizontal)
                .spacing(8.0)
                .children((SymbolIcon::new().symbol(icon), TextBlock::new().text(name))),
        )
}

fn thinking(first: bool) -> Grid {
    Grid::new()
        .margin(Thickness::new(
            0.0,
            if first { 0.0 } else { 16.0 },
            0.0,
            0.0,
        ))
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(12.0)
        .children((
            Image::new().source_data(face()).width(FACE).height(FACE),
            TextBlock::new()
                .grid_column(1)
                .text(gettext("Thinking…"))
                .opacity(DIM)
                .vertical_alignment(VerticalAlignment::Center),
        ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scroll(offset: f64, extent: f64, goal: Goal) -> Scroll {
        Scroll {
            view: Cell::new(ScrollViewMetrics {
                vertical_offset: offset,
                viewport_height: 500.0,
                extent_height: extent,
                ..ScrollViewMetrics::default()
            }),
            goal: Cell::new(goal),
            moving: Cell::new(false),
        }
    }

    #[test]
    fn the_view_follows_the_newest_message_and_stops_once_there() {
        assert_eq!(scroll(0.0, 1200.0, Goal::Newest).target(), Some(700.0));
        assert_eq!(scroll(699.5, 1200.0, Goal::Newest).target(), None);
        // Fewer messages than fill the view.
        assert_eq!(scroll(0.0, 300.0, Goal::Newest).target(), None);
    }

    #[test]
    fn scrolled_up_the_view_stays_as_messages_come() {
        assert_eq!(scroll(100.0, 1200.0, Goal::There).target(), None);
    }

    #[test]
    fn earlier_messages_leave_what_was_read_where_it_was() {
        // At the top of 1200, then 2000 more came before it.
        let end = 1200.0;
        assert_eq!(
            scroll(0.0, 3200.0, Goal::FromEnd(end)).target(),
            Some(2000.0)
        );
    }
}
