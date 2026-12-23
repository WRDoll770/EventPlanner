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
    lan::{BridgeOrder, BridgeReport, Wish, WishAnswer, WishOf},
    temp_share::limits,
};
use tokio::{
    sync::{Semaphore, mpsc, oneshot, watch},
    time::timeout,
};

use crate::{temp_server::corrected_time, traffic::Traffic};

/// So lange darf eine Brücke brauchen, um eine Leitung zu öffnen. Danach soll beim
/// Gerät noch Zeit für eine andere bleiben.
pub const OPEN_TIMEOUT: Duration = Duration::from_secs(4);
/// So viele Leitungen reicht ein Gerät höchstens gleichzeitig weiter.
const MAX_LINES: usize = 256;
/// Ab dieser Version des Beitritts kennt ein Gerät Tempshares über die Brücke.
const SHARES_SINCE: u32 = 3;
/// Ab dieser Version kennt es dort auch kleine Dateien.
const FILES_SINCE: u32 = 4;

/// Am PC: wer weiterleiten kann, und welche Leitungen bestellt sind.
#[derive(Clone)]
pub struct PcBridge(Arc<Shared>);

struct Shared {
    state: Mutex<State>,
    through: watch::Sender<Option<String>>,
    online: watch::Sender<Online>,
    /// Über diese Geräte können kleine Dateien gehen.
    for_files: watch::Sender<Vec<Id>>,
    lines: Semaphore,
}

#[derive(Default)]
struct State {
    bridges: Bridges,
    devices: BTreeMap<Id, Device>,
    ordered: BTreeMap<TunnelId, Ordered>,
    last_number: u64,
    /// Welche Tempshares online gehen sollen, je Gerät mit dem Namen der Person.
    wishes: BTreeMap<Id, (String, Vec<Wish>)>,
    /// Über dieses Gerät gehen sie. Es bleibt dabei, solange es kann, sonst müsste gleich
    /// die nächste Person entscheiden.
    share_bridge: Option<Id>,
    /// Was die Person dort gesagt hat. Fällt das Gerät kurz aus, bleibt es stehen.
    answers: Vec<WishAnswer>,
    answered_by: Option<Id>,
}

/// Der Stand der Tempshares über die Brücke, für alle Geräte.
#[derive(Clone, Default, PartialEq)]
pub struct Online {
    through: Option<(Id, String)>,
    wishes: Vec<WishOf>,
    answers: Vec<WishAnswer>,
}

impl Online {
    /// Über wen die Tempshares von `device` gehen können und welche schon entschieden sind.
    pub fn of(&self, device: Id) -> (Option<String>, Vec<WishAnswer>) {
        let through = self
            .through
            .as_ref()
            .filter(|(bridge, _)| *bridge != device);
        let is_own = |id| {
            let mut wishes = self.wishes.iter();
            wishes.any(|known| (known.device, known.wish.id) == (device, id))
        };
        let answers = self.answers.iter().filter(|answer| is_own(answer.id));
        (
            through.map(|(_, name)| name.clone()),
            answers.copied().collect(),
        )
    }

    /// Worüber die Person an `device` entscheidet.
    fn to_decide_at(&self, device: Id) -> Vec<WishOf> {
        let is_bridge = self.through.as_ref().map(|(bridge, _)| *bridge) == Some(device);
        let wishes = self.wishes.iter().filter(|known| known.device != device);
        wishes.filter(|_| is_bridge).cloned().collect()
    }
}

struct Device {
    /// Verbindet sich ein Gerät neu, räumt die alte Verbindung nur sich selbst weg.
    number: u64,
    name: String,
    /// Mit welcher Version es beigetreten ist.
    version: u32,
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
            online: watch::Sender::default(),
            for_files: watch::Sender::default(),
            lines: Semaphore::new(MAX_LINES),
        }))
    }

    /// Wem das Gerät gehört, das gerade weiterleitet.
    pub fn through(&self) -> watch::Receiver<Option<String>> {
        self.0.through.subscribe()
    }

    /// Wie es um die Tempshares über die Brücke steht.
    pub fn online(&self) -> watch::Receiver<Online> {
        self.0.online.subscribe()
    }

    /// Über welche Geräte kleine Dateien gehen können.
    pub fn for_files(&self) -> watch::Receiver<Vec<Id>> {
        self.0.for_files.subscribe()
    }

    /// Was ein Gerät online anbieten möchte. Ersetzt, was es vorher wollte.
    pub fn set_wishes(&self, device: Id, name: String, wishes: Vec<Wish>) {
        self.change(|state| state.wish(device, name, wishes));
    }

    fn state(&self) -> MutexGuard<'_, State> {
        let state = &self.0.state;
        state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn change<T>(&self, change: impl FnOnce(&mut State) -> T) -> T {
        let mut state = self.state();
        let result = change(&mut state);
        state.choose_share_bridge();
        let online = state.online();
        self.0.online.send_if_modified(|known| {
            let is_new = *known != online;
            *known = online;
            is_new
        });
        let for_files: Vec<_> = state.ready_since(FILES_SINCE).collect();
        self.0.for_files.send_if_modified(|known| {
            let is_new = *known != for_files;
            *known = for_files;
            is_new
        });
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
        version: u32,
        orders: mpsc::Sender<BridgeOrder>,
        mut reports: mpsc::Receiver<BridgeReport>,
    ) {
        let number = self.change(|state| {
            state.last_number += 1;
            let number = state.last_number;
            let new = Device {
                number,
                name,
                version,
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
        let mut online = self.online();
        // Auch eine leere Liste geht hinaus. Vielleicht fragt das Gerät die Person noch nach
        // etwas aus der letzten Verbindung.
        let (mut last_online, mut to_decide) = (None, None);
        let mut for_files = self.for_files();
        let mut takes_files = false;
        loop {
            if version >= FILES_SINCE {
                let now = for_files.borrow_and_update().iter().any(|id| *id != device);
                if takes_files != now {
                    takes_files = now;
                    if orders.send(BridgeOrder::SmallFiles(now)).await.is_err() {
                        return std::future::pending().await;
                    }
                }
            }
            if version >= SHARES_SINCE {
                let now = online.borrow_and_update().clone();
                let new = now.of(device);
                let mut news = Vec::new();
                if last_online.as_ref() != Some(&new) {
                    let (through, answers) = new.clone();
                    news.push(BridgeOrder::Online { through, answers });
                    last_online = Some(new);
                }
                let wishes = now.to_decide_at(device);
                if to_decide.as_ref() != Some(&wishes) {
                    news.push(BridgeOrder::Wishes(wishes.clone()));
                    to_decide = Some(wishes);
                }
                for order in news {
                    if orders.send(order).await.is_err() {
                        return std::future::pending().await;
                    }
                }
            }
            tokio::select! {
                Ok(()) = online.changed(), if version >= SHARES_SINCE => {}
                Ok(()) = for_files.changed(), if version >= FILES_SINCE => {}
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
        let order = |tunnel| BridgeOrder::Open {
            tunnel,
            server: server.to_owned(),
        };
        self.order_from_any(candidates, order).await
    }

    /// Ebenso für kleine Dateien. Ältere Geräte ließen sie dem Abgleich in die Quere
    /// kommen und zählen deshalb nicht.
    pub async fn open_for_files(&self, asking: Id, server: &str) -> io::Result<Box<dyn Line>> {
        let mut candidates = self.0.for_files.borrow().clone();
        candidates.retain(|device| *device != asking);
        let order = |tunnel| BridgeOrder::OpenForFiles {
            tunnel,
            server: server.to_owned(),
        };
        self.order_from_any(candidates, order).await
    }

    async fn order_from_any(
        &self,
        candidates: Vec<Id>,
        order: impl Fn(TunnelId) -> BridgeOrder,
    ) -> io::Result<Box<dyn Line>> {
        for device in candidates {
            match self.order(device, &order).await {
                Ok(line) => return Ok(line),
                // Ein anderes Gerät erreicht den Server vielleicht. Über dieses sagt das
                // nichts, denn auch der Server kann aus sein.
                Err(NoLine::Refused) => {}
                Err(NoLine::Late) => self.change(|state| state.bridges.put_last(device)),
            }
        }
        Err(io::ErrorKind::HostUnreachable.into())
    }

    /// Ebenso für die Tempshares von `asking`. Das geht nur über das Gerät, dessen Person
    /// darüber entscheidet. Ob sie es erlaubt hat, prüft es selbst.
    pub async fn open_to_share(&self, asking: Id, server: &str) -> io::Result<Box<dyn Line>> {
        let bridge = self.state().share_bridge.filter(|bridge| *bridge != asking);
        let bridge = bridge.ok_or(io::ErrorKind::HostUnreachable)?;
        let order = |tunnel| BridgeOrder::OpenToShare {
            tunnel,
            server: server.to_owned(),
            device: asking,
        };
        let line = self.order(bridge, order).await;
        line.map_err(|_| io::ErrorKind::HostUnreachable.into())
    }

    /// Bestellt bei der Brücke `device` eine Leitung und wartet darauf.
    async fn order(
        &self,
        device: Id,
        order: impl FnOnce(TunnelId) -> BridgeOrder,
    ) -> Result<Box<dyn Line>, NoLine> {
        let tunnel = TunnelId::new(Id::from_u128(random()));
        let (sender, line) = oneshot::channel();
        {
            let mut state = self.state();
            let known = state.devices.get(&device).ok_or(NoLine::Refused)?;
            let sent = known.orders.try_send(order(tunnel));
            sent.map_err(|_| NoLine::Refused)?;
            let ordered = Ordered {
                from: device,
                line: sender,
            };
            state.ordered.insert(tunnel, ordered);
        }
        let _order = Order {
            bridge: self,
            tunnel,
        };
        match timeout(OPEN_TIMEOUT, line).await {
            Ok(line) => line.map_err(|_| NoLine::Refused),
            Err(_) => Err(NoLine::Late),
        }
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

    /// Ebenso für seine Tempshares.
    pub async fn reach_to_share(&self, asking: Id, server: &str, line: impl Line) {
        let Ok(_place) = self.0.lines.try_acquire() else {
            return;
        };
        if let Ok(other) = self.open_to_share(asking, server).await {
            splice(line, other).await;
        }
    }

    /// Ebenso für kleine Dateien.
    pub async fn reach_for_files(&self, asking: Id, server: &str, line: impl Line) {
        let Ok(_place) = self.0.lines.try_acquire() else {
            return;
        };
        if let Ok(other) = self.open_for_files(asking, server).await {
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

/// Warum eine Brücke keine Leitung geliefert hat.
enum NoLine {
    /// Sie ist weg oder hat abgelehnt.
    Refused,
    /// Sie hat gar nicht geantwortet.
    Late,
}

impl State {
    fn wish(&mut self, device: Id, name: String, mut wishes: Vec<Wish>) {
        // Mehr nimmt auch der Hauptserver nicht an.
        wishes.truncate(limits::SHARES);
        if wishes.is_empty() {
            self.wishes.remove(&device);
        } else {
            self.wishes.insert(device, (name, wishes));
        }
    }

    /// Alle Geräte, die weiterleiten können und mindestens `version` haben.
    fn ready_since(&self, version: u32) -> impl Iterator<Item = Id> + '_ {
        self.bridges.all().filter(move |device| {
            let known = self.devices.get(device);
            known.is_some_and(|known| known.version >= version)
        })
    }

    fn choose_share_bridge(&mut self) {
        let ready: Vec<_> = self.ready_since(SHARES_SINCE).collect();
        let current = self.share_bridge.filter(|current| ready.contains(current));
        self.share_bridge = current.or(ready.first().copied());
        if self.share_bridge.is_some() && self.share_bridge != self.answered_by {
            // Die Antworten der einen Person gelten nicht für die andere.
            self.answers.clear();
            self.answered_by = self.share_bridge;
        }
    }

    fn online(&self) -> Online {
        let through = self.share_bridge.and_then(|bridge| {
            let name = self.devices.get(&bridge)?.name.clone();
            Some((bridge, name))
        });
        let wishes = self.wishes.iter().flat_map(|(device, (name, wishes))| {
            wishes.iter().map(|wish| WishOf {
                device: *device,
                name: name.clone(),
                wish: *wish,
            })
        });
        Online {
            through,
            wishes: wishes.collect(),
            answers: self.answers.clone(),
        }
    }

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
            BridgeReport::Wishes(wishes) => {
                let name = self.devices.get(&device).map(|known| known.name.clone());
                self.wish(device, name.unwrap_or_default(), wishes);
            }
            BridgeReport::Answers(answers) => {
                if self.answered_by == Some(device) {
                    self.answers = answers;
                }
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
        self.wishes.remove(&device);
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

/// Derselbe Umweg, aber für Tempshares.
pub struct ToShare<T>(pub T);

impl Way for ToShare<FromPc> {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.0.bridge.open_to_share(self.0.own, server))
    }
}

impl Way for ToShare<ToPc> {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.0.connect(Purpose::ReachToShare(server.to_owned())))
    }
}

/// Derselbe Umweg, aber für kleine Dateien.
pub struct ForFiles<T>(pub T);

impl Way for ForFiles<FromPc> {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.0.bridge.open_for_files(self.0.own, server))
    }
}

impl Way for ForFiles<ToPc> {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.0.connect(Purpose::ReachForFiles(server.to_owned())))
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
    pub async fn carry(
        &self,
        direct: &dyn Way,
        tunnel: TunnelId,
        asked: &str,
        cargo: Cargo,
        traffic: &Traffic,
    ) -> bool {
        let Some(server) = allowed_server(&self.main_server.borrow(), asked) else {
            return false;
        };
        let opening = match cargo {
            Cargo::Sync => direct.open(&server),
            Cargo::Shares | Cargo::SmallFiles => direct.open_for_files(&server),
        };
        let Ok(Ok(line)) = timeout(OPEN_TIMEOUT, opening).await else {
            return false;
        };
        let to_pc = timeout(OPEN_TIMEOUT, self.connect(Purpose::Carry(tunnel)));
        if let Ok(Ok(to_pc)) = to_pc.await {
            match cargo {
                Cargo::Sync => splice(traffic.of_sync(to_pc), line).await,
                Cargo::Shares => traffic.splice_shares(to_pc, line).await,
                Cargo::SmallFiles => traffic.splice_small_files(to_pc, line).await,
            }
        }
        true
    }
}

impl Way for ToPc {
    fn open<'a>(&'a self, server: &'a str) -> Opening<'a> {
        Box::pin(self.connect(Purpose::Reach(server.to_owned())))
    }

    /// Eine Brücke hat nur dem Abgleich und kleinen Dateien zugestimmt, denn alles kostet
    /// ihr Datenvolumen. Die Dateien nehmen einen eigenen Weg, siehe [`ForFiles`].
    fn carries_everything(&self) -> bool {
        self.is_gateway
    }
}

/// Was über eine Leitung der Brücke geht.
#[derive(Clone, Copy, Debug)]
pub enum Cargo {
    Sync,
    /// Tempshares. Sie warten, solange der Abgleich etwas zu sagen hat.
    Shares,
    /// Kleine Dateien aus Projekten, Chat und GDTF-Ablage. Sie warten ebenso, in beide Richtungen.
    SmallFiles,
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
            Self::with_version(pc, number, name, 2).await
        }

        async fn with_version(pc: &PcBridge, number: u128, name: &str, version: u32) -> Self {
            let (order_sender, orders) = mpsc::channel(8);
            let (reports, report_receiver) = mpsc::channel(8);
            let (pc, name) = (pc.clone(), name.to_owned());
            let mut guest = Self {
                id: id(number),
                orders,
                reports,
                task: tokio::spawn(async move {
                    pc.attend(id(number), name, version, order_sender, report_receiver)
                        .await;
                }),
            };
            if version >= SHARES_SINCE {
                assert!(matches!(guest.order().await, BridgeOrder::Online { .. }));
                // Damit verschwinden auch Fragen aus der letzten Verbindung.
                assert_eq!(guest.order().await, BridgeOrder::Wishes(Vec::new()));
            }
            assert!(matches!(guest.order().await, BridgeOrder::Through(_)));
            guest
        }

        /// Wartet, bis das Gerät `through` und `answers` erfährt.
        async fn until_online(&mut self, name: Option<&str>, answers: &[WishAnswer]) {
            let wanted = BridgeOrder::Online {
                through: name.map(str::to_owned),
                answers: answers.to_vec(),
            };
            while self.order().await != wanted {}
        }

        async fn until_wishes(&mut self, count: usize) -> Vec<WishOf> {
            loop {
                if let BridgeOrder::Wishes(wishes) = self.order().await
                    && wishes.len() == count
                {
                    return wishes;
                }
            }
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

    #[tokio::test(start_paused = true)]
    async fn only_the_person_at_the_bridge_decides_about_shares() {
        let wish = Wish {
            id: id(50),
            files: 2,
            size: 5_000,
        };
        let yes = WishAnswer {
            id: wish.id,
            allowed: true,
        };
        let pc = PcBridge::new();
        // Eine ältere App leitet den Abgleich weiter, aber keine Dateien.
        let old = Guest::new(&pc, 1, "Alt").await;
        old.report(BridgeReport::Ready(true)).await;
        until_through(&pc, Some("Alt")).await;
        let mut kim = Guest::with_version(&pc, 5, "Kim", 3).await;
        kim.report(BridgeReport::Wishes(vec![wish])).await;
        assert!(pc.open_to_share(kim.id, SERVER).await.is_err());

        let mut alex = Guest::with_version(&pc, 2, "Alex", 3).await;
        let mut zoe = Guest::with_version(&pc, 3, "Zoe", 3).await;
        alex.report(BridgeReport::Ready(true)).await;
        kim.until_online(Some("Alex"), &[]).await;
        zoe.report(BridgeReport::Ready(true)).await;
        let asked = alex.until_wishes(1).await;
        assert_eq!((asked[0].device, asked[0].name.as_str()), (kim.id, "Kim"));
        assert_eq!(asked[0].wish, wish);

        // Zoe hat nichts zu entscheiden, Alex schon.
        zoe.report(BridgeReport::Answers(vec![yes])).await;
        zoe.until_online(Some("Alex"), &[]).await;
        assert!(pc.online().borrow().of(kim.id).1.is_empty());
        alex.report(BridgeReport::Answers(vec![yes])).await;
        kim.until_online(Some("Alex"), &[yes]).await;
        // Die Antwort geht nur an das Gerät, das gefragt hat.
        assert!(pc.online().borrow().of(zoe.id).1.is_empty());
        // Über sich selbst teilt niemand.
        assert_eq!(pc.online().borrow().of(alex.id).0, None);

        let opening = {
            let (pc, kim) = (pc.clone(), kim.id);
            tokio::spawn(async move { pc.open_to_share(kim, SERVER).await })
        };
        let tunnel = loop {
            if let BridgeOrder::OpenToShare { tunnel, device, .. } = alex.order().await {
                assert_eq!(device, kim.id);
                break tunnel;
            }
        };
        pc.deliver(alex.id, tunnel, duplex(64).0);
        opening.await.unwrap().unwrap();

        // Ein kurzer Aussetzer vergisst nichts, eine andere Brücke schon.
        alex.report(BridgeReport::Ready(false)).await;
        kim.until_online(Some("Zoe"), &[]).await;
        assert_eq!(zoe.until_wishes(1).await.len(), 1);
        alex.report(BridgeReport::Ready(true)).await;
        alex.report(BridgeReport::Answers(vec![yes])).await;
        zoe.task.abort();
        kim.until_online(Some("Alex"), &[]).await;
        alex.report(BridgeReport::Answers(vec![yes])).await;
        kim.until_online(Some("Alex"), &[yes]).await;
        // Mit dem Gerät verschwinden auch seine Wünsche.
        kim.task.abort();
        alex.until_wishes(0).await;
    }

    #[tokio::test(start_paused = true)]
    async fn small_files_only_go_over_devices_that_let_the_sync_go_first() {
        async fn until_files(guest: &mut Guest, wanted: bool) {
            while guest.order().await != BridgeOrder::SmallFiles(wanted) {}
        }
        let pc = PcBridge::new();
        let old = Guest::with_version(&pc, 1, "Alt", 3).await;
        old.report(BridgeReport::Ready(true)).await;
        until_through(&pc, Some("Alt")).await;
        assert!(pc.open_for_files(id(9), SERVER).await.is_err());

        let mut kim = Guest::with_version(&pc, 5, "Kim", 4).await;
        let mut alex = Guest::with_version(&pc, 2, "Alex", 4).await;
        alex.report(BridgeReport::Ready(true)).await;
        until_files(&mut kim, true).await;
        // Den Abgleich leitet weiter das erste Gerät.
        until_through(&pc, Some("Alt")).await;
        assert!(pc.open_for_files(alex.id, SERVER).await.is_err());
        let opening = {
            let (pc, kim) = (pc.clone(), kim.id);
            tokio::spawn(async move { pc.open_for_files(kim, SERVER).await })
        };
        let tunnel = loop {
            match alex.order().await {
                BridgeOrder::OpenForFiles { tunnel, server } => {
                    assert_eq!(server, SERVER);
                    break tunnel;
                }
                // Über sich selbst schickt Alex nichts.
                order => assert_ne!(order, BridgeOrder::SmallFiles(true)),
            }
        };
        pc.deliver(alex.id, tunnel, duplex(64).0);
        opening.await.unwrap().unwrap();

        alex.report(BridgeReport::Ready(false)).await;
        until_files(&mut kim, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_device_cannot_flood_the_bridge_with_wishes() {
        let pc = PcBridge::new();
        let wishes = (0..1_000).map(|number| Wish {
            id: id(number),
            files: 1,
            size: u64::MAX,
        });
        pc.set_wishes(id(5), "Kim".to_owned(), wishes.collect());
        assert_eq!(pc.online().borrow().wishes.len(), limits::SHARES);
        pc.set_wishes(id(5), "Kim".to_owned(), Vec::new());
        assert!(pc.online().borrow().wishes.is_empty());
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
