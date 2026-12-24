//! Beitritt zum temporären Server im lokalen Netz.
//!
//! Der lokale Admin entscheidet hier nur, welches Gerät sich verbinden darf.
//! Eine Annahme sagt nichts über Rechte in Projekten aus, auch nicht für den
//! lokalen Admin selbst. Diese prüft der Server zusätzlich bei jedem Zugriff.
//!
//! Der Aufrufer stellt sicher, dass
//! - die Kennung eines Geräts anhand seines Schlüssels geprüft ist und
//! - nur der lokale Admin annimmt, ablehnt, sperrt, entsperrt und rauswirft.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
    time::Duration,
};

use crate::{Id, WallTime};

/// Zustand eines Geräts, das sich schon einmal gemeldet hat oder gesperrt ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JoinState {
    /// Wartet auf die Entscheidung des lokalen Admins.
    Requested,
    /// Darf sich mit seinem aktuellen Token verbinden.
    Accepted,
    /// Darf erneut anfragen.
    Rejected,
    /// Darf nicht einmal anfragen, bis der lokale Admin es entsperrt.
    Blocked,
}

/// Token für die Verbindung genau eines Geräts.
///
/// Das Geheimnis verhindert, dass jemand ein Token errät. Die laufende Nummer
/// verhindert, dass ein altes Token je wieder gültig wird.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct SessionToken {
    device: Id,
    serial: u64,
    secret: u128,
}

impl SessionToken {
    /// Setzt ein übertragenes Token wieder zusammen. Gültig ist es dadurch
    /// noch nicht, das entscheidet [`JoinRegistry::allows_data`].
    pub const fn from_parts(device: Id, serial: u64, secret: u128) -> Self {
        Self {
            device,
            serial,
            secret,
        }
    }

    pub const fn device(&self) -> Id {
        self.device
    }

    pub const fn serial(&self) -> u64 {
        self.serial
    }

    pub const fn secret(&self) -> u128 {
        self.secret
    }
}

impl fmt::Debug for SessionToken {
    /// Lässt das Geheimnis weg, damit es nicht in Protokollen landet.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionToken")
            .field("device", &self.device)
            .field("serial", &self.serial)
            .finish_non_exhaustive()
    }
}

/// Warum eine Anfrage oder Entscheidung nicht möglich ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinError {
    /// Das Gerät ist gesperrt.
    Blocked,
    /// Das Gerät ist nicht gesperrt.
    NotBlocked,
    /// Für das Gerät liegt keine offene Anfrage vor.
    NoRequest,
    /// Es lassen sich keine weiteren Token ausstellen.
    SerialsExhausted,
}

impl fmt::Display for JoinError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Blocked => "Das Gerät ist gesperrt",
            Self::NotBlocked => "Das Gerät ist nicht gesperrt",
            Self::NoRequest => "Das Gerät hat keine offene Anfrage",
            Self::SerialsExhausted => "Es lassen sich keine weiteren Token ausstellen",
        })
    }
}

impl Error for JoinError {}

/// So lange darf ein Browser ohne neue Anfrage wiederkommen, gezählt ab dem letzten
/// Besuch. Desktop-Apps begrenzt stattdessen ihr Ausweis.
pub const BROWSER_REMEMBERED_FOR: Duration = Duration::from_secs(14 * 24 * 60 * 60);

/// Muss ein gemerkter Browser wieder anfragen?
///
/// Liegt der letzte Besuch in der Zukunft, ging eine Uhr falsch. Der Abstand zählt dann
/// genauso, sonst bliebe der Browser vielleicht für immer gemerkt.
pub const fn is_browser_forgotten(last_visit: WallTime, now: WallTime) -> bool {
    let distance = now.as_unix_millis().abs_diff(last_visit.as_unix_millis());
    distance as u128 > BROWSER_REMEMBERED_FOR.as_millis()
}

/// Alle Geräte, die der temporäre Server kennt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct JoinRegistry {
    serials: Serials,
    devices: BTreeMap<Id, Entry>,
    /// Wer nur bis zum Ende dieses Ausfalls angenommen ist. Zählt nur, solange die
    /// Annahme gilt.
    once: BTreeSet<Id>,
}

impl JoinRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Zustand des Geräts. `None` heißt: Es muss (wieder) anfragen.
    pub fn state(&self, device: Id) -> Option<JoinState> {
        match self.entry(device)? {
            Entry::Requested => Some(JoinState::Requested),
            Entry::Accepted(_) => Some(JoinState::Accepted),
            Entry::Rejected => Some(JoinState::Rejected),
            Entry::Blocked => Some(JoinState::Blocked),
        }
    }

    /// Ein Gerät möchte beitreten. Eine doppelte Anfrage ändert nichts, auch
    /// nicht, wenn das Gerät schon angenommen ist.
    pub fn request(&mut self, device: Id) -> Result<JoinState, JoinError> {
        let entry = request(self.entry(device))?;
        self.devices.insert(device, entry);
        Ok(match entry {
            Entry::Accepted(_) => JoinState::Accepted,
            _ => JoinState::Requested,
        })
    }

    /// Nimmt eine offene Anfrage an und stellt das Token dafür aus.
    ///
    /// `secret` muss jedes Mal neu und kryptografisch zufällig sein.
    pub fn accept(&mut self, device: Id, secret: u128) -> Result<SessionToken, JoinError> {
        let token = self.serials.accept(self.entry(device), device, secret)?;
        self.devices.insert(device, Entry::Accepted(token));
        self.once.remove(&device);
        Ok(token)
    }

    /// Wie [`Self::accept`], aber nur bis [`Self::forget_once`].
    pub fn accept_once(&mut self, device: Id, secret: u128) -> Result<SessionToken, JoinError> {
        let token = self.accept(device, secret)?;
        self.once.insert(device);
        Ok(token)
    }

    /// Ist das Gerät angenommen und kommt auch beim nächsten Ausfall ohne neue Anfrage
    /// herein?
    pub fn is_remembered(&self, device: Id) -> bool {
        self.state(device) == Some(JoinState::Accepted) && !self.once.contains(&device)
    }

    /// Ein neuer Ausfall beginnt: Wer nur für den letzten angenommen war, muss neu
    /// anfragen. Alle anderen Entscheidungen bleiben.
    pub fn forget_once(&mut self) {
        for device in std::mem::take(&mut self.once) {
            if self.state(device) == Some(JoinState::Accepted) {
                self.devices.remove(&device);
            }
        }
    }

    /// Lehnt eine Anfrage ab oder nimmt eine Annahme zurück. Das Token des
    /// Geräts ist danach ungültig.
    pub fn reject(&mut self, device: Id) -> Result<(), JoinError> {
        let entry = reject(self.entry(device))?;
        self.devices.insert(device, entry);
        Ok(())
    }

    /// Sperrt ein Gerät. Das geht immer, auch bevor es angefragt hat.
    pub fn block(&mut self, device: Id) {
        self.devices.insert(device, Entry::Blocked);
    }

    /// Hebt eine Sperre auf. Angenommen ist das Gerät dadurch nicht, es muss
    /// neu anfragen.
    pub fn unblock(&mut self, device: Id) -> Result<(), JoinError> {
        if self.entry(device) != Some(Entry::Blocked) {
            return Err(JoinError::NotBlocked);
        }
        self.devices.remove(&device);
        Ok(())
    }

    /// Macht alle bisherigen Token auf einmal ungültig. Angenommene Geräte
    /// müssen neu anfragen. Offene Anfragen, Ablehnungen und Sperren bleiben.
    pub fn kick_all(&mut self) {
        self.serials.revoke_all();
    }

    /// Aktuelles Token eines angenommenen Geräts, um es ihm zuzustellen.
    pub fn token(&self, device: Id) -> Option<SessionToken> {
        match self.entry(device)? {
            Entry::Accepted(token) => Some(token),
            _ => None,
        }
    }

    /// Darf das Gerät `sender`, das dieses Token vorzeigt, überhaupt
    /// Projektdaten bekommen? Welche es sind, regeln die Rechte im Projekt.
    pub fn allows_data(&self, sender: Id, token: &SessionToken) -> bool {
        self.serials.allows(self.entry(sender), sender, token)
    }

    /// Eintrag des Geräts, sofern „Alle rauswerfen“ ihn nicht aufgehoben hat.
    fn entry(&self, device: Id) -> Option<Entry> {
        self.serials.current(self.devices.get(&device).copied())
    }
}

// Ab hier stehen die Regeln für ein einzelnes Gerät, getrennt von der Liste
// aller Geräte. So lassen sie sich mit Kani für beliebige Werte beweisen.

// `repr(u8)` ist nur für Kani 0.68 nötig: Sonst wird das Unterscheidungsfeld
// 128 Bit groß, und Kani bricht beim Übersetzen von `Option<Entry>` ab.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
enum Entry {
    Requested,
    Accepted(SessionToken),
    Rejected,
    Blocked,
}

/// Vergibt laufende Nummern und merkt sich, ab welcher Token gelten.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
struct Serials {
    next: u64,
    valid_from: u64,
}

impl Serials {
    /// Hebt alle bisher vergebenen Nummern auf. Kann nicht fehlschlagen.
    fn revoke_all(&mut self) {
        self.valid_from = self.next;
    }

    fn current(&self, entry: Option<Entry>) -> Option<Entry> {
        entry.filter(|entry| match entry {
            Entry::Accepted(token) => token.serial >= self.valid_from,
            _ => true,
        })
    }

    fn accept(
        &mut self,
        entry: Option<Entry>,
        device: Id,
        secret: u128,
    ) -> Result<SessionToken, JoinError> {
        match entry {
            Some(Entry::Requested) => {}
            Some(Entry::Blocked) => return Err(JoinError::Blocked),
            Some(Entry::Accepted(_) | Entry::Rejected) | None => return Err(JoinError::NoRequest),
        }
        let serial = self.next;
        self.next = serial.checked_add(1).ok_or(JoinError::SerialsExhausted)?;
        Ok(SessionToken::from_parts(device, serial, secret))
    }

    fn allows(&self, entry: Option<Entry>, sender: Id, token: &SessionToken) -> bool {
        token.device == sender && self.current(entry) == Some(Entry::Accepted(*token))
    }
}

fn request(entry: Option<Entry>) -> Result<Entry, JoinError> {
    match entry {
        Some(Entry::Blocked) => Err(JoinError::Blocked),
        Some(accepted @ Entry::Accepted(_)) => Ok(accepted),
        Some(Entry::Requested | Entry::Rejected) | None => Ok(Entry::Requested),
    }
}

fn reject(entry: Option<Entry>) -> Result<Entry, JoinError> {
    match entry {
        // Ablehnen darf eine Sperre nicht abschwächen.
        Some(Entry::Blocked) => Err(JoinError::Blocked),
        Some(Entry::Requested | Entry::Accepted(_) | Entry::Rejected) => Ok(Entry::Rejected),
        None => Err(JoinError::NoRequest),
    }
}

/// Beweise für beliebige Zählerstände, Geräte und Token.
/// Ausführen mit `cargo kani -p ep-core`.
#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_id() -> Id {
        Id::from_u128(kani::any())
    }

    fn any_token() -> SessionToken {
        SessionToken::from_parts(any_id(), kani::any(), kani::any())
    }

    fn any_entry() -> Option<Entry> {
        match kani::any::<u8>() {
            0 => Some(Entry::Requested),
            1 => Some(Entry::Accepted(any_token())),
            2 => Some(Entry::Rejected),
            3 => Some(Entry::Blocked),
            _ => None,
        }
    }

    fn any_serials() -> Serials {
        let serials = Serials {
            next: kani::any(),
            valid_from: kani::any(),
        };
        kani::assume(serials.valid_from <= serials.next);
        serials
    }

    /// Ein beliebiger Schritt, wie ihn `JoinRegistry` für ein Gerät ausführt.
    fn any_step(serials: &mut Serials, stored: Option<Entry>, device: Id) -> Option<Entry> {
        let entry = serials.current(stored);
        match kani::any::<u8>() {
            0 => request(entry).ok().or(stored),
            1 => serials
                .accept(entry, device, kani::any())
                .map(Entry::Accepted)
                .ok()
                .or(stored),
            2 => reject(entry).ok().or(stored),
            3 => Some(Entry::Blocked),
            4 if entry == Some(Entry::Blocked) => None,
            // `forget_once`
            6 if matches!(entry, Some(Entry::Accepted(_))) => None,
            5 => {
                serials.revoke_all();
                stored
            }
            _ => stored,
        }
    }

    /// Anfang: Direkt nach „Alle rauswerfen“ ist jedes vorher ausgestellte
    /// Token aufgehoben und wird abgelehnt.
    #[kani::proof]
    fn kick_all_revokes_every_issued_token() {
        let mut serials = any_serials();
        let old = any_token();
        kani::assume(old.serial < serials.next);

        serials.revoke_all();

        assert!(old.serial < serials.valid_from);
        assert!(serials.valid_from <= serials.next);
        assert!(!serials.allows(any_entry(), any_id(), &old));
    }

    /// Schritt: Was aufgehoben ist, bleibt es nach jedem weiteren Schritt.
    /// Zusammen mit dem Anfang gilt das für beliebig viele Schritte.
    #[kani::proof]
    fn revoked_token_stays_invalid_after_any_step() {
        let mut serials = any_serials();
        let device = any_id();
        let old = any_token();
        kani::assume(old.serial < serials.valid_from);

        let entry = any_step(&mut serials, any_entry(), device);

        assert!(old.serial < serials.valid_from);
        assert!(serials.valid_from <= serials.next);
        assert!(!serials.allows(entry, device, &old));
    }

    /// Jedes ausgestellte Token hat eine Nummer unter `next`. Diese Annahme
    /// braucht der Beweis zu „Alle rauswerfen“.
    #[kani::proof]
    fn issued_serials_are_new_and_below_next() {
        let mut serials = any_serials();
        let before = serials.next;

        if let Ok(token) = serials.accept(any_entry(), any_id(), kani::any()) {
            assert!(token.serial == before);
            assert!(token.serial < serials.next);
        }
        assert!(serials.next >= before);
    }

    #[kani::proof]
    fn token_only_works_for_its_own_device() {
        let sender = any_id();
        let token = any_token();
        kani::assume(token.device != sender);

        assert!(!any_serials().allows(any_entry(), sender, &token));
    }

    /// Gegenprobe: Die Regeln lehnen nicht einfach alles ab.
    #[kani::proof]
    fn fresh_token_is_valid() {
        let mut serials = any_serials();
        kani::assume(serials.next < u64::MAX);
        let device = any_id();

        let token = serials
            .accept(Some(Entry::Requested), device, kani::any())
            .unwrap();

        assert!(serials.allows(Some(Entry::Accepted(token)), device, &token));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: Id = Id::from_u128(0xa);
    const B: Id = Id::from_u128(0xb);
    const SECRET: u128 = 0x5ec2e7;

    fn accepted(device: Id) -> (JoinRegistry, SessionToken) {
        let mut registry = JoinRegistry::new();
        registry.request(device).unwrap();
        let token = registry.accept(device, SECRET).unwrap();
        (registry, token)
    }

    #[test]
    fn accepted_device_gets_data_with_its_token() {
        let (registry, token) = accepted(A);
        assert_eq!(registry.state(A), Some(JoinState::Accepted));
        assert_eq!(registry.token(A), Some(token));
        assert!(registry.allows_data(A, &token));

        let received = SessionToken::from_parts(token.device(), token.serial(), token.secret());
        assert!(registry.allows_data(A, &received));
    }

    #[test]
    fn next_outage_only_knows_remembered_devices() {
        let (mut registry, remembered) = accepted(A);
        registry.request(B).unwrap();
        let once = registry.accept_once(B, SECRET).unwrap();
        assert!(registry.allows_data(B, &once));
        assert!(registry.is_remembered(A) && !registry.is_remembered(B));

        registry.forget_once();
        assert!(registry.allows_data(A, &remembered));
        assert!(!registry.allows_data(B, &once));
        assert_eq!(registry.state(B), None);

        // Die neue Entscheidung zählt, nicht die alte.
        registry.request(B).unwrap();
        let token = registry.accept(B, SECRET).unwrap();
        registry.forget_once();
        assert!(registry.allows_data(B, &token) && registry.is_remembered(B));
        registry.kick_all();
        assert!(!registry.is_remembered(A) && !registry.is_remembered(B));
    }

    #[test]
    fn forgetting_keeps_refusals_blocks_and_open_requests() {
        for (change, expected) in [
            (
                JoinRegistry::reject as fn(&mut JoinRegistry, Id) -> _,
                JoinState::Rejected,
            ),
            (
                |registry, device| {
                    registry.block(device);
                    Ok(())
                },
                JoinState::Blocked,
            ),
            (
                |registry, device| {
                    registry.reject(device)?;
                    registry.request(device).map(drop)
                },
                JoinState::Requested,
            ),
        ] {
            let mut registry = JoinRegistry::new();
            registry.request(A).unwrap();
            registry.accept_once(A, SECRET).unwrap();
            change(&mut registry, A).unwrap();
            registry.forget_once();
            assert_eq!(registry.state(A), Some(expected));
        }
    }

    #[test]
    fn browser_is_forgotten_after_14_days_without_a_visit() {
        let days = |days: u64| WallTime::from_unix_millis(days * 24 * 60 * 60 * 1000);
        assert!(!is_browser_forgotten(days(20), days(20)));
        assert!(!is_browser_forgotten(days(20), days(34)));
        let later = WallTime::from_unix_millis(days(34).as_unix_millis() + 1);
        assert!(is_browser_forgotten(days(20), later));
        // Eine Uhr, die einmal weit vorging, merkt niemanden für immer.
        assert!(!is_browser_forgotten(days(34), days(20)));
        assert!(is_browser_forgotten(later, days(20)));
    }

    #[test]
    fn nothing_is_accepted_without_a_request() {
        let mut registry = JoinRegistry::new();
        assert_eq!(registry.state(A), None);
        assert_eq!(registry.accept(A, SECRET), Err(JoinError::NoRequest));
        assert_eq!(registry.reject(A), Err(JoinError::NoRequest));
        assert_eq!(registry.unblock(A), Err(JoinError::NotBlocked));
        assert_eq!(registry, JoinRegistry::new());
    }

    #[test]
    fn duplicate_request_changes_nothing() {
        let mut registry = JoinRegistry::new();
        assert_eq!(registry.request(A), Ok(JoinState::Requested));
        let once = registry.clone();
        assert_eq!(registry.request(A), Ok(JoinState::Requested));
        assert_eq!(registry, once);
        assert_eq!(registry.token(A), None);
    }

    #[test]
    fn request_of_accepted_device_keeps_its_token() {
        let (mut registry, token) = accepted(A);
        assert_eq!(registry.request(A), Ok(JoinState::Accepted));
        assert!(registry.allows_data(A, &token));
        // Ein zweiter Klick auf „Annehmen“ ersetzt das Token nicht.
        assert_eq!(registry.accept(A, SECRET), Err(JoinError::NoRequest));
        assert!(registry.allows_data(A, &token));
    }

    #[test]
    fn reject_after_accept_ends_access_for_good() {
        let (mut registry, old) = accepted(A);
        assert_eq!(registry.reject(A), Ok(()));
        assert_eq!(registry.reject(A), Ok(()));
        assert_eq!(registry.state(A), Some(JoinState::Rejected));
        assert!(!registry.allows_data(A, &old));
        assert_eq!(registry.accept(A, SECRET), Err(JoinError::NoRequest));

        // Auch mit demselben Geheimnis lebt das alte Token nicht wieder auf.
        registry.request(A).unwrap();
        let new = registry.accept(A, SECRET).unwrap();
        assert!(registry.allows_data(A, &new));
        assert!(!registry.allows_data(A, &old));
    }

    #[test]
    fn blocked_device_stays_out_until_unblocked() {
        let (mut registry, old) = accepted(A);
        registry.block(A);
        assert_eq!(registry.state(A), Some(JoinState::Blocked));
        assert!(!registry.allows_data(A, &old));
        assert_eq!(registry.request(A), Err(JoinError::Blocked));
        assert_eq!(registry.accept(A, SECRET), Err(JoinError::Blocked));
        assert_eq!(registry.reject(A), Err(JoinError::Blocked));
        assert_eq!(registry.state(A), Some(JoinState::Blocked));
    }

    #[test]
    fn unblocking_requires_a_new_request_and_acceptance() {
        let (mut registry, old) = accepted(A);
        registry.block(A);
        assert_eq!(registry.unblock(A), Ok(()));
        assert_eq!(registry.state(A), None);
        assert!(!registry.allows_data(A, &old));
        assert_eq!(registry.accept(A, SECRET), Err(JoinError::NoRequest));

        assert_eq!(registry.request(A), Ok(JoinState::Requested));
        let new = registry.accept(A, SECRET).unwrap();
        assert!(registry.allows_data(A, &new));
        assert!(!registry.allows_data(A, &old));
    }

    #[test]
    fn unknown_device_can_be_blocked_in_advance() {
        let mut registry = JoinRegistry::new();
        registry.block(A);
        assert_eq!(registry.request(A), Err(JoinError::Blocked));
    }

    #[test]
    fn kick_all_only_ends_accepted_connections() {
        let [c, d] = [0xc, 0xd].map(Id::from_u128);
        let (mut registry, token_a) = accepted(A);
        registry.request(B).unwrap();
        let token_b = registry.accept(B, SECRET).unwrap();
        registry.request(c).unwrap();
        registry.block(d);

        registry.kick_all();

        for (device, token) in [(A, token_a), (B, token_b)] {
            assert!(!registry.allows_data(device, &token));
            assert_eq!(registry.state(device), None);
            assert_eq!(registry.token(device), None);
            assert_eq!(registry.accept(device, SECRET), Err(JoinError::NoRequest));
        }
        assert_eq!(registry.state(c), Some(JoinState::Requested));
        assert_eq!(registry.state(d), Some(JoinState::Blocked));

        registry.request(A).unwrap();
        let new = registry.accept(A, SECRET).unwrap();
        assert!(registry.allows_data(A, &new));
        assert!(!registry.allows_data(A, &token_a));
    }

    #[test]
    fn token_is_bound_to_device_serial_and_secret() {
        let (mut registry, token) = accepted(A);
        registry.request(B).unwrap();
        registry.accept(B, SECRET).unwrap();

        assert!(!registry.allows_data(B, &token));
        for forged in [
            SessionToken::from_parts(B, token.serial(), SECRET),
            SessionToken::from_parts(A, token.serial() + 1, SECRET),
            SessionToken::from_parts(A, token.serial(), SECRET + 1),
        ] {
            assert!(!registry.allows_data(A, &forged));
            assert!(!registry.allows_data(B, &forged));
        }
    }

    #[test]
    fn exhausted_serials_never_wrap_around() {
        let mut registry = JoinRegistry::new();
        registry.serials.next = u64::MAX - 1;
        registry.request(A).unwrap();
        registry.request(B).unwrap();
        let last = registry.accept(A, SECRET).unwrap();

        assert_eq!(registry.accept(B, SECRET), Err(JoinError::SerialsExhausted));
        assert_eq!(registry.state(B), Some(JoinState::Requested));
        assert!(registry.allows_data(A, &last));
        registry.kick_all();
        assert!(!registry.allows_data(A, &last));
    }

    #[test]
    fn debug_output_hides_the_secret() {
        let secret = 987_654_321;
        let mut registry = JoinRegistry::new();
        registry.request(A).unwrap();
        let token = registry.accept(A, secret).unwrap();
        for text in [format!("{token:?}"), format!("{registry:?}")] {
            assert!(!text.contains(&secret.to_string()), "{text}");
        }
    }
}
