//! Loft, an app that keeps the user signed in to their messaging services
//! and sends for Ari through its Connected Apps, on the session bus. Its
//! side is described in `docs/connected-apps.md` in Loft's repository.
//!
//! Any ordinary call opens Loft, so only what the user asked for may make
//! one: a message.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ari_desktop_core::APP_ID;
use ari_desktop_core::i18n::gettext;
use ari_desktop_core::platform::Messenger;
use ari_engine::connected_apps::{Chat, ChatKind, ConnectedApps, Found, Refused};
use futures_util::future::BoxFuture;
use tokio::runtime::Handle;
use tokio::sync::OnceCell;
use tokio::time::timeout;
use tracing::{info, warn};
use zbus::fdo::DBusProxy;
use zbus::names::WellKnownName;
use zbus::proxy::CacheProperties;
use zbus::{Connection, DBusError, OwnedVariant, proxy};

const NAME: &str = "chat.loft.Loft";

/// Loft gives up on finding or sending after 30 seconds: waiting less could
/// miss that a message went.
const LIMIT: Duration = Duration::from_secs(45);

/// For what Loft answers without a service's page.
const QUICK_LIMIT: Duration = Duration::from_secs(10);

/// How the token is found in the keyring.
const ATTRIBUTES: [(&str, &str); 2] = [("application", APP_ID), ("connected-app", "loft")];

/// Why Loft didn't do what Ari asked. Unless it says otherwise, nothing was
/// sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// It isn't open and couldn't be opened, or is too old to have Connected
    /// Apps.
    Unreachable,
    /// It doesn't know Ari's token, or Ari has none.
    NotPaired,
    /// The user has Connected Apps switched off.
    Disabled,
    /// The code the user typed is wrong, used or expired.
    BadCode,
    SignedOut,
    /// The user is using the service.
    Busy,
    /// The chat holds something unsent.
    Draft,
    UnsafeText,
    NoChat,
    /// It may or may not have gone, or may go later.
    Unconfirmed,
    Failed,
}

impl Refusal {
    /// What `error` means, or `lost` when Loft never answered.
    fn from(error: &zbus::Error, lost: Self) -> Self {
        let name = match error {
            zbus::Error::MethodError(name, _, _) => name.as_ref(),
            // The bus's own errors, which zbus keeps apart.
            zbus::Error::FDO(error) => error.name(),
            _ => return lost,
        };
        let name = name.as_str();
        if let Some(bus) = name.strip_prefix("org.freedesktop.DBus.Error.") {
            // The call never got to Loft. Anything else could be Loft
            // failing halfway.
            let undelivered = matches!(
                bus,
                "ServiceUnknown"
                    | "NameHasNoOwner"
                    | "UnknownObject"
                    | "UnknownInterface"
                    | "UnknownMethod"
                    | "AccessDenied"
            );
            return if undelivered || bus.starts_with("Spawn.") {
                Self::Unreachable
            } else {
                lost
            };
        }
        match name.strip_prefix("chat.loft.Error.") {
            Some("NotPaired") => Self::NotPaired,
            Some("Disabled") => Self::Disabled,
            Some("BadCode") => Self::BadCode,
            Some("NotSignedIn") => Self::SignedOut,
            Some("Busy") => Self::Busy,
            Some("DraftInTheWay") => Self::Draft,
            Some("UnsafeText") => Self::UnsafeText,
            Some("NotFound") => Self::NoChat,
            Some("Unconfirmed") => Self::Unconfirmed,
            Some(_) => Self::Failed,
            None => lost,
        }
    }

    /// What to say of a message by `service` that met this.
    pub fn words(self, service: &str) -> String {
        let words = match self {
            Self::Unreachable => gettext(
                "I couldn't reach Loft, so your message hasn't gone. Open it, then ask me again.",
            ),
            Self::NotPaired => gettext(
                "Loft doesn't know Ari any more, so your message hasn't gone. Connect it again in Settings, under Devices.",
            ),
            Self::Disabled => gettext(
                "Loft isn't letting other apps send messages, so yours hasn't gone. Turn that on in Loft's settings, under Connected Apps.",
            ),
            Self::SignedOut => gettext(
                "{} is waiting for you to sign in to it in Loft, so your message hasn't gone.",
            ),
            Self::Busy => gettext(
                "You're using {}, so your message hasn't gone. Ask me again when you've finished there.",
            ),
            Self::Draft => gettext(
                "There's something unsent in that chat already, so your message hasn't gone. Send it or clear it in Loft first.",
            ),
            Self::UnsafeText => {
                gettext("Loft can't send that message as it's written, so it hasn't gone.")
            }
            Self::NoChat => {
                gettext("Loft couldn't find that chat again, so your message hasn't gone.")
            }
            Self::Unconfirmed => gettext(
                "I couldn't confirm your message went. Check the chat before asking again, because it may still go out.",
            ),
            Self::Failed if service == "matrix" => gettext(
                "{} couldn't send your message, so it hasn't gone. If an earlier one in that chat is stuck, send it again or delete it there first.",
            ),
            Self::BadCode | Self::Failed => {
                gettext("{} couldn't send your message, so it hasn't gone.")
            }
        };
        words.replace("{}", app_name(service))
    }

    /// What to say of a message by `service` that met this on the way, once
    /// it has gone to the phone instead.
    fn detour(self, service: &str) -> String {
        let words = match self {
            Self::Unreachable => {
                gettext("I couldn't send it through Loft, because Loft didn't open.")
            }
            Self::NotPaired => gettext(
                "I couldn't send it through Loft, because Loft doesn't know Ari any more. Connect it again in Settings, under Devices.",
            ),
            Self::Disabled => gettext(
                "I couldn't send it through Loft, because Loft isn't letting other apps send messages. You can turn that on in its settings, under Connected Apps.",
            ),
            Self::SignedOut => gettext(
                "I couldn't send it through Loft, because {} is waiting for you to sign in there.",
            ),
            Self::Busy => {
                gettext("I couldn't send it through Loft, because you're using {} there.")
            }
            _ => gettext("I couldn't send it through Loft, because {} had a problem there."),
        };
        words.replace("{}", app_name(service))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    id: String,
    kind: String,
    /// The user's name for it.
    pub name: String,
    can: Vec<String>,
}

impl Account {
    fn sends_by(&self, service: &str) -> bool {
        kind(service) == Some(self.kind.as_str())
            && ["find", "send"]
                .iter()
                .all(|able| self.can.iter().any(|c| c == able))
    }
}

/// The services Loft can send by, in their skill's names for them.
const SERVICES: [&str; 5] = ["whatsapp", "telegram", "slack", "messenger", "matrix"];

fn covers(service: &str) -> bool {
    SERVICES.contains(&service)
}

/// Loft's kind of account for `service`.
fn kind(service: &str) -> Option<&str> {
    match service {
        "matrix" => Some("element"),
        _ => covers(service).then_some(service),
    }
}

/// What the user calls the app Loft has for `service`.
fn app_name(service: &str) -> &str {
    match service {
        "whatsapp" => "WhatsApp",
        "telegram" => "Telegram",
        "slack" => "Slack",
        "messenger" => "Messenger",
        "matrix" => "Element",
        other => other,
    }
}

pub struct Loft {
    tokio: Handle,
    bus: OnceCell<Connection>,
    /// What Loft knows Ari by, while they're connected.
    token: Mutex<Option<String>>,
}

impl Loft {
    /// Loft, with the token kept in the keyring, once that's been read.
    pub fn new(tokio: Handle) -> Arc<Self> {
        let loft = Arc::new(Self {
            tokio: tokio.clone(),
            bus: OnceCell::new(),
            token: Mutex::default(),
        });
        let reading = loft.clone();
        tokio.spawn(async move {
            match read_token().await {
                Ok(Some(token)) => reading.set_token(Some(token)),
                Ok(None) => {}
                Err(error) => warn!(%error, "couldn't read Loft's token from the keyring"),
            }
        });
        loft
    }

    pub fn connected(&self) -> bool {
        self.token().is_some()
    }

    fn token(&self) -> Option<String> {
        self.token.lock().expect("token lock poisoned").clone()
    }

    fn set_token(&self, token: Option<String>) {
        *self.token.lock().expect("token lock poisoned") = token;
    }

    /// Trade the `code` Loft is showing for a token, and keep it.
    pub async fn connect(self: &Arc<Self>, code: String) -> Result<(), Refusal> {
        let loft = self.clone();
        self.off_main(async move {
            let token = loft.pair(&code).await?;
            loft.set_token(Some(token.clone()));
            if let Err(error) = keep_token(&token).await {
                warn!(%error, "couldn't keep Loft's token in the keyring");
            }
            info!("connected to Loft");
            Ok(())
        })
        .await
    }

    /// Forget the token. Loft lists Ari until the user removes it there.
    pub async fn disconnect(self: &Arc<Self>) {
        self.set_token(None);
        let forgotten = self.tokio.spawn(forget_token()).await;
        match forgotten {
            Ok(Ok(())) => {}
            Ok(Err(error)) => warn!(%error, "couldn't take Loft's token out of the keyring"),
            Err(error) => warn!(%error, "forgetting Loft's token stopped"),
        }
    }

    /// The accounts Ari can send by, if Loft is open: asking doesn't open it.
    pub async fn accounts_if_open(self: &Arc<Self>) -> Result<Vec<Account>, Refusal> {
        let loft = self.clone();
        self.off_main(async move {
            let mut accounts = loft.accounts().await?;
            accounts.retain(|account| SERVICES.iter().any(|service| account.sends_by(service)));
            Ok(accounts)
        })
        .await
    }

    /// Send `text` to `chat`, which came from [`ConnectedApps::find`].
    pub async fn send(self: &Arc<Self>, chat: String, text: String) -> Result<(), Refusal> {
        let loft = self.clone();
        self.off_main(async move {
            let (account, key): (String, String) =
                serde_json::from_str(&chat).map_err(|error| {
                    warn!(%error, "a chat that isn't one of Loft's");
                    Refusal::NoChat
                })?;
            let token = loft.token().ok_or(Refusal::NotPaired)?;
            let proxy = loft.proxy().await?;
            let sent = proxy.send(&token, &account, &key, &text);
            loft.answer("Send", LIMIT, Refusal::Unconfirmed, sent).await
        })
        .await
    }

    /// Run `call` where D-Bus does. A call that panicked counts as one Loft
    /// never answered.
    async fn off_main<T: Send + 'static>(
        &self,
        call: impl Future<Output = Result<T, Refusal>> + Send + 'static,
    ) -> Result<T, Refusal> {
        self.tokio
            .spawn(call)
            .await
            .unwrap_or(Err(Refusal::Unconfirmed))
    }

    async fn proxy(&self) -> Result<MessagingProxy<'_>, Refusal> {
        let made = async {
            let bus = self.bus.get_or_try_init(Connection::session).await?;
            MessagingProxy::builder(bus)
                .cache_properties(CacheProperties::No)
                .build()
                .await
        };
        made.await.map_err(|error: zbus::Error| {
            warn!(%error, "no way to reach Loft");
            Refusal::Unreachable
        })
    }

    /// What Loft answers to `call`, named `what`. `lost` is what it means
    /// for no answer to come.
    async fn answer<T>(
        &self,
        what: &str,
        limit: Duration,
        lost: Refusal,
        call: impl Future<Output = zbus::Result<T>>,
    ) -> Result<T, Refusal> {
        let refusal = match timeout(limit, call).await {
            Ok(Ok(answer)) => return Ok(answer),
            Ok(Err(error)) => {
                let refusal = Refusal::from(&error, lost);
                warn!(%error, ?refusal, "{what} didn't work in Loft");
                refusal
            }
            Err(_) => {
                warn!("Loft didn't answer {what}");
                lost
            }
        };
        if refusal == Refusal::NotPaired {
            self.set_token(None);
        }
        Err(refusal)
    }

    async fn pair(&self, code: &str) -> Result<String, Refusal> {
        let proxy = self.proxy().await?;
        let paired = proxy.pair(code, "Ari");
        self.answer("Pair", QUICK_LIMIT, Refusal::Failed, paired)
            .await
    }

    async fn accounts(&self) -> Result<Vec<Account>, Refusal> {
        let token = self.token().ok_or(Refusal::NotPaired)?;
        let proxy = self.proxy().await?;
        let listed = proxy.list_accounts(&token);
        let accounts = self
            .answer("ListAccounts", QUICK_LIMIT, Refusal::Failed, listed)
            .await?;
        let account = |(id, kind, name, can)| Account {
            id,
            kind,
            name,
            can,
        };
        Ok(accounts.into_iter().map(account).collect())
    }

    /// Open Loft in the tray, if it's closed. Loft older than 1.2, or one
    /// that isn't installed, can't be.
    async fn open(&self) -> Result<(), Refusal> {
        let opened = async {
            let bus = self.bus.get_or_try_init(Connection::session).await?;
            let name = WellKnownName::from_static_str(NAME)?;
            DBusProxy::new(bus)
                .await?
                .start_service_by_name(name, 0)
                .await?;
            Ok::<_, zbus::Error>(())
        };
        opened.await.map_err(|error| {
            warn!(%error, "couldn't open Loft");
            Refusal::Unreachable
        })
    }

    /// The accounts, opening Loft for them if need be.
    async fn accounts_for_message(&self) -> Result<Vec<Account>, Refusal> {
        match self.accounts().await {
            Err(Refusal::Unreachable) => {
                self.open().await?;
                self.accounts().await
            }
            answered => answered,
        }
    }

    async fn find_chats(&self, service: &str, name: &str) -> Result<Found, Refusal> {
        let mut accounts = self.accounts_for_message().await?;
        accounts.retain(|account| account.sends_by(service));
        let token = self.token().ok_or(Refusal::NotPaired)?;
        let proxy = self.proxy().await?;
        let mut found = Found {
            chats: Vec::new(),
            complete: true,
        };
        let mut refused = None;
        let several = accounts.len() > 1;
        for account in &accounts {
            let finding = proxy.find(&token, &account.id, name);
            match self.answer("Find", LIMIT, Refusal::Failed, finding).await {
                Ok((matches, complete)) => {
                    let within = several.then_some(account.name.as_str());
                    let chats = matches
                        .into_iter()
                        .map(|found| chat(&account.id, within, found));
                    found.chats.extend(chats);
                    found.complete &= complete;
                }
                Err(refusal) => {
                    found.complete = false;
                    refused = refused.or(Some(refusal));
                }
            }
        }
        match refused {
            Some(refusal) if found.chats.is_empty() => Err(refusal),
            _ => Ok(found),
        }
    }
}

/// The engine asks from its own thread, on the way to a message.
impl ConnectedApps for Loft {
    fn sends_by(&self, service: &str) -> bool {
        if !covers(service) || !self.connected() {
            return false;
        }
        // One that can't say yet still sends by it, so the user hears why it
        // didn't from `find`.
        self.tokio
            .block_on(self.accounts_for_message())
            .map_or(true, |accounts| {
                accounts.iter().any(|a| a.sends_by(service))
            })
    }

    fn find(&self, service: &str, name: &str) -> Result<Found, Refused> {
        self.tokio
            .block_on(self.find_chats(service, name))
            .map_err(|refusal| Refused {
                alone: refusal.words(service),
                by_phone: refusal.detour(service),
            })
    }

    fn no_chat(&self) -> String {
        gettext("I couldn't send it through Loft, because I didn't find the chat there.")
    }
}

impl Messenger for Loft {
    fn send(
        self: Arc<Self>,
        service: &str,
        chat: String,
        text: String,
    ) -> BoxFuture<'static, Result<(), String>> {
        let service = service.to_string();
        Box::pin(async move {
            Loft::send(&self, chat, text)
                .await
                .map_err(|refusal| refusal.words(&service))
        })
    }

    fn needs(&self, service: &str) -> Option<String> {
        if !covers(service) {
            return None;
        }
        let takes = if self.connected() {
            gettext(
                "Loft or your phone has to send that one. Add {} to Loft, or pair your phone in Settings, under Devices.",
            )
        } else {
            gettext(
                "Loft or your phone has to send that one. Connect Loft or pair your phone in Settings, under Devices.",
            )
        };
        Some(takes.replace("{}", app_name(service)))
    }
}

/// An account's id, kind and name, and what it can do.
type Listed = (String, String, String, Vec<String>);

/// A chat's key, title and type, and what else Loft says of it.
type Match = (String, String, String, HashMap<String, OwnedVariant>);

/// `found` in `account`, saying it's `within` the account by that name when
/// others were searched too.
fn chat(account: &str, within: Option<&str>, found: Match) -> Chat {
    let (key, title, kind, extra) = found;
    let detail = extra
        .get("detail")
        .and_then(|detail| detail.downcast_ref::<&str>().ok());
    let told_apart: Vec<&str> = detail.into_iter().chain(within).collect();
    Chat {
        id: serde_json::json!([account, key]).to_string(),
        title,
        kind: match kind.as_str() {
            "person" => ChatKind::Person,
            "group" => ChatKind::Group,
            _ => ChatKind::Unknown,
        },
        detail: (!told_apart.is_empty()).then(|| told_apart.join(", ")),
    }
}

async fn read_token() -> oo7::Result<Option<String>> {
    let keyring = oo7::Keyring::new().await?;
    keyring.unlock().await?;
    let items = keyring.search_items(&HashMap::from(ATTRIBUTES)).await?;
    let Some(item) = items.first() else {
        return Ok(None);
    };
    let secret = item.secret().await?;
    Ok(Some(
        String::from_utf8_lossy(secret.as_bytes()).into_owned(),
    ))
}

async fn keep_token(token: &str) -> oo7::Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.unlock().await?;
    keyring
        .create_item(
            "Ari: the connection to Loft",
            &HashMap::from(ATTRIBUTES),
            oo7::Secret::text(token),
            true,
        )
        .await
}

async fn forget_token() -> oo7::Result<()> {
    let keyring = oo7::Keyring::new().await?;
    keyring.unlock().await?;
    keyring.delete(&HashMap::from(ATTRIBUTES)).await
}

#[proxy(
    interface = "chat.loft.Messaging",
    default_service = "chat.loft.Loft",
    default_path = "/chat/loft/Loft"
)]
trait Messaging {
    #[zbus(no_autostart)]
    fn pair(&self, code: &str, app: &str) -> zbus::Result<String>;
    #[zbus(no_autostart)]
    fn list_accounts(&self, token: &str) -> zbus::Result<Vec<Listed>>;
    fn find(&self, token: &str, account: &str, query: &str) -> zbus::Result<(Vec<Match>, bool)>;
    fn send(&self, token: &str, account: &str, key: &str, text: &str) -> zbus::Result<()>;
}

#[cfg(test)]
mod tests {
    use std::os::unix::net::UnixStream;

    use zbus::{connection, interface};

    use super::*;

    /// The account, chat and text of each message.
    type Sent = Arc<Mutex<Vec<[String; 3]>>>;

    /// Loft with these accounts, each knowing one Gail, and what it was
    /// asked to send. `fails` is the error every find and send gives.
    struct Stand {
        accounts: &'static [(&'static str, &'static str, &'static str)],
        fails: Option<&'static str>,
        sent: Sent,
    }

    #[derive(Debug, zbus::DBusError)]
    #[zbus(prefix = "chat.loft.Error")]
    enum LoftError {
        #[zbus(error)]
        ZBus(zbus::Error),
        NotPaired(String),
        NotSignedIn(String),
        Unconfirmed(String),
        BadCode(String),
        Unheard(String),
    }

    impl Stand {
        fn check(&self, token: &str) -> Result<(), LoftError> {
            if token != "token" {
                return Err(LoftError::NotPaired("who?".into()));
            }
            match self.fails {
                None => Ok(()),
                Some("NotSignedIn") => Err(LoftError::NotSignedIn("sign in".into())),
                Some("Unconfirmed") => Err(LoftError::Unconfirmed("no tick".into())),
                Some(other) => Err(LoftError::Unheard(other.into())),
            }
        }
    }

    #[interface(name = "chat.loft.Messaging")]
    impl Stand {
        fn pair(&self, code: &str, app: &str) -> Result<String, LoftError> {
            assert_eq!(app, "Ari");
            match code {
                "123 456" => Ok("token".into()),
                _ => Err(LoftError::BadCode("wrong".into())),
            }
        }
        fn list_accounts(&self, token: &str) -> Result<Vec<Listed>, LoftError> {
            if token != "token" {
                return Err(LoftError::NotPaired("who?".into()));
            }
            let can = |id: &str| match id {
                "slack" => vec!["find".to_string(), "compose".to_string()],
                _ => vec![
                    "find".to_string(),
                    "compose".to_string(),
                    "send".to_string(),
                ],
            };
            Ok(self
                .accounts
                .iter()
                .map(|(id, kind, name)| {
                    (id.to_string(), kind.to_string(), name.to_string(), can(id))
                })
                .collect())
        }

        fn find(
            &self,
            token: &str,
            account: &str,
            query: &str,
        ) -> Result<(Vec<Match>, bool), LoftError> {
            self.check(token)?;
            let detail = zbus::Variant::from("number ending 3456")
                .try_to_owned()
                .unwrap();
            let extra = HashMap::from([("detail".to_string(), detail)]);
            let found = match query {
                "gail" => vec![
                    (
                        "1@c.us".into(),
                        format!("Gail {account}"),
                        "person".into(),
                        extra,
                    ),
                    (
                        "2@g.us".into(),
                        "Gail's party".into(),
                        "group".into(),
                        HashMap::new(),
                    ),
                ],
                _ => Vec::new(),
            };
            Ok((found, account != "messenger"))
        }

        fn send(&self, token: &str, account: &str, key: &str, text: &str) -> Result<(), LoftError> {
            self.check(token)?;
            let message = [account, key, text].map(str::to_string);
            self.sent.lock().unwrap().push(message);
            Ok(())
        }
    }

    type Accounts = &'static [(&'static str, &'static str, &'static str)];

    /// A runtime, and Loft on it at the other end of a socket, as `token`.
    fn loft(
        accounts: Accounts,
        fails: Option<&'static str>,
        token: Option<&str>,
    ) -> (tokio::runtime::Runtime, Arc<Loft>, Sent, Connection) {
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let sent = Sent::default();
        let stand = Stand {
            accounts,
            fails,
            sent: sent.clone(),
        };
        let (bus, served) = runtime.block_on(async {
            let (ours, theirs) = UnixStream::pair().unwrap();
            let served = connection::Builder::unix_stream(theirs)
                .server(zbus::Guid::generate())
                .p2p()
                .serve_at("/chat/loft/Loft", stand)
                .build();
            let bus = connection::Builder::unix_stream(ours).p2p().build();
            let (bus, served) = futures_util::future::join(bus, served).await;
            (bus.unwrap(), served.unwrap())
        });
        let loft = Arc::new(Loft {
            tokio: runtime.handle().clone(),
            bus: OnceCell::new_with(Some(bus)),
            token: Mutex::new(token.map(str::to_string)),
        });
        (runtime, loft, sent, served)
    }

    const WHATSAPP: Accounts = &[
        ("whatsapp", "whatsapp", "WhatsApp"),
        ("slack", "slack", "Slack"),
    ];

    #[test]
    fn a_message_goes_to_the_chat_that_was_found() {
        let (runtime, loft, sent, _served) = loft(WHATSAPP, None, Some("token"));
        let found = loft.find("whatsapp", "gail").unwrap();
        assert_eq!(
            found,
            Found {
                chats: vec![
                    Chat {
                        id: r#"["whatsapp","1@c.us"]"#.into(),
                        title: "Gail whatsapp".into(),
                        kind: ChatKind::Person,
                        detail: Some("number ending 3456".into()),
                    },
                    Chat {
                        id: r#"["whatsapp","2@g.us"]"#.into(),
                        title: "Gail's party".into(),
                        kind: ChatKind::Group,
                        detail: None,
                    },
                ],
                complete: true,
            }
        );
        let chat = found.chats[0].id.clone();
        assert_eq!(
            runtime.block_on(Loft::send(&loft, chat, "On my way".into())),
            Ok(())
        );
        assert_eq!(
            *sent.lock().unwrap(),
            [["whatsapp", "1@c.us", "On my way"].map(str::to_string)]
        );
    }

    #[test]
    fn it_sends_only_by_accounts_that_can() {
        let (runtime, loft, _, _served) = loft(WHATSAPP, None, Some("token"));
        let sends = ["whatsapp", "slack", "telegram", "sms"].map(|service| loft.sends_by(service));
        assert_eq!(sends, [true, false, false, false], "this Slack can't send");
        let names: Vec<_> = runtime.block_on(loft.accounts_if_open()).unwrap();
        assert_eq!(
            names.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["WhatsApp"]
        );

        loft.set_token(None);
        assert!(!loft.sends_by("whatsapp"), "never connected");
    }

    #[test]
    fn matrix_goes_by_element_and_nothing_goes_by_talk() {
        const TWO: Accounts = &[("element", "element", "Element"), ("talk", "talk", "Talk")];
        let (runtime, loft, _, _served) = loft(TWO, None, Some("token"));
        assert!(loft.sends_by("matrix"));
        assert!(!loft.sends_by("talk"));
        let found = loft.find("matrix", "gail").unwrap();
        assert_eq!(found.chats[0].id, r#"["element","1@c.us"]"#);
        let listed = runtime.block_on(loft.accounts_if_open()).unwrap();
        assert_eq!(
            listed.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(),
            ["Element"]
        );
        assert_eq!(
            Refusal::Failed.words("matrix"),
            "Element couldn't send your message, so it hasn't gone. If an earlier one in that chat is stuck, send it again or delete it there first."
        );
    }

    #[test]
    fn two_accounts_of_a_kind_are_both_searched_and_told_apart() {
        const TWO: Accounts = &[
            ("messenger", "messenger", "Home"),
            ("messenger-2", "messenger", "Work"),
        ];
        let (_runtime, loft, _, _served) = loft(TWO, None, Some("token"));
        let found = loft.find("messenger", "gail").unwrap();
        let details: Vec<_> = found
            .chats
            .iter()
            .map(|chat| chat.detail.as_deref().unwrap())
            .collect();
        assert_eq!(
            details,
            [
                "number ending 3456, Home",
                "Home",
                "number ending 3456, Work",
                "Work"
            ]
        );
        assert_eq!(found.chats[2].id, r#"["messenger-2","1@c.us"]"#);
        assert!(!found.complete, "one of them couldn't see every chat");
    }

    #[test]
    fn what_loft_refuses_is_said_and_a_message_that_may_have_gone_isn_t_called_failed() {
        for (fails, refusal) in [
            ("NotSignedIn", Refusal::SignedOut),
            ("Unconfirmed", Refusal::Unconfirmed),
            ("something new", Refusal::Failed),
        ] {
            let (runtime, loft, _, _served) = loft(WHATSAPP, Some(fails), Some("token"));
            let sent =
                runtime.block_on(Loft::send(&loft, r#"["whatsapp","1"]"#.into(), "hi".into()));
            assert_eq!(sent, Err(refusal), "{fails}");
        }
        let (_runtime, loft, _, _served) = loft(WHATSAPP, Some("NotSignedIn"), Some("token"));
        assert_eq!(
            loft.find("whatsapp", "gail").unwrap_err(),
            Refused {
                alone: "WhatsApp is waiting for you to sign in to it in Loft, so your message hasn't gone.".into(),
                by_phone: "I couldn't send it through Loft, because WhatsApp is waiting for you to sign in there.".into(),
            }
        );
    }

    /// The bus, with a closed Loft it can open.
    struct Bus(Option<Stand>);

    #[interface(name = "org.freedesktop.DBus")]
    impl Bus {
        async fn start_service_by_name(
            &mut self,
            name: &str,
            _flags: u32,
            #[zbus(object_server)] server: &zbus::ObjectServer,
        ) -> u32 {
            assert_eq!(name, NAME);
            let stand = self.0.take().expect("opened twice");
            server.at("/chat/loft/Loft", stand).await.unwrap();
            1
        }
    }

    #[test]
    fn a_closed_loft_is_opened_for_a_message_and_not_to_list_its_accounts() {
        let (runtime, loft, sent, served) = loft(WHATSAPP, None, Some("token"));
        runtime.block_on(async {
            let server = served.object_server();
            server.remove::<Stand, _>("/chat/loft/Loft").await.unwrap();
            let stand = Stand {
                accounts: WHATSAPP,
                fails: None,
                sent,
            };
            let bus = Bus(Some(stand));
            server.at("/org/freedesktop/DBus", bus).await.unwrap();
        });
        let listed = runtime.block_on(loft.accounts_if_open());
        assert_eq!(listed, Err(Refusal::Unreachable));

        assert!(loft.sends_by("whatsapp"));
        assert_eq!(loft.find("whatsapp", "gail").unwrap().chats.len(), 2);
    }

    #[test]
    fn a_call_the_bus_never_delivered_isn_t_one_loft_lost() {
        for (name, refusal) in [
            ("NameHasNoOwner", Refusal::Unreachable),
            ("ServiceUnknown", Refusal::Unreachable),
            ("Spawn.ExecFailed", Refusal::Unreachable),
            ("NoReply", Refusal::Unconfirmed),
            ("Disconnected", Refusal::Unconfirmed),
        ] {
            let call = zbus::Message::method_call("/", "Send");
            let call = call.build(&()).unwrap();
            let error = format!("org.freedesktop.DBus.Error.{name}");
            let reply = zbus::Message::error(&call.header(), error);
            let error = zbus::Error::from(reply.build(&"why").unwrap());
            let meant = Refusal::from(&error, Refusal::Unconfirmed);
            assert_eq!(meant, refusal, "{name}");
        }
    }

    #[test]
    fn a_send_loft_never_answers_may_have_gone() {
        let (runtime, loft, _, served) = loft(WHATSAPP, None, Some("token"));
        runtime.block_on(served.close()).unwrap();
        let sent = runtime.block_on(Loft::send(&loft, r#"["whatsapp","1"]"#.into(), "hi".into()));
        assert_eq!(sent, Err(Refusal::Unconfirmed));
    }

    #[test]
    fn a_token_loft_dropped_is_forgotten() {
        let (_runtime, loft, _, _served) = loft(WHATSAPP, None, Some("old"));
        assert!(loft.connected());
        assert_eq!(
            loft.find("whatsapp", "gail").unwrap_err().alone,
            "Loft doesn't know Ari any more, so your message hasn't gone. Connect it again in Settings, under Devices."
        );
        assert!(!loft.connected());
    }

    #[test]
    fn a_code_is_traded_for_a_token_once_it_s_right() {
        let (runtime, loft, _, _served) = loft(WHATSAPP, None, None);
        assert_eq!(
            runtime.block_on(loft.pair("654 321")),
            Err(Refusal::BadCode)
        );
        assert_eq!(runtime.block_on(loft.pair("123 456")), Ok("token".into()));
    }
}
