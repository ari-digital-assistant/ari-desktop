//! What skills ask of the computer's media player.

use ari_core::envelope::MediaAction;

/// What a media action asks of a player.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Command {
    Pause,
    Play,
    Next,
    Previous,
    Stop,
    /// Set the volume to this (0 to 1).
    Volume(f64),
    /// Change the volume by this.
    Louder(f64),
    Mute,
    /// Back to the volume the last mute left.
    Unmute,
}

/// What came of it.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    Done,
    /// The volume it's at now, as a percentage.
    VolumeAt(u32),
    NothingPlaying,
    Failed(String),
}

/// The command `action` is, or None when it isn't one a player carries out.
pub fn command(action: &MediaAction) -> Option<Command> {
    Some(match action.action.as_str() {
        "pause" => Command::Pause,
        "resume" => Command::Play,
        "next" => Command::Next,
        "previous" => Command::Previous,
        "stop" => Command::Stop,
        "volume" => match (action.mute, action.level, action.direction.as_deref()) {
            (Some(true), _, _) => Command::Mute,
            (Some(false), _, _) => Command::Unmute,
            (None, Some(level), _) => Command::Volume(level.clamp(0, 100) as f64 / 100.0),
            (None, None, Some("up")) => Command::Louder(0.1),
            (None, None, Some("down")) => Command::Louder(-0.1),
            _ => return None,
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn media(action: &str) -> MediaAction {
        MediaAction {
            action: action.into(),
            query: None,
            service: None,
            direction: None,
            level: None,
            mute: None,
        }
    }

    #[test]
    fn transport_actions_are_the_player_s_buttons() {
        assert_eq!(command(&media("pause")), Some(Command::Pause));
        assert_eq!(command(&media("resume")), Some(Command::Play));
        assert_eq!(command(&media("next")), Some(Command::Next));
        assert_eq!(command(&media("previous")), Some(Command::Previous));
        assert_eq!(command(&media("stop")), Some(Command::Stop));
        assert_eq!(command(&media("play")), None);
        assert_eq!(command(&media("shuffle")), None);
    }

    #[test]
    fn volume_is_muting_first_then_a_level_then_a_direction() {
        let volume = |mute, level, direction: Option<&str>| {
            command(&MediaAction {
                mute,
                level,
                direction: direction.map(Into::into),
                ..media("volume")
            })
        };
        assert_eq!(volume(Some(true), Some(50), None), Some(Command::Mute));
        assert_eq!(volume(Some(false), None, None), Some(Command::Unmute));
        assert_eq!(
            volume(None, Some(40), Some("up")),
            Some(Command::Volume(0.4))
        );
        assert_eq!(volume(None, Some(140), None), Some(Command::Volume(1.0)));
        assert_eq!(volume(None, None, Some("up")), Some(Command::Louder(0.1)));
        assert_eq!(
            volume(None, None, Some("down")),
            Some(Command::Louder(-0.1))
        );
        assert_eq!(volume(None, None, None), None);
    }
}
