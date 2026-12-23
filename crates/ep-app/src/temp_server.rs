//! Arbeiten ohne Hauptserver: Der festgelegte PC springt ein, alle anderen Apps
//! suchen ihn im lokalen Netz und gleichen über ihn ab.
//!
//! Der Abgleich mit dem Hauptserver läuft daneben unverändert weiter. Er versucht es
//! immer wieder und schickt nach der Rückkehr alles Eigene selbst. Siehe
//! `docs/TEMPORAERER-SERVER.md`.

mod browser_way;
mod gateway;
mod neighbours;

use std::{
    collections::BTreeMap,
    convert::Infallible,
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::Duration,
};

use ep_core::{
    AccountName, Contact, DevicePass, Id, JoinState, LARGEST_BRIDGED_FILE, OnlineConsent,
    OnlineRequest, SwitchTimes, WallTime, temporary_server_should_run,
};
use ep_discovery::{
    Errand, Guest, Host, Identity, JoinDesk, JoinFailed, Joined, JoiningDevice, PcStream, join,
    join_to_share,
};
use ep_json::{
    BridgeState, BrowserWay, CarriedShare, CarriedShares, DeviceDecision, LanWebsite, LocalDevice,
    LocalDeviceState, TempServerState,
};
use ep_store::Store;
use ep_sync::{
    PublicKey, SecretKey, SignedPass,
    client::{
        Link, OnlineWay, Problem, Status, TempServerShares, Way,
        lan::{BridgeTalk, Lan, LanStatus},
        trusted_servers,
    },
    join::{Answer, Purpose, TunnelId},
    lan::{BridgeOrder, BridgeReport, Wish, WishAnswer, WishOf},
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Notify, mpsc, watch},
    task::{JoinHandle, JoinSet, spawn_blocking},
    time::{Instant, MissedTickBehavior, interval, sleep, sleep_until, timeout},
};
use tokio_util::sync::CancellationToken;

use crate::{
    AppError, LocalNetwork, WebFiles,
    bridge::{Cargo, ForFiles, FromPc, PcBridge, ToPc, ToShare},
    guest_shares::GuestShares,
    lan_website::{self, Room},
    saved::write_private,
    server::Http,
    traffic::Traffic,
    workspace::local_time,
};

/// Pausen zwischen zwei Suchen. Sie werden länger, weil jemand auch tagelang allein
/// ohne Netz arbeiten kann.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// So lange wartet die App, wenn sie nicht einspringen oder suchen kann.
const NEXT_TRY: Duration = Duration::from_secs(30);
/// So oft sucht ein Gerät mit Hauptserver den PC, um ihm zu helfen.
const HELP_EVERY: Duration = Duration::from_secs(30);
/// Die Erlaubnis zum Weiterleiten gilt nur für ein Netz. Hat das Gerät den PC so lange
/// nicht gesehen, fragt es die Person neu. Vielleicht hängt es jetzt am Mobilfunk.
const FORGET_AFTER_MS: u64 = 10 * 60 * 1000;
/// So viele Nachrichten zur Brücke dürfen auf einer Verbindung warten.
const TALK_AHEAD: usize = 16;
/// So viele Leitungen reicht eine Brücke höchstens gleichzeitig weiter.
const MAX_CARRIED: usize = 256;
/// So oft erfährt die Person an der Brücke, wie viel schon übertragen ist.
const SHOW_TRAFFIC_EVERY: Duration = Duration::from_secs(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TempServerOverview {
    pub state: TempServerState,
    /// Über wen der lokale Admin an diesem PC entscheidet oder entschieden hat.
    pub devices: Vec<JoiningDevice>,
    pub website: LanWebsite,
    pub bridge: BridgeState,
    pub carried: CarriedShares,
    /// `None`, wenn dieser PC gerade niemanden weiterreichen kann.
    pub browser_way: Option<BrowserWay>,
    /// Bis zu dieser Größe gehen Dateien gerade über die Brücke.
    pub file_limit: Option<u64>,
}

impl From<TempServerOverview> for ep_json::TempServer {
    fn from(overview: TempServerOverview) -> Self {
        let devices = overview.devices.into_iter();
        Self {
            state: overview.state,
            devices: devices
                .map(|known| LocalDevice {
                    id: known.device.to_string(),
                    name: known.name.as_str().to_owned(),
                    state: match known.state {
                        JoinState::Requested => LocalDeviceState::Requested,
                        JoinState::Accepted => LocalDeviceState::Accepted,
                        JoinState::Rejected => LocalDeviceState::Rejected,
                        JoinState::Blocked => LocalDeviceState::Blocked,
                    },
                })
                .collect(),
            website: overview.website,
            bridge: overview.bridge,
            carried: overview.carried,
            browser_way: overview.browser_way,
            file_limit: overview.file_limit,
        }
    }
}

pub struct Setup {
    pub store: Store,
    pub key: SecretKey,
    pub account: Id,
    /// Der Abgleich mit dem Hauptserver.
    pub main_server: watch::Receiver<Status>,
    pub network: Arc<dyn LocalNetwork>,
    /// Hierüber erfährt der Abgleich, dass es über ein anderes Gerät geht.
    pub detour: watch::Sender<Option<Arc<dyn Way>>>,
    /// Ebenso der Umweg für kleine Dateien, solange es ihn gibt.
    pub small_files: watch::Sender<Option<Arc<dyn Way>>>,
    pub http: Http,
    pub times: SwitchTimes,
    /// Bekommen Browser, solange dieser PC der temporäre Server ist.
    pub website: WebFiles,
    /// Was diese App selbst teilt.
    pub shares: TempServerShares,
    /// Was andere Geräte über diesen PC teilen.
    pub guest_shares: GuestShares,
    /// Hier merkt sich der PC die Entscheidungen des lokalen Admins.
    pub file: PathBuf,
    /// Hier steht, ob Browser den Hauptserver über diesen PC erreichen dürfen.
    pub browser_way_file: PathBuf,
    /// Meldet jede Änderung, mit `true` auch neue Daten im Speicher.
    pub on_change: Box<dyn Fn(bool) + Send + Sync>,
}

/// Läuft im Hintergrund, bis dieser Wert verschwindet.
pub struct TempServer {
    desk: Arc<Desk>,
    room: Arc<Room>,
    shares: TempServerShares,
    guest_shares: GuestShares,
    status: watch::Receiver<TempServerState>,
    ask: Arc<Notify>,
    main_server: watch::Receiver<Status>,
    helping: Arc<watch::Sender<Helping>>,
    traffic: Arc<Traffic>,
    browser_choice: browser_way::Choice,
    task: JoinHandle<()>,
}

impl TempServer {
    pub fn start(setup: Setup) -> Self {
        let desk = Arc::new(Desk::load(setup.file));
        let room = Arc::new(Room::default());
        let ask = Arc::new(Notify::new());
        let (sender, status) = watch::channel(TempServerState::default());
        let helping = Arc::new(watch::Sender::new(Helping {
            are_browsers_allowed: browser_way::load(&setup.browser_way_file),
            ..Helping::default()
        }));
        let traffic = Arc::new(Traffic::default());
        let main_server = setup.main_server.clone();
        let runner = Runner {
            store: setup.store,
            key: setup.key,
            account: setup.account,
            main_server: setup.main_server,
            network: setup.network,
            detour: setup.detour,
            small_files: setup.small_files,
            http: setup.http,
            helping: Arc::clone(&helping),
            traffic: Arc::clone(&traffic),
            pc_seen_at: AtomicU64::new(0),
            times: setup.times,
            website: setup.website,
            shares: setup.shares.clone(),
            guest_shares: setup.guest_shares.clone(),
            desk: Arc::clone(&desk),
            room: Arc::clone(&room),
            status: sender,
            ask: Arc::clone(&ask),
            on_change: setup.on_change,
        };
        Self {
            desk,
            room,
            shares: setup.shares,
            guest_shares: setup.guest_shares,
            status,
            ask,
            main_server,
            helping,
            traffic,
            browser_choice: browser_way::Choice::new(setup.browser_way_file),
            task: tokio::spawn(async move {
                tokio::join!(
                    runner.run(),
                    runner.seek_neighbours(),
                    runner.help_neighbours(),
                    runner.keep_decisions(),
                    runner.report_browsers(),
                    runner.report_helping()
                );
            }),
        }
    }

    pub fn overview(&self) -> TempServerOverview {
        // Nie zwei Zustände gleichzeitig festhalten.
        let main_server = self.main_server.borrow().clone();
        let helping = self.helping.borrow().clone();
        TempServerOverview {
            state: self.status.borrow().clone(),
            devices: self.desk.list.devices(),
            website: self.room.overview(),
            bridge: helping.state(&main_server),
            carried: helping.carried(),
            browser_way: helping.browser_way(),
            file_limit: helping.file_limit(&main_server),
        }
    }

    pub fn decide(&self, device: Id, decision: DeviceDecision) -> Result<(), AppError> {
        let list = &self.desk.list;
        match decision {
            DeviceDecision::Accept => list.accept(device)?,
            DeviceDecision::Reject => list.reject(device)?,
            DeviceDecision::Block => list.block(device),
            DeviceDecision::Unblock => list.unblock(device)?,
        }
        self.desk.save()
    }

    /// Lässt einen Browser herein, lehnt ihn ab oder wirft ihn raus.
    pub fn decide_browser(&self, browser: Id, let_in: bool) -> Result<(), AppError> {
        Ok(self.room.decide(browser, let_in)?)
    }

    /// Trennt alle und beendet alle Tempshares. Die der Geräte enden mit ihrer
    /// Annahme.
    pub fn kick_all(&self) -> Result<(), AppError> {
        self.shares.end_all();
        self.room.kick_all();
        self.desk.list.kick_all();
        self.desk.save()
    }

    /// Dürfen andere Geräte über dieses zum Hauptserver?
    pub fn allow_bridge(&self, allowed: bool) {
        self.helping.send_modify(|helping| match helping.gateway {
            Some(_) => helping.is_closed = !allowed,
            None => {
                if helping.allow(Some(allowed)) {
                    self.traffic.forget_file_bytes();
                }
            }
        });
    }

    /// Darf das Gerät `device` seinen Tempshare `share` über dieses online anbieten? Gibt
    /// es ihn nicht mehr, ändert das nichts.
    pub fn allow_share(&self, device: Id, share: Id, allowed: bool) {
        self.helping
            .send_if_modified(|helping| helping.online.answer(device, share, allowed));
    }

    /// Dürfen Browser in diesem Netz über diesen PC zum Hauptserver? Das gilt auch nach
    /// einem Neustart.
    pub fn allow_browser_way(&self, allowed: bool) -> Result<(), AppError> {
        self.browser_choice.save(allowed, || {
            self.helping
                .send_modify(|helping| helping.are_browsers_allowed = allowed);
        })
    }

    /// Lädt gerade jemand Dateien, die ein anderes Gerät über diesen PC teilt?
    pub fn is_loading(&self) -> bool {
        self.guest_shares.is_loading()
    }

    /// Fragt den PC noch einmal.
    pub fn ask(&self) {
        self.ask.notify_one();
    }
}

impl Drop for TempServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Was dieses Gerät über das Weiterleiten weiß.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Helping {
    pc: Nearness,
    /// Was die Person entschieden hat. `None`, solange sie noch gefragt werden muss.
    allowed: Option<bool>,
    /// Wem das Gerät gehört, das gerade weiterleitet.
    through: Option<String>,
    /// Gehen darüber auch kleine Dateien?
    takes_files: bool,
    /// Welche Tempshares anderer die Person hier erlaubt.
    online: OnlineConsent,
    /// Wem die Geräte darin gehören.
    names: BTreeMap<Id, String>,
    /// So viele Bytes gingen für Dateien schon über dieses Gerät, auch für kleine.
    file_bytes: u64,
    /// So viele Geräte erreichen den Hauptserver gerade über diesen PC. `None`, wenn es
    /// nicht der festgelegte ist oder er ihn selbst nicht erreicht.
    gateway: Option<u32>,
    /// Der PC fehlt, und jemand ohne Internet sucht ein Gerät wie dieses.
    is_neighbour_needed: bool,
    /// Der Umweg geht über eine andere App und nicht über den PC.
    is_through_neighbour: bool,
    /// Die Person am festgelegten PC möchte niemanden weiterreichen. Ohne ihr Zutun tut
    /// er es, denn dafür hat ihn ein Admin ausgewählt.
    is_closed: bool,
    are_browsers_allowed: bool,
    /// Unter diesen Adressen holen sich Browser die Proxy-Datei.
    browser_addresses: Vec<String>,
}

/// Wie nah dieses Gerät dem temporären Server ist.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Nearness {
    #[default]
    Unknown,
    /// Er ist im Netz, aber dieses Gerät hat noch nicht angefragt.
    Seen,
    /// Die Anfrage ist noch offen.
    Waiting,
    Connected,
}

impl Helping {
    /// Ein neues Ja gilt noch für keinen Tempshare. Liefert, ob sich etwas ändert.
    fn allow(&mut self, allowed: Option<bool>) -> bool {
        let is_new = self.allowed != allowed;
        if is_new {
            self.online.clear();
            self.file_bytes = 0;
        }
        self.allowed = allowed;
        is_new
    }

    fn set_wishes(&mut self, wishes: Vec<WishOf>) {
        let requests = wishes
            .iter()
            .map(|WishOf { device, wish, .. }| OnlineRequest {
                device: *device,
                id: wish.id,
                files: wish.files,
                size: wish.size,
            });
        self.online.set_requests(requests.collect());
        self.names = wishes.into_iter().map(|of| (of.device, of.name)).collect();
    }

    fn answers(&self) -> Vec<WishAnswer> {
        let answers = self.online.requests().filter_map(|(request, answer)| {
            Some(WishAnswer {
                id: request.id,
                allowed: answer?,
            })
        });
        answers.collect()
    }

    fn carried(&self) -> CarriedShares {
        let requests = self.online.requests();
        let shares = requests.map(|(request, allowed)| CarriedShare {
            device: request.device.to_string(),
            id: request.id.to_string(),
            name: self.names.get(&request.device).cloned().unwrap_or_default(),
            files: request.files,
            size: request.size,
            allowed,
        });
        CarriedShares {
            shares: shares.collect(),
            bytes: self.file_bytes,
        }
    }

    fn browser_way(&self) -> Option<BrowserWay> {
        (self.gateway.is_some() && !self.is_closed).then(|| BrowserWay {
            is_allowed: self.are_browsers_allowed,
            addresses: self.browser_addresses.clone(),
        })
    }

    fn file_limit(&self, main_server: &Status) -> Option<u64> {
        let is_through = matches!(self.state(main_server), BridgeState::Through(_));
        (is_through && self.takes_files).then_some(LARGEST_BRIDGED_FILE)
    }

    fn state(&self, main_server: &Status) -> BridgeState {
        if !matches!(main_server.link, Link::Online) {
            return BridgeState::Unused;
        }
        if main_server.is_detour {
            let name = self.through.clone().unwrap_or_default();
            return if main_server.is_sync_only {
                BridgeState::Through(name)
            } else {
                BridgeState::ThroughPc(name)
            };
        }
        match self.gateway {
            Some(_) if self.is_closed => return BridgeState::Closed,
            Some(0) => return BridgeState::Unused,
            Some(devices) => return BridgeState::Serving(devices),
            None => {}
        }
        match (self.pc, self.allowed) {
            (Nearness::Unknown, _) if !self.is_neighbour_needed => BridgeState::Unused,
            (_, None) => BridgeState::Offered,
            (_, Some(false)) => BridgeState::Declined,
            (Nearness::Unknown | Nearness::Connected, Some(true)) => BridgeState::Active,
            (Nearness::Seen | Nearness::Waiting, Some(true)) => BridgeState::Waiting,
        }
    }
}

/// Die Liste der Geräte und die Datei, in der sie einen Neustart übersteht.
struct Desk {
    list: JoinDesk,
    /// Nur einer schreibt, sonst gewänne vielleicht der ältere Stand.
    file: Mutex<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct SavedDevice {
    device: String,
    account: String,
    name: String,
    #[serde(with = "StateNames")]
    state: JoinState,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", remote = "JoinState")]
enum StateNames {
    Requested,
    Accepted,
    Rejected,
    Blocked,
}

impl SavedDevice {
    fn read(&self) -> Option<JoiningDevice> {
        Some(JoiningDevice {
            device: self.device.parse().ok()?,
            account: self.account.parse().ok()?,
            name: AccountName::new(&self.name).ok()?,
            state: self.state,
        })
    }
}

impl Desk {
    /// Fehlt die Datei oder ist sie unlesbar, müssen alle neu anfragen.
    fn load(file: PathBuf) -> Self {
        let saved: Vec<SavedDevice> = fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            list: JoinDesk::restore(saved.iter().filter_map(SavedDevice::read)),
            file: Mutex::new(file),
        }
    }

    fn save(&self) -> Result<(), AppError> {
        let file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let devices: Vec<_> = self
            .list
            .devices()
            .into_iter()
            .map(|known| SavedDevice {
                device: known.device.to_string(),
                account: known.account.to_string(),
                name: known.name.as_str().to_owned(),
                state: known.state,
            })
            .collect();
        let text = serde_json::to_string(&devices).expect("nur Texte, das geht immer");
        write_private(&file, &text)
    }
}

/// Wie lange schon ein Hauptserver da ist oder beide weg sind.
///
/// Zwischen Server 1 und 2 wählt nur der Abgleich. Er ist erst getrennt, wenn er
/// keinen von beiden erreicht, deshalb zählt hier allein sein Zustand.
struct MainServer {
    status: watch::Receiver<Status>,
    times: SwitchTimes,
    is_reachable: bool,
    since: Instant,
}

impl MainServer {
    /// Bis zum ersten Kontakt gilt er als nicht erreichbar.
    fn new(status: watch::Receiver<Status>, times: SwitchTimes) -> Self {
        Self {
            status,
            times,
            is_reachable: false,
            since: Instant::now(),
        }
    }

    /// Wartet, bis der temporäre Server laufen soll, oder mit `running`, bis er
    /// nicht mehr laufen soll. Abbrechen und neu aufrufen ist jederzeit möglich.
    async fn until_switch(&mut self, running: bool) {
        loop {
            self.update();
            let time = self.since.elapsed();
            let contact = if self.is_reachable {
                Contact::ReachableFor(time)
            } else {
                Contact::UnreachableFor(time)
            };
            if temporary_server_should_run(running, contact, None, self.times) != running {
                return;
            }
            let needed = if running {
                self.times.back
            } else {
                self.times.to_temporary
            };
            let is_counting = self.is_reachable == running;
            tokio::select! {
                () = news(&mut self.status) => {}
                () = sleep(needed.saturating_sub(time)), if is_counting => {}
            }
        }
    }

    /// Wartet, bis der Hauptserver erreichbar ist, und sei es nur kurz.
    ///
    /// Dabei kann ein neuer Ausweis gekommen sein. Danach zählt die Zeit bis zum
    /// Einspringen von vorn.
    async fn until_contact(&mut self) {
        loop {
            self.update();
            if self.is_reachable {
                return;
            }
            news(&mut self.status).await;
        }
    }

    fn update(&mut self) {
        let status = self.status.borrow_and_update();
        let is_reachable = match &status.link {
            // Ob der Versuch klappt, zeigt sich erst danach.
            Link::Connecting => return,
            // Über ein anderes Gerät erreicht es ihn nur, solange der PC läuft.
            Link::Online => !status.is_detour,
            // Wer eine Antwort bekommt, und sei es eine Ablehnung, hat keinen
            // Ausfall. Sonst käme ein gesperrtes Konto über den PC weiter.
            Link::Offline(problem) | Link::Stopped(problem) => {
                !matches!(**problem, Problem::Unreachable(_) | Problem::Lost)
            }
        };
        drop(status);
        if is_reachable != self.is_reachable {
            self.is_reachable = is_reachable;
            self.since = Instant::now();
        }
    }
}

/// Wartet auf einen neuen Wert. Gibt es keinen Sender mehr, kommt auch keiner.
async fn news<T>(receiver: &mut watch::Receiver<T>) {
    if receiver.changed().await.is_err() {
        std::future::pending().await
    }
}

/// Welche Aufgabe dieses Gerät ohne Hauptserver hat.
enum Role {
    /// Es ist der festgelegte PC. So lange gilt sein Ausweis noch.
    ///
    /// Browser lesen nur mit, wenn die Person am PC die Projekte selbst lesen darf.
    Pc {
        lan: Lan,
        /// Wem er gehört.
        name: String,
        valid_for: Duration,
        may_let_browsers_in: bool,
        may_share: bool,
    },
    /// Es arbeitet über den PC.
    Guest(Lan, SignedPass),
}

/// Wie ein Versuch ausging, den PC zu erreichen.
enum Reached {
    /// Mit der Adresse des PCs.
    Connected(Box<Joined>, SocketAddr),
    Refused(JoinFailed),
    Nobody,
}

/// Was über den PC geht, solange die Verbindung zu ihm steht. Danach nichts mehr.
struct AtPc<'a> {
    runner: &'a Runner,
}

impl AtPc<'_> {
    fn set_way(&self, through: Option<String>, way: impl FnOnce() -> Arc<dyn Way>) {
        let way = through.is_some().then(way);
        let helping = &self.runner.helping;
        helping.send_modify(|helping| {
            helping.through = through;
            helping.is_through_neighbour = false;
        });
        self.runner.detour.send_replace(way);
    }

    /// Können gerade kleine Dateien über ein anderes Gerät gehen?
    fn set_small_files(&self, can_go: bool, way: impl FnOnce() -> Arc<dyn Way>) {
        self.runner.small_files.send_replace(can_go.then(way));
        self.runner.helping.send_if_modified(|helping| {
            let is_new = helping.takes_files != can_go;
            helping.takes_files = can_go;
            is_new
        });
    }

    /// Über welches Gerät Tempshares online gehen können, und was dort erlaubt ist.
    fn set_online(
        &self,
        through: Option<String>,
        answers: Vec<WishAnswer>,
        way: impl FnOnce() -> Arc<dyn Way>,
    ) {
        let answers = answers.into_iter();
        let online = through.map(|name| OnlineWay {
            name,
            way: way(),
            answers: answers.map(|answer| (answer.id, answer.allowed)).collect(),
        });
        self.runner.shares.set_online(online);
    }
}

impl Drop for AtPc<'_> {
    fn drop(&mut self) {
        self.runner.detour.send_replace(None);
        self.runner.small_files.send_replace(None);
        self.runner.shares.set_online(None);
        self.runner.helping.send_modify(|helping| {
            helping.through = None;
            helping.takes_files = false;
            helping.set_wishes(Vec::new());
            helping.pc = Nearness::Unknown;
        });
        self.runner.saw_pc();
    }
}

struct Runner {
    store: Store,
    key: SecretKey,
    account: Id,
    main_server: watch::Receiver<Status>,
    network: Arc<dyn LocalNetwork>,
    detour: watch::Sender<Option<Arc<dyn Way>>>,
    small_files: watch::Sender<Option<Arc<dyn Way>>>,
    http: Http,
    helping: Arc<watch::Sender<Helping>>,
    traffic: Arc<Traffic>,
    /// Wann dieses Gerät den PC zuletzt gesehen hat, nach der eigenen Uhr. Die läuft
    /// auch weiter, während der Rechner schläft.
    pc_seen_at: AtomicU64,
    times: SwitchTimes,
    website: WebFiles,
    shares: TempServerShares,
    guest_shares: GuestShares,
    desk: Arc<Desk>,
    room: Arc<Room>,
    status: watch::Sender<TempServerState>,
    ask: Arc<Notify>,
    on_change: Box<dyn Fn(bool) + Send + Sync>,
}

impl Runner {
    async fn run(&self) {
        let mut main = MainServer::new(self.main_server.clone(), self.times);
        // Tempshares, aus denen noch jemand lädt, obwohl der temporäre Server schon
        // vorbei ist.
        let mut finishing = JoinSet::new();
        loop {
            while finishing.try_join_next().is_some() {}
            tokio::select! {
                () = main.until_switch(false) => {}
                never = self.help() => match never {},
            }
            // Den Ausweis erst jetzt lesen, dann ist es der neueste.
            match self.role().await {
                Ok(Some((
                    servers,
                    Role::Pc {
                        lan,
                        valid_for,
                        may_let_browsers_in,
                        may_share,
                        name,
                        ..
                    },
                ))) => {
                    let mut sharing = JoinSet::new();
                    let hosting = self.host(
                        lan,
                        &servers,
                        may_let_browsers_in,
                        may_share,
                        &name,
                        &mut sharing,
                    );
                    let hosting = timeout(valid_for, hosting);
                    let (is_back, failure) = tokio::select! {
                        ended = hosting => (false, ended.ok()),
                        () = main.until_switch(true) => (true, None),
                    };
                    if is_back {
                        finishing
                            .spawn(async move { while sharing.join_next().await.is_some() {} });
                    }
                    if let Some(reason) = failure {
                        self.set(TempServerState::Failed(reason));
                        pause(&mut main).await;
                    }
                }
                Ok(Some((servers, Role::Guest(lan, pass)))) => {
                    let joined = watch::Sender::new(None);
                    tokio::select! {
                        () = self.visit(&lan, &pass, &servers, &mut main, &joined) => {}
                        () = self.share(&lan, &pass, &servers, joined.subscribe(), &mut finishing) => {}
                    }
                }
                // Ohne gültigen Ausweis bleibt nur das Arbeiten allein.
                Ok(None) => pause(&mut main).await,
                Err(error) => {
                    self.set(TempServerState::Failed(error.to_string()));
                    pause(&mut main).await;
                }
            }
            self.set(TempServerState::Unused);
        }
    }

    /// Hält fest, wer angefragt hat und wer hereindarf.
    async fn keep_decisions(&self) {
        let mut changes = self.desk.list.changes();
        while changes.next().await {
            // Klappt es hier nicht, fragt ein Gerät nach einem Neustart neu. Bei
            // Entscheidungen des lokalen Admins erfährt er selbst von dem Fehler.
            let _ = self.desk.save();
            (self.on_change)(false);
        }
    }

    /// Meldet, wenn ein Browser anfragt oder sich eine Adresse ändert.
    async fn report_browsers(&self) {
        let mut changes = self.room.changes();
        let mut known = self.room.overview();
        loop {
            news(&mut changes).await;
            let new = self.room.overview();
            if new != known {
                known = new;
                (self.on_change)(false);
            }
        }
    }

    /// Meldet, wenn sich beim Weiterleiten etwas ändert.
    async fn report_helping(&self) {
        let mut helping = self.helping.subscribe();
        loop {
            news(&mut helping).await;
            (self.on_change)(false);
        }
    }

    /// Sucht den PC, während dieses Gerät selbst einen Hauptserver erreicht. Erlaubt es
    /// die Person, tritt es ihm bei, damit andere den Hauptserver darüber erreichen.
    ///
    /// Vorher fragt es am PC nicht an. Sonst stünden dort lauter Geräte, die ihn gar
    /// nicht brauchen.
    async fn help(&self) -> Infallible {
        let mut last = None;
        let mut has_asked = false;
        let mut helping = self.helping.subscribe();
        loop {
            self.until_direct().await;
            self.forget_old_answer();
            let allowed = helping.borrow_and_update().allowed;
            has_asked &= allowed == Some(true);
            let ask = AtomicBool::new(allowed == Some(true) && !has_asked);
            let nearness = match self.role().await {
                Ok(Some((servers, Role::Pc { lan, name, .. }))) => {
                    self.pass_on(lan, name, &servers).await;
                    Nearness::Unknown
                }
                Ok(Some((servers, Role::Guest(lan, pass)))) => {
                    let show = |state| {
                        if state == TempServerState::Waiting {
                            has_asked = true;
                            self.set_nearness(Nearness::Waiting);
                        }
                    };
                    let door = Door {
                        pass: &pass,
                        servers: &servers,
                        ask: &ask,
                        helps: true,
                    };
                    match self.reach(&lan, &door, &mut last, show).await {
                        Reached::Connected(joined, address) => {
                            has_asked = true;
                            self.set(TempServerState::Connected);
                            self.follow(&lan, joined, &door, address).await;
                            self.set(TempServerState::Unused);
                            Nearness::Unknown
                        }
                        Reached::Refused(JoinFailed::Refused(
                            Answer::NotAsked | Answer::Rejected,
                        )) => {
                            self.saw_pc();
                            if allowed == Some(true) {
                                self.helping.send_if_modified(|now| now.allow(Some(false)));
                            }
                            Nearness::Seen
                        }
                        Reached::Refused(_) | Reached::Nobody => Nearness::Unknown,
                    }
                }
                _ => Nearness::Unknown,
            };
            self.set_nearness(nearness);
            let is_answered = helping.wait_for(|now| now.allowed != allowed);
            let _ = timeout(HELP_EVERY.min(self.times.to_temporary), is_answered).await;
        }
    }

    /// Wartet, bis dieses Gerät selbst mit einem Hauptserver verbunden ist.
    async fn until_direct(&self) {
        let mut status = self.main_server.clone();
        if status.wait_for(is_direct).await.is_err() {
            std::future::pending().await
        }
    }

    fn set_nearness(&self, pc: Nearness) {
        self.helping.send_if_modified(|helping| {
            let is_new = helping.pc != pc;
            helping.pc = pc;
            is_new
        });
    }

    fn saw_pc(&self) {
        let now = local_time().as_unix_millis();
        self.pc_seen_at.store(now, Ordering::Relaxed);
    }

    fn forget_old_answer(&self) {
        let now = local_time().as_unix_millis();
        let seen_at = self.pc_seen_at.load(Ordering::Relaxed);
        if now.abs_diff(seen_at) > FORGET_AFTER_MS {
            self.helping.send_if_modified(|helping| {
                let is_new = helping.allow(None);
                if is_new {
                    self.traffic.forget_file_bytes();
                }
                is_new
            });
        }
    }

    /// Der eigene Ausweis, wenn er gilt, und die Hauptserver, denen das Gerät vertraut.
    async fn valid_pass(
        &self,
    ) -> Result<Option<(Vec<PublicKey>, SignedPass, DevicePass)>, AppError> {
        let servers = trusted_servers(&self.store).await?;
        let Some((content, signature)) = self.store.device_pass().await? else {
            return Ok(None);
        };
        let signed = SignedPass { content, signature };
        let (now, own) = (self.now(), self.key.public().into());
        let pass = signed.open_from(&servers).ok().filter(|pass| {
            // Nach einem Wechsel des Kontos kann noch der alte da sein.
            pass.account == self.account && pass.check_holder(own, now).is_ok()
        });
        Ok(pass.map(|pass| (servers, signed, pass)))
    }

    async fn role(&self) -> Result<Option<(Vec<PublicKey>, Role)>, AppError> {
        let Some((servers, signed, pass)) = self.valid_pass().await? else {
            return Ok(None);
        };
        let Some(pc) = pass.temp_server.clone() else {
            return Ok(None);
        };
        let (now, own) = (self.now(), self.key.public().into());
        let lan = Lan {
            store: self.store.clone(),
            key: self.key.clone(),
            pc,
        };
        let role = if pass.check_temp_server(own, now).is_ok() {
            let end = pass.valid_until.as_unix_millis();
            let left = end.saturating_sub(now.as_unix_millis());
            Role::Pc {
                lan,
                name: pass.name.as_str().to_owned(),
                valid_for: Duration::from_millis(left),
                may_let_browsers_in: pass.reads_projects(),
                may_share: pass.may_share_temporarily(),
            }
        } else {
            Role::Guest(lan, signed)
        };
        Ok(Some((servers, role)))
    }

    /// Nimmt ab jetzt Verbindungen an und meldet sich im lokalen Netz, solange der zweite
    /// Wert besteht. Klappt es nicht, steht im Fehler der Grund.
    async fn open_door(&self, servers: &[PublicKey]) -> Result<(Host, Quietly), String> {
        let identity = Identity::from_secret_key(&self.key).map_err(|error| error.to_string())?;
        let everywhere = (Ipv4Addr::UNSPECIFIED, 0).into();
        let host = Host::bind(everywhere, &identity, servers, self.desk.list.clone()).await;
        let bound = host.and_then(|host| Ok((host.local_addr()?.port(), host)));
        let (port, host) =
            bound.map_err(|error| format!("Der temporäre Server startet nicht: {error}"))?;
        let own = identity.id();
        let network = Arc::clone(&self.network);
        let announced = spawn_blocking(move || network.announce(own, port).map(Quietly));
        let announced = announced.await.map_err(|error| error.to_string())?;
        Ok((host, announced.map_err(|error| error.to_string())?))
    }

    /// Springt als temporärer Server ein. Endet nur mit einem Grund, warum es nicht
    /// geht.
    ///
    /// In `sharing` laufen die Tempshares der Geräte. Endet diese Funktion, enden sie
    /// erst, wenn niemand mehr lädt.
    async fn host(
        &self,
        lan: Lan,
        servers: &[PublicKey],
        may_let_browsers_in: bool,
        may_share: bool,
        name: &str,
        sharing: &mut JoinSet<()>,
    ) -> String {
        let (host, _announced) = match self.open_door(servers).await {
            Ok(open) => open,
            Err(reason) => return reason,
        };
        let own = self.key.public().id();

        let bridge = PcBridge::new();
        let mut through = bridge.through();
        let mut online = bridge.online();
        let mut for_files = bridge.for_files();
        let mut wishes = Vec::new();
        let at_pc = AtPc { runner: self };
        let (sender, mut guests) = mpsc::channel(8);
        let revision = Arc::new(watch::Sender::new(0));
        let mut changes = revision.subscribe();
        let closing = CancellationToken::new();
        let _hosting = closing.clone().drop_guard();
        // Endet diese Funktion, enden damit auch alle anderen Verbindungen.
        let mut running = JoinSet::new();
        let main_server = self.main_server.clone();
        running.spawn(host.run(move || corrected_time(&main_server), sender));
        let main_servers = {
            let status = self.main_server.borrow();
            // Ohne Server 2 ist die Liste leer.
            if status.servers.is_empty() {
                vec![status.address.clone()]
            } else {
                status.servers.clone()
            }
        };
        let website = lan_website::host(
            &self.room,
            self.website.clone(),
            &self.network,
            &lan.store,
            &lan.pc,
            &main_servers,
        );
        let mut website = std::pin::pin!(website);
        let mut own_shares = std::pin::pin!(self.shares.host(may_share));
        self.set(TempServerState::Hosting);
        loop {
            tokio::select! {
                guest = guests.recv() => {
                    let Some(guest) = guest else {
                        return "Der temporäre Server hat sich unerwartet beendet".to_owned();
                    };
                    if guest.purpose == Purpose::TempShare {
                        let shares = self.guest_shares.clone();
                        let closing = closing.clone();
                        sharing.spawn(async move { shares.serve(guest, closing).await });
                        continue;
                    }
                    let (lan, revision) = (lan.clone(), Arc::clone(&revision));
                    running.spawn(serve(guest, lan, revision, bridge.clone()));
                }
                () = news(&mut through) => {
                    let name = through.borrow_and_update().clone();
                    let bridge = bridge.clone();
                    at_pc.set_way(name, || Arc::new(FromPc { bridge, own }));
                }
                () = news(&mut online) => {
                    let (through, answers) = online.borrow_and_update().of(own);
                    let bridge = bridge.clone();
                    at_pc.set_online(through, answers, || {
                        Arc::new(ToShare(FromPc { bridge, own }))
                    });
                }
                () = news(&mut for_files) => {
                    let can_go = !for_files.borrow_and_update().is_empty();
                    let bridge = bridge.clone();
                    at_pc.set_small_files(can_go, || Arc::new(ForFiles(FromPc { bridge, own })));
                }
                new = self.shares.wishes_changed(&wishes) => {
                    bridge.set_wishes(own, name.to_owned(), new.clone());
                    wishes = new;
                }
                () = news(&mut changes) => (self.on_change)(true),
                Some(_) = running.join_next() => {}
                Some(_) = sharing.join_next() => {}
                never = &mut website, if may_let_browsers_in => match never {},
                never = &mut own_shares => match never {},
            }
        }
    }

    /// Sucht den PC und arbeitet über ihn. Endet, wenn dieses Gerät den Hauptserver
    /// erreicht und nicht gerade mit dem PC verbunden ist. Endet auch, wenn der PC
    /// nicht mehr zum Hauptserver weiterreicht.
    ///
    /// `joined` nennt nach jeder Annahme die Adresse des PCs.
    async fn visit(
        &self,
        lan: &Lan,
        pass: &SignedPass,
        servers: &[PublicKey],
        main: &mut MainServer,
        joined: &watch::Sender<Option<SocketAddr>>,
    ) {
        // Einmal fragt die App von selbst. Danach nur noch, wenn die Person es will.
        let ask = AtomicBool::new(true);
        let mut last = None;
        let mut pause = FIRST_PAUSE;
        let mut was_refused = false;
        loop {
            // Nach einer Ablehnung bleibt der Grund stehen, bis sich etwas ändert.
            if !was_refused {
                self.set(TempServerState::Searching);
            }
            was_refused = false;
            let door = Door {
                pass,
                servers,
                ask: &ask,
                helps: false,
            };
            let reached = tokio::select! {
                reached = self.reach(lan, &door, &mut last, |state| self.set(state)) => reached,
                () = main.until_contact() => return,
            };
            match reached {
                Reached::Connected(entered, address) => {
                    if entered.is_gateway {
                        self.set(TempServerState::Unused);
                        self.follow(lan, entered, &door, address).await;
                        // Über den PC kam vielleicht ein neuer Ausweis. Springt der PC jetzt
                        // ein, muss das Gerät den zeigen und doch noch anfragen.
                        return;
                    } else {
                        self.set(TempServerState::Connected);
                        joined.send_replace(last);
                        // Bleibt auch, wenn dieses Gerät den Hauptserver wieder erreicht.
                        // Der PC beendet die Verbindung, sobald er ihn selbst erreicht.
                        self.follow(lan, entered, &door, address).await;
                    }
                    pause = FIRST_PAUSE;
                }
                Reached::Refused(reason) => {
                    self.shares.refused();
                    self.set(TempServerState::Refused(format!("{reason}.")));
                    was_refused = true;
                    tokio::select! {
                        // Vielleicht hat er inzwischen Internet und reicht weiter. Dann
                        // braucht es keine Annahme.
                        () = sleep(LONGEST_PAUSE) => {}
                        () = self.ask.notified() => {
                            ask.store(true, Ordering::Relaxed);
                            was_refused = false;
                        }
                        () = main.until_contact() => return,
                    }
                }
                Reached::Nobody => {
                    tokio::select! {
                        () = sleep(pause) => {}
                        () = self.ask.notified() => ask.store(true, Ordering::Relaxed),
                        () = main.until_contact() => return,
                    }
                    pause = (pause * 2).min(LONGEST_PAUSE);
                }
            }
        }
    }

    /// Teilt Dateien über den PC, auf einer eigenen Verbindung neben dem Abgleich.
    /// `joined` meldet, wann dieses Gerät angenommen ist.
    ///
    /// Wechselt die Adresse des PCs, sucht das Gerät ihn hier selbst wieder. Dann
    /// steht der neue Code schnell da.
    ///
    /// Endet diese Funktion oder der temporäre Server, läuft in `finishing` noch zu Ende,
    /// was gerade jemand lädt.
    async fn share(
        &self,
        lan: &Lan,
        pass: &SignedPass,
        servers: &[PublicKey],
        mut joined: watch::Receiver<Option<SocketAddr>>,
        finishing: &mut JoinSet<()>,
    ) {
        loop {
            news(&mut joined).await;
            let mut last = *joined.borrow_and_update();
            let mut pause = FIRST_PAUSE;
            // Lehnt der PC ab, fragt nur der Abgleich neu an. Bis dahin gibt es hier
            // nichts zu tun.
            while let Ok(stream) = self.reach_to_share(lan, pass, servers, &mut last).await {
                if let Some(stream) = stream {
                    let leaving = CancellationToken::new();
                    let _visiting = leaving.clone().drop_guard();
                    let (shares, left) = (self.shares.clone(), leaving.clone());
                    while finishing.try_join_next().is_some() {}
                    finishing.spawn(async move { shares.visit(stream, left).await });
                    leaving.cancelled().await;
                    pause = FIRST_PAUSE;
                }
                tokio::select! {
                    () = sleep(pause) => {}
                    () = news(&mut joined) => last = *joined.borrow_and_update(),
                }
                pause = (pause * 2).min(LONGEST_PAUSE);
            }
        }
    }

    /// `None`, wenn der PC gerade nicht zu erreichen ist, und `Err`, wenn er ablehnt.
    async fn reach_to_share(
        &self,
        lan: &Lan,
        pass: &SignedPass,
        servers: &[PublicKey],
        last: &mut Option<SocketAddr>,
    ) -> Result<Option<PcStream>, JoinFailed> {
        let join = async |address| {
            let joining = join_to_share(address, &self.key, pass, servers, self.now());
            match joining.await {
                Ok(stream) => Ok(Some(stream)),
                Err(JoinFailed::Connect(_) | JoinFailed::Lost(_)) => Ok(None),
                Err(refused) => Err(refused),
            }
        };
        if let Some(address) = *last
            && let Some(stream) = join(address).await?
        {
            return Ok(Some(stream));
        }
        for address in self.find(lan).await {
            if let Some(stream) = join(address).await? {
                *last = Some(address);
                return Ok(Some(stream));
            }
        }
        Ok(None)
    }

    /// Unter welchen Adressen sich der PC meldet.
    async fn find(&self, lan: &Lan) -> Vec<SocketAddr> {
        let network = Arc::clone(&self.network);
        let Some(pc) = PublicKey::from_bytes(&lan.pc.key.0) else {
            return Vec::new();
        };
        let found = spawn_blocking(move || network.find(pc.id())).await;
        // Ohne Netz geht auch die Suche nicht. Dann hilft nur ein neuer Versuch.
        found.ok().and_then(Result::ok).unwrap_or_default()
    }

    /// `last` ist die Adresse, unter der der PC zuletzt seinen Schlüssel bewiesen hat.
    /// `show` erfährt, wie es unterwegs steht.
    async fn reach(
        &self,
        lan: &Lan,
        door: &Door<'_>,
        last: &mut Option<SocketAddr>,
        mut show: impl FnMut(TempServerState),
    ) -> Reached {
        if let Some(address) = *last {
            match self.join(address, door, &mut show).await {
                Reached::Nobody => *last = None,
                reached => return reached,
            }
        }
        for address in self.find(lan).await {
            match self.join(address, door, &mut show).await {
                // Dort antwortet niemand oder jemand mit falschem Schlüssel.
                Reached::Nobody => {}
                reached => {
                    *last = Some(address);
                    return reached;
                }
            }
        }
        Reached::Nobody
    }

    async fn join(
        &self,
        address: SocketAddr,
        door: &Door<'_>,
        show: &mut impl FnMut(TempServerState),
    ) -> Reached {
        let Door {
            pass,
            servers,
            ask,
            helps,
        } = *door;
        let waiting = || {
            // Der PC merkt sich die Anfrage. Noch eine nach einer Ablehnung wäre
            // lästig.
            ask.store(false, Ordering::Relaxed);
            show(TempServerState::Waiting);
        };
        let wants_in = ask.load(Ordering::Relaxed);
        let errand = if helps {
            Errand::Help { ask: wants_in }
        } else {
            Errand::Sync { ask: wants_in }
        };
        let joined = join(
            address,
            &self.key,
            pass,
            servers,
            self.now(),
            errand,
            waiting,
        );
        match joined.await {
            Ok(joined) => {
                ask.store(false, Ordering::Relaxed);
                Reached::Connected(Box::new(joined), address)
            }
            Err(JoinFailed::Connect(_)) => Reached::Nobody,
            Err(JoinFailed::Lost(_)) => {
                show(TempServerState::Searching);
                Reached::Nobody
            }
            Err(error) => {
                ask.store(false, Ordering::Relaxed);
                Reached::Refused(error)
            }
        }
    }

    /// Arbeitet über den PC, bis die Verbindung endet, und leitet dabei weiter, wenn die
    /// Person es erlaubt.
    ///
    /// Reicht der PC nur zum Hauptserver weiter, endet das auch, sobald dieses Gerät ihn
    /// wieder verlässlich selbst erreicht.
    async fn follow(&self, lan: &Lan, joined: Box<Joined>, door: &Door<'_>, address: SocketAddr) {
        let Joined { stream, is_gateway } = *joined;
        let to_pc = door.to_pc(self, address, is_gateway);
        let lan = if is_gateway {
            lan.clone().without_projects()
        } else {
            lan.clone()
        };
        self.forget_old_answer();
        let at_pc = AtPc { runner: self };
        self.set_nearness(Nearness::Connected);
        let (reports, outgoing) = mpsc::channel(TALK_AHEAD);
        // Beides läuft in derselben Aufgabe. Wartete sie hier auf Platz, ginge auch nichts
        // mehr hinaus.
        let mut unsent = Unsent::default();
        let (incoming, mut orders) = mpsc::channel(TALK_AHEAD);
        let talk = BridgeTalk { outgoing, incoming };
        let mut main_server = self.main_server.clone();
        let mut helping = self.helping.subscribe();
        let mut reaches_server = false;
        let mut direct_since = None;
        // Was der PC zuletzt gehört hat. `None`, solange er keine Brücke kennt.
        let mut told = None;
        // Kennt der PC Tempshares über die Brücke? Dann was er zuletzt gehört hat.
        let mut wishes = None;
        let mut answers = Vec::new();
        let mut look_at_traffic = interval(SHOW_TRAFFIC_EVERY);
        look_at_traffic.set_missed_tick_behavior(MissedTickBehavior::Delay);
        // Endet diese Funktion, enden damit auch alle Leitungen.
        let mut carrying = JoinSet::new();
        let status = watch::Sender::new(LanStatus::default());
        let mut changes = status.subscribe();
        let mut revision = 0;
        let mut following = std::pin::pin!(lan.follow(stream, self.account, &status, talk));
        loop {
            {
                let status = main_server.borrow_and_update();
                // Ob der Versuch klappt, zeigt sich erst danach.
                if !matches!(status.link, Link::Connecting) {
                    reaches_server = is_direct(&status);
                }
            }
            if reaches_server {
                direct_since.get_or_insert_with(Instant::now);
            } else {
                direct_since = None;
            }
            let leave_at = direct_since
                .filter(|_| is_gateway)
                .map(|since| since + self.times.back);
            let (may_carry, new_answers) = {
                let helping = helping.borrow_and_update();
                (helping.allowed == Some(true), helping.answers())
            };
            if answers != new_answers {
                unsent.answers = Some(new_answers.clone());
                answers = new_answers;
            }
            let is_ready = reaches_server && may_carry;
            if told.is_some_and(|told| told != is_ready) {
                unsent.is_ready = Some(is_ready);
                told = Some(is_ready);
                if !is_ready {
                    carrying.abort_all();
                }
            }
            tokio::select! {
                _ = &mut following => return,
                Ok(place) = reports.reserve(), if !unsent.is_empty() => {
                    if let Some(report) = unsent.next() {
                        place.send(report);
                    }
                }
                _ = look_at_traffic.tick() => {
                    let bytes = self.traffic.file_bytes();
                    self.helping.send_if_modified(|helping| {
                        let is_new = helping.file_bytes != bytes;
                        helping.file_bytes = bytes;
                        is_new
                    });
                }
                new = self.shares.wishes_changed(wishes.as_deref().unwrap_or_default()),
                    if wishes.is_some() =>
                {
                    unsent.wishes = Some(new.clone());
                    wishes = Some(new);
                }
                () = sleep_until(leave_at.unwrap_or_else(Instant::now)), if leave_at.is_some() => return,
                () = news(&mut main_server) => {}
                () = news(&mut helping) => {}
                Some(order) = orders.recv() => match order {
                    BridgeOrder::Through(name) => {
                        // Die erste Nachricht zeigt, dass er Meldungen versteht.
                        told.get_or_insert(false);
                        at_pc.set_way(name, || Arc::new(to_pc.clone()));
                    }
                    BridgeOrder::Online { through, answers } => {
                        wishes.get_or_insert_default();
                        at_pc.set_online(through, answers, || Arc::new(ToShare(to_pc.clone())));
                    }
                    BridgeOrder::SmallFiles(can_go) => {
                        at_pc.set_small_files(can_go, || Arc::new(ForFiles(to_pc.clone())));
                    }
                    BridgeOrder::Wishes(new) => {
                        self.helping.send_modify(|helping| helping.set_wishes(new));
                        // Er hat vielleicht vergessen, was die Person schon gesagt hat.
                        answers.clear();
                    }
                    order @ (BridgeOrder::Open { tunnel, .. }
                    | BridgeOrder::OpenToShare { tunnel, .. }
                    | BridgeOrder::OpenForFiles { tunnel, .. }) => {
                        let carry = self.carry(to_pc.clone(), order);
                        carry_or_refuse(&mut carrying, &reports, tunnel, is_ready, carry);
                    }
                },
                Some(_) = carrying.join_next() => {}
                () = news(&mut changes) => {
                    let new = changes.borrow_and_update().revision;
                    if new != revision {
                        revision = new;
                        (self.on_change)(true);
                    }
                }
            }
        }
    }

    /// Führt einen Auftrag der Brücke aus, bis die Leitung endet oder die Person ihn nicht
    /// mehr erlaubt. Liefert, ob es überhaupt ging.
    fn carry(&self, to_pc: ToPc, order: BridgeOrder) -> impl Future<Output = bool> + Send + use<> {
        let direct = self.network.way();
        let traffic = Arc::clone(&self.traffic);
        let mut helping = self.helping.subscribe();
        async move {
            let (tunnel, server, cargo, device) = match order {
                BridgeOrder::Open { tunnel, server } => (tunnel, server, Cargo::Sync, None),
                BridgeOrder::OpenForFiles { tunnel, server } => {
                    (tunnel, server, Cargo::SmallFiles, None)
                }
                BridgeOrder::OpenToShare {
                    tunnel,
                    server,
                    device,
                } => (tunnel, server, Cargo::Shares, Some(device)),
                _ => return false,
            };
            let is_allowed =
                |helping: &Helping| device.is_none_or(|device| helping.online.allows(device));
            if !is_allowed(&helping.borrow()) {
                return false;
            }
            tokio::select! {
                is_done = to_pc.carry(&*direct, tunnel, &server, cargo, &traffic) => is_done,
                _ = helping.wait_for(|now| !is_allowed(now)) => false,
            }
        }
    }

    fn now(&self) -> WallTime {
        corrected_time(&self.main_server)
    }

    fn set(&self, status: TempServerState) {
        let is_new = self.status.send_if_modified(|current| {
            let is_new = *current != status;
            *current = status;
            is_new
        });
        if is_new {
            (self.on_change)(false);
        }
    }
}

/// Meldungen an den PC, für die noch kein Platz war. Von jeder Art zählt nur die neueste,
/// damit sich nichts anstaut, wenn er sie nicht abholt.
#[derive(Default)]
struct Unsent {
    is_ready: Option<bool>,
    wishes: Option<Vec<Wish>>,
    answers: Option<Vec<WishAnswer>>,
}

impl Unsent {
    fn is_empty(&self) -> bool {
        self.is_ready.is_none() && self.wishes.is_none() && self.answers.is_none()
    }

    /// Antworten zuletzt, denn der PC nimmt sie nur von einer Brücke an, die bereit ist.
    fn next(&mut self) -> Option<BridgeReport> {
        let is_ready = self.is_ready.take().map(BridgeReport::Ready);
        is_ready
            .or_else(|| self.wishes.take().map(BridgeReport::Wishes))
            .or_else(|| self.answers.take().map(BridgeReport::Answers))
    }
}

/// Führt `carry` nebenher aus, wenn dieses Gerät bereit ist und noch Platz hat. `carry`
/// liefert, ob es geklappt hat.
fn carry_or_refuse(
    carrying: &mut JoinSet<()>,
    reports: &mpsc::Sender<BridgeReport>,
    tunnel: TunnelId,
    is_ready: bool,
    carry: impl Future<Output = bool> + Send + 'static,
) {
    let failed = BridgeReport::Failed(tunnel);
    if carrying.len() >= MAX_CARRIED {
        // Holt der PC die Meldungen nicht ab, verfällt diese. Er wartet auf eine Leitung
        // ohnehin nur kurz.
        let _ = reports.try_send(failed);
        return;
    }
    let reports = reports.clone();
    carrying.spawn(async move {
        if !is_ready || !carry.await {
            let _ = reports.send(failed).await;
        }
    });
}

/// Womit sich dieses Gerät am PC ausweist.
struct Door<'a> {
    pass: &'a SignedPass,
    servers: &'a [PublicKey],
    ask: &'a AtomicBool,
    /// Dieses Gerät erreicht selbst einen Hauptserver.
    helps: bool,
}

impl Door<'_> {
    fn to_pc(&self, runner: &Runner, address: SocketAddr, is_gateway: bool) -> ToPc {
        ToPc {
            address,
            key: runner.key.clone(),
            pass: self.pass.clone(),
            servers: self.servers.to_vec(),
            main_server: runner.main_server.clone(),
            is_gateway,
        }
    }
}

/// Bedient am PC eine Verbindung bis zu ihrem Ende. Warum sie endet, ist egal, denn
/// das Gerät kommt wieder.
async fn serve(guest: Guest, lan: Lan, revision: Arc<watch::Sender<u64>>, bridge: PcBridge) {
    let Guest {
        device,
        pass,
        version,
        purpose,
        stream,
        ..
    } = guest;
    match purpose {
        // Ältere Geräte brechen bei Nachrichten ab, die sie nicht kennen.
        Purpose::Sync if version < 2 => {
            lan.serve(stream, &pass, &revision, BridgeTalk::none())
                .await;
        }
        Purpose::Sync | Purpose::Help => {
            let (orders, outgoing) = mpsc::channel(TALK_AHEAD);
            let (incoming, reports) = mpsc::channel(TALK_AHEAD);
            let talk = BridgeTalk { outgoing, incoming };
            let name = pass.name.as_str().to_owned();
            tokio::select! {
                _ = lan.serve(stream, &pass, &revision, talk) => {}
                () = bridge.attend(device, name, version, orders, reports) => {}
            }
        }
        Purpose::Reach(server) => bridge.reach(device, &server, stream).await,
        Purpose::ReachToShare(server) => bridge.reach_to_share(device, &server, stream).await,
        Purpose::ReachForFiles(server) => bridge.reach_for_files(device, &server, stream).await,
        Purpose::Carry(tunnel) => bridge.deliver(device, tunnel, stream),
        // Das Teilen läuft schon vorher eigene Wege, und Unbekanntes lehnt der Beitritt ab.
        Purpose::TempShare | Purpose::Unknown => {}
    }
}

/// Erreicht das Gerät selbst einen Hauptserver?
fn is_direct(status: &Status) -> bool {
    matches!(status.link, Link::Online) && !status.is_detour
}

/// Möglichst nach der Uhr des Hauptservers, so wie bei neuen Änderungen.
pub fn corrected_time(main_server: &watch::Receiver<Status>) -> WallTime {
    main_server.borrow().correct(local_time())
}

/// Wartet kurz, oder bis der Hauptserver wieder da ist.
async fn pause(main: &mut MainServer) {
    tokio::select! {
        () = sleep(NEXT_TRY) => {}
        () = main.until_contact() => {}
    }
}

/// Das Abmelden im Netz wartet auf eine Antwort. Das darf hier nichts aufhalten.
struct Quietly(Box<dyn Send>);

impl Drop for Quietly {
    fn drop(&mut self) {
        let announced = std::mem::replace(&mut self.0, Box::new(()));
        std::thread::spawn(move || drop(announced));
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use ep_sync::Fault;
    use tempfile::TempDir;

    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    fn status(link: Link) -> Status {
        Status {
            link,
            address: "https://planer.example.com".to_owned(),
            servers: Vec::new(),
            is_provisional: false,
            is_detour: false,
            is_sync_only: false,
            on_second: BTreeSet::new(),
            clock: None,
            revision: 0,
        }
    }

    fn lost() -> Link {
        Link::Offline(Arc::new(Problem::Lost))
    }

    /// Ändert sich nichts, vergeht hier keine echte Zeit.
    async fn switches_within(main: &mut MainServer, running: bool, time: Duration) -> bool {
        timeout(time, main.until_switch(running)).await.is_ok()
    }

    #[tokio::test(start_paused = true)]
    async fn pc_takes_over_after_30_seconds_without_the_main_server() {
        let (sender, receiver) = watch::channel(status(Link::Connecting));
        let mut main = MainServer::new(receiver, SwitchTimes::default());
        assert!(!switches_within(&mut main, false, 29 * SECOND).await);
        // Weitere Versuche ändern nichts daran, dass er weg ist.
        for link in [lost(), Link::Connecting, lost()] {
            sender.send_replace(status(link));
        }
        assert!(switches_within(&mut main, false, 2 * SECOND).await);
    }

    #[tokio::test(start_paused = true)]
    async fn short_interruptions_change_nothing() {
        let (sender, receiver) = watch::channel(status(Link::Online));
        let mut main = MainServer::new(receiver, SwitchTimes::default());
        for _ in 0..10 {
            assert!(!switches_within(&mut main, false, 100 * SECOND).await);
            sender.send_replace(status(lost()));
            assert!(!switches_within(&mut main, false, 29 * SECOND).await);
            sender.send_replace(status(Link::Connecting));
            sender.send_replace(status(Link::Online));
        }
        // Zurück geht es erst nach 60 Sekunden am Stück.
        for _ in 0..3 {
            assert!(!switches_within(&mut main, true, 59 * SECOND).await);
            sender.send_replace(status(lost()));
            assert!(!switches_within(&mut main, true, 100 * SECOND).await);
            sender.send_replace(status(Link::Online));
        }
        assert!(switches_within(&mut main, true, 61 * SECOND).await);
    }

    #[tokio::test(start_paused = true)]
    async fn server_that_refuses_this_device_is_not_gone() {
        let problems = [
            Problem::NotSignedIn,
            Problem::OtherServer,
            Problem::Fault(Fault::Internal),
        ];
        for problem in problems {
            let (sender, receiver) = watch::channel(status(Link::Connecting));
            let mut main = MainServer::new(receiver, SwitchTimes::default());
            sender.send_replace(status(Link::Stopped(Arc::new(problem))));
            // Danach meldet sich der Abgleich nicht mehr.
            drop(sender);
            assert!(!switches_within(&mut main, false, 1_000 * SECOND).await);
            assert!(switches_within(&mut main, true, 61 * SECOND).await);
        }
    }

    #[test]
    fn only_the_newest_report_of_each_kind_waits() {
        let answer = |allowed| WishAnswer {
            id: Id::from_u128(1),
            allowed,
        };
        let mut unsent = Unsent::default();
        assert!(unsent.is_empty() && unsent.next().is_none());
        for allowed in [true, false] {
            unsent.answers = Some(vec![answer(allowed)]);
            unsent.wishes = Some(Vec::new());
            unsent.is_ready = Some(allowed);
        }
        let sent: Vec<_> = std::iter::from_fn(|| unsent.next()).collect();
        let expected = [
            BridgeReport::Ready(false),
            BridgeReport::Wishes(Vec::new()),
            BridgeReport::Answers(vec![answer(false)]),
        ];
        assert_eq!(sent, expected);
        assert!(unsent.is_empty());
    }

    #[tokio::test]
    async fn refusing_lines_never_piles_up() {
        let tunnel = TunnelId::new(Id::from_u128(1));
        // Der PC holt keine Meldungen ab.
        let (reports, mut outgoing) = mpsc::channel(1);
        let mut carrying = JoinSet::new();
        for number in 0..1000 {
            let is_ready = number % 2 == 0;
            carry_or_refuse(&mut carrying, &reports, tunnel, is_ready, async { false });
        }
        assert_eq!(carrying.len(), MAX_CARRIED);
        // Sobald er sie wieder abholt, kommt jede wartende an, und es ist wieder Platz.
        for _ in 0..=MAX_CARRIED {
            assert_eq!(outgoing.recv().await, Some(BridgeReport::Failed(tunnel)));
        }
        while carrying.join_next().await.is_some() {}
    }

    #[test]
    fn person_is_only_asked_when_someone_needs_this_device() {
        let main_server = status(Link::Online);
        let state = |pc, is_neighbour_needed, allowed| {
            let helping = Helping {
                pc,
                is_neighbour_needed,
                allowed,
                ..Helping::default()
            };
            helping.state(&main_server)
        };
        let answers = [None, Some(false), Some(true)];
        for answer in answers {
            let nobody = state(Nearness::Unknown, false, answer);
            assert_eq!(nobody, BridgeState::Unused);
        }
        assert_eq!(
            answers.map(|answer| state(Nearness::Unknown, true, answer)),
            [
                BridgeState::Offered,
                BridgeState::Declined,
                BridgeState::Active
            ]
        );
        // Ist der PC da, muss dort erst jemand zustimmen.
        let at_pc = state(Nearness::Seen, true, Some(true));
        assert_eq!(at_pc, BridgeState::Waiting);
    }

    #[test]
    fn decisions_survive_a_restart_and_damage_only_asks_again() {
        let folder = TempDir::new().unwrap();
        let file = folder.path().join("geraete.json");
        let devices = [
            (1, JoinState::Requested),
            (2, JoinState::Accepted),
            (3, JoinState::Rejected),
            (4, JoinState::Blocked),
        ]
        .map(|(number, state)| JoiningDevice {
            device: Id::from_u128(number),
            account: Id::from_u128(9),
            name: AccountName::new("Alex").unwrap(),
            state,
        });
        let desk = Desk {
            list: JoinDesk::restore(devices.clone()),
            file: Mutex::new(file.clone()),
        };
        desk.save().unwrap();
        assert_eq!(Desk::load(file.clone()).list.devices(), devices);
        fs::write(&file, "[{").unwrap();
        assert_eq!(Desk::load(file).list.devices(), []);
    }
}
