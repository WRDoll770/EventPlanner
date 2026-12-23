//! Was unterschrieben wird, und von wem.

use ep_core::{Accepted, Confirmation, Entry, Id, Place, Refusal, Signature, Term, WallTime};
use sha2::{Digest, Sha256};

use crate::{
    BadSignature, PublicKey, SecretKey,
    encoding::{Encoder, Purpose},
};

/// Prüfsumme eines Eintrags, wie ihn das Gerät geschrieben hat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct EntryDigest(pub(crate) [u8; 32]);

impl EntryDigest {
    pub fn of(entry: &Entry) -> Self {
        Self(Sha256::digest(entry_bytes(entry)).into())
    }

    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    pub const fn to_bytes(self) -> [u8; 32] {
        self.0
    }
}

fn entry_bytes(entry: &Entry) -> Vec<u8> {
    Encoder::new(Purpose::Entry).entry(entry).finish()
}

/// Ein Eintrag mit der Unterschrift des Geräts, auf dem er entstanden ist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedEntry {
    pub entry: Entry,
    pub signature: Signature,
}

impl SignedEntry {
    pub fn new(entry: Entry, device: &SecretKey) -> Self {
        Self {
            signature: device.sign(&entry_bytes(&entry)),
            entry,
        }
    }

    pub fn verify(&self, device: PublicKey) -> Result<(), BadSignature> {
        device.verify(&entry_bytes(&self.entry), &self.signature)
    }
}

/// Wie sicher etwas gespeichert ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Standing {
    /// Gilt endgültig. Das sagt nur Hauptserver 1.
    Final,
    /// Von einem Server, der nur einspringt. Der Eintrag bleibt im Postausgang.
    Provisional,
}

impl Standing {
    const fn code(self) -> u8 {
        match self {
            Self::Final => 0,
            Self::Provisional => 1,
        }
    }
}

/// Unterschriebene Bestätigung mit der Angabe, ob sie endgültig ist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Receipt {
    pub standing: Standing,
    pub confirmation: Confirmation,
}

impl Receipt {
    /// Unterschreibt für einen angenommenen Eintrag.
    pub fn sign(
        server: &SecretKey,
        standing: Standing,
        accepted: &Accepted,
        device_signature: &Signature,
        place: Place,
    ) -> Signature {
        server.sign(&Self::bytes(standing, accepted, device_signature, place))
    }

    pub fn verify(&self, server: PublicKey) -> Result<(), BadSignature> {
        let Confirmation {
            accepted,
            device_signature,
            place,
            server_signature,
        } = &self.confirmation;
        let bytes = Self::bytes(self.standing, accepted, device_signature, *place);
        server.verify(&bytes, server_signature)
    }

    fn bytes(
        standing: Standing,
        accepted: &Accepted,
        device_signature: &Signature,
        place: Place,
    ) -> Vec<u8> {
        let Accepted {
            entry,
            written_at,
            may_resolve,
        } = accepted;
        Encoder::new(Purpose::Confirmation)
            .byte(standing.code())
            .term(place.term)
            .number(place.number)
            .timestamp(*written_at)
            .byte((*may_resolve).into())
            .signature(device_signature)
            .entry(entry)
            .finish()
    }
}

/// Unterschriebene Ablehnung.
///
/// Sie nennt die Prüfsumme des Eintrags. Hat ihn jemand unterwegs verändert,
/// passt sie nicht, und das Gerät behält seinen Eintrag im Postausgang.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusalReceipt {
    pub standing: Standing,
    pub entry: EntryDigest,
    pub refusal: Refusal,
    pub signature: Signature,
}

impl RefusalReceipt {
    pub fn new(server: &SecretKey, standing: Standing, entry: &Entry, refusal: Refusal) -> Self {
        Self::of_digest(server, standing, EntryDigest::of(entry), refusal)
    }

    pub fn of_digest(
        server: &SecretKey,
        standing: Standing,
        entry: EntryDigest,
        refusal: Refusal,
    ) -> Self {
        Self {
            standing,
            entry,
            refusal,
            signature: server.sign(&Self::bytes(standing, entry, refusal)),
        }
    }

    pub fn verify(&self, server: PublicKey) -> Result<(), BadSignature> {
        let bytes = Self::bytes(self.standing, self.entry, self.refusal);
        server.verify(&bytes, &self.signature)
    }

    fn bytes(standing: Standing, entry: EntryDigest, refusal: Refusal) -> Vec<u8> {
        Encoder::new(Purpose::Refusal)
            .byte(standing.code())
            .bytes(&entry.0)
            .bytes(crate::message::refusal_name(refusal).as_bytes())
            .finish()
    }
}

/// Unterschriebener Platzhalter für eine Bestätigung, deren Inhalt die Person
/// nicht sehen darf, weil sie keinen Zugriff auf die Datei hat.
///
/// Er verrät weder Projekt noch Datei. Die Prüfsumme sagt nur einem Gerät etwas,
/// das den Eintrag schon hat: Es löscht ihn dann.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Withheld {
    pub place: Place,
    /// Die Unterschrift der Bestätigung. Damit kann das Gerät auch diesen Platz
    /// als [`crate::LastKnown`] nennen.
    pub confirmation: Signature,
    pub entry: EntryDigest,
    pub signature: Signature,
}

impl Withheld {
    pub fn new(server: &SecretKey, confirmation: &Confirmation) -> Self {
        let place = confirmation.place;
        let entry = EntryDigest::of(&confirmation.accepted.original());
        let confirmation = confirmation.server_signature.clone();
        let signature = server.sign(&Self::bytes(place, &confirmation, entry));
        Self {
            place,
            confirmation,
            entry,
            signature,
        }
    }

    pub fn verify(&self, server: PublicKey) -> Result<(), BadSignature> {
        let bytes = Self::bytes(self.place, &self.confirmation, self.entry);
        server.verify(&bytes, &self.signature)
    }

    fn bytes(place: Place, confirmation: &Signature, entry: EntryDigest) -> Vec<u8> {
        Encoder::new(Purpose::Withheld)
            .term(place.term)
            .number(place.number)
            .signature(confirmation)
            .bytes(&entry.0)
            .finish()
    }
}

/// Alles, worauf sich beide Seiten beim Verbinden einigen.
///
/// Beide unterschreiben es und beweisen damit, dass sie ihren geheimen Schlüssel
/// haben. Die zufälligen Werte verhindern, dass sich eine alte Unterschrift noch
/// einmal verwenden lässt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Handshake {
    /// Alle Versionen, die das Gerät angeboten hat. So fällt auf, wenn jemand
    /// die Auswahl unterwegs verkleinert.
    pub offered: Vec<u32>,
    pub version: u32,
    pub device: PublicKey,
    pub device_nonce: [u8; 32],
    pub server: PublicKey,
    pub server_nonce: [u8; 32],
    pub standing: Standing,
    pub term: Term,
    pub time: WallTime,
    pub account: Id,
}

impl Handshake {
    pub fn sign_as_server(&self, key: &SecretKey) -> Signature {
        key.sign(&self.bytes(Purpose::ServerHandshake))
    }

    pub fn sign_as_device(&self, key: &SecretKey) -> Signature {
        key.sign(&self.bytes(Purpose::DeviceHandshake))
    }

    pub fn verify_server(&self, signature: &Signature) -> Result<(), BadSignature> {
        self.server
            .verify(&self.bytes(Purpose::ServerHandshake), signature)
    }

    pub fn verify_device(&self, signature: &Signature) -> Result<(), BadSignature> {
        self.device
            .verify(&self.bytes(Purpose::DeviceHandshake), signature)
    }

    fn bytes(&self, purpose: Purpose) -> Vec<u8> {
        let start = Encoder::new(purpose).number(self.offered.len() as u64);
        self.offered
            .iter()
            .fold(start, |encoder, version| encoder.number((*version).into()))
            .number(self.version.into())
            .bytes(&self.device.to_bytes())
            .bytes(&self.device_nonce)
            .bytes(&self.server.to_bytes())
            .bytes(&self.server_nonce)
            .byte(self.standing.code())
            .term(self.term)
            .number(self.time.as_unix_millis())
            .id(self.account)
            .finish()
    }
}

#[cfg(test)]
mod tests;
