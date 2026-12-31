//! A message in the conversation: its bubble, what goes above and below it,
//! and its menu.

use std::rc::Rc;

use ari_desktop_core::conversation::{Attachment, Input, Message as Said};
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::pages::Page;
use windows_reactor::{
    Border, Button, ButtonStyle, Component, ComponentContext, CornerRadius, FontIcon, Grid,
    GridLength, HorizontalAlignment, Image, Key, Menu, MenuExt, MenuItem, StackPanel, TextBlock,
    TextWrapping, ThemeBrush, Thickness, TooltipExt, VerticalAlignment, View, ViewContext,
};

use crate::app::Shared;
use crate::window::{DIM, Message, face};
use crate::{markdown, system};

/// The size of Ari's face beside what it says.
pub const FACE: f64 = 28.0;

const CORNER: f64 = 8.0;
/// The corner on the speaker's side of the last bubble in a group.
const TAIL: f64 = 2.0;

/// A message and how it sits with the ones around it.
#[derive(Clone, PartialEq)]
pub struct Row {
    pub app: Shared,
    pub message: Rc<Said>,
    /// The space above it.
    pub gap: f64,
    /// The lines above it: how long ago it was, and the device it came from.
    pub above: Vec<String>,
    /// The last of a few messages one after another from the same side.
    pub ends_group: bool,
}

/// A component of its own, so an answer that grows draws only itself again.
pub struct Bubble;

impl Component for Bubble {
    type Input = Row;
    type Message = ();

    fn create(_: &Row, _: &ComponentContext<Self>) -> Self {
        Self
    }

    fn view(&self, row: &Row, _: &mut ViewContext<Self>) -> View {
        let mut children: Vec<View> = row
            .above
            .iter()
            .map(|line| {
                TextBlock::new()
                    .text(line.as_str())
                    .font_size(12.0)
                    .opacity(DIM)
                    .horizontal_alignment(HorizontalAlignment::Center)
                    .into()
            })
            .collect();
        let line = if row.message.from_user {
            from_user(row)
        } else {
            from_ari(row)
        };
        let gap = if row.above.is_empty() { 0.0 } else { 10.0 };
        children.push(line.margin(Thickness::new(0.0, gap, 0.0, 0.0)).into());
        StackPanel::new()
            .margin(Thickness::new(0.0, row.gap, 0.0, 0.0))
            .children(children)
            .into()
    }
}

fn from_user(row: &Row) -> Grid {
    let menu = menu(row);
    let corners = CornerRadius::new(CORNER, CORNER, tail(row), CORNER);
    // A tint of the accent colour: WinUI's own brushes have none, so it's the
    // accent itself, faded, behind the words.
    let bubble = Grid::new()
        .horizontal_alignment(HorizontalAlignment::Right)
        .max_width(560.0)
        .children((
            Border::new()
                .background(ThemeBrush::Accent)
                .opacity(0.17)
                .corner_radius(corners),
            Border::new()
                .padding(Thickness::xy(14.0, 10.0))
                .content(words(&row.message, &menu)),
        ))
        .menu(menu);
    let mut children = vec![bubble];
    if let Some(input) = row.message.input {
        children.push(input_icon(input));
    }
    Grid::new()
        .columns([GridLength::STAR, GridLength::Auto])
        .column_spacing(8.0)
        .children(children)
}

fn from_ari(row: &Row) -> Grid {
    let message = &row.message;
    let menu = menu(row);
    let mut content: Vec<View> = Vec::new();
    if !message.text.is_empty() || message.attachments.is_empty() {
        content.push(
            Border::new()
                .background(ThemeBrush::CardBackground)
                .border_brush(ThemeBrush::CardStroke)
                .border_thickness(1.0)
                .corner_radius(CornerRadius::new(tail(row), CORNER, CORNER, CORNER))
                .padding(Thickness::xy(14.0, 10.0))
                .horizontal_alignment(HorizontalAlignment::Left)
                .content(words(message, &menu))
                .menu(menu),
        );
    }
    content.extend(message.attachments.iter().filter_map(|attachment| {
        match attachment {
            // Only skills make cards, and none can be installed here yet.
            Attachment::Card { .. } => None,
            Attachment::Suggestion { name, .. } => {
                let app = row.app.clone();
                Some(
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .content(gettext("Get {}").replace("{}", name))
                        .on_click(move || app.tell(Message::Page(Page::Skills)))
                        .into(),
                )
            }
        }
    }));
    Grid::new()
        .columns([GridLength::Auto, GridLength::STAR])
        .column_spacing(12.0)
        .children((
            Image::new()
                .source_data(face())
                .width(FACE)
                .height(FACE)
                .margin(Thickness::new(0.0, 6.0, 0.0, 0.0))
                .vertical_alignment(VerticalAlignment::Top)
                // Hidden, not gone, so the bubbles stay lined up.
                .opacity(if row.ends_group { 1.0 } else { 0.0 }),
            StackPanel::new()
                .grid_column(1)
                .spacing(8.0)
                .children(content),
        ))
}

fn tail(row: &Row) -> f64 {
    if row.ends_group { TAIL } else { CORNER }
}

/// The message's words, as Markdown when an assistant wrote some. `menu` goes
/// on them too: text that can be selected has a menu of its own otherwise.
fn words(message: &Said, menu: &Menu) -> View {
    match &message.markdown {
        Some(markdown) => markdown::view(markdown, menu),
        None => TextBlock::new()
            .text(message.text.as_str())
            .text_wrapping(TextWrapping::Wrap)
            .is_text_selection_enabled(true)
            .menu(menu.clone()),
    }
}

/// Copy, and Copy as Markdown when an assistant wrote some.
fn menu(row: &Row) -> Menu {
    const COPY: &str = "copy";
    const COPY_MARKDOWN: &str = "copy-markdown";
    let mut items = vec![MenuItem::item(COPY, gettext("Copy"))];
    if row.message.markdown.is_some() {
        items.push(MenuItem::item(COPY_MARKDOWN, gettext("Copy as Markdown")));
    }
    let message = row.message.clone();
    Menu::new(items, move |chosen: Key| {
        system::copy(match (&message.markdown, chosen.as_str()) {
            (Some(markdown), Some(COPY_MARKDOWN)) => markdown,
            _ => &message.text,
        });
    })
}

/// Beside what the user sent: whether they typed it or said it.
fn input_icon(input: Input) -> View {
    // From Windows' own icon font: a keyboard and a microphone.
    let (icon, what) = match input {
        Input::Typed => ("\u{E765}", gettext("Typed message")),
        Input::Spoken => ("\u{E720}", gettext("Voice message")),
    };
    FontIcon::new()
        .glyph(icon)
        .font_size(14.0)
        .opacity(DIM)
        .grid_column(1)
        .vertical_alignment(VerticalAlignment::Center)
        .automation_name(&what)
        .tooltip(what)
}
