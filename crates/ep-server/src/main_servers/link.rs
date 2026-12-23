//! Das Verbinden der Hauptserver, bis beide wissen, mit wem sie reden.
//!
//! Meist verbindet sich Server 1. Nur um eine neue Serverliste mitzuteilen, tut es
//! auch Server 2. In den Nachrichten heißt immer „Server 1“, wer sich verbindet.

use std::{error::Error, fmt, time::Duration};

use ep_core::{Id, RoleChangeError, SignedServerList, Term};
use ep_store::{FileStoreError, Store, StoreError};
use ep_sync::{
    BadSignature, LastKnown, PublicKey, SecretKey,
    peer::{
        ConnectError, FirstMessage, Hex, Lost, PeerFault, PeerHandshake, PeerReceiver, PeerSender,
        SUPPORTED_VERSIONS, SecondFrame, SecondMessage, Side, connect,
    },
};
use tokio::time::timeout;

use super::interim::TakeError;
use crate::{auth::random_bytes, sync::FormerError};

/// So lange darf das Verbinden insgesamt dauern.
const SETUP_TIMEOUT: Duration = Duration::from_secs(30);

/// Server 2 hat sich ausgewiesen und Server 1 erkannt.
pub struct Greeted {
    pub sender: PeerSender,
    pub receiver: PeerReceiver,
    pub other: PublicKey,
    /// Damit verschlüsselt Server 1 Geheimnisse für diese Verbindung.
    pub sealing_key: String,
    pub lists: Vec<SignedServerList>,
    pub last: Option<LastKnown>,
    pub data_state: Option<Id>,
}

/// Woran Server 1 den anderen erkennt.
#[derive(Clone, Copy)]
pub enum Expected<'a> {
    /// Am Schlüssel aus der Serverliste.
    Key(ep_core::PublicKey),
    /// Beim ersten Verbinden daran, dass er den Einmalcode oder das Geheimnis aus
    /// seiner Anfrage kennt.
    Code(&'a [u8]),
    /// Nach einem Backup an seinen Serverlisten. Die prüft der Aufrufer, bevor er
    /// ihm etwas schickt.
    Lists,
}

/// Verbindet sich und prüft den anderen Server. Vorher bekommt er nichts außer
/// dem öffentlichen Schlüssel dieses Servers.
pub async fn greet(
    address: &str,
    key: &SecretKey,
    expected: Expected<'_>,
) -> Result<Greeted, LinkError> {
    timeout(SETUP_TIMEOUT, greet_unlimited(address, key, expected))
        .await
        .unwrap_or(Err(LinkError::Lost))
}

async fn greet_unlimited(
    address: &str,
    key: &SecretKey,
    expected: Expected<'_>,
) -> Result<Greeted, LinkError> {
    let (mut sender, mut receiver) = connect(address).await?;
    let first_nonce = random_bytes();
    let hello = FirstMessage::Hello {
        versions: SUPPORTED_VERSIONS.to_vec(),
        schema: Store::SCHEMA_VERSION,
        server: key.public(),
        nonce: Hex(first_nonce),
    };
    sender.send(&hello).await?;
    let SecondMessage::Welcome {
        version,
        server: second,
        nonce,
        sealing_key,
        signature,
    } = receive(&mut receiver).await?
    else {
        return Err(LinkError::Protocol);
    };
    if !SUPPORTED_VERSIONS.contains(&version) {
        return Err(PeerFault::Version.into());
    }
    let handshake = PeerHandshake {
        offered: SUPPORTED_VERSIONS.to_vec(),
        version,
        schema: Store::SCHEMA_VERSION,
        first: key.public(),
        first_nonce,
        second,
        second_nonce: nonce.0,
        sealing_key,
    };
    handshake.verify(Side::Second, &signature)?;
    let code = match expected {
        Expected::Key(known) if known != second.into() => return Err(LinkError::OtherServer),
        Expected::Key(_) | Expected::Lists => None,
        Expected::Code(code) => Some(code),
    };
    let proof = FirstMessage::Proof {
        signature: handshake.sign(Side::First, key),
        code: code.map(|code| handshake.prove_code(Side::First, code)),
    };
    sender.send(&proof).await?;
    let SecondMessage::Ready {
        code: answer,
        lists,
        last,
        data_state,
    } = receive(&mut receiver).await?
    else {
        return Err(LinkError::Protocol);
    };
    if let Some(code) = code {
        let is_right =
            answer.is_some_and(|proof| handshake.verify_code(Side::Second, code, &proof));
        if !is_right {
            return Err(LinkError::OtherServer);
        }
    }
    Ok(Greeted {
        sender,
        receiver,
        other: second,
        sealing_key: handshake.sealing_key,
        lists,
        last,
        data_state,
    })
}

/// Schickt Serverlisten und wartet, bis Server 2 sie gespeichert hat.
pub async fn send_lists(
    sender: &mut PeerSender,
    receiver: &mut PeerReceiver,
    lists: Vec<SignedServerList>,
) -> Result<(), LinkError> {
    sender.send(&FirstMessage::Lists { lists }).await?;
    match timeout(SETUP_TIMEOUT, receive(receiver)).await {
        Ok(Ok(SecondMessage::ListsStored)) => Ok(()),
        Ok(Ok(_)) => Err(LinkError::Protocol),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(LinkError::Lost),
    }
}

/// Die nächste Nachricht. Nennt Server 2 einen Grund zum Trennen, ist das ein
/// Fehler.
async fn receive(receiver: &mut PeerReceiver) -> Result<SecondMessage, LinkError> {
    match receive_frame(receiver).await? {
        SecondFrame::Message(message) => Ok(*message),
        SecondFrame::Part(_) => Err(LinkError::Protocol),
    }
}

/// Wie [`receive`], aber auch für Stücke von Dateien.
pub async fn receive_frame(receiver: &mut PeerReceiver) -> Result<SecondFrame, LinkError> {
    let frame = receiver.receive_frame().await?;
    if let SecondFrame::Message(message) = &frame
        && let SecondMessage::Fault { reason } = **message
    {
        return Err(reason.into());
    }
    Ok(frame)
}

/// Warum Server 1 nicht mit Server 2 verbunden ist.
#[derive(Debug)]
pub enum LinkError {
    Unreachable(ConnectError),
    Lost,
    /// Unter der Adresse antwortet nicht der erwartete Server.
    OtherServer,
    BadSignature,
    Protocol,
    Fault(PeerFault),
    /// Beide haben verschiedene Serverlisten mit derselben Nummer.
    ListConflict(Term),
    /// Server 2 kennt eine neuere Serverliste, die dieser Server nicht von selbst
    /// übernehmen darf.
    NewerList,
    /// Die neuere Liste gibt diesem Server eine andere Rolle.
    Replaced,
    Role(RoleChangeError),
    Store(StoreError),
    Files(FileStoreError),
}

impl fmt::Display for LinkError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unreachable(error) => error.fmt(f),
            Self::Lost => Lost.fmt(f),
            Self::OtherServer => {
                f.write_str("Unter der Adresse von Server 2 antwortet ein anderer Server")
            }
            Self::BadSignature => BadSignature.fmt(f),
            Self::Protocol => f.write_str("Server 2 antwortet unerwartet"),
            Self::Fault(fault) => fault.fmt(f),
            Self::ListConflict(term) => write!(
                f,
                "Beide Server haben verschiedene Serverlisten mit derselben Nummer ({}.{}). \
                 Ein Admin muss entscheiden, welche gilt. Bis dahin wird nichts übertragen",
                term.promotions, term.revision
            ),
            Self::NewerList => f.write_str(
                "Server 2 hat eine neuere Serverliste. Dieser Server ist vielleicht nicht \
                 mehr Server 1. Bis ein Admin das geklärt hat, wird nichts übertragen",
            ),
            Self::Replaced => f.write_str("Die Hauptserver haben ihre Rollen gewechselt"),
            Self::Role(error) => error.fmt(f),
            Self::Store(error) => error.fmt(f),
            Self::Files(error) => error.fmt(f),
        }
    }
}

impl Error for LinkError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Unreachable(error) => error.source(),
            Self::Store(error) => error.source(),
            Self::Files(error) => error.source(),
            _ => None,
        }
    }
}

impl From<ConnectError> for LinkError {
    fn from(error: ConnectError) -> Self {
        Self::Unreachable(error)
    }
}

impl From<Lost> for LinkError {
    fn from(_: Lost) -> Self {
        Self::Lost
    }
}

impl From<BadSignature> for LinkError {
    fn from(_: BadSignature) -> Self {
        Self::BadSignature
    }
}

impl From<PeerFault> for LinkError {
    fn from(fault: PeerFault) -> Self {
        Self::Fault(fault)
    }
}

impl From<RoleChangeError> for LinkError {
    fn from(error: RoleChangeError) -> Self {
        Self::Role(error)
    }
}

impl From<FormerError> for LinkError {
    fn from(error: FormerError) -> Self {
        match error {
            FormerError::NotGenuine => Self::BadSignature,
            FormerError::Store(error) => Self::Store(error),
        }
    }
}

impl From<TakeError> for LinkError {
    fn from(error: TakeError) -> Self {
        match error {
            TakeError::BadSignature => Self::BadSignature,
            TakeError::Store(error) => Self::Store(error),
        }
    }
}

impl From<StoreError> for LinkError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

impl From<FileStoreError> for LinkError {
    fn from(error: FileStoreError) -> Self {
        Self::Files(error)
    }
}
