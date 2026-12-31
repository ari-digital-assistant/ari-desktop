//! The empty conversation: a greeting, and skills to get or things to ask.

use std::rc::Rc;

use ari_desktop_core::chat::{Greeting, Offer};
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::pages::Page;
use windows_reactor::{
    Border, Button, ButtonStyle, Component, ComponentContext, HorizontalAlignment, Image,
    Orientation, StackPanel, TextAlignment, TextBlock, TextWrapping, Thickness, View, ViewContext,
};

use crate::app::Shared;
use crate::window::{DIM, Message, face, title};

/// Suggestions to a line. WinUI's own wrapping grid gives every button the
/// width of the first.
const TO_A_LINE: usize = 2;

#[derive(Clone, PartialEq)]
pub struct Empty {
    pub app: Shared,
    /// None until it's worked out, a moment after the page opens.
    pub greeting: Option<Rc<Greeting>>,
}

/// On screen for as long as it exists.
pub struct Welcome(Shared);

impl Component for Welcome {
    type Input = Empty;
    type Message = ();

    /// Asked for on each showing, so it's up to date with the skills and the
    /// time.
    fn create(empty: &Empty, _: &ComponentContext<Self>) -> Self {
        empty.app.welcome_showing.set(true);
        empty.app.ari().welcome();
        Self(empty.app.clone())
    }

    fn view(&self, empty: &Empty, _: &mut ViewContext<Self>) -> View {
        let Some(greeting) = &empty.greeting else {
            return Border::new().into();
        };
        let app = &empty.app;
        let mut children: Vec<View> = vec![
            Image::new()
                .source_data(face())
                .width(72.0)
                .height(72.0)
                .into(),
            centred(title(greeting.title.clone())),
            centred(TextBlock::new().text(greeting.line.as_str()).opacity(DIM)),
        ];
        match &greeting.offer {
            Offer::Skills { or } => {
                let app = app.clone();
                children.push(
                    Button::new()
                        .style(ButtonStyle::Accent)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .content(gettext("Browse Skills"))
                        .on_click(move || app.tell(Message::Page(Page::Skills)))
                        .into(),
                );
                children.push(centred(TextBlock::new().text(or.as_str()).opacity(DIM)));
            }
            Offer::Ask(things) => {
                children.extend(things.chunks(TO_A_LINE).map(|line| {
                    let buttons: Vec<View> = line
                        .iter()
                        .map(|thing| {
                            let (app, asked) = (app.clone(), thing.clone());
                            Button::new()
                                .content(thing.as_str())
                                .on_click(move || app.ari().submit(asked.clone()))
                                .into()
                        })
                        .collect();
                    StackPanel::new()
                        .orientation(Orientation::Horizontal)
                        .horizontal_alignment(HorizontalAlignment::Center)
                        .spacing(8.0)
                        .children(buttons)
                        .into()
                }));
            }
        }
        StackPanel::new()
            .margin(Thickness::new(0.0, 72.0, 0.0, 0.0))
            .spacing(12.0)
            .children(children)
            .into()
    }
}

impl Drop for Welcome {
    fn drop(&mut self) {
        self.0.welcome_showing.set(false);
    }
}

fn centred(text: TextBlock) -> View {
    text.text_alignment(TextAlignment::Center)
        .text_wrapping(TextWrapping::Wrap)
        .into()
}
