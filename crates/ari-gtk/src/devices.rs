//! This computer among the user's paired devices: its identity, kept in the
//! keyring with the other secrets since it holds a private key, and the link
//! to the others on the local network (`ari_devices`). Settings shows and
//! changes them through [`Devices`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{Arc, mpsc};

use ari_core::envelope::MessageAction;
use ari_devices::handoff::Exchange;
use ari_devices::standby::{Due, Item};
use ari_devices::{Device, DeviceId, Error, Host, Invite, Kind, Member, Network};
use ari_runtime::messages::{self, Delivery};
use gtk4::{gio, glib};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tracing::{info, warn};

use crate::APP_ID;
use crate::bluetooth::{self, Radio};

/// How the identity is found in the keyring.
const ATTRIBUTES: [(&str, &str); 2] = [("application", APP_ID), ("device", "identity")];

/// What another device did that the app shows.
pub enum Told {
    /// Handed this computer the conversation `exchanges`.
    HandedOff {
        from: String,
        exchanges: Vec<Exchange>,
    },
    /// The phone named `by` took over these alarms and timers on standby.
    Taken { by: String, ids: Vec<String> },
    /// A timer that moved was cancelled on the phone: cancel card `id` here.
    Cancel(String),
}

pub struct Devices {
    network: Arc<Network>,
    /// What's on standby on the phones, to send in turn.
    standby: mpsc::Sender<Vec<Item>>,
    /// Told when the paired devices change: Settings' pages, until they
    /// say they've gone.
    on_change: RefCell<Vec<Box<dyn Fn() -> glib::ControlFlow>>>,
}

impl Devices {
    /// This computer's identity from the keyring, or a new one kept there,
    /// and the link to the other devices. `tokio` runs the keyring's calls.
    /// What the other devices do goes to `told`, on the main loop.
    pub async fn start(tokio: Handle, told: impl Fn(Told) + 'static) -> Result<Rc<Self>, String> {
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
        let (tells, mut telling) = unbounded_channel();
        let radio = Radio::new(tokio.clone());
        let host = Arc::new(Keeper {
            keeps,
            changes,
            tells,
            radio: radio.clone(),
        });
        if new {
            // Kept now, so it's the same computer to the others after a restart.
            host.keep(&device.keep());
        }
        let network = Arc::new(Network::start(device, host, true).map_err(describe)?);
        radio.attach(&network);
        let devices = Rc::new(Self {
            standby: send_standby(&network),
            network,
            on_change: RefCell::default(),
        });
        glib::spawn_future_local(follow(Rc::downgrade(&devices), changed));
        glib::spawn_future_local(async move {
            while let Some(told_now) = telling.recv().await {
                told(told_now);
            }
        });
        Ok(devices)
    }

    /// The link, for the engine: the wake vote and handoff run on it.
    pub fn network(&self) -> &Arc<Network> {
        &self.network
    }

    /// The alarms and timers to keep on standby on the phones, in place of
    /// the last list.
    pub fn set_standby(&self, items: Vec<Item>) {
        // Only fails once the app is quitting.
        let _ = self.standby.send(items);
    }

    /// Item `id` is due: whether it rings here or on the phone, which may
    /// take some seconds to say. `in_use`: whether someone is using this
    /// computer.
    pub async fn due(&self, id: String, in_use: bool) -> Due {
        let network = self.network.clone();
        gio::spawn_blocking(move || network.due(&id, in_use))
            .await
            .unwrap_or(Due::Here)
    }

    /// Card `id` was cancelled before it was due: one that moved to the
    /// phone is cancelled there too.
    pub fn card_cancelled(&self, id: String) {
        let network = self.network.clone();
        gio::spawn_blocking(move || network.card_cancelled(&id));
    }

    /// Have a paired phone send `message`, which may take it some seconds.
    /// None when sending panicked: nobody can say whether it went.
    pub async fn send(&self, message: MessageAction) -> Option<Delivery> {
        let network = self.network.clone();
        gio::spawn_blocking(move || messages::send(&network, &message))
            .await
            .ok()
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
    tells: UnboundedSender<Told>,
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
        let _ = self.tells.send(Told::HandedOff {
            from: from.name.clone(),
            exchanges: exchanges.to_vec(),
        });
    }

    fn taken(&self, by: &Member, ids: &[String]) {
        let _ = self.tells.send(Told::Taken {
            by: by.name.clone(),
            ids: ids.to_vec(),
        });
    }

    fn cancel_card(&self, id: &str) {
        let _ = self.tells.send(Told::Cancel(id.to_string()));
    }

    fn bluetooth_available(&self) -> bool {
        bluetooth::on()
    }
}

/// A thread sending each standby list to the phones in turn, the latest
/// only when they come faster than they go.
fn send_standby(network: &Arc<Network>) -> mpsc::Sender<Vec<Item>> {
    let (lists, listed) = mpsc::channel::<Vec<Item>>();
    let network = Arc::downgrade(network);
    let spawned = std::thread::Builder::new()
        .name("AriStandby".into())
        .spawn(move || {
            while let Ok(mut items) = listed.recv() {
                while let Ok(later) = listed.try_recv() {
                    items = later;
                }
                let Some(network) = network.upgrade() else {
                    return;
                };
                network.set_standby(items);
            }
        });
    if let Err(error) = spawned {
        warn!(%error, "couldn't start sending alarms and timers on standby");
    }
    lists
}

/// Tell Settings of each change, on the main loop.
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
