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
mod alarms;
mod alerts;
mod ari;
mod autostart;
mod backup;
mod bar;
mod bluetooth;
mod bug_report;
mod caldav;
mod calendar;
mod calendar_page;
mod cards;
mod chat;
mod cider;
mod content_report;
mod conversation;
mod devices;
mod diagnostics;
mod downloads;
mod echo_cancel;
mod engine;
mod fields;
mod first_run;
mod hyprland;
mod i18n;
mod links;
mod llm_models;
mod location;
mod loft;
mod markdown;
mod mic;
mod model_facts;
mod model_updates;
mod mpris;
mod music;
mod pairing;
mod preferences;
mod presence;
mod providers;
mod recordings;
mod remembered;
mod screenshots;
mod settings;
mod sharing;
mod shortcut;
mod signin;
mod skill_settings;
mod skills;
mod sleep;
mod speech_models;
mod speech_out;
mod store;
mod timers;
mod tuning;
mod voices;
mod wake_samples;
mod whats_new;
mod window;

use std::cell::OnceCell;
use std::rc::Rc;

use clap::Parser;
use gtk4::gio::prelude::ApplicationCommandLineExt;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use tracing::{error, warn};

use crate::ari::Ari;
use crate::settings::SettingsPage;

pub const APP_ID: &str = "dev.heyari.Ari";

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

    i18n::init();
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

    let app = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();

    // Started with the app, not the window: Ari works with no window open.
    let ari: Rc<OnceCell<Rc<Ari>>> = Rc::default();
    let tokio = runtime.handle().clone();
    app.connect_startup(glib::clone!(
        #[strong]
        ari,
        move |app| {
            // Ari runs until the session ends, window or no window, so the
            // hold is never released.
            std::mem::forget(app.hold());
            if bug_report::TESTING {
                bug_report::crash::started();
                bug_report::crash::quit_on_signals(app);
            }
            autostart::follow(&settings);
            load_style();
            match Ari::start(&settings, tokio.clone()) {
                Ok(started) => {
                    install_actions(app, &started);
                    bug_report::filed::check_replies(app, &settings);
                    let _ = ari.set(started);
                }
                Err(error) => {
                    error!(%error, "Ari's skill store couldn't be opened");
                    app.quit();
                }
            }
        }
    ));

    app.connect_command_line(glib::clone!(
        #[strong]
        ari,
        move |app, command_line| {
            let args = match Args::try_parse_from(command_line.arguments()) {
                Ok(args) => args,
                // The launching process already reported this on its terminal.
                Err(error) => {
                    warn!(%error, "ignoring a launch whose arguments don't parse");
                    return glib::ExitCode::FAILURE;
                }
            };
            if let Some(uri) = &args.uri {
                let known = ari.get().is_some_and(|ari| ari.engine.sign_in.deliver(uri));
                if !known {
                    warn!("ignoring a launch with a link that isn't a sign-in");
                }
                return glib::ExitCode::SUCCESS;
            }
            if args.listen {
                app.activate_action("listen", None);
            } else if !args.background {
                app.activate();
            }
            glib::ExitCode::SUCCESS
        }
    ));

    app.connect_shutdown(|_| bug_report::crash::stopped());

    app.connect_activate(move |app| {
        if let Some(ari) = ari.get() {
            ari.present(app);
        }
    });

    app.run()
}

/// The log, to the terminal, and in testing builds to a file a bug report
/// can carry as well.
fn start_logging() {
    use tracing_subscriber::prelude::*;
    let filter =
        || tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info".into());
    let file = bug_report::TESTING
        .then(|| match bug_report::log_file::open() {
            Ok(file) => Some(file),
            Err(error) => {
                eprintln!("Ari's log file couldn't be opened: {error}");
                None
            }
        })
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
    if bug_report::TESTING {
        bug_report::crash::record_panics();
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

fn install_actions(app: &adw::Application, ari: &Rc<Ari>) {
    // Settings live in the window's sidebar.
    let open_settings = gio::SimpleAction::new("settings", None);
    open_settings.connect_activate(glib::clone!(
        #[weak]
        app,
        #[weak]
        ari,
        move |_, _| ari.present(&app).open_settings()
    ));
    app.add_action(&open_settings);
    app.set_accels_for_action("app.settings", &["<Control>comma"]);

    let listen = gio::SimpleAction::new("listen", None);
    listen.connect_activate(glib::clone!(
        #[weak]
        ari,
        move |_, _| ari.open_bar()
    ));
    app.add_action(&listen);

    let setup = gio::SimpleAction::new("setup", None);
    setup.connect_activate(glib::clone!(
        #[weak]
        app,
        #[weak]
        ari,
        move |_, _| first_run::present(ari.present(&app).gtk(), &ari)
    ));
    app.add_action(&setup);

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(glib::clone!(
        #[weak]
        app,
        move |_, _| about::present(&app)
    ));
    app.add_action(&about);

    if bug_report::TESTING {
        let report_bug = gio::SimpleAction::new("report-bug", None);
        report_bug.connect_activate(glib::clone!(
            #[weak]
            ari,
            move |_, _| bug_report::report(&ari)
        ));
        app.add_action(&report_bug);
    }

    // The buttons on Ari's notifications.
    let with_text = |name: &str, run: Box<dyn Fn(&str)>| {
        let action = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        action.connect_activate(move |_, text| {
            if let Some(text) = text.and_then(|text| text.str()) {
                run(text);
            }
        });
        app.add_action(&action);
    };
    with_text(
        "stop-alert",
        Box::new(glib::clone!(
            #[weak]
            ari,
            move |id| {
                ari.stop_alert(id);
            }
        )),
    );
    with_text(
        "send",
        Box::new(glib::clone!(
            #[weak]
            ari,
            move |utterance| ari.send(utterance.to_string())
        )),
    );
    with_text("dismiss-notification", Box::new(ari::dismiss_notification));
    // A notification's link, such as a bug report's issue.
    with_text(
        "open-url",
        Box::new(|url| {
            gtk4::UriLauncher::new(url).launch(
                None::<&gtk4::Window>,
                gio::Cancellable::NONE,
                |result| {
                    if let Err(error) = result {
                        warn!(%error, "couldn't open a notification's link");
                    }
                },
            );
        }),
    );
    let show_skills = gio::SimpleAction::new("show-skills", None);
    show_skills.connect_activate(glib::clone!(
        #[weak]
        ari,
        move |_, _| ari.show_installed_skills()
    ));
    app.add_action(&show_skills);
    let update_skills = gio::SimpleAction::new("update-skills", None);
    update_skills.connect_activate(glib::clone!(
        #[weak]
        ari,
        move |_, _| ari.update_skills()
    ));
    app.add_action(&update_skills);
    let show_model_updates = gio::SimpleAction::new("show-model-updates", None);
    show_model_updates.connect_activate(glib::clone!(
        #[weak]
        ari,
        move |_, _| ari.open_settings_at(SettingsPage::AutoUpdate)
    ));
    app.add_action(&show_model_updates);
    let false_wakes = gio::SimpleAction::new("false-wakes", None);
    false_wakes.connect_activate(glib::clone!(
        #[weak]
        ari,
        move |_, _| ari.offer_false_wake_fix()
    ));
    app.add_action(&false_wakes);
    let review = gio::SimpleAction::new("review-wake-word", None);
    review.connect_activate(glib::clone!(
        #[weak]
        ari,
        move |_, _| ari.review_tightening()
    ));
    app.add_action(&review);
}
