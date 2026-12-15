//! Which music services this computer has an app for, for skills that play
//! music by name. Spotify makes an app for Linux; Apple doesn't, and Apple
//! Music plays through Cider instead (see `cider`). However an app is
//! installed (Flatpak, snap or a package) it claims its own links, and the
//! OpenURI portal says whether something does, inside the sandbox too.

use std::sync::mpsc;
use std::time::Duration;

use ari_skill_loader::platform_capabilities::MediaServicesProvider;
use ashpd::desktop::open_uri::{OpenURIProxy, SchemeSupportedOptions};
use tokio::runtime::Handle;
use tracing::warn;

/// How long the portal gets to answer.
const TIMEOUT: Duration = Duration::from_secs(2);

/// Each service skills know that an app here can play, and the links that
/// app claims.
const SERVICES: [(&str, &str); 2] = [("spotify", "spotify"), ("apple_music", "cider")];

pub struct MusicApps {
    tokio: Handle,
}

impl MusicApps {
    pub fn new(tokio: Handle) -> Self {
        Self { tokio }
    }
}

impl MediaServicesProvider for MusicApps {
    fn installed_services(&self) -> Vec<String> {
        let (sender, receiver) = mpsc::channel();
        self.tokio.spawn(async move {
            let mut installed = Vec::new();
            for (service, scheme) in SERVICES {
                match claimed(scheme).await {
                    Ok(true) => installed.push(service.to_string()),
                    Ok(false) => {}
                    Err(error) => {
                        warn!(%error, scheme, "the portal didn't say whether an app opens these links");
                    }
                }
            }
            let _ = sender.send(installed);
        });
        receiver.recv_timeout(TIMEOUT).unwrap_or_else(|_| {
            warn!("the portal didn't say in time which music apps are installed");
            Vec::new()
        })
    }
}

/// Whether Cider is installed, so Apple Music can play through it.
pub async fn has_cider() -> bool {
    claimed("cider").await.unwrap_or_else(|error| {
        warn!(%error, "the portal didn't say whether Cider is installed");
        false
    })
}

/// Whether an app on this computer opens links of type `scheme`.
async fn claimed(scheme: &str) -> ashpd::Result<bool> {
    OpenURIProxy::new()
        .await?
        .scheme_supported(scheme, SchemeSupportedOptions::default())
        .await
}
