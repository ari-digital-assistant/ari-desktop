//! What Ari asks of the desktop: notifications, links, the clipboard, the
//! clock and the network, through GTK, GIO and the portals.

use std::cell::Cell;
use std::collections::HashSet;
use std::rc::{Rc, Weak};
use std::sync::Arc;

use ari_desktop_core::media::{Command, Outcome};
use ari_desktop_core::platform::{
    Action, Connection, MusicPlayers, Notification, Opened, Priority, System,
};
use ari_devices::Network;
use ashpd::desktop::open_uri::{OpenURIProxy, SchemeSupportedOptions};
use futures_util::future::{BoxFuture, LocalBoxFuture};
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use tokio::runtime::Handle;
use tracing::warn;

use crate::app::App;
use crate::{mpris, sleep};

/// The app's action behind every notification's buttons. It takes an
/// [`ari_desktop_core::platform::Action`] as JSON.
pub const NOTIFICATION: &str = "notification";

pub struct Desktop {
    pub app: Weak<App>,
    pub tokio: Handle,
    /// The volume a mute of the media player left behind.
    pub muted: Rc<Cell<Option<f64>>>,
}

impl System for Desktop {
    fn notify(&self, id: Option<&str>, notification: Notification) {
        let Some(app) = gio::Application::default() else {
            return;
        };
        let posted = gio::Notification::new(&notification.title);
        posted.set_body(notification.body.as_deref());
        posted.set_priority(match notification.priority {
            Priority::Low => gio::NotificationPriority::Low,
            Priority::Normal => gio::NotificationPriority::Normal,
            Priority::High => gio::NotificationPriority::High,
            Priority::Urgent => gio::NotificationPriority::Urgent,
        });
        let name = format!("app.{NOTIFICATION}");
        for (label, action) in &notification.buttons {
            posted.add_button_with_target_value(label, &name, Some(&target(action)));
        }
        if let Some(action) = &notification.clicked {
            posted.set_default_action_and_target_value(&name, Some(&target(action)));
        }
        app.send_notification(id, &posted);
    }

    fn withdraw(&self, id: &str) {
        if let Some(app) = gio::Application::default() {
            app.withdraw_notification(id);
        }
    }

    fn open_link(&self, url: &str) -> LocalBoxFuture<'static, Opened> {
        let parent = self.app.upgrade().and_then(|app| app.window_widget());
        let launcher = gtk4::UriLauncher::new(url);
        Box::pin(async move {
            match launcher.launch_future(parent.as_ref()).await {
                Ok(()) => Opened::Yes,
                // The user closed the portal's "Open with" dialog.
                Err(error) if error.matches(gtk4::DialogError::Dismissed) => Opened::Dismissed,
                Err(error) => Opened::Failed(error.to_string()),
            }
        })
    }

    fn opens(&self, scheme: &'static str) -> LocalBoxFuture<'static, bool> {
        Box::pin(opens(scheme))
    }

    fn copy(&self, text: &str) {
        if let Some(display) = gdk::Display::default() {
            display.clipboard().set_text(text);
        }
    }

    fn clock(&self, hour: i32, minute: i32) -> String {
        clock(hour, minute)
    }

    fn date(&self, at_ms: i64) -> String {
        glib::DateTime::from_unix_local(at_ms / 1000)
            .and_then(|day| day.format("%x"))
            .map(String::from)
            .unwrap_or_default()
    }

    fn control_media(&self, command: Command) -> LocalBoxFuture<'static, Outcome> {
        let muted = self.muted.clone();
        Box::pin(async move { mpris::control(command, &muted).await })
    }

    fn connection(&self) -> Connection {
        let network = gio::NetworkMonitor::default();
        if !network.is_network_available() {
            Connection::Offline
        } else if network.is_network_metered() {
            Connection::Metered
        } else {
            Connection::Unmetered
        }
    }

    fn saving_power(&self) -> bool {
        gio::PowerProfileMonitor::get_default().is_power_saver_enabled()
    }

    fn warn_before_sleep(&self, network: &Arc<Network>) {
        sleep::follow(&self.tokio, network);
    }
}

/// `action` as [`NOTIFICATION`] takes it.
fn target(action: &Action) -> glib::Variant {
    serde_json::to_string(action)
        .expect("an action is plain data")
        .to_variant()
}

/// `hour`:`minute` as the desktop shows the time: 12-hour where GNOME's
/// clock is set to it, else 24-hour.
pub fn clock(hour: i32, minute: i32) -> String {
    let twelve = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
        .is_some_and(|schema| {
            schema.has_key("clock-format")
                && gio::Settings::new("org.gnome.desktop.interface").string("clock-format") == "12h"
        });
    let format = if twelve { "%-l:%M %p" } else { "%H:%M" };
    glib::DateTime::from_local(2000, 1, 1, hour, minute, 0.0)
        .and_then(|time| time.format(format))
        .map(String::from)
        .unwrap_or_else(|_| format!("{hour:02}:{minute:02}"))
}

/// Whether an app on this computer opens links of type `scheme`. The portal
/// knows, even from inside Flatpak. Opening one blind won't do: GTK opens
/// links through the portal, which answers a link nothing opens with an empty
/// "Open With" dialog rather than an error. A portal too old to say counts as
/// no.
async fn opens(scheme: &'static str) -> bool {
    async fn ask(scheme: &str) -> ashpd::Result<bool> {
        OpenURIProxy::new()
            .await?
            .scheme_supported(scheme, SchemeSupportedOptions::default())
            .await
    }
    ask(scheme).await.unwrap_or_else(|error| {
        warn!(%error, scheme, "the portal didn't say whether an app opens these links");
        false
    })
}

/// The music services with an app here: Spotify's own, and Cider for Apple
/// Music, as Apple makes no Linux app. However an app is installed (Flatpak,
/// snap or a package) it claims its own links. The rest have no Linux app.
pub struct MusicApps;

impl MusicPlayers for MusicApps {
    fn installed(&self) -> BoxFuture<'static, HashSet<&'static str>> {
        Box::pin(async {
            let mut installed = HashSet::new();
            for (service, scheme) in [("spotify", "spotify"), ("apple_music", "cider")] {
                if opens(scheme).await {
                    installed.insert(service);
                }
            }
            installed
        })
    }
}
