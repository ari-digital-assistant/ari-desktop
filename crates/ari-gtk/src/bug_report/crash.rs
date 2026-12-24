//! What ended the last run, in testing builds, so Ari can offer to report
//! it: a panic, recorded by a hook as it happens, or no clean exit at all,
//! which a marker left while Ari runs gives away.
//!
//! The marker is what catches a crash in native code, such as GStreamer's,
//! which never reaches Rust's panic hook. It is removed on a clean quit and
//! when the session ends Ari with SIGTERM, so only a crash, or a computer
//! switched off at the wall, leaves it behind.

use std::backtrace::Backtrace;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;
use std::rc::Rc;

use gettextrs::gettext;
use gtk4::glib;
use gtk4::prelude::*;
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::warn;

use super::log_file;
use crate::ari::Ari;

/// How the last run ended, when it didn't end cleanly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Crash {
    /// A panic, with what it said and where.
    Panicked(String),
    /// Ari stopped without quitting: a crash outside Rust, or the power.
    Vanished,
}

thread_local! {
    /// The last run's crash, until the window opens and offers to report it.
    static PENDING: RefCell<Option<Crash>> = const { RefCell::new(None) };
}

fn trace_file() -> PathBuf {
    log_file::dir().join("last-crash.txt")
}

fn marker() -> PathBuf {
    log_file::dir().join("running")
}

/// Record a panic as it happens, then let the default hook report it.
pub fn record_panics() {
    use std::sync::atomic::{AtomicBool, Ordering};
    // Only the run's first panic: one inside a GTK callback can't unwind
    // out of it, so Rust panics again in its own library and aborts, and
    // that second one says nothing about what went wrong.
    static RECORDED: AtomicBool = AtomicBool::new(false);
    let report = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !RECORDED.swap(true, Ordering::SeqCst) {
            let _ = fs::create_dir_all(log_file::dir());
            let _ = fs::write(trace_file(), describe(info));
        }
        report(info);
    }));
}

/// The panic's message first, as the report's What Crashed line shows it,
/// then where it was and the backtrace.
fn describe(info: &std::panic::PanicHookInfo) -> String {
    let payload = info.payload();
    let message = payload
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("a panic with no message");
    let thread = std::thread::current();
    let at = info
        .location()
        .map(|at| format!("{}:{}:{}", at.file(), at.line(), at.column()))
        .unwrap_or_default();
    format!(
        "{message}\n  at {at}, on thread '{}'\n\n{}",
        thread.name().unwrap_or("unnamed"),
        Backtrace::force_capture()
    )
}

/// Read how the last run ended and mark this one as running. Call once, as
/// the first instance starts.
pub fn started() {
    let crash = match fs::read_to_string(trace_file()) {
        Ok(trace) => Some(Crash::Panicked(trace)),
        Err(_) if marker().exists() => Some(Crash::Vanished),
        Err(_) => None,
    };
    let _ = fs::remove_file(trace_file());
    if let Err(error) = fs::create_dir_all(log_file::dir()).and_then(|()| fs::write(marker(), b""))
    {
        warn!(%error, "couldn't mark Ari as running");
    }
    PENDING.with(|pending| *pending.borrow_mut() = crash);
}

/// This run is ending cleanly.
pub fn stopped() {
    let _ = fs::remove_file(marker());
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
                stopped();
                if let Some(app) = app.upgrade() {
                    app.quit();
                }
            }
        });
    }
}

/// Offer to report the last run's crash, once, over `window`.
pub fn offer_report(window: &adw::ApplicationWindow, ari: &Rc<Ari>) {
    let Some(crash) = PENDING.with(|pending| pending.borrow_mut().take()) else {
        return;
    };
    let heading = match crash {
        Crash::Panicked(_) => gettext("Ari Crashed Last Time"),
        Crash::Vanished => gettext("Ari Closed Unexpectedly Last Time"),
    };
    let dialog = adw::AlertDialog::new(
        Some(&heading),
        Some(&gettext(
            "Sending a report is the fastest way to get it fixed. You'll see exactly what's included before anything is sent.",
        )),
    );
    dialog.add_responses(&[
        ("later", &gettext("Not Now")),
        ("report", &gettext("Report It")),
    ]);
    dialog.set_response_appearance("report", adw::ResponseAppearance::Suggested);
    dialog.set_default_response(Some("report"));
    dialog.set_close_response("later");
    let trace = match crash {
        Crash::Panicked(trace) => Some(trace),
        Crash::Vanished => None,
    };
    dialog.connect_response(
        Some("report"),
        glib::clone!(
            #[weak]
            ari,
            move |_, _| super::dialog::open(&ari, trace.clone())
        ),
    );
    dialog.present(Some(window));
}

/// Crash Ari Now, on the Debug page: panic on the main loop, which ends the
/// process, so the crash prompt can be tried.
pub fn crash_now() -> ! {
    panic!("Crash Ari Now, on the Debug page");
}
