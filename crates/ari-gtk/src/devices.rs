//! This computer among the user's paired devices: its identity, kept in the
//! keyring with the other secrets since it holds a private key, and the link
//! to the others on the local network (`ari_devices`). Preferences shows and
//! changes them through [`Devices`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use ari_devices::handoff::Exchange;
use ari_devices::{Device, DeviceId, Error, Host, Invite, Kind, Member, Network};
use gtk4::{gio, glib};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::{info, warn};

use crate::APP_ID;
use crate::bluetooth::Radio;

/// How the identity is found in the keyring.
const ATTRIBUTES: [(&str, &str); 2] = [("application", APP_ID), ("device", "identity")];

pub struct Devices {
    network: Arc<Network>,
    /// Told when the paired devices change: Preferences' pages, until they
    /// say they've gone.
    on_change: RefCell<Vec<Box<dyn Fn() -> glib::ControlFlow>>>,
}

impl Devices {
    /// This computer's identity from the keyring, or a new one kept there,
    /// and the link to the other devices. `tokio` runs the keyring's calls.
    /// A conversation another device hands this one goes to `handed`, with
    /// that device's name, on the main loop.
    pub async fn start(
        tokio: Handle,
        handed: impl Fn(String, Vec<Exchange>) + 'static,
    ) -> Result<Rc<Self>, String> {
        let kept = tokio
            .spawn(read())
            .await
            .map_err(|error| error.to_string())?
            .map_err(|error| format!("the keyring: {error}"))?;
        let (device, new) = match kept {
            Some(state) => (Device::restore(&state).map_err(describe)?, false),
            None => {
                let device = Device::new(&glib::host_name(), Kind::Computer).map_err(describe)?;
                (device, true)
            }
        };
        let (keeps, to_keep) = unbounded_channel();
        tokio.spawn(keep(to_keep));
        let (changes, changed) = unbounded_channel();
        let (handoffs, mut handed_off) = unbounded_channel();
        let radio = Radio::new(tokio.clone());
        let host = Arc::new(Keeper {
            keeps,
            changes,
            handoffs,
            radio: radio.clone(),
        });
        if new {
            // Kept now, so it's the same computer to the others after a restart.
            host.keep(&device.keep());
        }
        let network = Arc::new(Network::start(device, host, true).map_err(describe)?);
        radio.attach(&network);
        let devices = Rc::new(Self {
            network,
            on_change: RefCell::default(),
        });
        glib::spawn_future_local(follow(Rc::downgrade(&devices), changed));
        glib::spawn_future_local(async move {
            while let Some((from, exchanges)) = handed_off.recv().await {
                handed(from, exchanges);
            }
        });
        Ok(devices)
    }

    /// The link, for the engine: the wake vote and handoff run on it.
    pub fn network(&self) -> &Arc<Network> {
        &self.network
    }

    pub fn name(&self) -> String {
        self.network.device(|d| d.name().to_string())
    }

    /// The other devices in the group, by name.
    pub fn paired(&self) -> Vec<Member> {
        let mut paired: Vec<Member> = self
            .network
            .device(|d| d.paired().into_iter().cloned().collect());
        paired.sort_by_key(|m| m.name.to_lowercase());
        paired
    }

    /// Call `changed` whenever the paired devices change, until it returns
    /// [`glib::ControlFlow::Break`]: once what it shows has gone.
    pub fn on_change(&self, changed: impl Fn() -> glib::ControlFlow + 'static) {
        self.on_change.borrow_mut().push(Box::new(changed));
    }

    pub fn rename(&self, name: String) {
        let network = self.network.clone();
        gio::spawn_blocking(move || network.rename(&name));
    }

    /// A QR code for a phone to scan.
    pub fn invite(&self) -> Result<Invite, Error> {
        self.network.invite()
    }

    /// A short code for another computer to type.
    pub fn offer_code(&self) -> Result<String, Error> {
        self.network.offer_code()
    }

    /// Pair with the computer on the network showing the code `typed`.
    pub async fn pair_by_code(&self, typed: String) -> Result<Member, Error> {
        let network = self.network.clone();
        gio::spawn_blocking(move || network.pair_by_code(&typed))
            .await
            .unwrap_or_else(|_| Err(Error::Link("pairing panicked".into())))
    }

    pub async fn remove(&self, id: DeviceId) -> Result<(), Error> {
        let network = self.network.clone();
        gio::spawn_blocking(move || network.remove(id))
            .await
            .unwrap_or_else(|_| Err(Error::Link("removing panicked".into())))
    }
}

/// What the link tells this app, from its own threads.
struct Keeper {
    keeps: UnboundedSender<String>,
    changes: UnboundedSender<()>,
    handoffs: UnboundedSender<(String, Vec<Exchange>)>,
    radio: Arc<Radio>,
}

impl Host for Keeper {
    fn keep(&self, state: &str) {
        // Only fails once the app is quitting.
        let _ = self.keeps.send(state.to_string());
    }

    fn changed(&self) {
        let _ = self.changes.send(());
    }

    fn log(&self, message: &str) {
        info!(target: "ari_devices", "{message}");
    }

    fn bluetooth_advertise(&self, data: Option<Vec<u8>>) {
        self.radio.advertise(data);
    }

    fn bluetooth_scan(&self, on: bool) {
        self.radio.scan(on);
    }

    fn bluetooth_connect(&self, device: &str) {
        self.radio.connect(device);
    }

    fn bluetooth_send(&self, link: u64, bytes: &[u8]) {
        self.radio.send(link, bytes);
    }

    fn bluetooth_close(&self, link: u64) {
        self.radio.close(link);
    }

    fn handed_off(&self, from: &Member, exchanges: &[Exchange]) {
        let _ = self.handoffs.send((from.name.clone(), exchanges.to_vec()));
    }
}

/// Tell Preferences of each change, on the main loop.
async fn follow(devices: std::rc::Weak<Devices>, mut changed: UnboundedReceiver<()>) {
    while changed.recv().await.is_some() {
        let Some(devices) = devices.upgrade() else {
            return;
        };
        // Taken out while they run, as one may follow another change.
        let mut following = devices.on_change.take();
        following.retain(|changed| changed() == glib::ControlFlow::Continue);
        following.append(&mut devices.on_change.borrow_mut());
        *devices.on_change.borrow_mut() = following;
    }
}

/// Keep each state in turn, so an older one never lands after a newer.
async fn keep(mut states: UnboundedReceiver<String>) {
    let keyring = match oo7::Keyring::new().await {
        Ok(keyring) => keyring,
        Err(error) => {
            warn!(%error, "can't reach the keyring to keep this computer's pairing");
            return;
        }
    };
    while let Some(state) = states.recv().await {
        let kept = async {
            keyring.unlock().await?;
            keyring
                .create_item(
                    "Ari: this computer's pairing",
                    &HashMap::from(ATTRIBUTES),
                    oo7::Secret::text(state),
                    true,
                )
                .await
        };
        if let Err(error) = kept.await {
            warn!(%error, "couldn't keep this computer's pairing in the keyring");
        }
    }
}

async fn read() -> oo7::Result<Option<String>> {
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

fn describe(error: Error) -> String {
    error.to_string()
}
