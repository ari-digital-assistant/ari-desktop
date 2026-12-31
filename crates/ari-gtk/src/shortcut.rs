//! The shortcut that opens the command bar from anywhere, through the
//! desktop's GlobalShortcuts portal. GNOME 48 and later and KDE ask the user
//! to accept it, suggesting Super+A, and can change it later. Hyprland's
//! portal leaves binding keys to its config, which Settings can add the
//! key to (`hyprland::Block::Shortcut`). Anywhere else, `ari-gtk --listen`
//! can be bound to a key in the desktop's own settings.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use ari_desktop_core::APP_ID;
use ari_desktop_core::i18n::gettext;
use ashpd::desktop::Session;
use ashpd::desktop::global_shortcuts::{GlobalShortcuts, NewShortcut, Shortcut};
use futures_util::StreamExt;
use gtk4::glib;
use tracing::{info, warn};

use crate::app::App;

/// The shortcut's id with the portal.
const LISTEN: &str = "listen";
/// What the portal suggests, in the XDG shortcuts notation.
const SUGGESTED: &str = "LOGO+a";

/// Where the shortcut is, as Settings shows it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum State {
    /// Not known yet, or the desktop has no shortcuts portal.
    #[default]
    Unavailable,
    /// The portal has it: the keys that trigger it, in the desktop's words
    /// (empty when none are set), and whether the desktop can change them
    /// from Ari.
    Bound { keys: String, changeable: bool },
}

/// The portal and the session the shortcut is bound in, kept for changing it.
type Portal = (Rc<GlobalShortcuts>, Rc<Session<GlobalShortcuts>>);

#[derive(Default)]
pub struct Shortcuts {
    state: RefCell<State>,
    portal: RefCell<Option<Portal>>,
}

impl Shortcuts {
    pub fn state(&self) -> State {
        self.state.borrow().clone()
    }

    /// Ask the desktop to show where the shortcut can be changed.
    pub fn change(&self) {
        let Some((portal, session)) = self.portal.borrow().clone() else {
            return;
        };
        glib::spawn_future_local(async move {
            if let Err(error) = portal
                .configure_shortcuts(&session, None, Default::default())
                .await
            {
                warn!(%error, "the desktop won't show its shortcut settings");
            }
        });
    }

    fn show(&self, shortcuts: &[Shortcut], changeable: bool) {
        let keys = shortcuts
            .iter()
            .find(|s| s.id() == LISTEN)
            .map(|s| s.trigger_description().to_string())
            .unwrap_or_default();
        info!(keys, "the command bar's shortcut");
        *self.state.borrow_mut() = State::Bound { keys, changeable };
    }
}

/// Bind the shortcut with the portal, and open the command bar whenever it
/// fires, for as long as Ari runs.
pub async fn run(app: Weak<App>) {
    if let Err(error) = bind(app).await {
        warn!(%error, "no shortcut: the desktop's shortcuts portal isn't there or refused");
    }
}

async fn bind(app: Weak<App>) -> ashpd::Result<()> {
    // A host app has to say who it is, or the portal can't tell its
    // shortcuts from another's. Inside Flatpak the sandbox says it.
    if let Ok(app_id) = ashpd::AppID::try_from(APP_ID)
        && let Err(error) = ashpd::register_host_app(app_id).await
    {
        warn!(%error, "the portal wouldn't register Ari as an app");
    }
    let portal = Rc::new(GlobalShortcuts::new().await?);
    let session = Rc::new(portal.create_session(Default::default()).await?);
    let shortcut = NewShortcut::new(LISTEN, gettext("Open the command bar, listening"))
        .preferred_trigger(SUGGESTED);
    let bound = portal
        .bind_shortcuts(&session, &[shortcut], None, Default::default())
        .await?
        .response()?;
    // Changing them from Ari came with the portal's second version.
    let changeable = portal.version() >= 2;
    let mut activated = portal.receive_activated().await?;
    let mut changed = portal.receive_shortcuts_changed().await?;
    let Some(owner) = app.upgrade() else {
        return Ok(());
    };
    owner.shortcuts.show(bound.shortcuts(), changeable);
    *owner.shortcuts.portal.borrow_mut() = Some((portal, session));
    drop(owner);

    let watched = app.clone();
    glib::spawn_future_local(async move {
        while let Some(change) = changed.next().await {
            let Some(app) = watched.upgrade() else { break };
            app.shortcuts.show(change.shortcuts(), changeable);
        }
    });
    while let Some(fired) = activated.next().await {
        let Some(app) = app.upgrade() else { break };
        if fired.shortcut_id() == LISTEN {
            app.ari().open_bar();
        }
    }
    Ok(())
}
