//! The conversation's field: Ari's typed commands to offer, and what the
//! user sent before.

use ari_engine::slash_command::SlashCommand;

/// One of Ari's typed commands, as the composer lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Command {
    /// What follows the `/`.
    pub name: &'static str,
    pub description: &'static str,
    /// Whether words go after it ("/remember I like tea").
    pub takes_argument: bool,
}

/// The engine's typed commands, described in `locale`.
pub fn commands(locale: &str) -> Vec<Command> {
    SlashCommand::ALL
        .into_iter()
        .map(|command| Command {
            name: command.name(),
            description: command.description_for(locale),
            takes_argument: command.takes_argument(),
        })
        .collect()
}

/// The commands to offer while `typed` is a `/` and the start of a
/// command's name. Once a space follows the name, the user is past choosing.
pub fn matching<'a>(typed: &str, commands: &'a [Command]) -> Vec<&'a Command> {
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

/// What the user has sent, for Up and Down in the composer.
#[derive(Default)]
pub struct History {
    sent: Vec<String>,
    /// The message shown in the composer, if it's one from here.
    at: Option<usize>,
    /// What was typed before stepping back, for stepping forward past the end.
    draft: String,
}

impl History {
    pub fn push(&mut self, text: String) {
        self.sent.push(text);
        self.at = None;
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The message before the one shown, keeping `typed` for later. None at
    /// the oldest.
    pub fn back(&mut self, typed: &str) -> Option<String> {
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
    pub fn forward(&mut self) -> Option<String> {
        let at = self.at?;
        if at + 1 < self.sent.len() {
            self.at = Some(at + 1);
            return Some(self.sent[at + 1].clone());
        }
        self.at = None;
        Some(std::mem::take(&mut self.draft))
    }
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
