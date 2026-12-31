//! The command bar's side of Ari: opening it listening, keeping it showing
//! the conversation from when it opened, and closing it.

use std::rc::Rc;

use super::Ari;

impl Ari {
    /// Open the command bar and listen, as the shortcut does. Already open,
    /// it comes forward, listening again if the turn is over.
    pub fn open_bar(self: &Rc<Self>) {
        let was_open = self.screen.open_bar(self.next_message_id());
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
        self.screen.close_bar();
    }

    /// End the voice turn under way, if there is one.
    pub fn stop_talking(&self) {
        if self.talking.get() {
            self.engine.dismiss();
        }
    }

    /// Show the conversation in the command bar, if it's open.
    pub(super) fn show_in_bar(&self) {
        let thinking = !self.thinking.borrow().is_empty() || self.voice_thinking.get();
        self.screen
            .bar_conversation(self.log.borrow().messages(), thinking);
    }

    /// The id the next message in the conversation will have.
    pub fn next_message_id(&self) -> u64 {
        self.log.borrow().next_id()
    }
}
