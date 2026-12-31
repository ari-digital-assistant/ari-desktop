//! Ari for Windows.
//!
//! ```text
//! ari-windows [--background]
//! ```
//!
//! One process, for as long as the user is logged in. Starting Ari again
//! brings back the window of the one already running; `--background` starts it
//! without a window, which is how it starts at login. Closing the window never
//! quits it: the icon in the taskbar's corner does.

#![cfg(windows)]

mod app;
mod audio;
mod autostart;
mod bubble;
mod chat;
mod composer;
mod credentials;
mod instance;
mod markdown;
mod settings;
mod system;
mod text;
mod ui_thread;
mod welcome;
mod window;

use std::path::PathBuf;
use std::process::ExitCode;

use ari_desktop_core::i18n::gettext;
use ari_desktop_core::{i18n, logging, store};
use tracing::{error, info};
use windows_reactor::App as Reactor;

use crate::app::App;
use crate::window::Windows;

/// Ari from start to quit.
pub fn run() -> ExitCode {
    let background = std::env::args().any(|argument| argument == "--background");
    if !instance::is_first() {
        if !background {
            instance::show_first();
        }
        return ExitCode::SUCCESS;
    }
    i18n::init(system::languages());
    match start(background) {
        Ok(()) => ExitCode::SUCCESS,
        Err(why) => {
            error!(why, "Ari can't run");
            system::complain(&gettext("Ari Couldn't Start"), &why);
            ExitCode::FAILURE
        }
    }
}

fn start(background: bool) -> Result<(), String> {
    // Not roaming: the conversation and what Ari downloads stay on this
    // computer.
    let local =
        std::env::var_os("LOCALAPPDATA").ok_or("Windows didn't say where apps keep data")?;
    let data = PathBuf::from(local).join("Ari");
    logging::start(data.join("log"));
    store::init(data.clone());
    info!(
        version = env!("CARGO_PKG_VERSION"),
        background, "Ari starts"
    );

    ui_thread::start().map_err(|error| error.to_string())?;
    // The network, and the timers of everything on the UI thread.
    let runtime = tokio::runtime::Runtime::new().map_err(|error| error.to_string())?;
    let entered = runtime.enter();
    let app = App::start(&data, runtime.handle().clone())?;
    let ran = Reactor::run_application::<Windows>(window::Start { app, background });
    drop(entered);
    // A network call still under way doesn't keep Ari from quitting.
    runtime.shutdown_background();
    info!("Ari quits");
    ran.map_err(|error| error.to_string())
}
