//! Which music services this computer has an app for, for skills that play
//! music by name. Of the services skills know, only Spotify makes an app for
//! Linux. However it's installed (Flatpak, snap or a package) it claims
//! `spotify:` links, and the OpenURI portal says whether something does,
//! inside the sandbox too.

use std::sync::mpsc;
use std::time::Duration;

use ari_skill_loader::platform_capabilities::MediaServicesProvider;
use ashpd::desktop::open_uri::{OpenURIProxy, SchemeSupportedOptions};
use tokio::runtime::Handle;
use tracing::warn;

/// How long the portal gets to answer.
const TIMEOUT: Duration = Duration::from_secs(2);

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
            let _ = sender.send(claimed("spotify").await);
        });
        match receiver.recv_timeout(TIMEOUT) {
            Ok(Ok(true)) => vec!["spotify".to_string()],
            Ok(Ok(false)) => Vec::new(),
            Ok(Err(error)) => {
                warn!(%error, "the portal didn't say whether Spotify is installed");
                Vec::new()
            }
            Err(_) => {
                warn!("the portal didn't say in time whether Spotify is installed");
                Vec::new()
            }
        }
    }
}

/// Whether an app on this computer opens links of type `scheme`.
async fn claimed(scheme: &str) -> ashpd::Result<bool> {
    OpenURIProxy::new()
        .await?
        .scheme_supported(scheme, SchemeSupportedOptions::default())
        .await
}
