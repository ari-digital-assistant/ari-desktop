//! What ended the last run, in testing builds, so Ari can offer to report
//! it: a panic, recorded by a hook as it happens, or no clean exit at all,
//! which a marker left while Ari runs gives away.
//!
//! The marker is what catches a crash in native code, such as GStreamer's,
//! which never reaches Rust's panic hook. It is removed on a clean quit and
//! when the session ends Ari, so only a crash, or a computer switched off at
//! the wall, leaves it behind.

use std::backtrace::Backtrace;
use std::cell::RefCell;
use std::fs;
use std::path::PathBuf;

use tracing::warn;

use super::log_file;
use crate::i18n::gettext;
use crate::platform::Question;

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

/// Whether to report how the last run ended, to ask as the first window
/// opens, with what it said if it panicked. None after a clean run, and once
/// it has been asked.
pub fn question() -> Option<(Question, Option<String>)> {
    let crash = PENDING.with(|pending| pending.borrow_mut().take())?;
    let (heading, trace) = match crash {
        Crash::Panicked(trace) => (gettext("Ari Crashed Last Time"), Some(trace)),
        Crash::Vanished => (gettext("Ari Closed Unexpectedly Last Time"), None),
    };
    let question = Question {
        heading,
        body: gettext(
            "Sending a report is the fastest way to get it fixed. You'll see exactly what's included before anything is sent.",
        ),
        suggested: Some(gettext("Report It")),
        other: gettext("Not Now"),
    };
    Some((question, trace))
}

/// Crash Ari Now, on the Debug page: panic on the main loop, which ends the
/// process, so the crash prompt can be tried.
pub fn crash_now() -> ! {
    panic!("Crash Ari Now, on the Debug page");
}
