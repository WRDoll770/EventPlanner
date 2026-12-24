//! Nachrichten zwischen Gerät und Server, als JSON über einen WebSocket.
//!
//! Unbekannte Angaben werden überlesen. Was unterschrieben ist, darf eine neue
//! Version trotzdem nur mit neuer Nummer ändern, sonst passt die Unterschrift
//! nicht mehr.

pub(crate) mod wire;

use std::{error::Error, fmt};

use ep_core::{HiddenBooking, Id, Place, Refusal, Signature, SignedServerList, Term, WallTime};
use serde::{Deserialize, Serialize};

use crate::{EntryDigest, PublicKey, Receipt, RefusalReceipt, SignedEntry, Standing, Withheld};

/// Diese Versionen versteht das Programm, die neueste zuletzt.
///
/// Kommt eine neue dazu, bleibt die vorherige stehen. So lassen sich Server und
/// Apps nacheinander aktualisieren.
pub const SUPPORTED_VERSIONS: &[u32] = &[1];

/// Grenzen, die beide Seiten einhalten. Die Größe zählt als JSON.
pub mod limits {
    /// Ein einzelner Eintrag. Größere lehnt schon das Gerät ab.
    pub const ENTRY: usize = 1024 * 1024;
    /// Ab dieser Größe beginnt eine neue Nachricht.
    pub const BATCH: usize = 1024 * 1024;
    /// Eine ganze Nachricht. Darin haben `BATCH` und ein letzter Eintrag Platz.
    pub const MESSAGE: usize = 4 * 1024 * 1024;
    /// So viele Fragen nach fremden Änderungen dürfen auf einer Verbindung offen sein.
    pub const ASKED: usize = 100_000;
    /// So viele Angaben zu Material in verborgenen Projekten stehen in einer
    /// Nachricht.
    pub const HIDDEN_BOOKINGS: usize = 10_000;
}

/// Wählt die neueste Version, die beide verstehen.
pub fn choose_version(ours: &[u32], theirs: &[u32]) -> Option<u32> {
    ours.iter()
        .filter(|version| theirs.contains(version))
        .max()
        .copied()
}

/// Erste Nachricht des Geräts. Ihre Form bleibt in allen Versionen gleich.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hello {
    pub versions: Vec<u32>,
    pub device: PublicKey,
    pub nonce: [u8; 32],
}

/// Antwort des Servers auf [`Hello`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Welcome {
    pub version: u32,
    pub server: PublicKey,
    pub nonce: [u8; 32],
    /// Bestätigt dieser Server gerade endgültig?
    pub standing: Standing,
    pub term: Term,
    /// Uhrzeit des Servers, siehe [`ep_core::ClockOffset`].
    pub time: WallTime,
    /// Das angemeldete Konto.
    pub account: Id,
    /// Unterschrift über den [`crate::Handshake`].
    pub signature: Signature,
}

/// Beweist, dass das Gerät seinen Schlüssel hat, und sagt, was es schon kennt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    /// Unterschrift über den [`crate::Handshake`].
    pub signature: Signature,
    pub last: Option<LastKnown>,
    /// Kennung des Servers für den Stand, zu dem `last` gehört, siehe
    /// [`DataState`]. Fehlt vor dem ersten Abgleich und bei älteren Geräten.
    pub data_state: Option<Id>,
    /// Nummern der Plätze, zu denen das Gerät nur [`Withheld`] bekommen hat. Fehlt
    /// bei älteren Geräten, die das noch nicht verstehen.
    pub withheld: Option<Vec<u64>>,
    /// Versteht das Gerät `lists` in [`ServerMessage::Ready`]? Nur dann kann es
    /// prüfen, was ein anderer als der Server unterschrieben hat, mit dem es
    /// verbunden ist. Fehlt bei älteren Geräten.
    pub understands_lists: bool,
    /// Versteht das Gerät [`ServerMessage::HiddenBookings`]? Fehlt bei älteren.
    pub understands_hidden_bookings: bool,
}

/// Welchen Stand der Server hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DataState {
    /// Bleibt gleich, bis jemand auf dem Server ein Backup einspielt. An der
    /// letzten Bestätigung allein ließe sich das nicht immer erkennen: Danach
    /// kann dieselbe Nummer wieder demselben Eintrag gehören, obwohl davor einer
    /// fehlt.
    pub id: Id,
    /// Nummer der letzten Bestätigung. Hat das Gerät sie, kennt es alles vom
    /// Server und weiß damit auch, was dort fehlt.
    pub newest: u64,
}

/// Die letzte Bestätigung, die das Gerät gespeichert hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastKnown {
    pub place: Place,
    /// Daran erkennt der Server, ob er wirklich dieselbe Reihenfolge hat. Nach
    /// dem Einspielen eines Backups könnte die Nummer neu vergeben sein.
    pub signature: Signature,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientMessage {
    Hello(Hello),
    Proof(Proof),
    /// Einträge aus dem Postausgang.
    Push(Vec<SignedEntry>),
    /// Frühere Bestätigungen für Einträge, die dem Server seit dem Einspielen
    /// eines Backups fehlen, auch von anderen Geräten. Nur an Server schicken,
    /// die in [`ServerMessage::Ready`] einen [`DataState`] nennen.
    Return(Vec<Receipt>),
    /// Hat der Server diese Änderungen anderer Geräte abgelehnt? Er antwortet mit
    /// [`ServerMessage::Refused`], auch später noch, solange die Verbindung hält.
    /// Zu allem anderen schweigt er. Nur an Server schicken, die in
    /// [`ServerMessage::Ready`] `remembers_refusals` nennen. Höchstens
    /// [`limits::ASKED`] Fragen dürfen auf einer Verbindung offen sein.
    AskRefused(Vec<EntryDigest>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[expect(
    clippy::large_enum_variant,
    reason = "lebt nur kurz und liegt nie in Listen"
)]
pub enum ServerMessage {
    Welcome(Welcome),
    /// Es geht los. Ist `resumed` falsch, kennt der Server den Stand des Geräts
    /// nicht, und beide beginnen von vorn.
    Ready {
        resumed: bool,
        /// Fehlt bei älteren Servern und bei einem, der nur einspringt. Der
        /// zweite kennt nicht alles, was Server 1 bestätigt hat.
        data_state: Option<DataState>,
        /// Alle Serverlisten, die älteste zuerst. Leer, solange es nur einen
        /// Hauptserver gibt, und bei Geräten ohne `understands_lists`.
        lists: Vec<SignedServerList>,
        /// Beantwortet der Server [`ClientMessage::AskRefused`]? Fehlt bei älteren
        /// Servern und bei einem, der nur einspringt.
        remembers_refusals: bool,
    },
    /// Bestätigte Einträge aller Geräte in der Reihenfolge des Hauptservers.
    Confirmed(Vec<Receipt>),
    /// Plätze in dieser Reihenfolge, deren Inhalt die Person nicht oder nicht mehr
    /// sehen darf. Nur an Geräte schicken, die in [`Proof`] `withheld` nennen.
    Withheld(Vec<Withheld>),
    Refused(Vec<RefusalReceipt>),
    /// Welches Material Projekte brauchen, die die Person nicht lesen darf. Es
    /// ersetzt alles, was das Gerät davon wusste. Nur an Geräte schicken, die in
    /// [`Proof`] `understands_hidden_bookings` nennen.
    ///
    /// Unterschrieben ist es nicht, denn es gilt nur auf dieser Verbindung und
    /// niemand reicht es weiter.
    HiddenBookings {
        /// Höchstens [`limits::HIDDEN_BOOKINGS`].
        bookings: Vec<HiddenBooking>,
        /// Folgen noch weitere? Erst mit der letzten Nachricht gilt alles zusammen.
        has_more: bool,
    },
    /// Letzte Nachricht vor dem Trennen. Sie ändert nie etwas am Postausgang.
    Fault(Fault),
}

/// Warum der Server die Verbindung beendet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fault {
    /// Keine gemeinsame Version.
    Version,
    /// Die Anmeldung ist abgelaufen oder wurde beendet.
    NotSignedIn,
    /// Eine Nachricht war unlesbar, zu groß oder kam zur falschen Zeit.
    BadMessage,
    BadSignature,
    /// Ein Eintrag stammt von einem anderen Gerät oder einer anderen Person.
    WrongSender,
    /// Fehler auf dem Server, zum Beispiel ein voller Speicher.
    Internal,
    /// Von einer neueren Version.
    #[serde(other)]
    Unknown,
}

impl fmt::Display for Fault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Version => "App und Server passen nicht zusammen. Bitte beide aktualisieren",
            Self::NotSignedIn => "Bitte melde dich an",
            Self::BadMessage => "Der Server versteht dieses Gerät nicht",
            Self::BadSignature => "Der Server lehnt eine Unterschrift dieses Geräts ab",
            Self::WrongSender => "Ein Eintrag gehört nicht zu diesem Gerät oder Konto",
            Self::Internal => "Auf dem Server ist ein Fehler aufgetreten",
            Self::Unknown => "Der Server hat die Verbindung beendet",
        })
    }
}

impl Error for Fault {}

/// Die Nachricht ist kein gültiges JSON dieser Form.
#[derive(Debug)]
pub struct Unreadable(pub(crate) serde_json::Error);

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Die Nachricht ist nicht lesbar")
    }
}

impl Error for Unreadable {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.0)
    }
}

impl ClientMessage {
    pub fn to_json(&self) -> String {
        to_json(&wire::ClientMessage::from(self))
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        let message: wire::ClientMessage = serde_json::from_str(text).map_err(Unreadable)?;
        Ok(message.into())
    }
}

impl ServerMessage {
    pub fn to_json(&self) -> String {
        to_json(&wire::ServerMessage::from(self))
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        let message: wire::ServerMessage = serde_json::from_str(text).map_err(Unreadable)?;
        Ok(message.into())
    }
}

impl SignedEntry {
    /// Größe in einer Nachricht, zum Vergleich mit [`limits`].
    pub fn json_size(&self) -> usize {
        to_json(&wire::SignedEntry::from(self)).len()
    }
}

/// Name einer Ablehnung in Nachrichten. Er wird auch unterschrieben.
pub(crate) fn refusal_name(refusal: Refusal) -> &'static str {
    wire::refusal_name(refusal)
}

impl Receipt {
    pub fn json_size(&self) -> usize {
        to_json(&wire::Receipt::from(self)).len()
    }
}

/// Als Text, wie ihn Website und Desktop-App speichern und austauschen.
pub fn hidden_bookings_to_json(bookings: &[HiddenBooking]) -> String {
    let texts: Vec<_> = bookings.iter().map(wire::BookingText::from).collect();
    to_json(&texts)
}

/// Umkehrung von [`hidden_bookings_to_json`].
pub fn hidden_bookings_from_json(text: &str) -> Result<Vec<HiddenBooking>, Unreadable> {
    let texts: Vec<wire::BookingText> = serde_json::from_str(text).map_err(Unreadable)?;
    Ok(texts.into_iter().map(Into::into).collect())
}

pub(crate) fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string(value).expect("die Nachrichten bestehen nur aus darstellbaren Werten")
}

#[cfg(test)]
mod tests;
