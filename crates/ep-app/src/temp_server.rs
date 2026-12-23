//! Arbeiten ohne Hauptserver: Der festgelegte PC springt ein, alle anderen Apps
//! suchen ihn im lokalen Netz und gleichen über ihn ab.
//!
//! Der Abgleich mit dem Hauptserver läuft daneben unverändert weiter. Er versucht es
//! immer wieder und schickt nach der Rückkehr alles Eigene selbst. Siehe
//! `docs/TEMPORAERER-SERVER.md`.

use std::{
    fs,
    net::{Ipv4Addr, SocketAddr},
    path::PathBuf,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use ep_core::{
    AccountName, Contact, Id, JoinState, SwitchTimes, WallTime, temporary_server_should_run,
};
use ep_discovery::{
    Host, Identity, JoinDesk, JoinFailed, JoiningDevice, PcStream, join, join_to_share,
};
use ep_json::{DeviceDecision, LanWebsite, LocalDevice, LocalDeviceState, TempServerState};
use ep_store::Store;
use ep_sync::{
    PublicKey, SecretKey, SignedPass,
    client::{
        Link, Problem, Status, TempServerShares,
        lan::{Lan, LanStatus},
        trusted_servers,
    },
    join::Purpose,
};
use serde::{Deserialize, Serialize};
use tokio::{
    sync::{Notify, mpsc, watch},
    task::{JoinHandle, JoinSet, spawn_blocking},
    time::{Instant, sleep, timeout},
};

use crate::{
    AppError, LocalNetwork, WebFiles,
    guest_shares::GuestShares,
    lan_website::{self, Room},
    saved::write_private,
    workspace::local_time,
};

/// Pausen zwischen zwei Suchen. Sie werden länger, weil jemand auch tagelang allein
/// ohne Netz arbeiten kann.
const FIRST_PAUSE: Duration = Duration::from_secs(2);
const LONGEST_PAUSE: Duration = Duration::from_secs(30);
/// So lange wartet die App, wenn sie nicht einspringen oder suchen kann.
const NEXT_TRY: Duration = Duration::from_secs(30);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TempServerOverview {
    pub state: TempServerState,
    /// Über wen der lokale Admin an diesem PC entscheidet oder entschieden hat.
    pub devices: Vec<JoiningDevice>,
    pub website: LanWebsite,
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
    pub times: SwitchTimes,
    /// Bekommen Browser, solange dieser PC der temporäre Server ist.
    pub website: WebFiles,
    /// Was diese App selbst teilt.
    pub shares: TempServerShares,
    /// Was andere Geräte über diesen PC teilen.
    pub guest_shares: GuestShares,
    /// Hier merkt sich der PC die Entscheidungen des lokalen Admins.
    pub file: PathBuf,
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
    task: JoinHandle<()>,
}

impl TempServer {
    pub fn start(setup: Setup) -> Self {
        let desk = Arc::new(Desk::load(setup.file));
        let room = Arc::new(Room::default());
        let ask = Arc::new(Notify::new());
        let (sender, status) = watch::channel(TempServerState::default());
        let runner = Runner {
            store: setup.store,
            key: setup.key,
            account: setup.account,
            main_server: setup.main_server,
            network: setup.network,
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
            task: tokio::spawn(async move {
                tokio::join!(
                    runner.run(),
                    runner.keep_decisions(),
                    runner.report_browsers()
                );
            }),
        }
    }

    pub fn overview(&self) -> TempServerOverview {
        TempServerOverview {
            state: self.status.borrow().clone(),
            devices: self.desk.list.devices(),
            website: self.room.overview(),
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
        let is_reachable = match &self.status.borrow_and_update().link {
            // Ob der Versuch klappt, zeigt sich erst danach.
            Link::Connecting => return,
            Link::Online => true,
            // Wer eine Antwort bekommt, und sei es eine Ablehnung, hat keinen
            // Ausfall. Sonst käme ein gesperrtes Konto über den PC weiter.
            Link::Offline(problem) | Link::Stopped(problem) => {
                !matches!(**problem, Problem::Unreachable(_) | Problem::Lost)
            }
        };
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
        valid_for: Duration,
        may_let_browsers_in: bool,
        may_share: bool,
    },
    /// Es arbeitet über den PC.
    Guest(Lan, SignedPass),
}

/// Wie ein Versuch ausging, den PC zu erreichen.
enum Reached {
    Connected(Box<PcStream>),
    Refused(String),
    Nobody,
}

struct Runner {
    store: Store,
    key: SecretKey,
    account: Id,
    main_server: watch::Receiver<Status>,
    network: Arc<dyn LocalNetwork>,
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
        loop {
            main.until_switch(false).await;
            // Den Ausweis erst jetzt lesen, dann ist es der neueste.
            match self.role().await {
                Ok(Some((
                    servers,
                    Role::Pc {
                        lan,
                        valid_for,
                        may_let_browsers_in,
                        may_share,
                    },
                ))) => {
                    let hosting = self.host(lan, &servers, may_let_browsers_in, may_share);
                    let hosting = timeout(valid_for, hosting);
                    let failure = tokio::select! {
                        ended = hosting => ended.ok(),
                        () = main.until_switch(true) => None,
                    };
                    if let Some(reason) = failure {
                        self.set(TempServerState::Failed(reason));
                        pause(&mut main).await;
                    }
                }
                Ok(Some((servers, Role::Guest(lan, pass)))) => {
                    let joined = watch::Sender::new(None);
                    tokio::select! {
                        () = self.visit(&lan, &pass, &servers, &mut main, &joined) => {}
                        () = self.share(&lan, &pass, &servers, joined.subscribe()) => {}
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

    async fn role(&self) -> Result<Option<(Vec<PublicKey>, Role)>, AppError> {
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
        let Some((pass, pc)) = pass.and_then(|pass| {
            let pc = pass.temp_server.clone()?;
            Some((pass, pc))
        }) else {
            return Ok(None);
        };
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
                valid_for: Duration::from_millis(left),
                may_let_browsers_in: pass.reads_projects(),
                may_share: pass.may_share_temporarily(),
            }
        } else {
            Role::Guest(lan, signed)
        };
        Ok(Some((servers, role)))
    }

    /// Springt als temporärer Server ein. Endet nur mit einem Grund, warum es nicht
    /// geht.
    async fn host(
        &self,
        lan: Lan,
        servers: &[PublicKey],
        may_let_browsers_in: bool,
        may_share: bool,
    ) -> String {
        let identity = match Identity::from_secret_key(&self.key) {
            Ok(identity) => identity,
            Err(error) => return error.to_string(),
        };
        let everywhere = (Ipv4Addr::UNSPECIFIED, 0).into();
        let host = Host::bind(everywhere, &identity, servers, self.desk.list.clone()).await;
        let bound = host.and_then(|host| Ok((host.local_addr()?.port(), host)));
        let (port, host) = match bound {
            Ok(bound) => bound,
            Err(error) => return format!("Der temporäre Server startet nicht: {error}"),
        };
        let network = Arc::clone(&self.network);
        let announced = spawn_blocking(move || network.announce(identity.id(), port).map(Quietly));
        let _announced = match announced.await {
            Ok(Ok(announced)) => announced,
            Ok(Err(error)) => return error.to_string(),
            Err(error) => return error.to_string(),
        };

        let (sender, mut guests) = mpsc::channel(8);
        let revision = Arc::new(watch::Sender::new(0));
        let mut changes = revision.subscribe();
        // Endet diese Funktion, enden damit auch alle Verbindungen.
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
        let mut sharing = std::pin::pin!(self.shares.host(may_share));
        self.set(TempServerState::Hosting);
        loop {
            tokio::select! {
                guest = guests.recv() => {
                    let Some(guest) = guest else {
                        return "Der temporäre Server hat sich unerwartet beendet".to_owned();
                    };
                    if guest.purpose == Purpose::TempShare {
                        let shares = self.guest_shares.clone();
                        running.spawn(async move { shares.serve(guest).await });
                        continue;
                    }
                    let (lan, revision) = (lan.clone(), Arc::clone(&revision));
                    running.spawn(async move {
                        // Warum eine Verbindung endet, ist egal. Das Gerät kommt wieder.
                        let _ = lan.serve(guest.stream, &guest.pass, &revision).await;
                    });
                }
                () = news(&mut changes) => (self.on_change)(true),
                Some(_) = running.join_next() => {}
                never = &mut website, if may_let_browsers_in => match never {},
                never = &mut sharing => match never {},
            }
        }
    }

    /// Sucht den PC und arbeitet über ihn. Endet, wenn dieses Gerät den Hauptserver
    /// erreicht und nicht gerade mit dem PC verbunden ist.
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
        loop {
            self.set(TempServerState::Searching);
            let reached = tokio::select! {
                reached = self.reach(lan, pass, servers, &ask, &mut last) => reached,
                () = main.until_contact() => return,
            };
            match reached {
                Reached::Connected(stream) => {
                    self.set(TempServerState::Connected);
                    joined.send_replace(last);
                    // Bleibt auch, wenn dieses Gerät den Hauptserver wieder erreicht.
                    // Der PC beendet die Verbindung, sobald er ihn selbst erreicht.
                    self.follow(lan, stream).await;
                    pause = FIRST_PAUSE;
                }
                Reached::Refused(reason) => {
                    self.shares.refused();
                    self.set(TempServerState::Refused(reason));
                    tokio::select! {
                        () = self.ask.notified() => ask.store(true, Ordering::Relaxed),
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
    async fn share(
        &self,
        lan: &Lan,
        pass: &SignedPass,
        servers: &[PublicKey],
        mut joined: watch::Receiver<Option<SocketAddr>>,
    ) {
        loop {
            news(&mut joined).await;
            let mut last = *joined.borrow_and_update();
            let mut pause = FIRST_PAUSE;
            // Lehnt der PC ab, fragt nur der Abgleich neu an. Bis dahin gibt es hier
            // nichts zu tun.
            while let Ok(stream) = self.reach_to_share(lan, pass, servers, &mut last).await {
                if let Some(stream) = stream {
                    self.shares.visit(stream).await;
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
    async fn reach(
        &self,
        lan: &Lan,
        pass: &SignedPass,
        servers: &[PublicKey],
        ask: &AtomicBool,
        last: &mut Option<SocketAddr>,
    ) -> Reached {
        if let Some(address) = *last {
            match self.join(address, pass, servers, ask).await {
                Reached::Nobody => *last = None,
                reached => return reached,
            }
        }
        for address in self.find(lan).await {
            match self.join(address, pass, servers, ask).await {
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
        pass: &SignedPass,
        servers: &[PublicKey],
        ask: &AtomicBool,
    ) -> Reached {
        let waiting = || {
            // Der PC merkt sich die Anfrage. Noch eine nach einer Ablehnung wäre
            // lästig.
            ask.store(false, Ordering::Relaxed);
            self.set(TempServerState::Waiting);
        };
        let wants_in = ask.load(Ordering::Relaxed);
        let joined = join(
            address,
            &self.key,
            pass,
            servers,
            self.now(),
            wants_in,
            waiting,
        );
        match joined.await {
            Ok(stream) => {
                ask.store(false, Ordering::Relaxed);
                Reached::Connected(Box::new(stream))
            }
            Err(JoinFailed::Connect(_)) => Reached::Nobody,
            Err(JoinFailed::Lost(_)) => {
                self.set(TempServerState::Searching);
                Reached::Nobody
            }
            Err(error) => {
                ask.store(false, Ordering::Relaxed);
                Reached::Refused(format!("{error}."))
            }
        }
    }

    async fn follow(&self, lan: &Lan, stream: Box<PcStream>) {
        let status = watch::Sender::new(LanStatus::default());
        let mut changes = status.subscribe();
        let mut revision = 0;
        let mut following = std::pin::pin!(lan.follow(stream, self.account, &status));
        loop {
            tokio::select! {
                _ = &mut following => return,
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

/// Möglichst nach der Uhr des Hauptservers, so wie bei neuen Änderungen.
fn corrected_time(main_server: &watch::Receiver<Status>) -> WallTime {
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
