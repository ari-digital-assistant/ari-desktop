//! When to show what's new in a release: once, the first time the window
//! opens after an update, as on Android. Each app words its own notes.

use crate::settings::Settings;

/// The version whose notes have been dealt with. Empty before there were any.
const SEEN: &str = "whats-new-seen";

/// Whether to show the notes written for release `notes_version`, on a `fresh`
/// install or not. They count as shown from now on.
pub fn due(settings: &Settings, notes_version: &str, fresh: bool) -> bool {
    let version = env!("CARGO_PKG_VERSION");
    let seen = settings.string(SEEN);
    if seen != version {
        settings.set_string(SEEN, version);
    }
    show(&seen, version, notes_version, fresh)
}

/// Whether to show the notes: once per version, never on a `fresh` install,
/// which gets first run instead, and only those written for `version`.
fn show(seen: &str, version: &str, notes_version: &str, fresh: bool) -> bool {
    !fresh && seen != version && version == notes_version
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_notes_show_once_after_an_update() {
        // From a build without them, and from an older release.
        assert!(show("", "0.2.0", "0.2.0", false));
        assert!(show("0.1.0", "0.2.0", "0.2.0", false));
        assert!(!show("0.2.0", "0.2.0", "0.2.0", false));
    }

    #[test]
    fn a_fresh_install_and_another_release_s_notes_show_nothing() {
        assert!(!show("", "0.2.0", "0.2.0", true));
        assert!(!show("0.1.0", "0.2.0", "0.1.0", false));
    }
}
