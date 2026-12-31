//! The music services this computer can play, for skills that play music by
//! name. The user switches each on or off on the Music skill's page. One
//! with an app here plays in it, which the app says
//! ([`crate::platform::MusicPlayers`]). For the rest the skill opens their
//! web player instead.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock, mpsc};
use std::time::Duration;

use ari_skill_loader::platform_capabilities::MediaServicesProvider;
use tokio::runtime::Handle;
use tracing::warn;

use crate::platform::MusicPlayers;

/// How long finding the apps can take.
const TIMEOUT: Duration = Duration::from_secs(2);

/// A music service skills know.
pub struct Service {
    pub id: &'static str,
    pub name: &'static str,
}

pub const SERVICES: [Service; 5] = [
    Service {
        id: "spotify",
        name: "Spotify",
    },
    Service {
        id: "apple_music",
        name: "Apple Music",
    },
    Service {
        id: "tidal",
        name: "Tidal",
    },
    Service {
        id: "deezer",
        name: "Deezer",
    },
    Service {
        id: "amazon_music",
        name: "Amazon Music",
    },
];

pub struct MusicApps {
    tokio: Handle,
    players: Arc<dyn MusicPlayers>,
    /// What the user switched on or off, by service.
    chosen: RwLock<HashMap<String, bool>>,
}

impl MusicApps {
    pub fn new(
        tokio: Handle,
        players: Arc<dyn MusicPlayers>,
        chosen: HashMap<String, bool>,
    ) -> Self {
        Self {
            tokio,
            players,
            chosen: RwLock::new(chosen),
        }
    }

    /// The services with an app here.
    pub async fn installed(&self) -> HashSet<&'static str> {
        self.players.installed().await
    }

    /// Switch `service` on or off.
    pub fn choose(&self, service: &str, on: bool) {
        self.chosen
            .write()
            .expect("music choices lock poisoned")
            .insert(service.to_string(), on);
    }

    /// Whether `service` is switched on. One the user hasn't switched is on
    /// when its app is installed.
    pub fn is_on(&self, service: &str, has_app: bool) -> bool {
        is_on(
            &self.chosen.read().expect("music choices lock poisoned"),
            service,
            has_app,
        )
    }

    /// The services switched on, apps and web ones.
    fn switched_on(&self) -> (Vec<String>, Vec<String>) {
        let (sender, receiver) = mpsc::channel();
        let installed = self.players.installed();
        self.tokio.spawn(async move {
            let _ = sender.send(installed.await);
        });
        let apps = receiver.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
            warn!("finding the installed music apps took too long");
            HashSet::new()
        });
        split(
            &self.chosen.read().expect("music choices lock poisoned"),
            &apps,
        )
    }
}

impl MediaServicesProvider for MusicApps {
    fn installed_services(&self) -> Vec<String> {
        self.switched_on().0
    }

    fn web_services(&self) -> Vec<String> {
        self.switched_on().1
    }
}

fn is_on(chosen: &HashMap<String, bool>, service: &str, has_app: bool) -> bool {
    chosen.get(service).copied().unwrap_or(has_app)
}

/// The services switched on, split into those with an app in `apps` and
/// those played in the browser.
fn split(chosen: &HashMap<String, bool>, apps: &HashSet<&str>) -> (Vec<String>, Vec<String>) {
    let (mut installed, mut web) = (Vec::new(), Vec::new());
    for service in &SERVICES {
        let has_app = apps.contains(service.id);
        if !is_on(chosen, service.id, has_app) {
            continue;
        }
        if has_app {
            installed.push(service.id.to_string());
        } else {
            web.push(service.id.to_string());
        }
    }
    (installed, web)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_installed_apps_are_on_until_switched_off() {
        let apps = HashSet::from(["spotify", "apple_music"]);
        let (installed, web) = split(&HashMap::new(), &apps);
        assert_eq!(installed, ["spotify", "apple_music"]);
        assert!(web.is_empty());

        let chosen = HashMap::from([("spotify".to_string(), false)]);
        assert_eq!(split(&chosen, &apps).0, ["apple_music"]);
    }

    #[test]
    fn a_service_switched_on_without_an_app_plays_in_the_browser() {
        let apps = HashSet::from(["spotify"]);
        let chosen = HashMap::from([
            ("tidal".to_string(), true),
            ("apple_music".to_string(), true),
        ]);
        let (installed, web) = split(&chosen, &apps);
        assert_eq!(installed, ["spotify"]);
        assert_eq!(web, ["apple_music", "tidal"]);
    }
}
