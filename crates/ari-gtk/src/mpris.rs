//! Media controls over MPRIS: the player that's playing, or else one that's
//! paused, does what a skill's `media` action asks.

use std::cell::Cell;

use ari_desktop_core::media::{Command, Outcome};
use glib::prelude::*;
use gtk4::{gio, glib};

const PREFIX: &str = "org.mpris.MediaPlayer2.";
const PATH: &str = "/org/mpris/MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
/// How long a player gets to answer, in ms.
const TIMEOUT: i32 = 2000;

/// The player to act on, from each player's name and playback status: one
/// playing, else one paused, else none.
fn pick(players: &[(String, String)]) -> Option<&str> {
    ["Playing", "Paused"].iter().find_map(|wanted| {
        players
            .iter()
            .find(|(_, status)| status == wanted)
            .map(|(name, _)| name.as_str())
    })
}

/// Carry out `command`. `muted` is the volume a mute left behind, for the
/// unmute after it.
pub async fn control(command: Command, muted: &Cell<Option<f64>>) -> Outcome {
    match run(command, muted).await {
        Ok(outcome) => outcome,
        Err(error) => Outcome::Failed(error.to_string()),
    }
}

async fn run(command: Command, muted: &Cell<Option<f64>>) -> Result<Outcome, glib::Error> {
    let bus = gio::bus_get_future(gio::BusType::Session).await?;
    let names = call(
        &bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
        "ListNames",
        None,
    )
    .await?;
    let names: Vec<String> = names.child_value(0).get().unwrap_or_default();
    let mut players = Vec::new();
    for name in names.into_iter().filter(|n| n.starts_with(PREFIX)) {
        // A player that doesn't answer is left out rather than failing the rest.
        if let Ok(status) = property(&bus, &name, "PlaybackStatus").await
            && let Some(status) = status.get::<String>()
        {
            players.push((name, status));
        }
    }
    let Some(player) = pick(&players).map(str::to_string) else {
        return Ok(Outcome::NothingPlaying);
    };
    let method = |method| call(&bus, &player, PATH, PLAYER, method, None);
    let volume = match command {
        Command::Pause => return method("Pause").await.map(|_| Outcome::Done),
        Command::Play => return method("Play").await.map(|_| Outcome::Done),
        Command::Next => return method("Next").await.map(|_| Outcome::Done),
        Command::Previous => return method("Previous").await.map(|_| Outcome::Done),
        Command::Stop => return method("Stop").await.map(|_| Outcome::Done),
        Command::Volume(volume) => volume,
        Command::Louder(by) => {
            let now = property(&bus, &player, "Volume").await?;
            (now.get::<f64>().unwrap_or(1.0) + by).clamp(0.0, 1.0)
        }
        Command::Mute => {
            let now = property(&bus, &player, "Volume").await?;
            muted.set(now.get::<f64>());
            0.0
        }
        Command::Unmute => muted.take().unwrap_or(1.0),
    };
    let set = (PLAYER, "Volume", volume.to_variant()).to_variant();
    call(&bus, &player, PATH, PROPERTIES, "Set", Some(&set)).await?;
    Ok(match command {
        Command::Mute | Command::Unmute => Outcome::Done,
        _ => Outcome::VolumeAt((volume * 100.0).round() as u32),
    })
}

async fn call(
    bus: &gio::DBusConnection,
    name: &str,
    path: &str,
    interface: &str,
    method: &str,
    parameters: Option<&glib::Variant>,
) -> Result<glib::Variant, glib::Error> {
    bus.call_future(
        Some(name),
        path,
        interface,
        method,
        parameters,
        None,
        gio::DBusCallFlags::NONE,
        TIMEOUT,
    )
    .await
}

/// Player property `property` of player `name`.
async fn property(
    bus: &gio::DBusConnection,
    name: &str,
    property: &str,
) -> Result<glib::Variant, glib::Error> {
    let get = (PLAYER, property).to_variant();
    let reply = call(bus, name, PATH, PROPERTIES, "Get", Some(&get)).await?;
    // A `(v)` holding the value.
    Ok(reply
        .child_value(0)
        .as_variant()
        .unwrap_or_else(|| reply.child_value(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_player_playing_is_picked_before_a_paused_one() {
        let players = |list: &[(&str, &str)]| -> Vec<(String, String)> {
            list.iter()
                .map(|(n, s)| (n.to_string(), s.to_string()))
                .collect()
        };
        let both = players(&[("a.paused", "Paused"), ("b.playing", "Playing")]);
        assert_eq!(pick(&both), Some("b.playing"));
        let paused = players(&[("a.stopped", "Stopped"), ("b.paused", "Paused")]);
        assert_eq!(pick(&paused), Some("b.paused"));
        assert_eq!(pick(&players(&[("a.stopped", "Stopped")])), None);
        assert_eq!(pick(&[]), None);
    }
}
