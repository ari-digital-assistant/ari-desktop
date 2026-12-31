//! Apple Music through Cider. Apple makes no Apple Music app for Linux, and
//! Cider is the one people use, so Ari asks Cider to find a song and play
//! it. Cider answers on this computer only, at the address below, and wants
//! an access key the user makes in its settings, unless they turned that
//! off. The key is kept in the keyring, as if a skill's secret setting.
//!
//! [`Cider`] blocks: run it off the main loop.

use std::thread;
use std::time::{Duration, Instant};

use reqwest::StatusCode;
use reqwest::blocking::{Client, RequestBuilder, Response};
use serde_json::{Value, json};
use tracing::warn;

use crate::ari::Ari;
use crate::i18n::gettext;
use crate::main_loop::background;
use crate::skills;

/// Where the access key is kept.
pub const KEY: (&str, &str) = ("cider", "key");

const API: &str = "http://localhost:10767/api/v1";

/// The song Cider was asked to play.
#[derive(Debug, PartialEq)]
pub struct Song {
    pub title: String,
    pub artist: String,
}

#[derive(Debug, PartialEq)]
pub enum Error {
    /// Cider isn't running, or its API is turned off.
    NotRunning,
    /// Cider wants an access key and wasn't given one it takes.
    Refused,
    /// Nothing on Apple Music matched.
    NotFound,
    /// Cider answered with something Ari didn't expect.
    Failed(String),
}

pub struct Cider {
    client: Client,
    key: Option<String>,
}

impl Cider {
    /// Cider at its usual address, sent `key` if there is one.
    pub fn new(key: Option<String>) -> Result<Self, Error> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(2))
            .timeout(Duration::from_secs(10))
            .build()
            .map_err(|error| Error::Failed(error.to_string()))?;
        Ok(Self { client, key })
    }

    /// Whether Cider answers and takes the key.
    pub fn check(&self) -> Result<(), Error> {
        self.send(self.client.get(format!("{API}/playback/active")))
            .map(drop)
    }

    /// Find `query` on Apple Music and play the best match. Cider may still
    /// be starting: it's asked again until it answers or `wait` is up.
    pub fn play(&self, query: &str, wait: Duration) -> Result<Song, Error> {
        let started = Instant::now();
        loop {
            match self.play_now(query) {
                Err(Error::NotRunning | Error::Failed(_)) if started.elapsed() < wait => {
                    thread::sleep(Duration::from_millis(500));
                }
                played => return played,
            }
        }
    }

    fn play_now(&self, query: &str) -> Result<Song, Error> {
        let found = self.apple_music(&search_path(&self.storefront()?, query))?;
        let (id, song) = best_match(&found)?;
        self.send(
            self.client
                .post(format!("{API}/playback/play-item"))
                .json_body(&json!({ "type": "songs", "id": id })),
        )?;
        Ok(song)
    }

    /// The country of the signed-in account, whose catalogue it can play.
    /// Cider's API answers a moment before Cider has signed in to Apple
    /// Music, and until then it can't say: a search then finds nothing.
    fn storefront(&self) -> Result<String, Error> {
        let answer = self.apple_music("/v1/me/storefront")?;
        answer
            .pointer("/data/0/id")
            .and_then(Value::as_str)
            .map(str::to_string)
            .ok_or_else(|| Error::Failed(format!("no storefront in {answer}")))
    }

    /// Ask Apple Music's API for `path`, through Cider, signed in as its user.
    fn apple_music(&self, path: &str) -> Result<Value, Error> {
        let answer = self.send(
            self.client
                .post(format!("{API}/amapi/run-v3"))
                .json_body(&json!({ "path": path })),
        )?;
        let text = answer
            .text()
            .map_err(|error| Error::Failed(error.to_string()))?;
        let mut answer: Value =
            serde_json::from_str(&text).map_err(|error| Error::Failed(error.to_string()))?;
        // Cider wraps Apple's answer.
        Ok(answer.get_mut("data").map(Value::take).unwrap_or(answer))
    }

    fn send(&self, request: RequestBuilder) -> Result<Response, Error> {
        let request = match &self.key {
            Some(key) => request.header("apptoken", key),
            None => request,
        };
        let response = request.send().map_err(|error| {
            if error.is_connect() {
                Error::NotRunning
            } else {
                Error::Failed(error.to_string())
            }
        })?;
        match response.status() {
            status if status.is_success() => Ok(response),
            StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => Err(Error::Refused),
            status => Err(Error::Failed(format!(
                "{status}: {}",
                response.text().unwrap_or_default()
            ))),
        }
    }
}

trait JsonBody {
    fn json_body(self, body: &Value) -> Self;
}

impl JsonBody for RequestBuilder {
    fn json_body(self, body: &Value) -> Self {
        self.header("content-type", "application/json")
            .body(body.to_string())
    }
}

/// Apple Music's search for songs matching `query` in `storefront`.
fn search_path(storefront: &str, query: &str) -> String {
    let mut url = reqwest::Url::parse("http://apple.invalid").expect("a fixed URL parses");
    url.set_path(&format!("/v1/catalog/{storefront}/search"));
    url.query_pairs_mut()
        .append_pair("term", query)
        .append_pair("types", "songs")
        .append_pair("limit", "1");
    format!("{}?{}", url.path(), url.query().unwrap_or_default())
}

/// The first song in a search's answer: its id and what it's called.
fn best_match(found: &Value) -> Result<(String, Song), Error> {
    let Some(results) = found.get("results") else {
        return Err(Error::Failed(format!("no search results in {found}")));
    };
    let song = results.pointer("/songs/data/0").ok_or(Error::NotFound)?;
    let text = |value: Option<&Value>| value?.as_str().map(str::to_string);
    let attributes = song.get("attributes");
    match (
        text(song.get("id")),
        text(attributes.and_then(|a| a.get("name"))),
        text(attributes.and_then(|a| a.get("artistName"))),
    ) {
        (Some(id), Some(title), Some(artist)) => Ok((id, Song { title, artist })),
        _ => Err(Error::Failed(format!("a song without its details: {song}"))),
    }
}

/// Keep the access key `typed`, then check it with Cider. What to tell the
/// user.
pub async fn keep_key(ari: &Ari, typed: String) -> String {
    let (skill, key) = KEY;
    if let Err(error) = ari.engine.settings.set(skill, key, &typed, true).await {
        return skills::saving_failed(&error);
    }
    let checked = background(move || Cider::new(Some(typed))?.check())
        .await
        .unwrap_or_else(|_| Err(Error::Failed("the check panicked".to_string())));
    match checked {
        Ok(()) => gettext("Cider took the key."),
        Err(Error::Refused) => gettext("Cider turned that key down."),
        Err(Error::NotRunning) => gettext("Key saved. Open Cider to check that it works."),
        Err(error) => {
            warn!(?error, "Cider didn't answer the key's check as expected");
            gettext("Key saved, but Cider didn't answer as expected.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_is_escaped_in_the_search() {
        assert_eq!(
            search_path("gb", "hotel california & more"),
            "/v1/catalog/gb/search?term=hotel+california+%26+more&types=songs&limit=1"
        );
    }

    #[test]
    fn the_first_song_found_is_played() {
        let found = json!({ "results": { "songs": { "data": [
            { "id": "1440871427", "attributes": {
                "name": "Hotel California", "artistName": "Eagles" } },
            { "id": "2", "attributes": { "name": "Other", "artistName": "Else" } }
        ] } } });
        assert_eq!(
            best_match(&found),
            Ok((
                "1440871427".to_string(),
                Song {
                    title: "Hotel California".to_string(),
                    artist: "Eagles".to_string(),
                }
            ))
        );
    }

    #[test]
    fn no_songs_is_no_match() {
        assert_eq!(best_match(&json!({ "results": {} })), Err(Error::NotFound));
    }

    #[test]
    fn an_answer_without_results_is_asked_again() {
        // What Cider answers before it has signed in.
        assert!(matches!(best_match(&json!({})), Err(Error::Failed(_))));
    }
}
