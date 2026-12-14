//! Skills' sign-in (`ari::authorize`): open the provider's page in the
//! browser, and take the redirect back.
//!
//! Every skill signs in through [`REDIRECT_URI`], which an App Link catches
//! on Android. A desktop browser loads that page instead, and the page hands
//! its query on to [`RETURN`], which Ari's launcher entry claims. The browser
//! launches Ari with it, the launch reaches the running Ari as a command
//! line, and [`SignIn::deliver`] passes it to the skill that's waiting.
//!
//! The skill blocks on a thread of its own while the user signs in, for up
//! to its own timeout. Ari says so with a dialog the user can cancel.

use std::cell::RefCell;
use std::sync::{Arc, Mutex, Weak, mpsc};
use std::time::Duration;

use ari_skill_loader::platform_capabilities::{AuthorizeInput, AuthorizeOutput, AuthorizeProvider};
use gettextrs::gettext;
use gtk4::prelude::*;
use gtk4::{gio, glib};
use libadwaita as adw;
use libadwaita::prelude::*;
use tracing::{info, warn};

/// Where every skill's sign-in comes back to, on every platform.
pub const REDIRECT_URI: &str = "https://heyari.dev/oauth/callback";

/// What the page at [`REDIRECT_URI`] hands a desktop browser's redirect on
/// to: the scheme, host and path Ari's launcher entry claims.
const RETURN: (&str, &str, &str) = ("dev.heyari.ari", "oauth", "/callback");

/// How long to wait when a skill leaves it to Ari: as long as the skills
/// themselves ask for.
const DEFAULT_WAIT: Duration = Duration::from_secs(300);

/// How a sign-in ended, other than running out of time.
enum Outcome {
    Back(Vec<(String, String)>),
    Cancelled,
    NoBrowser,
}

pub struct SignIn {
    /// The sign-in waiting for its redirect, numbered so that one which
    /// gave up doesn't clear a newer one.
    waiting: Mutex<Option<(u64, mpsc::Sender<Outcome>)>>,
    count: Mutex<u64>,
    me: Weak<SignIn>,
}

impl SignIn {
    pub fn new() -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            waiting: Mutex::new(None),
            count: Mutex::new(0),
            me: me.clone(),
        })
    }

    /// Ari was launched with `uri`. True when it was a sign-in coming back,
    /// waited for or not.
    pub fn deliver(&self, uri: &str) -> bool {
        let Some(params) = callback_params(uri) else {
            return false;
        };
        match self.take(None) {
            Some(back) => {
                let _ = back.send(Outcome::Back(params));
            }
            None => info!("a sign-in came back with none waiting for it"),
        }
        true
    }

    fn end(&self, outcome: Outcome) {
        if let Some(waiting) = self.take(None) {
            let _ = waiting.send(outcome);
        }
    }

    /// The waiting sign-in's sender, if it's number `only` (or any).
    fn take(&self, only: Option<u64>) -> Option<mpsc::Sender<Outcome>> {
        let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
        match (&*waiting, only) {
            (Some((number, _)), Some(only)) if *number != only => None,
            _ => waiting.take().map(|(_, sender)| sender),
        }
    }
}

impl AuthorizeProvider for SignIn {
    fn authorize(&self, input: AuthorizeInput) -> AuthorizeOutput {
        let failed = |error: &str| AuthorizeOutput {
            ok: false,
            params: Vec::new(),
            error: Some(error.to_string()),
        };
        if !same_page(&input.redirect_uri, REDIRECT_URI) {
            warn!(
                redirect = input.redirect_uri,
                "a skill asked to sign in through a page Ari doesn't watch"
            );
            return failed("mismatch");
        }
        let (sender, outcome) = mpsc::channel();
        let number = {
            let mut count = self.count.lock().unwrap_or_else(|e| e.into_inner());
            *count += 1;
            *count
        };
        let older = self
            .waiting
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replace((number, sender));
        if let Some((_, older)) = older {
            let _ = older.send(Outcome::Cancelled);
        }

        let (me, url) = (self.me.clone(), input.auth_url);
        glib::MainContext::default().invoke(move || waiting(me, url));
        let wait = match input.timeout_ms {
            0 => DEFAULT_WAIT,
            ms => Duration::from_millis(ms),
        };
        let outcome = outcome.recv_timeout(wait);
        if outcome.is_err() {
            self.take(Some(number));
        }
        let back = matches!(outcome, Ok(Outcome::Back(_)));
        glib::MainContext::default().invoke(move || finished(back));
        match outcome {
            Ok(Outcome::Back(params)) => AuthorizeOutput {
                ok: true,
                params,
                error: None,
            },
            Ok(Outcome::Cancelled) => failed("cancelled"),
            Ok(Outcome::NoBrowser) => failed("no_browser"),
            Err(_) => failed("timeout"),
        }
    }

    fn redirect_uri(&self) -> String {
        REDIRECT_URI.to_string()
    }
}

thread_local! {
    /// The dialog saying a sign-in is waiting on the browser.
    static WAITING: RefCell<Option<adw::AlertDialog>> = const { RefCell::new(None) };
}

/// Ari's window, the one the skill's settings are in.
fn window() -> Option<gtk4::Window> {
    gio::Application::default()
        .and_downcast::<gtk4::Application>()
        .and_then(|app| {
            app.active_window()
                .or_else(|| app.windows().into_iter().next())
        })
}

/// Open `url` in the browser and say Ari is waiting for it, with a way out.
fn waiting(sign_in: Weak<SignIn>, url: String) {
    let parent = window();
    gtk4::UriLauncher::new(&url).launch(
        parent.as_ref(),
        gio::Cancellable::NONE,
        glib::clone!(
            #[strong]
            sign_in,
            move |result| {
                if let Err(error) = result {
                    warn!(%error, "couldn't open the browser to sign in");
                    if let Some(sign_in) = sign_in.upgrade() {
                        sign_in.end(Outcome::NoBrowser);
                    }
                }
            }
        ),
    );
    let dialog = adw::AlertDialog::builder()
        .heading(gettext("Finish Signing In"))
        .close_response("cancel")
        .body(gettext(
            "Ari opened your browser. Sign in there, and Ari carries on when you're done.",
        ))
        .build();
    dialog.add_response("cancel", &gettext("Cancel"));
    dialog.connect_response(None, move |_, _| {
        if let Some(sign_in) = sign_in.upgrade() {
            sign_in.end(Outcome::Cancelled);
        }
    });
    dialog.present(parent.as_ref());
    WAITING.with(|shown| {
        if let Some(older) = shown.replace(Some(dialog)) {
            older.force_close();
        }
    });
}

/// The sign-in is over. Bring Ari back in front of the browser when it came
/// back from it.
fn finished(back: bool) {
    if let Some(dialog) = WAITING.with(|shown| shown.take()) {
        dialog.force_close();
    }
    if back && let Some(window) = window() {
        window.present();
    }
}

/// The query of a sign-in coming back, if `uri` is one.
fn callback_params(uri: &str) -> Option<Vec<(String, String)>> {
    let uri = glib::Uri::parse(uri, glib::UriFlags::ENCODED_QUERY).ok()?;
    let (scheme, host, path) = RETURN;
    if !uri.scheme().eq_ignore_ascii_case(scheme)
        || uri.host().as_deref() != Some(host)
        || uri.path() != path
    {
        return None;
    }
    let query = uri.query().map(|q| q.to_string()).unwrap_or_default();
    let unescape = |part: &str| glib::Uri::unescape_string(part, None::<&str>).map(String::from);
    query
        .split('&')
        .filter(|pair| !pair.is_empty())
        .map(|pair| {
            let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
            Some((unescape(key)?, unescape(value)?))
        })
        .collect()
}

/// Whether two addresses are the same page: scheme, host and path.
fn same_page(a: &str, b: &str) -> bool {
    let page = |uri: &str| {
        glib::Uri::parse(uri, glib::UriFlags::NONE)
            .ok()
            .map(|u| (u.scheme().to_ascii_lowercase(), u.host(), u.path()))
    };
    page(a).is_some() && page(a) == page(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sign_in_coming_back_gives_its_query() {
        assert_eq!(
            callback_params("dev.heyari.ari://oauth/callback?code=a%2Bb&state=xyz"),
            Some(vec![
                ("code".to_string(), "a+b".to_string()),
                ("state".to_string(), "xyz".to_string()),
            ])
        );
    }

    #[test]
    fn other_links_are_not_a_sign_in() {
        assert_eq!(
            callback_params("dev.heyari.ari://oauth/elsewhere?code=1"),
            None
        );
        assert_eq!(
            callback_params("https://heyari.dev/oauth/callback?code=1"),
            None
        );
        assert_eq!(callback_params("not a link"), None);
    }

    #[test]
    fn only_the_shared_page_is_watched() {
        assert!(same_page("https://heyari.dev/oauth/callback", REDIRECT_URI));
        assert!(!same_page(
            "https://evil.example/oauth/callback",
            REDIRECT_URI
        ));
        assert!(!same_page("", REDIRECT_URI));
    }

    #[test]
    fn a_sign_in_that_comes_back_ends_the_wait() {
        let sign_in = SignIn::new();
        let (sender, outcome) = mpsc::channel();
        *sign_in.waiting.lock().unwrap() = Some((1, sender));
        assert!(sign_in.deliver("dev.heyari.ari://oauth/callback?code=1"));
        assert!(matches!(outcome.try_recv(), Ok(Outcome::Back(_))));
        assert!(sign_in.waiting.lock().unwrap().is_none());
    }

    #[test]
    fn one_that_gave_up_leaves_a_newer_one_waiting() {
        let sign_in = SignIn::new();
        let (sender, _outcome) = mpsc::channel();
        *sign_in.waiting.lock().unwrap() = Some((2, sender));
        assert!(sign_in.take(Some(1)).is_none());
        assert!(sign_in.waiting.lock().unwrap().is_some());
    }
}
