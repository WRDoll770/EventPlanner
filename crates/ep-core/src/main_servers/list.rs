use std::{cmp::Ordering, error::Error, fmt};

use crate::{Person, Signature};

/// Öffentlicher Ed25519-Schlüssel eines Servers. Daran wird er erkannt, nie an
/// der Adresse.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct PublicKey(pub [u8; 32]);

/// Ein Hauptserver, wie ihn alle Beteiligten kennen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MainServer {
    pub key: PublicKey,
    pub address: String,
}

/// Nummer einer Serverliste. Die höchste gilt.
///
/// Eine Beförderung zählt mehr als jede andere Änderung. Sonst könnte ein
/// abgeschnittener Server 1 seine Liste so oft ändern, dass sie nach seiner
/// Rückkehr die Beförderung von Server 2 überstimmt.
// Die abgeleitete Ordnung vergleicht die Felder von oben nach unten.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub struct Term {
    /// Wie oft Server 2 befördert wurde.
    pub promotions: u32,
    /// Andere Änderungen seit der letzten Beförderung.
    pub revision: u32,
}

impl Term {
    fn after_change(self) -> Result<Self, RoleChangeError> {
        let revision = self.revision.checked_add(1);
        Ok(Self {
            revision: revision.ok_or(RoleChangeError::TermsExhausted)?,
            ..self
        })
    }

    fn after_promotion(self) -> Result<Self, RoleChangeError> {
        let promotions = self.promotions.checked_add(1);
        Ok(Self {
            promotions: promotions.ok_or(RoleChangeError::TermsExhausted)?,
            revision: 0,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Role {
    /// Server 1. Nur er bestätigt endgültig.
    First,
    /// Server 2. Er leitet weiter oder springt ein.
    Second,
}

/// Was ein Hauptserver mit einer Änderung macht, die bei ihm ankommt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Handling {
    /// Speichern und endgültig bestätigen.
    ConfirmFinally,
    /// An Server 1 weiterleiten und dessen Bestätigung zurückgeben.
    Forward,
    /// Speichern, vorläufig bestätigen und später an Server 1 übertragen.
    ConfirmProvisionally,
}

/// Ob ein Gerät eine Änderung wegen einer endgültigen Bestätigung aus dem
/// Postausgang nehmen darf.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ConfirmationCheck {
    /// Ja.
    Valid,
    /// Nein, sie stammt aus einer älteren Liste. Dem heutigen Server 1 kann die
    /// Änderung fehlen, darum bleibt sie im Postausgang und wird neu gesendet.
    Outdated,
    /// Noch nicht. Zuerst muss das Gerät die neuere Liste holen und prüfen.
    NewerListNeeded,
    /// Nein, der Absender ist nicht Server 1.
    NotFromFirstServer,
}

/// Adressen, Schlüssel und Rollen der Hauptserver.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerList {
    term: Term,
    first: MainServer,
    second: Option<MainServer>,
}

impl ServerList {
    /// Die erste Liste nach der Einrichtung, mit einem einzigen Hauptserver.
    pub fn new(first: MainServer) -> Self {
        Self {
            term: Term::default(),
            first,
            second: None,
        }
    }

    /// Setzt eine gespeicherte oder empfangene Liste wieder zusammen.
    ///
    /// Eine empfangene Liste gilt erst nach [`ServerList::accept`].
    pub fn from_parts(
        term: Term,
        first: MainServer,
        second: Option<MainServer>,
    ) -> Result<Self, RoleChangeError> {
        if let Some(second) = &second
            && (second.key == first.key || second.address == first.address)
        {
            return Err(RoleChangeError::SameServer);
        }
        Ok(Self {
            term,
            first,
            second,
        })
    }

    pub const fn term(&self) -> Term {
        self.term
    }

    pub const fn first(&self) -> &MainServer {
        &self.first
    }

    pub const fn second(&self) -> Option<&MainServer> {
        self.second.as_ref()
    }

    /// `None`, wenn der Schlüssel zu keinem der Hauptserver gehört.
    pub fn role_of(&self, server: PublicKey) -> Option<Role> {
        if self.first.key == server {
            Some(Role::First)
        } else if self.second.as_ref().is_some_and(|s| s.key == server) {
            Some(Role::Second)
        } else {
            None
        }
    }

    /// Was `server` mit einer ankommenden Änderung macht. `None`, wenn er kein
    /// Hauptserver ist. Dann darf er nichts annehmen.
    ///
    /// `first_reachable` sagt, ob er Server 1 gerade erreicht. Für Server 1
    /// selbst spielt es keine Rolle.
    pub fn handling(&self, server: PublicKey, first_reachable: bool) -> Option<Handling> {
        Some(match self.role_of(server)? {
            Role::First => Handling::ConfirmFinally,
            Role::Second if first_reachable => Handling::Forward,
            Role::Second => Handling::ConfirmProvisionally,
        })
    }

    /// Prüft eine endgültige Bestätigung, die `server` mit der Liste `term`
    /// ausgestellt hat. Ihre Unterschrift muss schon geprüft sein.
    pub fn check_confirmation(&self, term: Term, server: PublicKey) -> ConfirmationCheck {
        if term < self.term {
            ConfirmationCheck::Outdated
        } else if term > self.term {
            ConfirmationCheck::NewerListNeeded
        } else if server == self.first.key {
            ConfirmationCheck::Valid
        } else {
            ConfirmationCheck::NotFromFirstServer
        }
    }

    /// Verbindet einen zweiten Hauptserver. Geht nur auf Server 1 (`on`).
    pub fn connect_second(
        &self,
        actor: Person,
        on: PublicKey,
        second: MainServer,
    ) -> Result<Self, RoleChangeError> {
        self.check_change(actor, on, Role::First)?;
        if self.second.is_some() {
            return Err(RoleChangeError::SecondServerExists);
        }
        Self::from_parts(self.term.after_change()?, self.first.clone(), Some(second))
    }

    /// Trennt den zweiten Hauptserver. Geht nur auf Server 1 (`on`).
    pub fn remove_second(&self, actor: Person, on: PublicKey) -> Result<Self, RoleChangeError> {
        self.check_change(actor, on, Role::First)?;
        if self.second.is_none() {
            return Err(RoleChangeError::NoSecondServer);
        }
        Ok(Self {
            term: self.term.after_change()?,
            first: self.first.clone(),
            second: None,
        })
    }

    /// Geplanter Tausch der Rollen. Geht nur auf Server 1 (`on`).
    ///
    /// `second_has_everything` heißt: Server 2 ist gerade verbunden und hat
    /// jede Änderung bestätigt, die Server 1 gespeichert hat. Server 1 muss die
    /// neue Liste übernehmen, bevor er die nächste Änderung annimmt.
    pub fn swap(
        &self,
        actor: Person,
        on: PublicKey,
        second_has_everything: bool,
    ) -> Result<Self, RoleChangeError> {
        self.check_change(actor, on, Role::First)?;
        let second = self.second.clone();
        let new_first = second.ok_or(RoleChangeError::NoSecondServer)?;
        if !second_has_everything {
            return Err(RoleChangeError::NotSynced);
        }
        Ok(Self {
            term: self.term.after_change()?,
            first: new_first,
            second: Some(self.first.clone()),
        })
    }

    /// Macht Server 2 zu Server 1, weil Server 1 dauerhaft verloren ist. Geht
    /// nur auf Server 2 (`on`) und nur, solange er Server 1 nicht erreicht.
    ///
    /// Der alte Server 1 bleibt als Server 2 in der Liste. Kommt er doch
    /// zurück, liefert er so Fehlendes nach und bestätigt nur noch vorläufig.
    pub fn promote_second(
        &self,
        actor: Person,
        on: PublicKey,
        first_reachable: bool,
    ) -> Result<Self, RoleChangeError> {
        self.check_change(actor, on, Role::Second)?;
        let second = self.second.clone();
        let new_first = second.ok_or(RoleChangeError::NoSecondServer)?;
        if first_reachable {
            return Err(RoleChangeError::FirstServerReachable);
        }
        Ok(Self {
            term: self.term.after_promotion()?,
            first: new_first,
            second: Some(self.first.clone()),
        })
    }

    fn check_change(
        &self,
        actor: Person,
        on: PublicKey,
        needed: Role,
    ) -> Result<(), RoleChangeError> {
        if !actor.is_admin() {
            return Err(RoleChangeError::NotAdmin);
        }
        if self.role_of(on) != Some(needed) {
            return Err(RoleChangeError::WrongServer(needed));
        }
        Ok(())
    }

    /// Prüft eine empfangene Liste und liefert sie, wenn sie diese ersetzt.
    ///
    /// Unterschrieben haben muss einer der Server, die in der bisherigen Liste
    /// stehen. Hat ein Gerät mehrere Listen verpasst, braucht es sie deshalb
    /// der Reihe nach. `verify` bekommt den Schlüssel, die Bytes aus
    /// [`ServerList::signed_bytes`] und die Unterschrift.
    ///
    /// Nach einer neuen Liste legt ein Gerät alle bestätigten Änderungen, die
    /// es noch aufhebt, zurück in den Postausgang. Dem neuen Server 1 können
    /// sie fehlen.
    pub fn accept(
        &self,
        received: SignedServerList,
        verify: impl FnOnce(&PublicKey, &[u8], &Signature) -> bool,
    ) -> Result<Self, ListRejected> {
        if received.list.term <= self.term {
            return Err(ListRejected::NotNewer);
        }
        if self.role_of(received.signer).is_none() {
            return Err(ListRejected::UnknownSigner);
        }
        let bytes = received.list.signed_bytes();
        if !verify(&received.signer, &bytes, &received.signature) {
            return Err(ListRejected::InvalidSignature);
        }
        Ok(received.list)
    }

    /// Die Bytes, die ein Server unterschreibt. Jede Liste hat andere.
    pub fn signed_bytes(&self) -> Vec<u8> {
        // Der Anfang verhindert, dass eine Unterschrift für etwas anderes
        // auch als Serverliste durchgeht.
        let mut bytes = b"event-planner/server-list/1\0".to_vec();
        bytes.extend(self.term.promotions.to_be_bytes());
        bytes.extend(self.term.revision.to_be_bytes());
        for server in std::iter::once(&self.first).chain(&self.second) {
            bytes.extend(server.key.0);
            bytes.extend((server.address.len() as u64).to_be_bytes());
            bytes.extend(server.address.as_bytes());
        }
        bytes
    }
}

/// Eine Serverliste, wie sie verschickt wird.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SignedServerList {
    pub list: ServerList,
    pub signer: PublicKey,
    pub signature: Signature,
}

/// Wie die Serverlisten zweier Server zueinander stehen, aus Sicht des einen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListComparison {
    /// Dem anderen fehlen keine Listen, uns auch nicht.
    Same,
    /// Dem anderen fehlen unsere Listen mit einer höheren Nummer als dieser.
    TheirsIsOlder(Option<Term>),
    /// Der andere kennt eine neuere Liste. Hier gilt die eigene nicht mehr.
    TheirsIsNewer,
    /// Zwei verschiedene Listen haben dieselbe Nummer. Das passiert, wenn ein
    /// abgeschnittener Server 1 noch geändert wird, während jemand Server 2
    /// befördert. Welche gilt, muss ein Admin entscheiden.
    Conflict(Term),
}

/// Vergleicht alle bekannten Listen, jeweils die älteste zuerst.
pub fn compare_lists(ours: &[SignedServerList], theirs: &[SignedServerList]) -> ListComparison {
    let conflict = ours.iter().find(|own| {
        theirs
            .iter()
            .any(|other| other.list.term == own.list.term && other.list != own.list)
    });
    if let Some(own) = conflict {
        return ListComparison::Conflict(own.list.term);
    }
    let newest = |lists: &[SignedServerList]| lists.iter().map(|signed| signed.list.term).max();
    let (own, other) = (newest(ours), newest(theirs));
    match own.cmp(&other) {
        Ordering::Less => ListComparison::TheirsIsNewer,
        Ordering::Equal => ListComparison::Same,
        Ordering::Greater => ListComparison::TheirsIsOlder(other),
    }
}

/// Warum eine empfangene Serverliste nicht übernommen wird.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ListRejected {
    /// Sie ist älter oder schon bekannt.
    NotNewer,
    /// Unterschrieben hat keiner der bekannten Server.
    UnknownSigner,
    InvalidSignature,
}

impl fmt::Display for ListRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotNewer => "Die Serverliste ist nicht neuer als die bekannte",
            Self::UnknownSigner => "Die Serverliste stammt von keinem bekannten Server",
            Self::InvalidSignature => "Die Unterschrift der Serverliste ist ungültig",
        })
    }
}

impl Error for ListRejected {}

/// Warum sich Hauptserver oder Rollen nicht ändern lassen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RoleChangeError {
    NotAdmin,
    /// Die Änderung geht nur auf dem Server mit dieser Rolle.
    WrongServer(Role),
    NoSecondServer,
    SecondServerExists,
    /// Beide Server hätten denselben Schlüssel oder dieselbe Adresse.
    SameServer,
    NotSynced,
    FirstServerReachable,
    TermsExhausted,
}

impl fmt::Display for RoleChangeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAdmin => "Nur Admins dürfen die Hauptserver ändern",
            Self::WrongServer(Role::First) => "Das geht nur auf Server 1",
            Self::WrongServer(Role::Second) => "Das geht nur auf Server 2",
            Self::NoSecondServer => "Es gibt keinen zweiten Hauptserver",
            Self::SecondServerExists => "Es gibt schon einen zweiten Hauptserver",
            Self::SameServer => {
                "Beide Hauptserver müssen sich in Schlüssel und Adresse unterscheiden"
            }
            Self::NotSynced => {
                "Server 2 hat noch nicht alle Daten. Bitte später noch einmal versuchen"
            }
            Self::FirstServerReachable => "Server 1 ist erreichbar. Bitte die Rollen dort tauschen",
            Self::TermsExhausted => "Die Serverliste lässt sich nicht weiter ändern",
        })
    }
}

impl Error for RoleChangeError {}
