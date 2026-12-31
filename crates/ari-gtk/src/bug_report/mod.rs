//! The bug report's form on Linux, over the shared rules
//! (`ari_desktop_core::bug_report`).

pub mod dialog;
pub mod filed;

use std::rc::Rc;

use ari_desktop_core::bug_report::crash;
use ari_desktop_core::platform::Choice;
use gtk4::prelude::*;
use gtk4::{gdk, glib, graphene};
use libadwaita as adw;
use tracing::warn;

use crate::app::{self, App};

/// Report a Bug, from the main menu: take the screenshot before anything
/// covers the window, then open the form.
pub fn report(app: &Rc<App>) {
    dialog::open(app, None);
}

/// Offer to report the last run's crash, once, over `window`.
pub fn offer_crash(window: &adw::ApplicationWindow, app: &Rc<App>) {
    let Some((question, trace)) = crash::question() else {
        return;
    };
    let answer = app::ask(window, &question);
    let app = app.clone();
    glib::spawn_future_local(async move {
        if answer.await == Choice::Suggested {
            dialog::open(&app, trace);
        }
    });
}

/// Quit cleanly when the session ends Ari, or Ctrl+C does on a terminal.
///
/// Called inside the Tokio runtime's context, which drives the signals;
/// the waiting runs on GLib's main loop.
pub fn quit_on_signals(app: &adw::Application) {
    use tokio::signal::unix::{SignalKind, signal};
    for kind in [SignalKind::interrupt(), SignalKind::terminate()] {
        let mut received = match signal(kind) {
            Ok(received) => received,
            Err(error) => {
                warn!(%error, "couldn't listen for the session ending Ari");
                continue;
            }
        };
        let app = app.downgrade();
        glib::spawn_future_local(async move {
            if received.recv().await.is_some() {
                crash::stopped();
                if let Some(app) = app.upgrade() {
                    app.quit();
                }
            }
        });
    }
}

/// Ari's window as it looks now, as a PNG.
///
/// GTK keeps a widget's drawing only while a paintable is watching it, so
/// the paintable has to exist before the window is drawn: watch, ask for a
/// redraw, and take the picture once it comes. The content is used rather
/// than the window itself, and it holds everything Ari draws, header bar
/// included.
async fn screenshot(window: &adw::ApplicationWindow) -> Option<Vec<u8>> {
    use futures_util::future::{Either, select};
    use libadwaita::prelude::AdwApplicationWindowExt;
    let missing = |what: &str| {
        tracing::warn!(what, "no screenshot for the bug report");
        None
    };
    let Some(widget) = window.content() else {
        return missing("the window has no content");
    };
    if widget.width() <= 0 || widget.height() <= 0 || !widget.is_mapped() {
        return missing("the window isn't on screen");
    }
    let paintable = gtk4::WidgetPaintable::new(Some(&widget));
    let (drawn, redrawn) = tokio::sync::oneshot::channel();
    let drawn = std::cell::RefCell::new(Some(drawn));
    let watching = paintable.connect_invalidate_contents(move |_| {
        if let Some(drawn) = drawn.borrow_mut().take() {
            let _ = drawn.send(());
        }
    });
    widget.queue_draw();
    let waited = select(
        redrawn,
        glib::timeout_future(std::time::Duration::from_secs(1)),
    )
    .await;
    paintable.disconnect(watching);
    if let Either::Right(_) = waited {
        return missing("the window wasn't drawn");
    }
    let (width, height) = (widget.width(), widget.height());
    let snapshot = gtk4::Snapshot::new();
    paintable.snapshot(&snapshot, f64::from(width), f64::from(height));
    let Some(node) = snapshot.to_node() else {
        return missing("the window's drawing was empty");
    };
    let Some(renderer) = window.renderer() else {
        return missing("the window has no renderer");
    };
    let bounds = graphene::Rect::new(0.0, 0.0, width as f32, height as f32);
    let texture: gdk::Texture = renderer.render_texture(&node, Some(&bounds));
    Some(texture.save_to_png_bytes().to_vec())
}
