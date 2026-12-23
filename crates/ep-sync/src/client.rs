//! Die Seite des Geräts.

mod address;
mod connection;
pub mod lan;
mod servers;
mod temp_share;

use std::{error::Error, fmt, sync::Arc, time::Duration};

use ep_core::{ClockOffset, WallTime};
use ep_store::{Store, StoreError};
use tokio::{
    sync::{Notify, watch},
    task::JoinHandle,
};
use tracing::{info, warn};

use crate::{BadSignature, Fault, Retry, SecretKey};
use address::Address;
use connection::Connection;

#[cfg(feature = "peer")]
pub(crate) use address::Address as SocketAddress;
pub use address::{BadAddress, normalize_address};
#[cfg(feature = "peer")]
pub(crate) use connection::{SEND_TIMEOUT, SETUP_TIMEOUT, SILENCE_TIMEOUT, Socket, open_socket};
pub use temp_share::{DirectShares, ShareClient, ShareError};

/// Woher das Gerät seine Daten bekommt.
#[derive(Clone)]
pub struct Settings {
    /// Adressen der Hauptserver, zum Beispiel `https://planer.example.com`. Die
    /// erste erreichbare gilt.
    ///
    /// Ohne Verschlüsselung geht es nur zum eigenen Rechner, sonst ließe sich
    /// die Anmeldung mitlesen.
    pub addresses: Vec<String>,
    /// Das Cookie der Anmeldung in der Form `name=wert`.
    pub session: String,
}

/// Wie es um den Abgleich steht.
#[derive(Clone, Debug)]
pub struct Status {
    pub link: Link,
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
        let addresses = settings
            .addresses
            .iter()
            .map(|text| Address::parse(text))
            .collect::<Result<Vec<_>, _>>()?;
        if addresses.is_empty() {
            return Err(BadAddress.into());
        }
        let key = device_key(&store).await?;
        let wake = Arc::new(Notify::new());
        let (sender, status) = watch::channel(Status {
            link: Link::Connecting,
            clock: None,
            revision: 0,
        });
        let runner = Runner {
            store,
            key,
            addresses,
            session: settings.session,
            wake: Arc::clone(&wake),
            status: sender,
        };
        Ok(Self {
            wake,
            status,
            task: tokio::spawn(runner.run()),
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
    addresses: Vec<Address>,
    session: String,
    wake: Arc<Notify>,
    status: watch::Sender<Status>,
}

impl Runner {
    async fn run(self) {
        let mut retry = Retry::default();
        loop {
            self.set_link(Link::Connecting);
            let problem = self.connect_and_sync(&mut retry).await;
            warn!(error = &problem as &dyn Error, "Der Abgleich ist getrennt");
            if problem.needs_person() {
                self.set_link(Link::Stopped(Arc::new(problem)));
                return;
            }
            self.set_link(Link::Offline(Arc::new(problem)));
            let pause = retry.next_pause(u32::from_ne_bytes(random_bytes()));
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = self.wake.notified() => {
                    // Schnelles Tippen soll keine Flut von Versuchen auslösen.
                    tokio::time::sleep(MIN_PAUSE).await;
                }
            }
        }
    }

    /// Versucht alle Adressen der Reihe nach und gleicht über die erste ab, die
    /// antwortet. Kehrt erst zurück, wenn die Verbindung vorbei ist.
    async fn connect_and_sync(&self, retry: &mut Retry) -> Problem {
        let mut last_problem = Problem::Protocol("keine Adresse");
        for address in &self.addresses {
            match Connection::open(self, address).await {
                Ok(connection) => {
                    info!("Der Abgleich ist verbunden");
                    self.set_link(Link::Online);
                    let problem = connection.run().await;
                    // Lehnt der Server das Gerät jedes Mal ab, werden die Pausen
                    // trotz gelungener Verbindung länger.
                    if matches!(problem, Problem::Lost) {
                        retry.reset();
                    }
                    return problem;
                }
                // Mit Server 2 weiterzumachen hilft hier nicht.
                Err(problem) if problem.needs_person() => return problem,
                Err(problem) => last_problem = problem,
            }
        }
        last_problem
    }

    fn set_link(&self, link: Link) {
        self.status.send_modify(|status| status.link = link);
    }

    fn data_changed(&self) {
        self.status.send_modify(|status| status.revision += 1);
    }
}

/// So lange wartet das Gerät mindestens zwischen zwei Versuchen.
const MIN_PAUSE: Duration = Duration::from_millis(500);
