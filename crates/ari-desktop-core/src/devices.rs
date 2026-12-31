//! This computer among the user's paired devices: its identity, kept with the
//! other secrets since it holds a private key, and the link to the others
//! (`ari_devices`). Settings shows and changes them through [`Devices`].

use std::cell::{Cell, RefCell};
use std::ops::ControlFlow;
use std::rc::Rc;
use std::sync::{Arc, mpsc};

use ari_core::envelope::MessageAction;
use ari_devices::handoff::Exchange;
use ari_devices::standby::{Due, Item};
use ari_devices::{Device, DeviceId, Error, Host, Invite, Kind, Member, Network};
use ari_runtime::messages::{self, Delivery};
use tokio::runtime::Handle;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::oneshot;
use tracing::{info, warn};

use crate::i18n::gettext;
use crate::main_loop::{MainLoop, background};
use crate::platform::Radio;
use crate::secrets::Secrets;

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

/// Pixels a side for each of the QR code's squares, and the white margin
/// around it, in squares, that scanners need.
const MODULE: usize = 8;
const QUIET: usize = 4;

/// Told of a change, until it breaks off.
type Changed = Box<dyn Fn() -> ControlFlow<()>>;

pub struct Devices {
    network: Arc<Network>,
    /// What's on standby on the phones, to send in turn.
    standby: mpsc::Sender<Vec<Item>>,
    /// Told when the paired devices change: Settings' pages, until they
    /// say they've gone.
    on_change: RefCell<Vec<Changed>>,
}

impl Devices {
    /// This computer's identity from `secrets`, or a new one kept there under
    /// the name `computer`, and the link to the other devices. What they do
    /// goes to `told`, on the main loop.
    pub async fn start(
        main_loop: &MainLoop,
        tokio: &Handle,
        secrets: Arc<dyn Secrets>,
        radio: Arc<dyn Radio>,
        computer: &str,
        told: impl Fn(Told) + 'static,
    ) -> Result<Rc<Self>, String> {
        let kept = tokio
            .spawn(secrets.pairing())
            .await
            .map_err(|error| error.to_string())??;
        let (device, new) = match kept {
            Some(state) => (Device::restore(&state).map_err(describe)?, false),
            None => {
                let device = Device::new(computer, Kind::Computer).map_err(describe)?;
                (device, true)
            }
        };
        let (keeps, to_keep) = unbounded_channel();
        tokio.spawn(keep(secrets, to_keep));
        let (changes, changed) = unbounded_channel();
        let (tells, mut telling) = unbounded_channel();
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
        main_loop.spawn(follow(Rc::downgrade(&devices), changed));
        main_loop.spawn(async move {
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
        background(move || network.due(&id, in_use))
            .await
            .unwrap_or(Due::Here)
    }

    /// Card `id` was cancelled before it was due: one that moved to the
    /// phone is cancelled there too.
    pub fn card_cancelled(&self, id: String) {
        let network = self.network.clone();
        background(move || network.card_cancelled(&id));
    }

    /// Have a paired phone send `message`, which may take it some seconds.
    /// None when sending panicked: nobody can say whether it went.
    pub async fn send(&self, message: MessageAction) -> Option<Delivery> {
        let network = self.network.clone();
        background(move || messages::send(&network, &message))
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
    /// [`ControlFlow::Break`]: once what it shows has gone.
    pub fn on_change(&self, changed: impl Fn() -> ControlFlow<()> + 'static) {
        self.on_change.borrow_mut().push(Box::new(changed));
    }

    /// The next device to pair. Fails once this computer's link has gone.
    pub fn next_paired(self: &Rc<Self>) -> oneshot::Receiver<Member> {
        let before: Vec<_> = self.paired().iter().map(Member::id).collect();
        let (tell, next) = oneshot::channel();
        let tell = Cell::new(Some(tell));
        let devices = Rc::downgrade(self);
        self.on_change(move || {
            let Some(devices) = devices.upgrade() else {
                return ControlFlow::Break(());
            };
            let mut paired = devices.paired().into_iter();
            let Some(new) = paired.find(|m| !before.contains(&m.id())) else {
                return ControlFlow::Continue(());
            };
            if let Some(tell) = tell.take() {
                // Nobody waits once the page showing the code has gone.
                let _ = tell.send(new);
            }
            ControlFlow::Break(())
        });
        next
    }

    pub fn rename(&self, name: String) {
        let network = self.network.clone();
        background(move || network.rename(&name));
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
        background(move || network.pair_by_code(&typed))
            .await
            .unwrap_or_else(|_| Err(Error::Link("pairing panicked".into())))
    }

    pub async fn remove(&self, id: DeviceId) -> Result<(), Error> {
        let network = self.network.clone();
        background(move || network.remove(id))
            .await
            .unwrap_or_else(|_| Err(Error::Link("removing panicked".into())))
    }
}

/// What the link tells this app, from its own threads.
struct Keeper {
    keeps: UnboundedSender<String>,
    changes: UnboundedSender<()>,
    tells: UnboundedSender<Told>,
    radio: Arc<dyn Radio>,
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
        self.radio.available()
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
        following.retain(|changed| changed() == ControlFlow::Continue(()));
        following.append(&mut devices.on_change.borrow_mut());
        *devices.on_change.borrow_mut() = following;
    }
}

/// Keep each state in turn, so an older one never lands after a newer.
async fn keep(secrets: Arc<dyn Secrets>, mut states: UnboundedReceiver<String>) {
    while let Some(state) = states.recv().await {
        if let Err(error) = secrets.keep_pairing(state).await {
            warn!(error, "couldn't keep this computer's pairing");
        }
    }
}

fn describe(error: Error) -> String {
    error.to_string()
}

/// What to tell the user when pairing fails.
pub fn describe_failure(error: &Error) -> String {
    match error {
        Error::NotACode => gettext("Codes are eight digits."),
        Error::OtherAlreadyPaired => {
            gettext("That device is already paired with other devices. Remove it from them first.")
        }
        _ => gettext(
            "Pairing didn't work. Check the code, and that both devices are on the same network.",
        ),
    }
}

/// The QR code for `text` as grey pixels, a byte each: its side, and the rows.
pub fn qr_pixels(text: &str) -> Option<(usize, Vec<u8>)> {
    let code = qrcode::QrCode::new(text).ok()?;
    let width = code.width();
    let side = (width + 2 * QUIET) * MODULE;
    let mut pixels = vec![255u8; side * side];
    for (index, color) in code.to_colors().iter().enumerate() {
        if *color != qrcode::Color::Dark {
            continue;
        }
        let x = (index % width + QUIET) * MODULE;
        let y = (index / width + QUIET) * MODULE;
        for row in y..y + MODULE {
            pixels[row * side + x..row * side + x + MODULE].fill(0);
        }
    }
    Some((side, pixels))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_qr_code_is_dark_squares_inside_a_white_margin() {
        let (side, pixels) = qr_pixels("ari-pair:1:eyJrIjoiIn0").unwrap();
        let at = |x: usize, y: usize| pixels[y * side + x];
        let edge = QUIET * MODULE;
        // The margin is white all round.
        assert!((0..side).all(|i| at(i, 0) == 255 && at(0, i) == 255));
        assert!((0..side).all(|i| at(i, side - 1) == 255 && at(side - 1, i) == 255));
        // The top-left finder pattern starts dark where the margin ends,
        // a whole square of it.
        assert_eq!(at(edge, edge), 0);
        assert_eq!(at(edge + MODULE - 1, edge + MODULE - 1), 0);
        assert_eq!(at(edge - 1, edge), 255);
        assert_eq!(side % MODULE, 0);
    }
}
