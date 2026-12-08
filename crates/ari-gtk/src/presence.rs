//! Whether someone is using this computer: the screen unlocked, and typing or
//! pointer movement in the last 30 seconds. The wake vote asks it when this
//! computer claims a wake, and the alarm rule in Stage 7 will too.
//!
//! Input comes from the compositor's idle notifications (`ext-idle-notify`)
//! where it has them: KDE, Hyprland, Sway, niri and COSMIC. GNOME's Mutter
//! doesn't, so there it comes from Mutter's idle monitor on D-Bus. The lock
//! comes from logind's `LockedHint`, which GNOME and KDE set; a locker that
//! doesn't (Hyprland's hyprlock) is caught by the 30 seconds instead. With
//! nothing to tell input by (an X11 session), this computer never counts as
//! in use, and the clearest device answers.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures_util::StreamExt;
use tokio::runtime::Handle;
use tracing::{info, warn};
use wayland_client::globals::{GlobalListContents, registry_queue_init};
use wayland_client::protocol::{wl_registry, wl_seat};
use wayland_client::{Connection, Dispatch, Proxy, QueueHandle};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notification_v1::{
    self, ExtIdleNotificationV1,
};
use wayland_protocols::ext::idle_notify::v1::client::ext_idle_notifier_v1::ExtIdleNotifierV1;
use zbus::{Connection as Bus, OwnedObjectPath, proxy};

/// How long without input before nobody is using this computer.
const IDLE_MS: u32 = 30_000;

#[derive(Default)]
pub struct Presence {
    /// Something tells input: the compositor or Mutter.
    watching: AtomicBool,
    /// No input for [`IDLE_MS`].
    idle: AtomicBool,
    locked: AtomicBool,
}

impl Presence {
    /// Start following input and the lock. `tokio` runs the D-Bus side.
    pub fn start(tokio: Handle) -> Arc<Self> {
        let presence = Arc::new(Self::default());
        {
            let presence = presence.clone();
            tokio.spawn(async move {
                if let Err(error) = follow_lock(&presence).await {
                    warn!(%error, "can't tell when the screen is locked");
                }
            });
        }
        let following = presence.clone();
        let spawned = std::thread::Builder::new()
            .name("AriPresence".into())
            .spawn(move || {
                if follow_compositor(&following) {
                    return;
                }
                tokio.spawn(async move {
                    if let Err(error) = follow_mutter(&following).await {
                        info!(%error, "nothing tells when this computer is used");
                    }
                });
            });
        if let Err(error) = spawned {
            warn!(%error, "couldn't start following input");
        }
        presence
    }

    pub fn in_use(&self) -> bool {
        self.watching.load(Ordering::Relaxed)
            && !self.idle.load(Ordering::Relaxed)
            && !self.locked.load(Ordering::Relaxed)
    }
}

/// Follow the compositor's idle notifications on a Wayland connection of
/// this thread's own, for as long as the compositor runs. False at once when
/// it has none.
fn follow_compositor(presence: &Arc<Presence>) -> bool {
    let Ok(connection) = Connection::connect_to_env() else {
        return false;
    };
    let Ok((globals, mut queue)) = registry_queue_init::<Idle>(&connection) else {
        return false;
    };
    let handle = queue.handle();
    let (Ok(notifier), Ok(seat)) = (
        globals.bind::<ExtIdleNotifierV1, _, _>(&handle, 1..=2, ()),
        globals.bind::<wl_seat::WlSeat, _, _>(&handle, 1..=1, ()),
    ) else {
        return false;
    };
    // Version 2 counts input alone: with the first, a video playing holds
    // off idleness, and someone watching from across the room would count
    // as using the computer.
    let _notification = if notifier.version() >= 2 {
        notifier.get_input_idle_notification(IDLE_MS, &seat, &handle, ())
    } else {
        notifier.get_idle_notification(IDLE_MS, &seat, &handle, ())
    };
    presence.watching.store(true, Ordering::Relaxed);
    info!(
        version = notifier.version(),
        "following input through the compositor"
    );
    let mut idle = Idle(presence.clone());
    while queue.blocking_dispatch(&mut idle).is_ok() {}
    presence.watching.store(false, Ordering::Relaxed);
    warn!("the compositor's idle notifications stopped");
    true
}

struct Idle(Arc<Presence>);

impl Dispatch<ExtIdleNotificationV1, ()> for Idle {
    fn event(
        idle: &mut Self,
        _: &ExtIdleNotificationV1,
        event: ext_idle_notification_v1::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
        match event {
            ext_idle_notification_v1::Event::Idled => idle.0.idle.store(true, Ordering::Relaxed),
            ext_idle_notification_v1::Event::Resumed => idle.0.idle.store(false, Ordering::Relaxed),
            _ => {}
        }
    }
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Idle {
    fn event(
        _: &mut Self,
        _: &wl_registry::WlRegistry,
        _: wl_registry::Event,
        _: &GlobalListContents,
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Idle {
    fn event(
        _: &mut Self,
        _: &wl_seat::WlSeat,
        _: wl_seat::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<ExtIdleNotifierV1, ()> for Idle {
    fn event(
        _: &mut Self,
        _: &ExtIdleNotifierV1,
        _: <ExtIdleNotifierV1 as Proxy>::Event,
        _: &(),
        _: &Connection,
        _: &QueueHandle<Self>,
    ) {
    }
}

#[proxy(
    interface = "org.gnome.Mutter.IdleMonitor",
    default_service = "org.gnome.Mutter.IdleMonitor",
    default_path = "/org/gnome/Mutter/IdleMonitor/Core"
)]
trait IdleMonitor {
    fn get_idletime(&self) -> zbus::Result<u64>;
    fn add_idle_watch(&self, interval: u64) -> zbus::Result<u32>;
    /// Fires once, at the next input.
    fn add_user_active_watch(&self) -> zbus::Result<u32>;
    #[zbus(signal)]
    fn watch_fired(&self, id: u32) -> zbus::Result<()>;
}

/// Follow input through GNOME's idle monitor: a watch for 30 seconds idle,
/// and after each, one for the next input.
async fn follow_mutter(presence: &Presence) -> zbus::Result<()> {
    let bus = Bus::session().await?;
    let monitor = IdleMonitorProxy::new(&bus).await?;
    let mut fired = monitor.receive_watch_fired().await?;
    let idle_watch = monitor.add_idle_watch(IDLE_MS.into()).await?;
    let idle = monitor.get_idletime().await? >= u64::from(IDLE_MS);
    let mut active_watch = if idle {
        Some(monitor.add_user_active_watch().await?)
    } else {
        None
    };
    presence.idle.store(idle, Ordering::Relaxed);
    presence.watching.store(true, Ordering::Relaxed);
    info!("following input through Mutter's idle monitor");
    while let Some(signal) = fired.next().await {
        let id = signal.args()?.id;
        if id == idle_watch {
            presence.idle.store(true, Ordering::Relaxed);
            active_watch = Some(monitor.add_user_active_watch().await?);
        } else if Some(id) == active_watch {
            presence.idle.store(false, Ordering::Relaxed);
            active_watch = None;
        }
    }
    presence.watching.store(false, Ordering::Relaxed);
    Ok(())
}

#[proxy(
    interface = "org.freedesktop.login1.Manager",
    default_service = "org.freedesktop.login1",
    default_path = "/org/freedesktop/login1"
)]
trait LoginManager {
    fn get_session(&self, id: &str) -> zbus::Result<OwnedObjectPath>;
}

#[proxy(
    interface = "org.freedesktop.login1.Session",
    default_service = "org.freedesktop.login1"
)]
trait LoginSession {
    #[zbus(property)]
    fn locked_hint(&self) -> zbus::Result<bool>;
}

/// Follow logind's `LockedHint` for this session. Its changes come from the
/// session's own path, not `auto`, so that's looked up first.
async fn follow_lock(presence: &Presence) -> zbus::Result<()> {
    let bus = Bus::system().await?;
    let path = LoginManagerProxy::new(&bus)
        .await?
        .get_session("auto")
        .await?;
    let session = LoginSessionProxy::builder(&bus).path(path).build().await?;
    let mut changes = session.receive_locked_hint_changed().await;
    presence
        .locked
        .store(session.locked_hint().await?, Ordering::Relaxed);
    while let Some(change) = changes.next().await {
        presence
            .locked
            .store(change.get().await?, Ordering::Relaxed);
    }
    Ok(())
}
