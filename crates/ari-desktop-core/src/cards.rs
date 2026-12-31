//! The cards skills put in the conversation, kept on disk so a timer's card
//! and its deadline outlast a restart.

use std::path::PathBuf;

use ari_core::envelope::{Card, PresentationEnvelope};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tracing::warn;

use crate::store;

/// A card as its skill sent it, which is how it's kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Kept {
    skill_id: String,
    card: Value,
    /// Its countdown has reached its deadline, which has been dealt with.
    #[serde(default)]
    done: bool,
    /// The paired phone it moved to, which rings it now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    moved: Option<String>,
}

pub struct Cards {
    path: PathBuf,
    /// Oldest first, each with what it was read from.
    cards: Vec<(Card, Kept)>,
}

impl Cards {
    pub fn open(path: PathBuf) -> Self {
        let kept: Vec<Kept> = store::load(&path);
        let cards = kept
            .into_iter()
            .filter_map(|kept| Some((read(&kept)?, kept)))
            .collect();
        Self { path, cards }
    }

    pub fn get(&self, id: &str) -> Option<&Card> {
        self.cards.iter().map(|(card, _)| card).find(|c| c.id == id)
    }

    /// Every card, oldest first.
    pub fn all(&self) -> impl Iterator<Item = &Card> {
        self.cards.iter().map(|(card, _)| card)
    }

    /// The cards in skill `skill_id`'s envelope `json`, each replacing the
    /// one with its id. What they are, in the envelope's order.
    pub fn put(&mut self, json: &Value, skill_id: &str) -> Vec<Card> {
        let raw = json.get("cards").and_then(Value::as_array);
        let mut put = Vec::new();
        for card in raw.into_iter().flatten() {
            let kept = Kept {
                skill_id: skill_id.to_string(),
                card: card.clone(),
                done: false,
                moved: None,
            };
            let Some(card) = read(&kept) else { continue };
            match self.cards.iter_mut().find(|(c, _)| c.id == card.id) {
                Some(slot) => *slot = (card.clone(), kept),
                None => self.cards.push((card.clone(), kept)),
            }
            put.push(card);
        }
        put
    }

    /// The cards whose countdown has something to do at its deadline, which
    /// hasn't come yet or hasn't been dealt with.
    pub fn pending(&self) -> impl Iterator<Item = &Card> {
        self.cards
            .iter()
            .filter(|(card, kept)| {
                !kept.done && card.countdown_to_ts_ms.is_some() && card.on_complete.is_some()
            })
            .map(|(card, _)| card)
    }

    /// What this computer has to put on standby on its phone: each pending
    /// card that hasn't moved to it, as its skill sent it.
    pub fn standby(&self) -> impl Iterator<Item = (&str, &Value)> {
        self.cards
            .iter()
            .filter(|(card, kept)| {
                kept.moved.is_none()
                    && !kept.done
                    && card.countdown_to_ts_ms.is_some()
                    && card.on_complete.is_some()
            })
            .map(|(_, kept)| (kept.skill_id.as_str(), &kept.card))
    }

    /// Card `id` moved to the paired phone named `to`. False when there's no
    /// such card.
    pub fn moved(&mut self, id: &str, to: &str) -> bool {
        let Some((_, kept)) = self.cards.iter_mut().find(|(c, _)| c.id == id) else {
            return false;
        };
        kept.moved = Some(to.to_string());
        true
    }

    /// The phone card `id` moved to, if it did.
    pub fn moved_to(&self, id: &str) -> Option<&str> {
        self.cards
            .iter()
            .find(|(c, _)| c.id == id)
            .and_then(|(_, kept)| kept.moved.as_deref())
    }

    /// Card `id`'s deadline has been dealt with.
    pub fn done(&mut self, id: &str) {
        if let Some((_, kept)) = self.cards.iter_mut().find(|(c, _)| c.id == id) {
            kept.done = true;
        }
    }

    pub fn remove(&mut self, id: &str) -> Option<Card> {
        let at = self.cards.iter().position(|(c, _)| c.id == id)?;
        Some(self.cards.remove(at).0)
    }

    pub fn save(&self) {
        let kept: Vec<&Kept> = self.cards.iter().map(|(_, kept)| kept).collect();
        if let Err(error) = store::save(&self.path, &kept) {
            warn!(%error, path = %self.path.display(), "couldn't save the cards");
        }
    }
}

/// The card `kept` holds, read the way its envelope was.
fn read(kept: &Kept) -> Option<Card> {
    let envelope = json!({ "v": 1, "cards": [kept.card] });
    PresentationEnvelope::from_value(&envelope, &kept.skill_id)?
        .cards
        .into_iter()
        .next()
}

/// `ms` left as minutes and seconds, or hours too, never below zero.
pub fn left(ms: i64) -> String {
    // Up to the second, so a fresh one-minute timer shows 1:00, not 0:59.
    let seconds = (ms.max(0) + 999) / 1000;
    let (hours, minutes, seconds) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    if hours > 0 {
        format!("{hours}:{minutes:02}:{seconds:02}")
    } else {
        format!("{minutes}:{seconds:02}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn timer(id: &str, title: &str) -> Value {
        json!({
            "id": id,
            "title": title,
            "countdown_to_ts_ms": 1_744_648_920_000_i64,
            "actions": [{"id": "cancel", "label": "Cancel", "utterance": "aricanceltimer t1"}],
            "on_complete": {"alert": {"id": "alert_t1", "title": "Pasta timer done"}},
        })
    }

    #[test]
    fn a_card_is_put_kept_and_read_back_after_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        let mut cards = Cards::open(path.clone());
        let put = cards.put(
            &json!({"v": 1, "cards": [timer("card_t1", "Pasta")]}),
            "dev.heyari.timer",
        );
        assert_eq!(put.len(), 1);
        cards.save();
        assert!(path.is_file());

        let reopened = Cards::open(path);
        let card = reopened.get("card_t1").unwrap();
        assert_eq!(card.title, "Pasta");
        assert_eq!(card.skill_id, "dev.heyari.timer");
        assert_eq!(card.countdown_to_ts_ms, Some(1_744_648_920_000));
        let alert = card.on_complete.as_ref().unwrap().alert.as_ref().unwrap();
        assert_eq!(alert.id, "alert_t1");
    }

    #[test]
    fn a_card_sent_again_replaces_the_one_with_its_id_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let mut cards = Cards::open(dir.path().join("cards.json"));
        let envelope = json!({"v": 1, "cards": [timer("a", "First"), timer("b", "Second")]});
        cards.put(&envelope, "dev.heyari.timer");
        cards.put(
            &json!({"v": 1, "cards": [timer("a", "First, moved")]}),
            "dev.heyari.timer",
        );
        let titles: Vec<&str> = cards.all().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["First, moved", "Second"]);
    }

    #[test]
    fn a_card_the_engine_would_not_read_is_left_out() {
        let dir = tempfile::tempdir().unwrap();
        let mut cards = Cards::open(dir.path().join("cards.json"));
        let put = cards.put(
            &json!({"v": 1, "cards": [{"id": "no_title"}, timer("ok", "Fine")]}),
            "dev.heyari.timer",
        );
        assert_eq!(
            put.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
            ["ok"]
        );
    }

    #[test]
    fn a_deadline_dealt_with_stays_dealt_with_until_the_card_is_sent_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        let mut cards = Cards::open(path.clone());
        let envelope = json!({"v": 1, "cards": [
            timer("t1", "Pasta"),
            {"id": "plain", "title": "No countdown"},
            {"id": "ticking", "title": "Countdown only", "countdown_to_ts_ms": 5},
        ]});
        cards.put(&envelope, "dev.heyari.timer");
        let pending = |cards: &Cards| cards.pending().map(|c| c.id.clone()).collect::<Vec<_>>();
        assert_eq!(pending(&cards), ["t1"]);

        cards.done("t1");
        cards.save();
        let mut cards = Cards::open(path);
        assert!(pending(&cards).is_empty());
        assert!(cards.get("t1").is_some());

        cards.put(
            &json!({"v": 1, "cards": [timer("t1", "Pasta, longer")]}),
            "dev.heyari.timer",
        );
        assert_eq!(pending(&cards), ["t1"]);
    }

    #[test]
    fn a_card_that_moved_to_the_phone_is_no_longer_on_standby_but_stays_listed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cards.json");
        let mut cards = Cards::open(path.clone());
        let envelope = json!({"v": 1, "cards": [
            timer("t1", "Pasta"),
            timer("t2", "Eggs"),
            {"id": "plain", "title": "No countdown"},
        ]});
        cards.put(&envelope, "dev.heyari.timer");
        let standby = |cards: &Cards| {
            cards
                .standby()
                .map(|(skill, card)| format!("{skill} {}", card["id"].as_str().unwrap()))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            standby(&cards),
            ["dev.heyari.timer t1", "dev.heyari.timer t2"]
        );

        assert!(cards.moved("t1", "Pixel"));
        assert!(!cards.moved("gone", "Pixel"));
        cards.done("t2");
        cards.save();
        let cards = Cards::open(path);
        assert!(standby(&cards).is_empty());
        assert_eq!(cards.moved_to("t1"), Some("Pixel"));
        assert_eq!(cards.moved_to("t2"), None);
        assert_eq!(cards.all().count(), 3);
    }

    #[test]
    fn removing_a_card_returns_it_and_it_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let mut cards = Cards::open(dir.path().join("cards.json"));
        cards.put(&json!({"v": 1, "cards": [timer("a", "Pasta")]}), "s");
        assert_eq!(cards.remove("a").map(|c| c.title), Some("Pasta".into()));
        assert!(cards.remove("a").is_none());
        assert_eq!(cards.all().count(), 0);
    }

    #[test]
    fn time_left_reads_as_minutes_and_seconds_rounding_up() {
        assert_eq!(left(60_000), "1:00");
        assert_eq!(left(59_001), "1:00");
        assert_eq!(left(59_000), "0:59");
        assert_eq!(left(600_000), "10:00");
        assert_eq!(left(3_600_000), "1:00:00");
        assert_eq!(left(3_725_000), "1:02:05");
        assert_eq!(left(0), "0:00");
        assert_eq!(left(-5_000), "0:00");
    }
}
