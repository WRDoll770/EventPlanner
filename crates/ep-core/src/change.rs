use std::collections::BTreeSet;

use crate::{Id, Timestamp};

/// Eine Änderung, wie sie gespeichert und zwischen Geräten ausgetauscht wird.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub content: ChangeContent,
    /// Unterschrift des Geräts. Sie bezieht sich auf `content` mit dem
    /// Zeitstempel, den das Gerät vergeben hat, siehe [`crate::Accepted`].
    pub signature: Option<Signature>,
}

/// Inhalt einer Änderung. Er steht nach dem Schreiben fest.
// Die abgeleitete Ordnung vergleicht die Felder von oben nach unten. Zuerst
// entscheidet also der Zeitstempel und bei Gleichstand die Kennung. Die übrigen
// Felder zählen nur, wenn eine Kennung fälschlich doppelt vergeben wurde.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChangeContent {
    /// Enthält auch das Gerät, siehe [`ChangeContent::device`].
    pub timestamp: Timestamp,
    pub id: Id,
    pub author: Id,
    pub object: ObjectRef,
    pub action: Action,
    /// Die letzten Änderungen, die das Gerät beim Schreiben an dieser Stelle
    /// kannte. Was diese ihrerseits kannten, steht nicht noch einmal hier.
    pub seen: BTreeSet<Id>,
    /// Kennungen der Konflikte, deren Entscheidung das Gerät beim Schreiben
    /// kannte, soweit der gewählte Stand in `seen` steht.
    pub seen_decisions: BTreeSet<Id>,
}

impl ChangeContent {
    /// Das Gerät, auf dem die Änderung entstanden ist.
    pub const fn device(&self) -> Id {
        self.timestamp.device()
    }
}

/// Ein Objekt in einem Projekt, zum Beispiel ein Eintrag der Packliste.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ObjectRef {
    pub project: Id,
    pub object: Id,
}

/// Was eine Änderung mit ihrem Objekt macht.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Action {
    /// Setzt ein Feld. Das erste gesetzte Feld legt das Objekt an.
    Set { field: Field, value: Value },
    /// Löscht das ganze Objekt.
    Delete,
    /// Hebt die Löschungen auf, die beim Schreiben bekannt waren. Danach gilt
    /// wieder der neueste Stand der Felder.
    ///
    /// Gibt es keine bekannte Löschung, bewirkt das nichts.
    Restore,
}

/// Name eines Feldes, zum Beispiel `title`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Field(String);

impl Field {
    pub fn new(name: impl Into<String>) -> Self {
        Self(name.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Wert eines Feldes.
///
/// Kommazahlen fehlen absichtlich, weil sie sich nicht eindeutig vergleichen
/// lassen. Maße gehören als ganze Zahl in einer kleinen Einheit hinein.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Value {
    /// Das Feld wurde geleert.
    Empty,
    Bool(bool),
    Integer(i64),
    Text(String),
    /// Verweis, zum Beispiel auf ein anderes Objekt.
    Id(Id),
}

/// Unterschrift einer Änderung.
///
/// Dieses Paket bewahrt die Bytes nur auf. Erzeugt und geprüft werden sie in
/// `ep-sync`.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Signature(Vec<u8>);

impl Signature {
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        Self(bytes.into())
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.0
    }
}
