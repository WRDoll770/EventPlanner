//! Arbeiten über ein Gerät, das als einziges einen Hauptserver erreicht.
//!
//! Der temporäre Server wählt die Brücke und verbindet die Leitungen. Durch sie läuft
//! nur, was ein Gerät und der Hauptserver miteinander verschlüsselt haben. Siehe
//! `docs/TEMPORAERER-SERVER.md`, Abschnitt „Über ein anderes Gerät zum Hauptserver“.

use std::{
    collections::BTreeMap,
    io,
    net::SocketAddr,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use ep_core::{Bridges, Id};
use ep_discovery::{Errand, join};
use ep_sync::{
    PublicKey, SecretKey, SignedPass,
    client::{Line, Opening, Status, Way, splice},
    is_same_address,
    join::{Purpose, TunnelId},
    lan::{BridgeOrder, BridgeReport},
};
use tokio::{
    sync::{Semaphore, mpsc, oneshot, watch},
    time::timeout,
};

use crate::temp_server::corrected_time;

/// So lange darf eine Brücke brauchen, um eine Leitung zu öffnen. Danach soll beim
/// Gerät noch Zeit für eine andere bleiben.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(4);
/// So viele Leitungen reicht ein Gerät höchstens gleichzeitig weiter.
const MAX_LINES: usize = 256;

/// Am PC: wer weiterleiten kann, und welche Leitungen bestellt sind.
#[derive(Clone)]
pub struct PcBridge(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    through: watch::Sender<Option<String>>,
    lines: Semaphore,
}

#[derive(Default)]
struct State {
    bridges: Bridges,
    devices: BTreeMap<Id, Device>,
    ordered: BTreeMap<TunnelId, Ordered>,
    last_number: u64,
}

struct Device {
    /// Verbindet sich ein Gerät neu, räumt die alte Verbindung nur sich selbst weg.
    number: u64,
    name: String,
    orders: mpsc::Sender<BridgeOrder>,
}

struct Ordered {
    from: Id,
    /// Verschwindet der Sender, hat es nicht geklappt.
    line: oneshot::Sender<Box<dyn Line>>,
}

impl PcBridge {
    pub fn new() -> Self {
        Self(Arc::new(Shared {
            state: Mutex::default(),
            through: watch::Sender::new(None),
            lines: Semaphore::new(MAX_LINES),
        }))
    }

    /// Wem das Gerät gehört, das gerade weiterleitet.
    pub fn through(&self) -> watch::Receiver<Option<String>> {
        self.0.through.subscribe()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let state = &self.0.state;
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state();
        let result = change(&mut state);
        let chosen = state.bridges.chosen();
        let device = chosen.and_then(|chosen| state.devices.get(&chosen));
        let through = device.map(|device| device.name.clone());
        self.0.through.send_if_modified(|known| {
            let is_new = *known != through;
            *known = through;
            is_new
        });
        result
    }

    /// Spricht mit einem angenommenen Gerät über die Brücke, bis der Aufrufer abbricht.
    pub async fn attend(
        &self,
        device: Id,
        name: String,
        orders: mpsc::Sender<BridgeOrder>,
        mut reports: mpsc::Receiver<BridgeReport>,
    ) {
        let number = self.change(|state| {
            state.last_number += 1;
            let number = state.last_number;
            let new = Device {
                number,
                name,
                orders: orders.clone(),
            };
            // Was die alte Verbindung gemeldet hat, gilt nicht mehr.
            state.leave(device);
            state.devices.insert(device, new);
            number
        });
        let _present = Present {
            bridge: self,
            device,
            number,
        };
        let mut through = self.through();
        // Schon die erste Nachricht zeigt dem Gerät, dass es selbst melden darf.
        through.mark_changed();
        loop {
            tokio::select! {
                Ok(()) = through.changed() => {
                    let name = through.borrow_and_update().clone();
                    if orders.send(BridgeOrder::Through(name)).await.is_err() {
                        return std::future::pending().await;
                    }
                }
                report = reports.recv() => match report {
                    Some(report) => self.change(|state| state.report(device, number, report)),
                    None => return std::future::pending().await,
                },
            }
        }
    }

    /// Öffnet für das Gerät `asking` eine Leitung zum Hauptserver `server`.
    pub async fn open(&self, asking: Id, server: &str) -> io::Result<Box<dyn Line>> {
        let candidates: Vec<_> = self.state().bridges.for_device(asking).collect();
        for device in candidates {
            let tunnel = TunnelId::new(Id::from_u128(random()));
            let (sender, line) = oneshot::channel();
            let has_ordered = {
                let mut state = self.state();
                let order = BridgeOrder::Open {
                    tunnel,
                    server: server.to_owned(),
                };
                let known = state.devices.get(&device);
                let is_sent = known.is_some_and(|known| known.orders.try_send(order).is_ok());
                if is_sent {
                    let ordered = Ordered {
                        from: device,
                        line: sender,
                    };
                    state.ordered.insert(tunnel, ordered);
                }
                is_sent
            };
            if !has_ordered {
                continue;
            }
            let _order = Order {
                bridge: self,
                tunnel,
            };
            match timeout(OPEN_TIMEOUT, line).await {
                Ok(Ok(line)) => return Ok(line),
                // Ein anderes Gerät erreicht den Server vielleicht. Über dieses sagt das
                // nichts, denn auch der Server kann aus sein.
                Ok(Err(_)) => {}
                Err(_) => self.change(|state| state.bridges.put_last(device)),
            }
        }
        Err(io::ErrorKind::HostUnreachable.into())
    }

    /// Reicht für ein Gerät alles an den Hauptserver `server` weiter.
    pub async fn reach(&self, asking: Id, server: &str, line: impl Line) {
        let Ok(_place) = self.0.lines.try_acquire() else {
            return;
        };
        if let Ok(other) = self.open(asking, server).await {
            splice(line, other).await;
        }
    }

    /// Die Brücke `device` hat eine bestellte Leitung geöffnet.
    pub fn deliver(&self, device: Id, tunnel: TunnelId, line: impl Line + 'static) {
        let mut state = self.state();
        // Nur wer den Auftrag bekam, darf ihn erfüllen.
        if state.ordered.get(&tunnel).map(|ordered| ordered.from) == Some(device)
            && let Some(ordered) = state.ordered.remove(&tunnel)
        {
            let _ = ordered.line.send(Box::new(line));
        }
    }
}

impl State {
    fn report(&mut self, device: Id, number: u64, report: BridgeReport) {
        let is_current = |known: &Device| known.number == number;
        if !self.devices.get(&device).is_some_and(is_current) {
            return;
        }
        match report {
            BridgeReport::Ready(true) => self.bridges.add(device),
            BridgeReport::Ready(false) => self.stop(device),
            BridgeReport::Failed(tunnel) => {
                self.ordered
                    .retain(|known, ordered| *known != tunnel || ordered.from != device);
            }
        }
    }

    /// Wer gerade auf das Gerät wartet, versucht es sofort bei einem anderen.
    fn stop(&mut self, device: Id) {
        self.bridges.remove(device);
        self.ordered.retain(|_, ordered| ordered.from != device);
    }

    fn leave(&mut self, device: Id) {
        self.stop(device);
        self.devices.remove(&device);
    }
}

/// Meldet das Gerät ab, sobald seine Verbindung endet.
struct Present<'a> {
    bridge: &'a PcBridge,
    device: Id,
    number: u64,
}

impl Drop for Present<'_> {
    fn drop(&mut self) {
        self.bridge.change(|state| {
            let known = state.devices.get(&self.device);
            if known.is_some_and(|known| known.number == self.number) {
                state.leave(self.device);
            }
        });
    }
}

/// Vergisst einen Auftrag, auf den niemand mehr wartet.
struct Order<'a> {
    bridge: &'a PcBridge,
    tunnel: TunnelId,
}

impl Drop for Order<'_> {
    fn drop(&mut self) {
        self.bridge.state().ordered.remove(&self.tunnel);
    }
}

/// Der Umweg des PCs selbst.
pub struct FromPc {
    pub bridge: PcBridge,
    pub own: Id,
}

impl Way for FromPc {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.bridge.open(self.own, server))
    }

    fn carries_everything(&self) -> bool {
        false
    }
}

/// Der Weg eines angenommenen Geräts zum PC, für weitere Verbindungen.
///
/// Als [`Way`] ist es der Umweg zum Hauptserver.
#[derive(Clone)]
pub struct ToPc {
    pub address: SocketAddr,
    pub key: SecretKey,
    pub pass: SignedPass,
    pub servers: Vec<PublicKey>,
    pub main_server: watch::Receiver<Status>,
    /// Der PC erreicht selbst einen Hauptserver.
    pub is_gateway: bool,
}

impl ToPc {
    async fn connect(&self, purpose: Purpose) -> io::Result<Box<dyn Line>> {
        let now = corrected_time(&self.main_server);
        let errand = Errand::Bridge(purpose);
        let (key, pass) = (&self.key, &self.pass);
        let joined = join(self.address, key, pass, &self.servers, now, errand, || ());
        match joined.await {
            Ok(joined) => Ok(Box::new(joined.stream)),
            Err(error) => Err(io::Error::other(error)),
        }
    }

    /// Führt auf der Brücke einen Auftrag aus. Liefert `false`, wenn der Hauptserver
    /// nicht zu erreichen ist.
    pub async fn carry(&self, direct: &dyn Way, tunnel: TunnelId, asked: &str) -> bool {
        let Some(server) = allowed_server(&self.main_server.borrow(), asked) else {
            return false;
        };
        let Ok(Ok(line)) = timeout(OPEN_TIMEOUT, direct.open(&server)).await else {
            return false;
        };
        let to_pc = timeout(OPEN_TIMEOUT, self.connect(Purpose::Carry(tunnel)));
        if let Ok(Ok(to_pc)) = to_pc.await {
            splice(to_pc, line).await;
        }
        true
    }
}

impl Way for ToPc {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.connect(Purpose::Reach(server.to_owned())))
    }

    /// Eine Brücke hat nur dem Abgleich zugestimmt, denn alles kostet ihr
    /// Datenvolumen.
    fn carries_everything(&self) -> bool {
        self.is_gateway
    }
}

/// Die eigene Adresse des Hauptservers, zu dem ein anderes Gerät möchte.
///
/// Nur diese Adressen spricht die Brücke für andere an, und nur verschlüsselt.
pub fn allowed_server(status: &Status, asked: &str) -> Option<String> {
    // Ohne zweiten Hauptserver ist die Liste leer.
    let known = status.servers.iter().chain([&status.address]);
    let mut encrypted = known.filter(|known| known.starts_with("https://"));
    encrypted
        .find(|known| is_same_address(known, asked))
        .cloned()
}

fn random() -> u128 {
    let mut bytes = [0; 16];
    // Eine erratbare Kennung wäre für andere Geräte nutzlos, aber unnötig riskant.
    getrandom::fill(&mut bytes).expect("das Betriebssystem liefert keinen Zufall");
    u128::from_ne_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ep_sync::client::Link;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt, duplex},
        task::JoinHandle,
        time::Instant,
    };

    use super::*;

    const SERVER: &str = "https://planer.example.com";

    const fn id(number: u128) -> Id {
        Id::from_u128(number)
    }

    /// Ein Gerät am PC.
    struct Guest {
        id: Id,
        orders: mpsc::Receiver<BridgeOrder>,
        reports: mpsc::Sender<BridgeReport>,
        task: JoinHandle<()>,
    }

    impl Guest {
        async fn new(pc: &PcBridge, number: u128, name: &str) -> Self {
            let (order_sender, orders) = mpsc::channel(8);
            let (reports, report_receiver) = mpsc::channel(8);
            let (pc, name) = (pc.clone(), name.to_owned());
            let mut guest = Self {
                id: id(number),
                orders,
                reports,
                task: tokio::spawn(async move {
                    pc.attend(id(number), name, order_sender, report_receiver)
                        .await;
                }),
            };
            assert!(matches!(guest.order().await, BridgeOrder::Through(_)));
            guest
        }

        async fn order(&mut self) -> BridgeOrder {
            self.orders.recv().await.unwrap()
        }

        async fn opened(&mut self) -> TunnelId {
            loop {
                if let BridgeOrder::Open { tunnel, server } = self.order().await {
                    assert_eq!(server, SERVER);
                    return tunnel;
                }
            }
        }

        async fn report(&self, report: BridgeReport) {
            self.reports.send(report).await.unwrap();
        }
    }

    async fn until_through(pc: &PcBridge, name: Option<&str>) {
        let mut through = pc.through();
        through
            .wait_for(|now| now.as_deref() == name)
            .await
            .unwrap();
    }

    fn open(pc: &PcBridge, asking: u128) -> JoinHandle<io::Result<Box<dyn Line>>> {
        let pc = pc.clone();
        tokio::spawn(async move { pc.open(id(asking), SERVER).await })
    }

    #[tokio::test(start_paused = true)]
    async fn next_device_takes_over_when_the_bridge_fails() {
        let pc = PcBridge::new();
        let mut alex = Guest::new(&pc, 1, "Alex").await;
        let mut zoe = Guest::new(&pc, 2, "Zoe").await;
        assert!(pc.open(id(9), SERVER).await.is_err());
        alex.report(BridgeReport::Ready(true)).await;
        until_through(&pc, Some("Alex")).await;
        zoe.report(BridgeReport::Ready(true)).await;

        // Alex erreicht den Server gerade nicht, Zoe schon. Die Wahl ändert das nicht.
        let opening = open(&pc, 9);
        let tunnel = alex.opened().await;
        alex.report(BridgeReport::Failed(tunnel)).await;
        let tunnel = zoe.opened().await;
        let (mut far, near) = duplex(64);
        // Ein fremdes Gerät kann sich nicht dazwischensetzen.
        pc.deliver(alex.id, tunnel, duplex(64).0);
        pc.deliver(zoe.id, tunnel, near);
        let mut line = opening.await.unwrap().unwrap();
        line.write_all(b"hin").await.unwrap();
        let mut received = [0; 3];
        far.read_exact(&mut received).await.unwrap();
        assert_eq!(&received, b"hin");
        until_through(&pc, Some("Alex")).await;

        // Antwortet Alex gar nicht, ist ab jetzt Zoe dran.
        let opening = open(&pc, 9);
        alex.opened().await;
        let tunnel = zoe.opened().await;
        until_through(&pc, Some("Zoe")).await;
        pc.deliver(zoe.id, tunnel, duplex(64).0);
        opening.await.unwrap().unwrap();

        // Verschwindet Zoe mitten in einem Auftrag, geht es sofort weiter.
        let opening = open(&pc, 9);
        zoe.opened().await;
        let gone_at = Instant::now();
        zoe.task.abort();
        let tunnel = alex.opened().await;
        assert!(gone_at.elapsed() < OPEN_TIMEOUT);
        pc.deliver(alex.id, tunnel, duplex(64).0);
        opening.await.unwrap().unwrap();
        until_through(&pc, Some("Alex")).await;

        alex.report(BridgeReport::Ready(false)).await;
        until_through(&pc, None).await;
        assert!(pc.state().ordered.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn old_connection_of_a_device_does_not_remove_the_new_one() {
        let pc = PcBridge::new();
        let old = Guest::new(&pc, 1, "Alex").await;
        old.report(BridgeReport::Ready(true)).await;
        until_through(&pc, Some("Alex")).await;
        let mut new = Guest::new(&pc, 1, "Alex").await;
        until_through(&pc, None).await;
        new.report(BridgeReport::Ready(true)).await;
        until_through(&pc, Some("Alex")).await;
        old.report(BridgeReport::Ready(false)).await;
        old.task.abort();
        assert!(old.task.await.unwrap_err().is_cancelled());
        let opening = open(&pc, 9);
        let tunnel = new.opened().await;
        pc.deliver(new.id, tunnel, duplex(64).0);
        opening.await.unwrap().unwrap();
        // Über sich selbst kommt niemand weiter.
        assert!(pc.open(id(1), SERVER).await.is_err());
    }

    #[test]
    fn bridge_talks_only_to_main_servers_and_only_encrypted() {
        let mut status = Status {
            link: Link::Online,
            address: SERVER.to_owned(),
            servers: Vec::new(),
            is_provisional: false,
            is_detour: false,
            is_sync_only: false,
            on_second: BTreeSet::new(),
            clock: None,
            revision: 0,
        };
        let allowed = |status: &Status, asked| allowed_server(status, asked);
        for asked in [SERVER, "https://Planer.example.com:443/"] {
            assert_eq!(allowed(&status, asked).as_deref(), Some(SERVER));
        }
        let strange = [
            "",
            "https://bank.example.com",
            "https://planer.example.com:22",
            "https://planer.example.com.boese.example.com",
            "http://planer.example.com",
            "http://192.168.1.1",
        ];
        for asked in strange {
            assert_eq!(allowed(&status, asked), None, "{asked}");
        }
        let second = "https://zwei.example.com";
        assert_eq!(allowed(&status, second), None);
        status.servers = vec![SERVER.to_owned(), second.to_owned()];
        assert_eq!(allowed(&status, second).as_deref(), Some(second));

        status.address = "http://127.0.0.1:8080".to_owned();
        assert_eq!(allowed(&status, "http://127.0.0.1:8080"), None);
    }
}
