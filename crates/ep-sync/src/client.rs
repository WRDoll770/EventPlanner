//! Die Seite des Geräts.

mod address;
mod connection;
mod dial;
pub mod direct;
pub mod envelope;
pub mod lan;
mod servers;
mod temp_share;
mod way;

use std::{
    collections::BTreeSet,
    error::Error,
    fmt,
    sync::Arc,
    time::{Duration, Instant},
};

use ep_core::{ClockOffset, Connection as Role, Id, SwitchTimes, WallTime};
use ep_store::{Store, StoreError};
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
};
use tracing::{info, warn};

use crate::{BadSignature, Fault, Retry, SecretKey, ServerChoice, Standing};
use address::Address;
use connection::{Connection, is_answering};

#[cfg(feature = "peer")]
pub(crate) use address::Address as SocketAddress;
pub use address::{BadAddress, normalize_address};
#[cfg(feature = "peer")]
pub(crate) use connection::{SEND_TIMEOUT, SETUP_TIMEOUT, SILENCE_TIMEOUT, Socket, open_socket};
pub use servers::trusted_servers;
pub use temp_share::{DirectShares, ShareClient, ShareError, TempServerShares};
pub use way::{Detour, Direct, Line, OnlineWay, Opening, Way, Ways, splice};

/// Woher das Gerät seine Daten bekommt.
#[derive(Clone)]
pub struct Settings {
    /// Bekannte Adressen, zum Beispiel `https://planer.example.com`. Eine genügt.
    ///
    /// Sobald das Gerät eine Serverliste hat, gelten die Adressen daraus. Es beginnt
    /// mit dem Server, dessen Adresse hier zuerst steht.
    ///
    /// Ohne Verschlüsselung geht es nur zum eigenen Rechner, sonst ließe sich
    /// die Anmeldung mitlesen.
    pub addresses: Vec<String>,
    /// Das Cookie der Anmeldung in der Form `name=wert`.
    pub session: String,
    /// Wann das Gerät den Hauptserver wechselt.
    pub times: SwitchTimes,
}

/// Wie es um den Abgleich steht.
#[derive(Clone, Debug)]
pub struct Status {
    pub link: Link,
    /// Mit dieser Adresse arbeitet das Gerät gerade oder versucht es.
    pub address: String,
    /// Adressen beider Hauptserver, zuerst die von Server 1. Leer, solange es
    /// keinen zweiten gibt.
    pub servers: Vec<String>,
    /// Springt am anderen Ende gerade Server 2 ein? Dann ist nichts endgültig.
    pub is_provisional: bool,
    /// Läuft die Verbindung über ein anderes Gerät? Dann erreicht dieses Gerät selbst
    /// keinen Hauptserver.
    pub is_detour: bool,
    /// Geht über den Umweg nur der Abgleich, siehe [`Way::carries_everything`]?
    pub is_sync_only: bool,
    /// Einträge aus dem Postausgang, die Server 2 vorläufig gespeichert hat, siehe
    /// [`Entry::key`](ep_core::Entry::key). Gilt nur, solange die Verbindung zu ihm
    /// steht.
    pub on_second: BTreeSet<Id>,
    /// Abweichung der Uhr des Geräts, gemessen beim letzten Verbinden.
    pub clock: Option<ClockOffset>,
    /// Steigt, sobald der Abgleich etwas im Speicher geändert hat. Dann muss die
    /// App [`Store::snapshot`] und [`Store::refused`] neu laden.
    pub revision: u64,
}

impl Status {
    /// Die Uhrzeit für eine neue Änderung, möglichst nach der Uhr des Servers.
    pub fn correct(&self, local: WallTime) -> WallTime {
        self.clock.map_or(local, |clock| clock.correct(local))
    }
}

#[derive(Clone, Debug)]
pub enum Link {
    Connecting,
    /// Verbunden. Änderungen gehen sofort in beide Richtungen.
    Online,
    /// Getrennt. Der nächste Versuch kommt von selbst.
    Offline(Arc<Problem>),
    /// Getrennt, bis jemand etwas tut, zum Beispiel sich anmeldet.
    Stopped(Arc<Problem>),
}

/// Warum die Verbindung nicht zustande kam oder abgebrochen ist.
#[derive(Debug)]
pub enum Problem {
    /// Kein Netz, der Server ist aus oder die Adresse stimmt nicht.
    Unreachable(Box<dyn Error + Send + Sync>),
    /// Die Verbindung ist abgebrochen oder verstummt.
    Lost,
    NotSignedIn,
    /// Unter der Adresse antwortet ein anderer Server als bisher.
    OtherServer,
    /// Der Server hat eine ältere Rolle als die, die das Gerät schon kennt.
    OutdatedServer,
    /// Der Server hält sich nicht an das Protokoll.
    Protocol(&'static str),
    BadSignature,
    /// Der Server hat die Verbindung mit einem Grund beendet.
    Fault(Fault),
    Storage(StoreError),
}

impl Problem {
    /// Hilft ein neuer Versuch, ohne dass jemand etwas tut?
    fn needs_person(&self) -> bool {
        matches!(
            self,
            Self::NotSignedIn | Self::Fault(Fault::NotSignedIn) | Self::OtherServer
        )
    }
}

impl fmt::Display for Problem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Unreachable(_) => "Der Server ist nicht erreichbar",
            Self::Lost => "Die Verbindung ist abgebrochen",
            Self::NotSignedIn => "Bitte melde dich an",
            Self::OtherServer => {
                "Unter dieser Adresse antwortet ein anderer Server als bisher. \
                 Bitte einen Admin fragen"
            }
            Self::OutdatedServer => {
                "Dieser Server ist nicht mehr der Hauptserver, oder er hat ein altes Backup \
                 eingespielt. Bitte einen Admin fragen"
            }
            Self::Protocol(_) => "Der Server antwortet unerwartet",
            Self::BadSignature => return BadSignature.fmt(f),
            Self::Fault(fault) => return fault.fmt(f),
            Self::Storage(error) => return error.fmt(f),
        })
    }
}

impl Error for Problem {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Unreachable(error) => Some(error.as_ref()),
            Self::Storage(error) => Some(error),
            _ => None,
        }
    }
}

impl From<StoreError> for Problem {
    fn from(error: StoreError) -> Self {
        Self::Storage(error)
    }
}

impl From<BadSignature> for Problem {
    fn from(_: BadSignature) -> Self {
        Self::BadSignature
    }
}

/// Der laufende Abgleich. Er endet, wenn dieser Wert verschwindet.
///
/// Eigene Änderungen speichert die App zuerst mit [`Store::save`] im
/// Postausgang und ruft dann [`SyncClient::wake`] auf. Alles Weitere geschieht von
/// selbst, auch das Wiederverbinden.
#[derive(Debug)]
pub struct SyncClient {
    wake: Arc<Notify>,
    status: watch::Receiver<Status>,
    task: JoinHandle<()>,
}

impl SyncClient {
    /// Beginnt den Abgleich im Hintergrund.
    pub async fn start(store: Store, settings: Settings) -> Result<Self, StartError> {
        Self::start_over(store, settings, Ways::default()).await
    }

    /// Wie [`Self::start`], aber mit einem möglichen Umweg.
    pub async fn start_over(
        store: Store,
        settings: Settings,
        ways: Ways,
    ) -> Result<Self, StartError> {
        for address in &settings.addresses {
            Address::parse(address)?;
        }
        let first = settings.addresses.first().ok_or(BadAddress)?.clone();
        let list = store.server_list().await?;
        let started = Instant::now();
        let choice = ServerChoice::new(
            settings.addresses,
            list.as_ref(),
            settings.times,
            Duration::ZERO,
        );
        let key = device_key(&store).await?;
        let wake = Arc::new(Notify::new());
        let (sender, status) = watch::channel(Status {
            link: Link::Connecting,
            address: choice.addresses().first().unwrap_or(&first).clone(),
            servers: choice.both(),
            is_provisional: false,
            is_detour: false,
            is_sync_only: false,
            on_second: BTreeSet::new(),
            clock: None,
            revision: 0,
        });
        let runner = Runner {
            store,
            key,
            session: settings.session,
            times: settings.times,
            ways,
            started,
            wake: Arc::clone(&wake),
            status: sender,
        };
        Ok(Self {
            wake,
            status,
            task: tokio::spawn(runner.run(choice)),
        })
    }

    /// Es liegt Neues im Postausgang, oder das Netz ist vielleicht zurück. Ist
    /// das Gerät getrennt, versucht es sofort eine neue Verbindung.
    pub fn wake(&self) {
        self.wake.notify_one();
    }

    pub fn status(&self) -> watch::Receiver<Status> {
        self.status.clone()
    }
}

impl Drop for SyncClient {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Der Schlüssel dieses Geräts. Beim ersten Aufruf entsteht er.
///
/// Seine Kennung gehört als Gerät in jede Änderung, die hier entsteht.
pub async fn device_key(store: &Store) -> Result<SecretKey, StoreError> {
    let secret = store.own_secret(random_bytes()).await?;
    Ok(SecretKey::from_bytes(&secret))
}

fn random_bytes<const N: usize>() -> [u8; N] {
    let mut bytes = [0; N];
    // Ohne sicheren Zufall darf kein Schlüssel entstehen.
    getrandom::fill(&mut bytes).expect("das Betriebssystem liefert keinen Zufall");
    bytes
}

/// Der Abgleich konnte nicht beginnen.
#[derive(Debug)]
pub enum StartError {
    Address(BadAddress),
    Store(StoreError),
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Address(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
        }
    }
}

impl Error for StartError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Address(_) => None,
            Self::Store(error) => error.source(),
        }
    }
}

impl From<BadAddress> for StartError {
    fn from(error: BadAddress) -> Self {
        Self::Address(error)
    }
}

impl From<StoreError> for StartError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Was eine Verbindung braucht.
struct Runner {
    store: Store,
    key: SecretKey,
    session: String,
    times: SwitchTimes,
    ways: Ways,
    started: Instant,
    wake: Arc<Notify>,
    status: watch::Sender<Status>,
}

/// Warum eine Verbindung vorbei ist.
enum End {
    Problem(Problem),
    /// Das Gerät nimmt ab jetzt den anderen Hauptserver.
    Switch,
    /// Der Umweg ist nicht mehr nötig.
    NoDetour,
}

impl Runner {
    async fn run(self, mut choice: ServerChoice) {
        let mut retry = Retry::default();
        let mut detour = self.ways.detour.clone();
        loop {
            self.set_link(Link::Connecting);
            let tried = self.now();
            let problem = match self.connect_and_sync(&mut choice, &mut retry).await {
                End::Problem(problem) => problem,
                End::Switch => {
                    self.log_switch(&choice);
                    continue;
                }
                End::NoDetour => {
                    info!("Dieses Gerät erreicht den Hauptserver wieder selbst");
                    continue;
                }
            };
            warn!(error = &problem as &dyn Error, "Der Abgleich ist getrennt");
            // Weist Server 2 das Gerät ab, kann Server 1 es trotzdem kennen: Anmeldungen
            // und Serverlisten kommen erst nach und nach zu Server 2.
            let is_second = choice.current() == Role::Second;
            if problem.needs_person() && !is_second {
                self.set_link(Link::Stopped(Arc::new(problem)));
                return;
            }
            if problem.needs_person() || matches!(problem, Problem::Unreachable(_)) {
                choice.observe(choice.current(), false, tried);
            }
            self.set_link(Link::Offline(Arc::new(problem)));
            self.ask_other(&mut choice).await;
            if choice.choose(self.now()) {
                self.log_switch(&choice);
                retry.reset();
                continue;
            }
            let pause = retry.next_pause(u32::from_ne_bytes(random_bytes()));
            // Nach der Wartezeit soll der Wechsel nicht noch auf die Pause warten.
            let pause = choice
                .until_switch(self.now())
                .map_or(pause, |time| time.min(pause));
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = self.wake.notified() => {
                    // Schnelles Tippen soll keine Flut von Versuchen auslösen.
                    tokio::time::sleep(MIN_PAUSE).await;
                }
                // Vielleicht geht es jetzt über ein anderes Gerät.
                Ok(()) = detour.changed() => {}
            }
        }
    }

    /// Versucht alle Adressen des gewählten Servers der Reihe nach und gleicht über
    /// die erste ab, die antwortet. Kehrt erst zurück, wenn die Verbindung vorbei ist.
    async fn connect_and_sync(&self, choice: &mut ServerChoice, retry: &mut Retry) -> End {
        let mut last_problem = Problem::Protocol("keine Adresse");
        for text in choice.addresses().to_vec() {
            let address = match Address::parse(&text) {
                Ok(address) => address,
                Err(error) => {
                    last_problem = Problem::Unreachable(error.into());
                    continue;
                }
            };
            self.status
                .send_modify(|status| status.address.clone_from(&text));
            match self.connect(&address).await {
                Ok((connection, detour)) => {
                    let is_detour = detour.is_some();
                    info!("Der Abgleich ist verbunden");
                    let list = match self.store.server_list().await {
                        Ok(list) => list,
                        Err(error) => return End::Problem(error.into()),
                    };
                    choice.connected(list.as_ref(), &text, self.now());
                    let is_provisional = connection.standing() == Standing::Provisional;
                    self.status.send_modify(|status| {
                        status.link = Link::Online;
                        status.servers = choice.both();
                        status.is_provisional = is_provisional;
                        status.is_detour = is_detour;
                        status.is_sync_only = detour.is_some_and(|way| !way.carries_everything());
                    });
                    let problem = tokio::select! {
                        problem = connection.run() => problem,
                        end = self.watch(choice, is_detour) => return end,
                    };
                    // Lehnt der Server das Gerät jedes Mal ab, werden die Pausen
                    // trotz gelungener Verbindung länger.
                    if matches!(problem, Problem::Lost) {
                        retry.reset();
                    }
                    return End::Problem(problem);
                }
                // Eine andere Adresse hilft hier nicht.
                Err(problem) if problem.needs_person() => return End::Problem(problem),
                Err(problem) => last_problem = problem,
            }
        }
        End::Problem(last_problem)
    }

    /// Verbindet möglichst direkt, sonst über ein anderes Gerät. Liefert dann auch den
    /// Umweg.
    async fn connect(
        &self,
        address: &Address,
    ) -> Result<(Connection<'_>, Option<Arc<dyn Way>>), Problem> {
        match Connection::open(self, address, &*self.ways.direct).await {
            Ok(connection) => Ok((connection, None)),
            Err(problem @ (Problem::Unreachable(_) | Problem::Lost)) => {
                let Some(detour) = self.detour(address) else {
                    return Err(problem);
                };
                let connection = Connection::open(self, address, &*detour).await?;
                Ok((connection, Some(detour)))
            }
            Err(problem) => Err(problem),
        }
    }

    /// Der Umweg zu dieser Adresse. Unverschlüsselt gibt es keinen, sonst könnte das
    /// andere Gerät mitlesen.
    fn detour(&self, address: &Address) -> Option<Arc<dyn Way>> {
        let detour = self.ways.detour.borrow().clone();
        detour.filter(|_| address.is_encrypted())
    }

    /// Kehrt zurück, sobald es eine bessere Verbindung gibt.
    async fn watch(&self, choice: &mut ServerChoice, is_detour: bool) -> End {
        if is_detour {
            return self.watch_detour(choice).await;
        }
        self.watch_servers(choice).await;
        End::Switch
    }

    /// Kehrt zurück, sobald es ohne den Umweg geht oder darüber zu Server 1.
    ///
    /// Fragt über den Umweg nur selten, denn dort kostet jede Frage Datenvolumen. Reißt
    /// er ab, merkt es die Verbindung selbst.
    async fn watch_detour(&self, choice: &mut ServerChoice) -> End {
        let every = DIRECT_EVERY.min(self.times.back);
        loop {
            tokio::time::sleep(every).await;
            let other = choice.other().map(|(_, address)| address.to_owned());
            for address in choice.addresses().iter().chain(&other) {
                if let Ok(address) = Address::parse(address)
                    && is_answering(&*self.ways.direct, &address).await
                {
                    return End::NoDetour;
                }
            }
            choice.observe(choice.current(), true, self.now());
            if choice.current() == Role::Second {
                self.ask_other(choice).await;
                if choice.choose(self.now()) {
                    return End::Switch;
                }
            }
        }
    }

    /// Kehrt zurück, sobald das Gerät zum anderen Hauptserver wechseln soll.
    ///
    /// Fragt auch den Server, mit dem es verbunden ist. Fällt dessen Rechner einfach
    /// aus, merkte die Verbindung selbst das viel später.
    async fn watch_servers(&self, choice: &mut ServerChoice) {
        if choice.other().is_none() {
            return std::future::pending().await;
        }
        let address = self.status.borrow().address.clone();
        loop {
            tokio::time::sleep(PROBE_EVERY.min(self.times.to_other / 2)).await;
            let asked = self.now();
            let is_answering = self.probe(&address).await;
            choice.observe(choice.current(), is_answering, asked);
            // Zu Server 1 will das Gerät immer zurück. Server 2 ist nur im Notfall
            // wichtig.
            if !is_answering || choice.current() == Role::Second {
                self.ask_other(choice).await;
            }
            if choice.choose(self.now()) {
                return;
            }
        }
    }

    async fn ask_other(&self, choice: &mut ServerChoice) {
        let Some((server, address)) = choice.other() else {
            return;
        };
        let address = address.to_owned();
        let asked = self.now();
        let is_answering = self.probe(&address).await;
        let time = if is_answering { self.now() } else { asked };
        choice.observe(server, is_answering, time);
    }

    async fn probe(&self, address: &str) -> bool {
        match Address::parse(address) {
            Ok(address) => {
                is_answering(&*self.ways.direct, &address).await
                    || match self.detour(&address) {
                        Some(detour) => is_answering(&*detour, &address).await,
                        None => false,
                    }
            }
            Err(_) => false,
        }
    }

    fn log_switch(&self, choice: &ServerChoice) {
        match choice.current() {
            Role::Second => info!("Server 1 antwortet nicht. Dieses Gerät nimmt Server 2"),
            _ => info!("Dieses Gerät nimmt wieder Server 1"),
        }
    }

    /// Zeit seit dem Start, siehe [`ServerChoice`].
    fn now(&self) -> Duration {
        self.started.elapsed()
    }

    /// Nur für alles außer [`Link::Online`].
    fn set_link(&self, link: Link) {
        self.status.send_modify(|status| {
            status.link = link;
            status.is_provisional = false;
            status.is_detour = false;
            status.is_sync_only = false;
            // Ein einspringender Server kann seine Daten verlieren. Nach dem nächsten
            // Verbinden sagt er neu, was er hat.
            status.on_second.clear();
        });
    }

    fn data_changed(&self) {
        self.status.send_modify(|status| status.revision += 1);
    }
}

/// So lange wartet das Gerät mindestens zwischen zwei Versuchen.
const MIN_PAUSE: Duration = Duration::from_millis(500);
/// So oft fragt das Gerät, ob ein Hauptserver noch da ist. Nur nötig, wenn es zwei
/// gibt.
const PROBE_EVERY: Duration = Duration::from_secs(5);
/// So oft versucht es das Gerät über einen Umweg wieder ohne ihn.
const DIRECT_EVERY: Duration = Duration::from_secs(15);
