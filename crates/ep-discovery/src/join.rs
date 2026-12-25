//! Die Seite des Geräts: prüft den PC und tritt bei.

use std::{error::Error, fmt, io, net::SocketAddr, time::Duration};

use ep_core::{DevicePass, PassRejected, WallTime};
use ep_sync::{
    DeviceCard, PassError, PublicKey, SecretKey, SignedPass, frame,
    join::{
        Answer, CHAT_FILES_VERSION, DIRECT_FILES_VERSION, FILE_CHANGES_VERSION, FILES_VERSION,
        Hello, LIBRARIES_VERSION, MAX_MESSAGE, Purpose, SHARE_VERSIONS, VERSIONS,
    },
};
use tokio::{net::TcpStream, time::timeout};
use tokio_rustls::client::TlsStream;

use crate::{CheckError, Identity, IdentityError, host::WAITING_EVERY, link};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// Hört das Gerät so lange nichts, ist die Verbindung abgerissen.
const SILENCE: Duration = Duration::from_secs(3 * WAITING_EVERY.as_secs());

/// Die Verbindung zum temporären Server nach dem Beitritt.
pub type PcStream = TlsStream<TcpStream>;

/// Eine Verbindung nach dem Beitritt.
#[derive(Debug)]
pub struct Joined {
    pub stream: PcStream,
    /// Der PC reicht nur zum Hauptserver weiter, siehe [`crate::Host::as_gateway`].
    pub is_gateway: bool,
    /// Auf diese Version haben sich beide geeinigt, siehe [`ep_sync::join::VERSIONS`].
    pub version: u32,
}

/// Was das Gerät beim temporären Server will.
#[derive(Clone, Debug)]
pub enum Errand {
    /// `ask` sagt, ob die Person beitreten möchte. Beim Wiederverbinden ohne ihr Zutun
    /// gehört hier `false` hin, sonst fragt ein abgelehntes Gerät endlos weiter.
    Sync { ask: bool },
    /// Wie `Sync`, aber dieses Gerät erreicht selbst einen Hauptserver und möchte andere
    /// weiterleiten. Braucht der PC das nicht, lehnt er mit [`Answer::NotNeeded`] ab.
    Help { ask: bool },
    /// Eine weitere Verbindung für die Brücke. Dafür ist das Gerät schon angenommen.
    Bridge(Purpose),
}

/// Tritt dem temporären Server unter `address` bei. Endet erst, wenn dort der lokale
/// Admin entschieden hat. Abbrechen ist jederzeit möglich, die Anfrage bleibt dann
/// beim PC stehen.
///
/// - `pass` ist der eigene Ausweis, unterschrieben von einem der `main_servers`. Er
///   nennt den PC, und nur diesem zeigt ihn das Gerät.
/// - `errand` sagt, wozu die Verbindung dient und ob die Person beitreten möchte.
/// - `waiting` wird aufgerufen, sobald die Anfrage beim lokalen Admin liegt.
pub async fn join(
    address: SocketAddr,
    device: &SecretKey,
    pass: &SignedPass,
    main_servers: &[PublicKey],
    now: WallTime,
    errand: Errand,
    waiting: impl FnOnce(),
) -> Result<Joined, JoinFailed> {
    let (ask, purpose) = match errand {
        Errand::Sync { ask } => (ask, Purpose::Sync),
        Errand::Help { ask } => (ask, Purpose::Help),
        Errand::Bridge(purpose) => (false, purpose),
    };
    let greeting = |pass| Hello {
        versions: VERSIONS.to_vec(),
        pass,
        ask,
        purpose,
    };
    enter(address, device, pass, main_servers, now, greeting, waiting).await
}

/// Öffnet eine weitere Verbindung, über die das Gerät Dateien kurz teilt.
///
/// Das geht nur, solange das Gerät am PC angenommen ist. Eine neue Anfrage entsteht
/// dabei nie.
pub async fn join_to_share(
    address: SocketAddr,
    device: &SecretKey,
    pass: &SignedPass,
    main_servers: &[PublicKey],
    now: WallTime,
) -> Result<PcStream, JoinFailed> {
    let greeting = |pass| Hello {
        versions: SHARE_VERSIONS.to_vec(),
        pass,
        ask: false,
        purpose: Purpose::TempShare,
    };
    let entered = enter(address, device, pass, main_servers, now, greeting, || {}).await;
    entered.map(|joined| joined.stream)
}

/// Öffnet eine weitere Verbindung, über die das Gerät Dateien der Projekte lädt, siehe
/// [`ep_sync::lan_transfer`].
///
/// Wie [`join_to_share`] geht das nur, solange das Gerät am PC angenommen ist.
pub async fn join_for_files(
    address: SocketAddr,
    device: &SecretKey,
    pass: &SignedPass,
    main_servers: &[PublicKey],
    now: WallTime,
) -> Result<PcStream, JoinFailed> {
    let greeting = |pass| Hello {
        versions: vec![
            FILES_VERSION,
            FILE_CHANGES_VERSION,
            CHAT_FILES_VERSION,
            DIRECT_FILES_VERSION,
            LIBRARIES_VERSION,
        ],
        pass,
        ask: false,
        purpose: Purpose::Files,
    };
    let entered = enter(address, device, pass, main_servers, now, greeting, || {}).await;
    entered.map(|joined| joined.stream)
}

/// Verbindet sich mit einem Gerät, das andere zum Hauptserver weiterreicht, aber nicht
/// der festgelegte PC ist, siehe [`crate::Host::as_neighbour`].
///
/// Den eigenen Ausweis sieht es erst, wenn es mit seiner Karte bewiesen hat, dass es zum
/// selben Hauptserver gehört.
pub async fn join_neighbour(
    address: SocketAddr,
    device: &SecretKey,
    pass: &SignedPass,
    main_servers: &[PublicKey],
    now: WallTime,
    purpose: Purpose,
) -> Result<PcStream, JoinFailed> {
    check_own(device, pass, main_servers, now)?;
    let card = pass.card().ok_or(JoinFailed::NoCard)?;
    let identity = Identity::from_secret_key(device).map_err(JoinFailed::Identity)?;
    let hello = Hello {
        versions: SHARE_VERSIONS.to_vec(),
        pass: pass.clone(),
        ask: false,
        purpose,
    };
    let connecting = async {
        let (mut stream, key) = link::connect_to_any(address, &identity)
            .await
            .map_err(JoinFailed::Connect)?;
        frame::write(&mut stream, &card.to_json(), MAX_MESSAGE)
            .await
            .map_err(JoinFailed::Lost)?;
        let shown = frame::read(&mut stream, MAX_MESSAGE)
            .await
            .map_err(JoinFailed::Lost)?;
        let is_genuine = DeviceCard::from_json(&shown)
            .is_ok_and(|shown| shown.is_genuine(key, main_servers, now));
        if is_genuine {
            Ok(stream)
        } else {
            Err(JoinFailed::Connect(CheckError::WrongKey))
        }
    };
    let joined = greet(connecting, hello, || {}).await?;
    Ok(joined.stream)
}

/// Prüft den eigenen Ausweis, bevor ihn jemand anderes sieht.
fn check_own(
    device: &SecretKey,
    pass: &SignedPass,
    main_servers: &[PublicKey],
    now: WallTime,
) -> Result<DevicePass, JoinFailed> {
    let own = pass.open_from(main_servers).map_err(JoinFailed::BadPass)?;
    own.check_holder(device.public().into(), now)
        .map_err(JoinFailed::Pass)?;
    Ok(own)
}

async fn enter(
    address: SocketAddr,
    device: &SecretKey,
    pass: &SignedPass,
    main_servers: &[PublicKey],
    now: WallTime,
    hello: impl FnOnce(SignedPass) -> Hello,
    waiting: impl FnOnce(),
) -> Result<Joined, JoinFailed> {
    let own = check_own(device, pass, main_servers, now)?;
    let pc = own.temp_server.as_ref().map(|pc| pc.key);
    let pc = pc
        .and_then(|key| PublicKey::from_bytes(&key.0))
        .ok_or(JoinFailed::Pass(PassRejected::NotTempServer))?;
    let identity = Identity::from_secret_key(device).map_err(JoinFailed::Identity)?;

    let connecting = async {
        let connected = link::connect(address, &identity, pc).await;
        connected.map_err(JoinFailed::Connect)
    };
    greet(connecting, hello(pass.clone()), waiting).await
}

/// Zeigt dem geprüften Gegenüber den Ausweis und wartet auf dessen Entscheidung.
async fn greet(
    connecting: impl Future<Output = Result<PcStream, JoinFailed>>,
    hello: Hello,
    waiting: impl FnOnce(),
) -> Result<Joined, JoinFailed> {
    let greeting = async {
        let mut stream = connecting.await?;
        frame::write(&mut stream, &hello.to_json(), MAX_MESSAGE)
            .await
            .map_err(JoinFailed::Lost)?;
        Ok(stream)
    };
    let mut stream = timeout(CONNECT_TIMEOUT, greeting)
        .await
        .map_err(|late| JoinFailed::Connect(CheckError::Unreachable(late.into())))??;

    let mut waiting = Some(waiting);
    loop {
        let answer = timeout(SILENCE, frame::read(&mut stream, MAX_MESSAGE))
            .await
            .map_err(|late| JoinFailed::Lost(late.into()))?
            .map_err(JoinFailed::Lost)?;
        let answer = Answer::from_json(&answer)
            .map_err(|error| JoinFailed::Lost(io::Error::other(error)))?;
        match answer {
            Answer::Waiting => {
                if let Some(waiting) = waiting.take() {
                    waiting();
                }
            }
            Answer::Accepted {
                version,
                is_gateway,
            } if hello.versions.contains(&version) => {
                return Ok(Joined {
                    stream,
                    is_gateway,
                    version,
                });
            }
            Answer::Accepted { .. } => return Err(JoinFailed::Refused(Answer::Version)),
            refused => return Err(JoinFailed::Refused(refused)),
        }
    }
}

/// Warum das Gerät nicht beitreten konnte.
#[derive(Debug)]
pub enum JoinFailed {
    /// Der eigene Ausweis ist unbrauchbar. Neue gibt nur der Hauptserver aus.
    BadPass(PassError),
    /// Der eigene Ausweis gilt nicht mehr oder nennt keinen PC.
    Pass(PassRejected),
    /// Der eigene Ausweis ist älter als die Karten. Der nächste hat eine.
    NoCard,
    Identity(IdentityError),
    /// Unter der Adresse antwortet nicht der festgelegte PC.
    Connect(CheckError),
    /// Der PC hat abgelehnt.
    Refused(Answer),
    /// Die Verbindung riss ab, bevor eine Entscheidung kam.
    Lost(io::Error),
}

impl fmt::Display for JoinFailed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BadPass(error) => error.fmt(f),
            Self::Pass(error) => error.fmt(f),
            Self::NoCard => f.write_str(
                "Der Ausweis dieses Geräts ist zu alt. Verbinde es einmal mit dem Hauptserver",
            ),
            Self::Identity(error) => error.fmt(f),
            Self::Connect(error) => write!(f, "Temporärer Server: {error}"),
            Self::Refused(answer) => f.write_str(match answer {
                Answer::Rejected => "Deine Anfrage wurde abgelehnt",
                Answer::Blocked => "Dieses Gerät ist am temporären Server gesperrt",
                Answer::NotAsked => "Bitte frag beim temporären Server neu an",
                Answer::Version => {
                    "App und temporärer Server passen nicht zusammen. Bitte beide aktualisieren"
                }
                Answer::BadPass => {
                    "Der temporäre Server erkennt den Ausweis dieses Geräts nicht an"
                }
                Answer::PassExpired => {
                    "Dieses Gerät war zu lange nicht mit dem Hauptserver verbunden. \
                     Sein Ausweis ist abgelaufen"
                }
                Answer::NotNeeded => "Der temporäre Server braucht dieses Gerät gerade nicht",
                Answer::Waiting | Answer::Accepted { .. } | Answer::Unknown => {
                    "Der temporäre Server hat die Verbindung abgelehnt"
                }
            }),
            Self::Lost(_) => f.write_str("Die Verbindung zum temporären Server ist abgerissen"),
        }
    }
}

impl Error for JoinFailed {}
