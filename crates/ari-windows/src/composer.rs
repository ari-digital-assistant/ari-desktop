//! The field the user types to Ari in, with its Send button and the list of
//! commands that typing `/` opens.

use std::rc::Rc;
use std::time::Duration;

use ari_desktop_core::composer::{Command, History, commands, matching};
use ari_desktop_core::conversation::Message as Said;
use ari_desktop_core::i18n::gettext;
use windows_reactor::{
    Border, Button, ButtonStyle, Color, Component, ComponentContext, ComponentTimer, ElementRef,
    FontWeight, Grid, GridLength, HorizontalAlignment, InputModifiers, KeyEventInfo, ProgressBar,
    RoutedCallback, StackPanel, Symbol, SymbolIcon, TextBlock, TextBox, TextTrimming, TextWrapping,
    ThemeBrush, Thickness, TooltipExt, VerticalAlignment, View, ViewContext, VirtualKey,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, SendInput, VK_CONTROL, VK_END,
};

use crate::app::Shared;
use crate::window::DIM;

/// How long the field may take to be ready for the keyboard, in tries of
/// [`TRY`] each.
const TRIES: u32 = 60;
const TRY: Duration = Duration::from_millis(15);

/// The height of a command in the list.
const COMMAND: f64 = 36.0;

#[derive(Clone, PartialEq)]
pub struct Field {
    pub app: Shared,
    pub messages: Rc<Vec<Rc<Said>>>,
    pub thinking: bool,
    /// Goes up each time the field is to take the keyboard.
    pub asked: u32,
}

pub struct Composer {
    app: Shared,
    draft: Rc<str>,
    /// The commands the draft could be the start of, while they're listed.
    listed: Vec<Command>,
    /// The one highlighted.
    at: usize,
    history: History,
    /// The conversation's first message and the last one in `history`, by id.
    known: (u64, u64),
    asked: u32,
    field: ElementRef<TextBox>,
    tries: u32,
    retry: Option<ComponentTimer>,
    /// Goes up each time Ari writes in the field, which leaves the cursor
    /// before the words.
    written: u32,
}

#[derive(Clone)]
pub enum Change {
    Typed(Rc<str>),
    Send,
    /// Take the command at this place in the list.
    Take(usize),
    TakeHighlighted,
    Up,
    Down,
    CloseList,
    Focus,
    /// Whether the field took the keyboard.
    Focused(bool),
}

impl Composer {
    /// Keep what the user has sent for Up and Down, from the start again once
    /// the conversation is a new one.
    fn learn(&mut self, messages: &[Rc<Said>]) {
        let first = messages.first().map_or(0, |message| message.id);
        if first != self.known.0 {
            self.history.clear();
            self.known = (first, 0);
        }
        for message in messages {
            if message.from_user && message.id > self.known.1 {
                self.history.push(message.text.clone());
                self.known.1 = message.id;
            }
        }
    }

    fn set_draft(&mut self, text: Rc<str>) {
        self.listed = if text.starts_with('/') {
            let commands = commands(&self.app.ari().engine.language());
            matching(&text, &commands).into_iter().cloned().collect()
        } else {
            Vec::new()
        };
        self.at = 0;
        *self.app.draft.borrow_mut() = text.clone();
        self.draft = text;
    }

    /// Put `text` in the field for the user to go on from.
    fn write(&mut self, text: &str) {
        self.set_draft(text.into());
        self.listed.clear();
        self.written += 1;
    }

    fn send(&mut self) {
        let text = self.draft.trim().to_string();
        if !text.is_empty() {
            self.set_draft("".into());
            self.app.ari().submit(text);
        }
    }

    /// One that needs words after it goes in the field; any other is sent at
    /// once.
    fn take(&mut self, at: usize) {
        let Some(command) = self.listed.get(at).cloned() else {
            return;
        };
        if command.takes_argument {
            self.write(&format!("/{} ", command.name));
        } else {
            self.set_draft(format!("/{}", command.name).into());
            self.send();
        }
    }

    fn focus(&mut self, context: &ComponentContext<Self>) {
        let sender = context.sender();
        let asked = self.field.request_focus_result(move |took| {
            let _ = sender.send(Change::Focused(took.unwrap_or(false)));
        });
        if !asked {
            self.focus_later(context);
        }
    }

    /// The field can't take the keyboard until it has been laid out.
    fn focus_later(&mut self, context: &ComponentContext<Self>) {
        self.retry = (self.tries < TRIES).then(|| {
            self.tries += 1;
            context.set_local_timeout(TRY, || Change::Focus)
        });
    }
}

impl Component for Composer {
    type Input = Field;
    type Message = Change;

    fn create(field: &Field, context: &ComponentContext<Self>) -> Self {
        let mut composer = Self {
            app: field.app.clone(),
            draft: "".into(),
            listed: Vec::new(),
            at: 0,
            history: History::default(),
            known: (0, 0),
            asked: field.asked,
            field: ElementRef::new(),
            tries: 0,
            retry: None,
            written: 0,
        };
        composer.learn(&field.messages);
        let kept = field.app.draft.borrow().clone();
        if !kept.is_empty() {
            composer.write(&kept);
        }
        composer.focus_later(context);
        composer
    }

    fn input_changed(&mut self, field: &Field, context: &ComponentContext<Self>) {
        self.learn(&field.messages);
        if field.asked != self.asked {
            self.asked = field.asked;
            self.tries = 0;
            self.focus(context);
        }
    }

    fn update(&mut self, change: Change, context: &ComponentContext<Self>) {
        match change {
            // Ari's own writing comes back too.
            Change::Typed(text) if text == self.draft => {}
            Change::Typed(text) => self.set_draft(text),
            // A click takes the keyboard from the field, and the Send button is
            // then disabled, which would pass it to another part of the window.
            Change::Send => {
                self.send();
                self.tries = 0;
                self.focus(context);
            }
            Change::Take(at) => {
                self.take(at);
                self.tries = 0;
                self.focus(context);
            }
            Change::TakeHighlighted => self.take(self.at),
            Change::Up if !self.listed.is_empty() => self.at = self.at.saturating_sub(1),
            Change::Down if !self.listed.is_empty() => {
                self.at = (self.at + 1).min(self.listed.len() - 1);
            }
            Change::Up => {
                if let Some(text) = self.history.back(&self.draft) {
                    self.write(&text);
                }
            }
            Change::Down => {
                if let Some(text) = self.history.forward() {
                    self.write(&text);
                }
            }
            Change::CloseList => self.listed.clear(),
            Change::Focus => self.focus(context),
            Change::Focused(true) => self.retry = None,
            Change::Focused(false) => self.focus_later(context),
        }
    }

    fn view(&self, field: &Field, context: &mut ViewContext<Self>) -> View {
        let written = self.written;
        context.use_effect("cursor", written, move || {
            if written > 0 {
                cursor_to_end();
            }
            None
        });
        let text = TextBox::new()
            .element_ref(&self.field)
            .automation_name(gettext("Message Ari"))
            .placeholder_text(gettext("Ask Ari something"))
            .text(self.draft.clone())
            .text_wrapping(TextWrapping::Wrap)
            .min_height(48.0)
            .max_height(160.0)
            .padding(Thickness::new(16.0, 13.0, 54.0, 13.0))
            .corner_radius(6.0)
            .on_text_changed(context.callback(Change::Typed));
        let send = gettext("Send");
        let send = Button::new()
            .style(ButtonStyle::Accent)
            .width(36.0)
            .height(36.0)
            .padding(0.0)
            .margin(6.0)
            .horizontal_alignment(HorizontalAlignment::Right)
            .vertical_alignment(VerticalAlignment::Bottom)
            .automation_name(&send)
            .is_enabled(!self.draft.trim().is_empty())
            .content(SymbolIcon::new().symbol(Symbol::Up))
            .on_click(context.message(Change::Send))
            .tooltip(send);
        let mut children: Vec<View> = vec![text.into(), send];
        if field.thinking {
            children.push(
                ProgressBar::new()
                    .is_indeterminate(true)
                    .vertical_alignment(VerticalAlignment::Bottom)
                    .margin(Thickness::xy(6.0, 0.0))
                    .is_hit_test_visible(false)
                    .into(),
            );
        }
        if !self.listed.is_empty() {
            children.push(self.list(context));
        }
        Border::new()
            .on_preview_key_down(self.keys(context))
            .content(Grid::new().children(children))
            .into()
    }
}

impl Composer {
    /// Enter sends, Up and Down step through what was sent before, and while
    /// the commands are listed the keys go to the list.
    fn keys(&self, context: &ViewContext<Self>) -> RoutedCallback<KeyEventInfo> {
        let sender = context.sender();
        let listed = !self.listed.is_empty();
        RoutedCallback::new(move |pressed: KeyEventInfo| {
            if pressed.modifiers != InputModifiers::NONE {
                return false;
            }
            let change = match pressed.key {
                VirtualKey::ENTER | VirtualKey::TAB if listed => Change::TakeHighlighted,
                VirtualKey::ESCAPE if listed => Change::CloseList,
                VirtualKey::ENTER => Change::Send,
                VirtualKey::UP => Change::Up,
                VirtualKey::DOWN => Change::Down,
                _ => return false,
            };
            sender.send(change)
        })
    }

    /// The commands, over the end of the conversation. The field keeps the
    /// keyboard.
    fn list(&self, context: &ViewContext<Self>) -> View {
        const PADDING: f64 = 5.0;
        let rows: Vec<View> = self
            .listed
            .iter()
            .enumerate()
            .map(|(index, command)| {
                let name = format!("/{}", command.name);
                let highlight = if index == self.at {
                    Color::argb(40, 128, 128, 128)
                } else {
                    Color::transparent()
                };
                Button::new()
                    .style(ButtonStyle::Subtle)
                    .background(highlight)
                    .height(COMMAND)
                    .padding(Thickness::xy(12.0, 0.0))
                    .horizontal_alignment(HorizontalAlignment::Stretch)
                    .horizontal_content_alignment(HorizontalAlignment::Stretch)
                    .automation_name(format!("{name}, {}", command.description))
                    .content(
                        Grid::new()
                            .columns([GridLength::Pixel(112.0), GridLength::STAR])
                            .children((
                                TextBlock::new()
                                    .text(name)
                                    .font_weight(FontWeight::SEMI_BOLD),
                                TextBlock::new()
                                    .grid_column(1)
                                    .text(command.description)
                                    .text_trimming(TextTrimming::CharacterEllipsis)
                                    .opacity(DIM),
                            )),
                    )
                    .on_click(context.message(Change::Take(index)))
                    .into()
            })
            .collect();
        // Drawn above the field without taking room from the conversation: a
        // margin as tall as the list lifts it out of the field's own space.
        let height = COMMAND * rows.len() as f64 + 2.0 * PADDING;
        Border::new()
            .background(ThemeBrush::SolidBackground)
            .border_brush(ThemeBrush::CardStroke)
            .border_thickness(1.0)
            .corner_radius(8.0)
            .padding(PADDING - 1.0)
            .height(height)
            .max_width(480.0)
            .margin(Thickness::new(0.0, -height - 8.0, 0.0, 0.0))
            .horizontal_alignment(HorizontalAlignment::Left)
            .vertical_alignment(VerticalAlignment::Top)
            .content(StackPanel::new().children(rows))
            .into()
    }
}

/// Press Ctrl+End: WinUI's field has no call of this library's for its
/// cursor, and one written to leaves it at the start.
#[allow(unsafe_code)]
fn cursor_to_end() {
    let key = |key, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let keys = [
        key(VK_CONTROL, 0),
        key(VK_END, 0),
        key(VK_END, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    // SAFETY: the count and size are those of `keys`.
    unsafe { SendInput(keys.len() as u32, keys.as_ptr(), size_of::<INPUT>() as i32) };
}
