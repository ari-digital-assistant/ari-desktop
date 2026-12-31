//! Skills' sign-in (`ari::authorize`): open the provider's page in the
//! browser, and take the redirect back.
//!
//! Every skill signs in through [`REDIRECT_URI`], which an App Link catches
//! on Android. A desktop browser loads that page instead, and the page hands
//! its query on to [`RETURN`], which Ari's launcher entry claims. The browser
//! launches Ari with it, the launch reaches the running Ari, and
//! [`SignIn::deliver`] passes it to the skill that's waiting.
//!
//! The skill blocks on a thread of its own while the user signs in, for up
//! to its own timeout. Ari says so with a dialog the user can cancel.

use std::sync::{Arc, Mutex, mpsc};
use std::time::Duration;

use ari_skill_loader::platform_capabilities::{AuthorizeInput, AuthorizeOutput, AuthorizeProvider};
use percent_encoding::percent_decode_str;
use tokio::sync::mpsc::UnboundedSender;
use tracing::{info, warn};
use url::Url;

use crate::engine::Event;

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
    /// Where the main loop hears of each sign-in.
    events: UnboundedSender<Event>,
}

impl SignIn {
    pub fn new(events: UnboundedSender<Event>) -> Arc<Self> {
        Arc::new(Self {
            waiting: Mutex::new(None),
            count: Mutex::new(0),
            events,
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

    /// The user called the sign-in off.
    pub fn cancel(&self) {
        self.end(Outcome::Cancelled);
    }

    /// The browser wouldn't open.
    pub fn no_browser(&self) {
        self.end(Outcome::NoBrowser);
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

        // Only fails once the app is quitting.
        let _ = self.events.send(Event::SigningIn(input.auth_url));
        let wait = match input.timeout_ms {
            0 => DEFAULT_WAIT,
            ms => Duration::from_millis(ms),
        };
        let outcome = outcome.recv_timeout(wait);
        if outcome.is_err() {
            self.take(Some(number));
        }
        let back = matches!(outcome, Ok(Outcome::Back(_)));
        let _ = self.events.send(Event::SignedIn { back });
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

/// The query of a sign-in coming back, if `uri` is one.
fn callback_params(uri: &str) -> Option<Vec<(String, String)>> {
    let uri = Url::parse(uri).ok()?;
    let (scheme, host, path) = RETURN;
    if uri.scheme() != scheme || uri.host_str() != Some(host) || uri.path() != path {
        return None;
    }
    let unescape = |part: &str| {
        percent_decode_str(part)
            .decode_utf8()
            .ok()
            .map(String::from)
    };
    uri.query()
        .unwrap_or_default()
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
        let uri = Url::parse(uri).ok()?;
        Some((
            uri.scheme().to_string(),
            uri.host_str().map(String::from),
            uri.path().to_string(),
        ))
    };
    page(a).is_some() && page(a) == page(b)
}

#[cfg(test)]
mod tests {
    use tokio::sync::mpsc::unbounded_channel;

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
        let sign_in = SignIn::new(unbounded_channel().0);
        let (sender, outcome) = mpsc::channel();
        *sign_in.waiting.lock().unwrap() = Some((1, sender));
        assert!(sign_in.deliver("dev.heyari.ari://oauth/callback?code=1"));
        assert!(matches!(outcome.try_recv(), Ok(Outcome::Back(_))));
        assert!(sign_in.waiting.lock().unwrap().is_none());
    }

    #[test]
    fn one_that_gave_up_leaves_a_newer_one_waiting() {
        let sign_in = SignIn::new(unbounded_channel().0);
        let (sender, _outcome) = mpsc::channel();
        *sign_in.waiting.lock().unwrap() = Some((2, sender));
        assert!(sign_in.take(Some(1)).is_none());
        assert!(sign_in.waiting.lock().unwrap().is_some());
    }

    #[test]
    fn a_skill_signing_in_gets_what_the_browser_brings_back() {
        let (events, mut told) = unbounded_channel();
        let sign_in = SignIn::new(events);
        let browser = sign_in.clone();
        let opened = std::thread::spawn(move || {
            let Some(Event::SigningIn(url)) = told.blocking_recv() else {
                panic!("no page to open");
            };
            assert!(browser.deliver("dev.heyari.ari://oauth/callback?code=1"));
            (url, told)
        });
        let output = sign_in.authorize(AuthorizeInput {
            auth_url: "https://provider.example/login".into(),
            redirect_uri: REDIRECT_URI.into(),
            timeout_ms: 10_000,
        });
        let (url, mut told) = opened.join().unwrap();
        assert_eq!(url, "https://provider.example/login");
        assert!(output.ok);
        assert_eq!(output.params, [("code".to_string(), "1".to_string())]);
        assert!(matches!(
            told.try_recv(),
            Ok(Event::SignedIn { back: true })
        ));
    }
}
