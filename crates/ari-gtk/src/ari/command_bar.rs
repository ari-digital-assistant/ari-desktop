//! The command bar's side of Ari: opening it listening, keeping it showing
//! the conversation from when it opened, and closing it.

use std::rc::Rc;

use gtk4::glib;

use super::{Ari, app};
use crate::bar::CommandBar;
use crate::chat::Attachments;

impl Ari {
    /// Open the command bar and listen, as the shortcut does. Already open,
    /// it comes forward, listening again if the turn is over.
    pub fn open_bar(self: &Rc<Self>) {
        let open = self.bar.borrow().clone();
        let was_open = open.is_some();
        let bar = match open {
            Some(bar) => bar,
            None => {
                let Some(app) = app() else { return };
                let bar = CommandBar::new(&app, self, self.next_message_id());
                *self.bar.borrow_mut() = Some(bar.clone());
                bar
            }
        };
        bar.present();
        if !self.talking.get() {
            self.talk(was_open);
        }
    }

    /// Take the command bar down, ending the voice turn under way if
    /// `end_turn`.
    pub fn close_bar(&self, end_turn: bool) {
        if end_turn {
            self.stop_talking();
        }
        if let Some(bar) = self.bar.borrow_mut().take() {
            bar.destroy();
        }
    }

    /// End the voice turn under way, if there is one.
    pub fn stop_talking(&self) {
        if self.talking.get() {
            self.engine.dismiss();
        }
    }

    /// Show the conversation since the bar opened in it, if it's open.
    pub(super) fn show_in_bar(&self) {
        let Some(bar) = self.bar.borrow().clone() else {
            return;
        };
        let thinking = !self.thinking.borrow().is_empty() || self.voice_thinking.get();
        bar.show(self.log.borrow().messages(), thinking);
    }

    /// The id the next message in the conversation will have.
    pub fn next_message_id(&self) -> u64 {
        self.log.borrow().next_id()
    }

    /// How cards and suggestions under an answer are drawn, for the
    /// conversation and the command bar.
    pub fn attachments(self: &Rc<Self>) -> Attachments {
        let weak = Rc::downgrade(self);
        Attachments {
            card: Box::new(move |id| weak.upgrade()?.card_widget(id)),
            open_skill: Rc::new(glib::clone!(
                #[weak(rename_to = ari)]
                self,
                move |id| ari.show_skill(id)
            )),
        }
    }
}
