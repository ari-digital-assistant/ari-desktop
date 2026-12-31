//! What the conversation says around its messages, in the user's language:
//! how long ago they were sent, and the welcome while there are none.

use ari_engine::message_rows::{self, Elapsed, Sent};
use ari_engine::welcome::{DayPart, Face, Suggestion, Welcome};

use crate::conversation::Message;
use crate::i18n::{gettext, ngettext};
use crate::now_ms;

/// `message` for `message_rows` to group. One from before times were kept
/// counts as sent with the one `before` it.
pub fn sent(message: &Message, before: Option<Sent>) -> Sent {
    Sent {
        from_user: message.from_user,
        at_ms: message
            .at_ms
            .or(before.map(|before| before.at_ms))
            .unwrap_or(0),
    }
}

/// How long ago `at_ms` was, as a divider says it. `date` writes its month
/// and day, for a week ago or more.
pub fn ago(at_ms: i64, date: impl FnOnce() -> String) -> String {
    match message_rows::elapsed(at_ms, now_ms()) {
        // Translators: a divider in the conversation, over what was just sent.
        Elapsed::Now => gettext("Now"),
        Elapsed::Minutes(n) => {
            ngettext("{} minute ago", "{} minutes ago", n).replace("{}", &n.to_string())
        }
        Elapsed::Hours(n) => {
            ngettext("{} hour ago", "{} hours ago", n).replace("{}", &n.to_string())
        }
        Elapsed::Yesterday => gettext("Yesterday"),
        Elapsed::Days(n) => ngettext("{} day ago", "{} days ago", n).replace("{}", &n.to_string()),
        Elapsed::Date => date(),
    }
}

/// What the empty conversation says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Greeting {
    pub title: String,
    pub line: String,
    pub offer: Offer,
}

/// What the empty conversation offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// The skills in the store, with a line to go under the button.
    Skills { or: String },
    /// Things to ask, sent as they're picked.
    Ask(Vec<String>),
}

/// The empty conversation's words for `welcome`. Bare, it says so and offers
/// the skills; ready, it greets the user and offers things to ask. Either
/// offers to chat only while `can_chat`.
pub fn greeting(welcome: &Welcome, can_chat: bool) -> Greeting {
    match welcome.face {
        // No emoji: many Linux systems have no font to draw one.
        Face::Bare => Greeting {
            title: gettext("Hi, I'm Ari"),
            line: gettext(
                "I'm pretty bare-bones right now. Add a few skills and I'll actually be useful.",
            ),
            offer: Offer::Skills {
                or: if can_chat {
                    gettext("…or just type below. I can chat and answer questions right away.")
                } else {
                    gettext("…or just type below.")
                },
            },
        },
        Face::Ready => Greeting {
            title: hello(welcome),
            line: if can_chat {
                gettext("Ask me anything, or try…")
            } else {
                // Translators: phrases to say or click follow it.
                gettext("Try saying…")
            },
            offer: Offer::Ask(
                welcome
                    .suggestions
                    .iter()
                    .map(|suggestion| match suggestion {
                        Suggestion::RememberName => gettext("Remember my name"),
                        Suggestion::Example(text) => text.clone(),
                    })
                    .collect(),
            ),
        },
    }
}

/// By name and part of the day once Ari knows the name.
fn hello(welcome: &Welcome) -> String {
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

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: i64 = 24 * 60 * 60 * 1000;

    fn welcome(face: Face, name: Option<&str>) -> Welcome {
        Welcome {
            face,
            name: name.map(str::to_string),
            day_part: DayPart::Morning,
            suggestions: vec![
                Suggestion::RememberName,
                Suggestion::Example("Flip a coin".to_string()),
            ],
        }
    }

    #[test]
    fn only_a_week_or_more_ago_is_a_date() {
        let date = || "31 December".to_string();
        assert_eq!(ago(now_ms(), date), "Now");
        assert_eq!(ago(now_ms() - DAY, date), "Yesterday");
        assert_eq!(ago(now_ms() - 3 * DAY, date), "3 days ago");
        assert_eq!(ago(now_ms() - 7 * DAY, date), "31 December");
    }

    #[test]
    fn ready_greets_by_name_and_offers_things_to_ask() {
        let greeting = greeting(&welcome(Face::Ready, Some("Keith")), false);
        assert_eq!(greeting.title, "Good morning, Keith");
        assert_eq!(greeting.line, "Try saying…");
        assert_eq!(
            greeting.offer,
            Offer::Ask(vec!["Remember my name".into(), "Flip a coin".into()])
        );
    }

    #[test]
    fn bare_offers_the_skills_and_to_chat_only_when_it_can() {
        let bare = welcome(Face::Bare, Some("Keith"));
        assert_eq!(greeting(&bare, false).title, "Hi, I'm Ari");
        let or = |can_chat| match greeting(&bare, can_chat).offer {
            Offer::Skills { or } => or,
            Offer::Ask(_) => panic!("nothing to ask yet"),
        };
        assert_eq!(or(false), "…or just type below.");
        assert!(or(true).contains("I can chat"));
    }
}
