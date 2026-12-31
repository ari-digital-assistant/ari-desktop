//! Ari for Linux.
//!
//! ```text
//! ari-gtk [--background]
//! ```
//!
//! One process, for as long as the session lasts. A launch with no arguments
//! opens the window, or brings back the one already open; `--background`
//! starts Ari without a window, which is how it starts at login. Closing the
//! window never quits it.

mod about;
mod app;
mod audio;
mod autostart;
mod backup;
mod bar;
mod bluetooth;
mod bug_report;
mod calendar_page;
mod cards;
mod chat;
mod computer;
mod content_report;
mod echo_cancel;
mod fields;
mod first_run;
mod gsettings;
mod hyprland;
mod keyring;
mod location;
mod loft;
mod markdown;
mod mic;
mod model_facts;
mod model_updates;
mod mpris;
mod pairing;
mod preferences;
mod presence;
mod recordings;
mod remembered;
mod screenshots;
mod settings;
mod sharing;
mod shortcut;
mod skills;
mod sleep;
mod system;
mod timers;
mod tuning;
mod wake_samples;
mod whats_new;
mod window;

use std::cell::OnceCell;
use std::rc::Rc;

use ari_desktop_core::bug_report::{TESTING, crash, log_file};
use ari_desktop_core::{APP_ID, i18n, store};
use clap::Parser;
use gtk4::gio::prelude::ApplicationCommandLineExt;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use tracing::{error, warn};

use crate::app::App;

#[derive(Debug, Parser)]
#[command(
    name = "ari-gtk",
    version,
    about = "Ari, the open-source digital assistant."
)]
struct Args {
    /// Start without opening the window, as Ari does at login.
    #[arg(long)]
    background: bool,
    /// Open the command bar and listen, as Ari's shortcut does. Bind it to a
    /// key on a desktop whose shortcut settings Ari can't reach.
    #[arg(long, conflicts_with = "background")]
    listen: bool,
    /// A skill's sign-in coming back from the browser, which launches Ari
    /// with it.
    #[arg(value_name = "URI")]
    uri: Option<String>,
}

fn main() -> glib::ExitCode {
    start_logging();

    // Parsed here so that `--help`, `--version` and a mistyped flag are
    // answered on the terminal that ran this, before anything starts. The
    // instance that is already running parses them again in
    // `connect_command_line`, since a launch is forwarded to it.
    Args::parse();

    use_translations();
    store::init(glib::user_data_dir().join("ari"));
    gio::resources_register_include!("ari-gtk.gresource").expect("the icons built into Ari");

    // ashpd and the keyring talk D-Bus through zbus on Tokio, and zbus spawns
    // its tasks into whichever runtime is current. Everything of ours runs on
    // GLib's main loop; this runtime only gives zbus somewhere to live.
    let runtime = match tokio::runtime::Runtime::new() {
        Ok(runtime) => runtime,
        Err(error) => {
            error!(%error, "the D-Bus runtime could not be started");
            return glib::ExitCode::FAILURE;
        }
    };
    let _runtime = runtime.enter();

    // A missing schema makes GSettings abort the process, so say why first.
    if gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(APP_ID, true))
        .is_none()
    {
        error!(
            schema = APP_ID,
            "the GSettings schema isn't installed; run Ari with `just run`, or install it with `just install-dev`"
        );
        return glib::ExitCode::FAILURE;
    }
    let settings = gio::Settings::new(APP_ID);

    let gtk = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    // Started with the app, not the window: Ari works with no window open.
    let app: Rc<OnceCell<Rc<App>>> = Rc::default();
    let tokio = runtime.handle().clone();
    gtk.connect_startup(glib::clone!(
        #[strong]
        app,
        move |gtk| {
            // Ari runs until the session ends, window or no window, so the
            // hold is never released.
            std::mem::forget(gtk.hold());
            if TESTING {
                crash::started();
                bug_report::quit_on_signals(gtk);
            }
            autostart::follow(&settings);
            load_style();
            match App::start(gtk, &settings, tokio.clone()) {
                Ok(started) => {
                    install_actions(gtk, &started);
                    let _ = app.set(started);
                }
                Err(error) => {
                    error!(%error, "Ari's skill store couldn't be opened");
                    gtk.quit();
                }
            }
        }
    ));

    gtk.connect_command_line(glib::clone!(
        #[strong]
        app,
        move |gtk, command_line| {
            let args = match Args::try_parse_from(command_line.arguments()) {
                Ok(args) => args,
                // The launching process already reported this on its terminal.
                Err(error) => {
                    warn!(%error, "ignoring a launch whose arguments don't parse");
                    return glib::ExitCode::FAILURE;
                }
            };
            if let Some(uri) = &args.uri {
                let known = app
                    .get()
                    .is_some_and(|app| app.ari().engine.sign_in.deliver(uri));
                if !known {
                    warn!("ignoring a launch with a link that isn't a sign-in");
                }
                return glib::ExitCode::SUCCESS;
            }
            if args.listen {
                gtk.activate_action("listen", None);
            } else if !args.background {
                gtk.activate();
            }
            glib::ExitCode::SUCCESS
        }
    ));

    gtk.connect_shutdown(|_| {
        if TESTING {
            crash::stopped();
        }
    });

    gtk.connect_activate(move |_| {
        if let Some(app) = app.get() {
            app.present();
        }
    });

    gtk.run()
}

/// Show Ari's words in the user's language. The translations are in
/// `share/locale` beside the `bin` this runs from: `/usr` or `/app` once
/// installed, and `target/` in development, where `just run` puts them.
fn use_translations() {
    let locales = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("share").join("locale")));
    let Some(locales) = locales else {
        warn!("can't find where Ari is installed; the window will be in English");
        return;
    };
    let languages = glib::language_names();
    i18n::init(
        &locales,
        languages.iter().map(|name| name.to_string()).collect(),
    );
}

/// The log, to the terminal, and in testing builds to a file a bug report
/// can carry as well.
fn start_logging() {
    use tracing_subscriber::prelude::*;
    let filter =
        || tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let file = TESTING
        .then(
            || match log_file::open(glib::user_state_dir().join("ari")) {
                Ok(file) => Some(file),
                Err(error) => {
                    eprintln!("Ari's log file couldn't be opened: {error}");
                    None
                }
            },
        )
        .flatten()
        .map(|file| {
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(std::sync::Mutex::new(file))
                .with_filter(filter())
        });
    tracing_subscriber::registry()
        .with(tracing_subscriber::fmt::layer().with_filter(filter()))
        .with(file)
        .init();
    if TESTING {
        crash::record_panics();
    }
}

fn load_style() {
    let Some(display) = gtk4::gdk::Display::default() else {
        return;
    };
    let style = gtk4::CssProvider::new();
    style.load_from_string(include_str!("style.css"));
    gtk4::style_context_add_provider_for_display(
        &display,
        &style,
        gtk4::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
}

fn install_actions(gtk: &adw::Application, app: &Rc<App>) {
    // Settings live in the window's sidebar.
    let open_settings = gio::SimpleAction::new("settings", None);
    open_settings.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| app.present().open_settings()
    ));
    gtk.add_action(&open_settings);
    gtk.set_accels_for_action("app.settings", &["<Control>comma"]);

    let listen = gio::SimpleAction::new("listen", None);
    listen.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| app.ari().open_bar()
    ));
    gtk.add_action(&listen);

    let setup = gio::SimpleAction::new("setup", None);
    setup.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| first_run::present(app.present().gtk(), &app)
    ));
    gtk.add_action(&setup);

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(glib::clone!(
        #[weak]
        gtk,
        move |_, _| about::present(&gtk)
    ));
    gtk.add_action(&about);

    if TESTING {
        let report_bug = gio::SimpleAction::new("report-bug", None);
        report_bug.connect_activate(glib::clone!(
            #[weak]
            app,
            move |_, _| bug_report::report(&app)
        ));
        gtk.add_action(&report_bug);
    }

    // The buttons on Ari's notifications.
    let notification = gio::SimpleAction::new(system::NOTIFICATION, Some(glib::VariantTy::STRING));
    notification.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, action| {
            let action = action.and_then(|action| action.str()).unwrap_or_default();
            match serde_json::from_str(action) {
                Ok(action) => app.ari().act(action),
                Err(error) => warn!(%error, action, "ignoring a notification's button"),
            }
        }
    ));
    gtk.add_action(&notification);
}
