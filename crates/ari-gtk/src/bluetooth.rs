//! The Bluetooth radio for paired devices, through BlueZ on the system bus:
//! Ari's advertisement, its GATT service for other devices to connect to,
//! scanning, and connecting to theirs. The engine decides what to do
//! (`ari_devices`, through `Host::bluetooth_*`); this runs the radio and tells
//! it what happens (`Network::bluetooth_*`).
//!
//! Each connection is a pair of byte streams. A device that connects to this
//! one writes to one characteristic and hears notifications on the other;
//! BlueZ hands each such device its own socket for the notifications
//! (`AcquireNotify`), so two phones' streams never mix. Connecting out, this
//! computer acquires the other device's two characteristics the same way.

use std::collections::HashMap;
use std::io;
use std::net::Shutdown;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixDatagram;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use ari_desktop_core::platform;
use ari_devices::Network;
use futures_util::StreamExt;
use tokio::runtime::Handle;
use tokio::sync::OnceCell;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::JoinHandle;
use tracing::{info, warn};
use zbus::fdo::ObjectManagerProxy;
use zbus::{Connection, ObjectPath, OwnedObjectPath, OwnedVariant, Variant, interface, proxy};

/// Ari's GATT service, and its two characteristics: the one a connecting
/// device writes to, and the one it hears notifications on.
const SERVICE: &str = "05bce408-8241-45b7-af46-511c64943d6f";
const TO_PERIPHERAL: &str = "030259dc-5c92-4891-a0ff-a1d045ed3cb7";
const TO_CENTRAL: &str = "4c0291e1-14a0-48b2-a9a0-f4cf2b9b2388";

const APP: &str = "/dev/heyari/Ari/bluetooth";
const SERVICE_PATH: &str = "/dev/heyari/Ari/bluetooth/service0";
const WRITE_PATH: &str = "/dev/heyari/Ari/bluetooth/service0/write";
const NOTIFY_PATH: &str = "/dev/heyari/Ari/bluetooth/service0/notify";
const ADVERT_PATH: &str = "/dev/heyari/Ari/advertisement";

/// What an ATT header takes from each MTU's worth of bytes.
const ATT_HEADER: u16 = 3;
/// How long connecting to another device may take, services found.
const CONNECT_WAIT: Duration = Duration::from_secs(15);

pub struct Radio {
    tokio: Handle,
    state: Arc<State>,
    /// Advertising and scanning change in the order the link asks.
    changes: UnboundedSender<Change>,
}

enum Change {
    Advertise(Option<Vec<u8>>),
    Scan(bool),
}

struct State {
    bus: OnceCell<Bus>,
    network: OnceLock<Weak<Network>>,
    /// Each open connection's way out: a socket, and the most bytes a
    /// message on it carries.
    links: Mutex<HashMap<u64, Out>>,
    /// The connection open with each device that connected to this one.
    incoming: Mutex<HashMap<String, u64>>,
    next_link: AtomicU64,
    advertising: Mutex<bool>,
    scanning: Mutex<Option<JoinHandle<()>>>,
}

struct Bus {
    connection: Connection,
    adapter: OwnedObjectPath,
}

struct Out {
    socket: UnixDatagram,
    size: usize,
    /// The other device, to disconnect when the link closes.
    device: String,
    /// For a connection this computer made: the socket its read thread
    /// hears on.
    hearing: Option<UnixDatagram>,
}

impl Out {
    /// Shut the sockets, which ends the connection's read thread, and give
    /// back the device.
    fn shut(self) -> String {
        let _ = self.socket.shutdown(Shutdown::Both);
        if let Some(hearing) = self.hearing {
            let _ = hearing.shutdown(Shutdown::Both);
        }
        self.device
    }
}

impl Radio {
    pub fn new(tokio: Handle) -> Arc<Self> {
        let state = Arc::new(State {
            bus: OnceCell::new(),
            network: OnceLock::new(),
            links: Mutex::default(),
            incoming: Mutex::default(),
            next_link: AtomicU64::new(1),
            advertising: Mutex::new(false),
            scanning: Mutex::default(),
        });
        let (changes, changing) = unbounded_channel();
        tokio.spawn(state.clone().change(changing));
        Arc::new(Self {
            tokio,
            state,
            changes,
        })
    }
}

impl platform::Radio for Radio {
    fn attach(&self, network: &Arc<Network>) {
        let _ = self.state.network.set(Arc::downgrade(network));
    }

    fn available(&self) -> bool {
        on()
    }

    fn advertise(&self, data: Option<Vec<u8>>) {
        let _ = self.changes.send(Change::Advertise(data));
    }

    fn scan(&self, on: bool) {
        let _ = self.changes.send(Change::Scan(on));
    }

    fn connect(&self, device: &str) {
        let (state, device) = (self.state.clone(), device.to_string());
        self.tokio.spawn(async move {
            let connected = tokio::time::timeout(CONNECT_WAIT, state.connect(&device)).await;
            let failed = match connected {
                Ok(Ok(())) => return,
                Ok(Err(error)) => error.to_string(),
                Err(_) => "timed out".to_string(),
            };
            info!(device, failed, "a Bluetooth connection didn't open");
            if let Some(network) = state.network() {
                network.bluetooth_failed(&device);
            }
        });
    }

    /// Send `bytes` on connection `link`, a message at a time.
    fn send(&self, link: u64, bytes: &[u8]) {
        let links = self.state.links.lock().expect("links");
        let Some(out) = links.get(&link) else { return };
        for piece in bytes.chunks(out.size) {
            if let Err(error) = out.socket.send(piece) {
                warn!(%error, link, "couldn't send over Bluetooth");
                return;
            }
        }
    }

    fn close(&self, link: u64) {
        let Some(device) = self.state.ended(link) else {
            return;
        };
        let state = self.state.clone();
        self.tokio.spawn(async move {
            let Ok(bus) = state.bus().await else { return };
            let device = Device1Proxy::builder(&bus.connection).path(device).build();
            if let Ok(device) = device.await {
                let _ = device.disconnect().await;
            }
        });
    }
}

impl State {
    fn network(&self) -> Option<Arc<Network>> {
        self.network.get()?.upgrade()
    }

    /// Connection `link` is over: shut, forgotten, and the link told. The
    /// device it was with, if it was still open.
    fn ended(&self, link: u64) -> Option<String> {
        let out = self.links.lock().expect("links").remove(&link);
        self.incoming
            .lock()
            .expect("incoming")
            .retain(|_, open| *open != link);
        if let Some(network) = self.network() {
            network.bluetooth_closed(link);
        }
        Some(out?.shut())
    }

    async fn change(self: Arc<Self>, mut changing: UnboundedReceiver<Change>) {
        while let Some(change) = changing.recv().await {
            let changed = match change {
                Change::Advertise(data) => self.advertise(data).await,
                Change::Scan(on) => self.scan(on).await,
            };
            if let Err(error) = changed {
                warn!(%error, "Bluetooth advertising or scanning didn't change");
            }
        }
    }

    /// The system bus and the adapter, with Ari's GATT service registered
    /// on it, the first time they're needed.
    async fn bus(self: &Arc<Self>) -> zbus::Result<&Bus> {
        self.bus
            .get_or_try_init(|| async {
                let connection = Connection::system().await?;
                let adapter = adapter(&connection).await?;
                let server = connection.object_server();
                server.at(APP, zbus::fdo::ObjectManager).await?;
                server.at(SERVICE_PATH, GattService).await?;
                server
                    .at(WRITE_PATH, Characteristic::write(Arc::downgrade(self)))
                    .await?;
                server
                    .at(NOTIFY_PATH, Characteristic::notify(Arc::downgrade(self)))
                    .await?;
                GattManager1Proxy::builder(&connection)
                    .path(adapter.clone())
                    .build()
                    .await?
                    .register_application(&ObjectPath::try_from(APP)?, HashMap::new())
                    .await?;
                info!(adapter = %adapter, "Ari's Bluetooth service is registered");
                Ok(Bus {
                    connection,
                    adapter,
                })
            })
            .await
    }

    async fn advertise(self: &Arc<Self>, data: Option<Vec<u8>>) -> zbus::Result<()> {
        let bus = self.bus().await?;
        let manager = LEAdvertisingManager1Proxy::builder(&bus.connection)
            .path(bus.adapter.clone())
            .build()
            .await?;
        let path = ObjectPath::try_from(ADVERT_PATH)?;
        let was = std::mem::replace(&mut *self.advertising.lock().expect("advertising"), false);
        if was {
            let _ = manager.unregister_advertisement(&path).await;
        }
        // Gone even if registering it failed last time.
        let _ = bus
            .connection
            .object_server()
            .remove::<Advertisement, _>(ADVERT_PATH)
            .await;
        let Some(data) = data else { return Ok(()) };
        bus.connection
            .object_server()
            .at(ADVERT_PATH, Advertisement { data })
            .await?;
        manager
            .register_advertisement(&path, HashMap::new())
            .await?;
        *self.advertising.lock().expect("advertising") = true;
        Ok(())
    }

    async fn scan(self: &Arc<Self>, on: bool) -> zbus::Result<()> {
        let bus = self.bus().await?;
        let adapter = Adapter1Proxy::builder(&bus.connection)
            .path(bus.adapter.clone())
            .build()
            .await?;
        let watching = self.scanning.lock().expect("scanning").take();
        if let Some(watching) = watching {
            watching.abort();
            let _ = adapter.stop_discovery().await;
        }
        if !on {
            return Ok(());
        }
        adapter
            .set_discovery_filter(HashMap::from([
                ("Transport", Variant::from("le")),
                ("DuplicateData", Variant::from(true)),
            ]))
            .await?;
        adapter.start_discovery().await?;
        let state = self.clone();
        let connection = bus.connection.clone();
        let watching = tokio::spawn(async move {
            if let Err(error) = state.hear(&connection).await {
                warn!(%error, "stopped hearing Bluetooth advertisements");
            }
        });
        *self.scanning.lock().expect("scanning") = Some(watching);
        Ok(())
    }

    /// Tell the link of every device heard advertising Ari's service, each
    /// time it's heard. BlueZ remembers devices from earlier scans, so one
    /// it knows already counts only once it's heard again: its service data
    /// or signal strength changes.
    async fn hear(&self, connection: &Connection) -> zbus::Result<()> {
        let rule = zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::Signal)
            .sender("org.bluez")
            .build()?;
        let mut signals = zbus::MessageStream::for_match_rule(rule, connection, None).await?;
        let objects = ObjectManagerProxy::builder(connection)
            .destination("org.bluez")
            .path("/")
            .build()
            .await?;
        let mut known: HashMap<OwnedObjectPath, Vec<u8>> = HashMap::new();
        for (path, interfaces) in objects.get_managed_objects().await? {
            if let Some(data) = interfaces
                .get("org.bluez.Device1")
                .and_then(|device| device.get("ServiceData"))
                .and_then(|data| ari_data(data))
            {
                known.insert(path, data);
            }
        }
        while let Some(signal) = signals.next().await {
            let signal = signal?;
            let header = signal.header();
            let member = header.member().map(|member| member.as_str());
            let heard = match member {
                Some("InterfacesAdded") => {
                    let Ok((path, interfaces)) = signal.body().deserialize::<(
                        OwnedObjectPath,
                        HashMap<String, HashMap<String, OwnedVariant>>,
                    )>() else {
                        continue;
                    };
                    let Some(data) = interfaces
                        .get("org.bluez.Device1")
                        .and_then(|device| device.get("ServiceData"))
                        .and_then(|data| ari_data(data))
                    else {
                        continue;
                    };
                    known.insert(path.clone(), data.clone());
                    (path, data)
                }
                Some("InterfacesRemoved") => {
                    if let Ok((path, _)) = signal
                        .body()
                        .deserialize::<(OwnedObjectPath, Vec<String>)>()
                    {
                        known.remove(&path);
                    }
                    continue;
                }
                Some("PropertiesChanged") => {
                    let Some(path) = header
                        .path()
                        .map(|path| OwnedObjectPath::from(path.to_owned()))
                    else {
                        continue;
                    };
                    let Ok((interface, changed, _)) =
                        signal
                            .body()
                            .deserialize::<(String, HashMap<String, OwnedVariant>, Vec<String>)>()
                    else {
                        continue;
                    };
                    if interface != "org.bluez.Device1" {
                        continue;
                    }
                    if let Some(data) = changed.get("ServiceData") {
                        match ari_data(data) {
                            Some(data) => known.insert(path.clone(), data),
                            None => known.remove(&path),
                        };
                    } else if !changed.contains_key("RSSI") {
                        continue;
                    }
                    let Some(data) = known.get(&path) else {
                        continue;
                    };
                    (path, data.clone())
                }
                _ => continue,
            };
            if let Some(network) = self.network() {
                network.bluetooth_heard(heard.0.as_str(), &heard.1);
            }
        }
        Ok(())
    }

    /// Connect to `device`, find Ari's service on it, and acquire its two
    /// characteristics as this end of a link.
    async fn connect(self: &Arc<Self>, device: &str) -> zbus::Result<()> {
        let bus = self.bus().await?;
        let proxy = Device1Proxy::builder(&bus.connection)
            .path(device.to_string())
            .build()
            .await?;
        match proxy.connect().await {
            Err(zbus::Error::MethodError(name, _, _))
                if name.as_str() == "org.bluez.Error.AlreadyConnected" => {}
            connected => connected?,
        }
        let mut resolved = proxy.receive_services_resolved_changed().await;
        while !proxy.services_resolved().await.unwrap_or(false) {
            if resolved.next().await.is_none() {
                break;
            }
        }
        let objects = ObjectManagerProxy::builder(&bus.connection)
            .destination("org.bluez")
            .path("/")
            .build()
            .await?;
        let mut writing = None;
        let mut hearing = None;
        for (path, interfaces) in objects.get_managed_objects().await? {
            if !path.as_str().starts_with(&format!("{device}/")) {
                continue;
            }
            let Some(uuid) = interfaces
                .get("org.bluez.GattCharacteristic1")
                .and_then(|c| c.get("UUID").cloned())
                .and_then(|u| String::try_from(u).ok())
            else {
                continue;
            };
            match uuid.as_str() {
                TO_PERIPHERAL => writing = Some(path),
                TO_CENTRAL => hearing = Some(path),
                _ => {}
            }
        }
        let (Some(writing), Some(hearing)) = (writing, hearing) else {
            return Err(zbus::Error::Failure(format!("{device} has no Ari service")));
        };
        let characteristic = |path: OwnedObjectPath| {
            GattCharacteristic1Proxy::builder(&bus.connection)
                .path(path)
                .build()
        };
        let (write_fd, write_mtu) = characteristic(writing)
            .await?
            .acquire_write(HashMap::new())
            .await?;
        let (notify_fd, _) = characteristic(hearing)
            .await?
            .acquire_notify(HashMap::new())
            .await?;
        let hearing = UnixDatagram::from(OwnedFd::from(notify_fd));
        let link = self.next_link.fetch_add(1, Ordering::Relaxed);
        self.links.lock().expect("links").insert(
            link,
            Out {
                socket: UnixDatagram::from(OwnedFd::from(write_fd)),
                size: usize::from(write_mtu.saturating_sub(ATT_HEADER).max(20)),
                device: device.to_string(),
                hearing: Some(hearing.try_clone()?),
            },
        );
        let Some(network) = self.network() else {
            return Ok(());
        };
        network.bluetooth_opened(link, device, true);
        self.read(link, hearing);
        Ok(())
    }

    /// Hand the link everything that arrives on `socket` for `link`, until it
    /// closes.
    fn read(self: &Arc<Self>, link: u64, socket: UnixDatagram) {
        let state = Arc::downgrade(self);
        std::thread::Builder::new()
            .name("AriBluetoothRead".into())
            .spawn(move || {
                let mut buffer = vec![0; 1024];
                loop {
                    let received = socket.recv(&mut buffer);
                    let Some(state) = state.upgrade() else { return };
                    match received {
                        Ok(n) if n > 0 => {
                            if let Some(network) = state.network() {
                                network.bluetooth_received(link, &buffer[..n]);
                            }
                        }
                        _ => {
                            state.ended(link);
                            return;
                        }
                    }
                }
            })
            .map(|_| ())
            .unwrap_or_else(|error| warn!(%error, "couldn't read a Bluetooth connection"));
    }

    /// The link for `device`, which has connected to this one, opening it
    /// the first time.
    fn incoming(self: &Arc<Self>, device: &str) -> Option<u64> {
        let network = self.network()?;
        let mut incoming = self.incoming.lock().expect("incoming");
        if let Some(link) = incoming.get(device) {
            return Some(*link);
        }
        let link = self.next_link.fetch_add(1, Ordering::Relaxed);
        incoming.insert(device.to_string(), link);
        drop(incoming);
        network.bluetooth_opened(link, device, false);
        Some(link)
    }
}

/// Whether this computer has a Bluetooth radio switched on, so whether not
/// hearing the phone there means it's away. Read from sysfs: an adapter, and
/// not every Bluetooth radio blocked by rfkill (Bluetooth off in Settings).
fn on() -> bool {
    let adapters = std::fs::read_dir("/sys/class/bluetooth")
        .map(|dir| dir.flatten().count())
        .unwrap_or(0);
    if adapters == 0 {
        return false;
    }
    let read = |path: std::path::PathBuf| std::fs::read_to_string(path).unwrap_or_default();
    let radios: Vec<std::path::PathBuf> = std::fs::read_dir("/sys/class/rfkill")
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|radio| read(radio.join("type")).trim() == "bluetooth")
        .collect();
    radios.is_empty()
        || radios.iter().any(|radio| {
            read(radio.join("soft")).trim() == "0" && read(radio.join("hard")).trim() == "0"
        })
}

/// The adapter: the first BlueZ knows of.
async fn adapter(connection: &Connection) -> zbus::Result<OwnedObjectPath> {
    let objects = ObjectManagerProxy::builder(connection)
        .destination("org.bluez")
        .path("/")
        .build()
        .await?;
    objects
        .get_managed_objects()
        .await?
        .into_iter()
        .find(|(_, interfaces)| interfaces.contains_key("org.bluez.Adapter1"))
        .map(|(path, _)| path)
        .ok_or_else(|| zbus::Error::Failure("no Bluetooth adapter".into()))
}

/// The device a BlueZ call's options name.
fn device(options: &HashMap<String, OwnedVariant>) -> zbus::fdo::Result<String> {
    options
        .get("device")
        .cloned()
        .and_then(|device| OwnedObjectPath::try_from(device).ok())
        .map(|device| device.as_str().to_string())
        .ok_or_else(|| zbus::fdo::Error::InvalidArgs("no device".into()))
}

/// A connected pair of sockets that keep each message whole, and tell one
/// end when the other closes.
fn socket_pair() -> io::Result<(OwnedFd, OwnedFd)> {
    use rustix::net::{AddressFamily, SocketFlags, SocketType, socketpair};
    Ok(socketpair(
        AddressFamily::UNIX,
        SocketType::SEQPACKET,
        SocketFlags::CLOEXEC,
        None,
    )?)
}

/// Ari's service data in a device's `ServiceData`, however BlueZ wrapped it.
fn ari_data(service_data: &Variant<'_>) -> Option<Vec<u8>> {
    match service_data {
        Variant::Variant(inner) => ari_data(inner),
        Variant::Dict(dict) => dict.iter().find_map(|(uuid, data)| match uuid {
            Variant::Str(uuid) if uuid.as_str().eq_ignore_ascii_case(SERVICE) => bytes(data),
            _ => None,
        }),
        _ => None,
    }
}

fn bytes(value: &Variant<'_>) -> Option<Vec<u8>> {
    match value {
        Variant::Variant(inner) => bytes(inner),
        Variant::Array(array) => array
            .iter()
            .map(|byte| match byte {
                Variant::U8(byte) => Some(*byte),
                _ => None,
            })
            .collect(),
        _ => None,
    }
}

struct Advertisement {
    data: Vec<u8>,
}

#[interface(name = "org.bluez.LEAdvertisement1")]
impl Advertisement {
    fn release(&self) {}

    #[zbus(property, name = "Type")]
    fn kind(&self) -> &str {
        "peripheral"
    }

    /// The service UUID goes in the service data alone: a 128-bit UUID in
    /// the service list as well wouldn't leave room in the 31 bytes.
    #[zbus(property)]
    fn service_data(&self) -> HashMap<String, Variant<'_>> {
        HashMap::from([(SERVICE.to_string(), Variant::from(self.data.clone()))])
    }
}

struct GattService;

#[interface(name = "org.bluez.GattService1")]
impl GattService {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        SERVICE
    }

    #[zbus(property)]
    fn primary(&self) -> bool {
        true
    }
}

struct Characteristic {
    uuid: &'static str,
    flags: &'static [&'static str],
    state: Weak<State>,
}

impl Characteristic {
    fn write(state: Weak<State>) -> Self {
        Self {
            uuid: TO_PERIPHERAL,
            flags: &["write", "write-without-response"],
            state,
        }
    }

    fn notify(state: Weak<State>) -> Self {
        Self {
            uuid: TO_CENTRAL,
            flags: &["notify"],
            state,
        }
    }
}

/// Calls run one at a time, in order: a task for each would let two writes
/// from one device arrive out of order.
#[interface(name = "org.bluez.GattCharacteristic1", spawn = false)]
impl Characteristic {
    #[zbus(property, name = "UUID")]
    fn uuid(&self) -> &str {
        self.uuid
    }

    #[zbus(property)]
    fn service(&self) -> OwnedObjectPath {
        OwnedObjectPath::try_from(SERVICE_PATH).expect("a valid path")
    }

    #[zbus(property)]
    fn flags(&self) -> Vec<String> {
        self.flags.iter().map(|f| f.to_string()).collect()
    }

    /// Present so BlueZ hands each device its own socket for notifications.
    #[zbus(property)]
    fn notify_acquired(&self) -> bool {
        false
    }

    /// Bytes a device connected to this one wrote, for its link.
    fn write_value(
        &self,
        value: Vec<u8>,
        options: HashMap<String, OwnedVariant>,
    ) -> zbus::fdo::Result<()> {
        let device = device(&options)?;
        let state = self
            .state
            .upgrade()
            .ok_or(zbus::fdo::Error::Failed("stopped".into()))?;
        let link = state
            .incoming(&device)
            .ok_or(zbus::fdo::Error::Failed("not ready".into()))?;
        if let Some(network) = state.network() {
            network.bluetooth_received(link, &value);
        }
        Ok(())
    }

    /// A device connected to this one wants notifications: a socket of its
    /// own to send them on, and its link opened.
    fn acquire_notify(
        &self,
        options: HashMap<String, OwnedVariant>,
    ) -> zbus::fdo::Result<(zbus::OwnedFd, u16)> {
        let device = device(&options)?;
        let mtu = options
            .get("mtu")
            .cloned()
            .and_then(|mtu| u16::try_from(mtu).ok())
            .unwrap_or(23);
        let state = self
            .state
            .upgrade()
            .ok_or(zbus::fdo::Error::Failed("stopped".into()))?;
        let link = state
            .incoming(&device)
            .ok_or(zbus::fdo::Error::Failed("not ready".into()))?;
        let (ours, theirs) =
            socket_pair().map_err(|error| zbus::fdo::Error::IOError(error.to_string()))?;
        let ours = UnixDatagram::from(ours);
        let watching = ours
            .try_clone()
            .map_err(|error| zbus::fdo::Error::IOError(error.to_string()))?;
        state.links.lock().expect("links").insert(
            link,
            Out {
                socket: ours,
                size: usize::from(mtu.saturating_sub(ATT_HEADER).max(20)),
                device: device.clone(),
                hearing: None,
            },
        );
        // BlueZ closes its end when the device goes: that's the link closed.
        state.read(link, watching);
        Ok((zbus::OwnedFd::from(theirs), mtu))
    }
}

#[proxy(interface = "org.bluez.Adapter1", default_service = "org.bluez")]
trait Adapter1 {
    fn set_discovery_filter(&self, filter: HashMap<&str, Variant<'_>>) -> zbus::Result<()>;
    fn start_discovery(&self) -> zbus::Result<()>;
    fn stop_discovery(&self) -> zbus::Result<()>;
}

#[proxy(interface = "org.bluez.Device1", default_service = "org.bluez")]
trait Device1 {
    fn connect(&self) -> zbus::Result<()>;
    fn disconnect(&self) -> zbus::Result<()>;
    #[zbus(property)]
    fn services_resolved(&self) -> zbus::Result<bool>;
}

#[proxy(
    interface = "org.bluez.GattCharacteristic1",
    default_service = "org.bluez"
)]
trait GattCharacteristic1 {
    fn acquire_write(
        &self,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<(zbus::OwnedFd, u16)>;
    fn acquire_notify(
        &self,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<(zbus::OwnedFd, u16)>;
}

#[proxy(interface = "org.bluez.GattManager1", default_service = "org.bluez")]
trait GattManager1 {
    fn register_application(
        &self,
        application: &ObjectPath<'_>,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<()>;
}

#[proxy(
    interface = "org.bluez.LEAdvertisingManager1",
    default_service = "org.bluez"
)]
trait LEAdvertisingManager1 {
    fn register_advertisement(
        &self,
        advertisement: &ObjectPath<'_>,
        options: HashMap<&str, Variant<'_>>,
    ) -> zbus::Result<()>;
    fn unregister_advertisement(&self, advertisement: &ObjectPath<'_>) -> zbus::Result<()>;
}
