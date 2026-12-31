//! Telling the phone before this computer sleeps or shuts down, so the alarms
//! and timers on standby there move to it at once rather than once it notices
//! the computer has gone. A logind delay inhibitor holds the sleep back until
//! the phone has them, or a few seconds at most (`ari_devices`' `AWAY_WAIT`),
//! and is taken again on waking.

use std::sync::{Arc, Weak};

use ari_desktop_core::i18n::gettext;
use ari_devices::Network;
use futures_util::{StreamExt, stream};
use tokio::runtime::Handle;
use tracing::{info, warn};
use zbus::OwnedFd;
use zbus::{Connection, proxy};

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait Manager {
    fn inhibit(&self, what: &str, who: &str, why: &str, mode: &str) -> zbus::Result<OwnedFd>;

    #[zbus(signal)]
    fn prepare_for_sleep(&self, start: bool) -> zbus::Result<()>;

    #[zbus(signal)]
    fn prepare_for_shutdown(&self, start: bool) -> zbus::Result<()>;
}

/// Tell `network`'s phones before each sleep or shutdown, for as long as
/// logind runs.
pub fn follow(tokio: &Handle, network: &Arc<Network>) {
    let network = Arc::downgrade(network);
    tokio.spawn(async move {
        if let Err(error) = run(network).await {
            warn!(%error, "can't tell the phone before this computer sleeps");
        }
    });
}

async fn run(network: Weak<Network>) -> zbus::Result<()> {
    let bus = Connection::system().await?;
    let manager = ManagerProxy::new(&bus).await?;
    let sleeping = manager
        .receive_prepare_for_sleep()
        .await?
        .map(|signal| signal.args().map(|args| args.start));
    let shutting = manager
        .receive_prepare_for_shutdown()
        .await?
        .map(|signal| signal.args().map(|args| args.start));
    let mut going = stream::select(sleeping, shutting);
    let mut held = Some(inhibit(&manager).await?);
    while let Some(start) = going.next().await {
        if start? {
            let Some(network) = network.upgrade() else {
                return Ok(());
            };
            info!("this computer is going to sleep: its phones take over");
            let _ = tokio::task::spawn_blocking(move || network.away()).await;
            // Closing it lets the sleep go ahead.
            held = None;
        } else if held.is_none() {
            held = Some(inhibit(&manager).await?);
        }
    }
    drop(held);
    Ok(())
}

async fn inhibit(manager: &ManagerProxy<'_>) -> zbus::Result<OwnedFd> {
    manager
        .inhibit(
            "sleep:shutdown",
            "Ari",
            &gettext("Moving alarms and timers to your phone"),
            "delay",
        )
        .await
}
