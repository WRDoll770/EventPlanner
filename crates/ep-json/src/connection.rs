//! Was Oberfläche und Desktop-App über den Hauptserver austauschen.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::{RightsByProject, TempServer};

/// Womit die App gerade arbeitet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Overview {
    /// Ändert sich mit jeder neuen Angabe hier.
    pub version: u64,
    /// Steigt, sobald der Abgleich etwas gespeichert hat. Dann lädt die
    /// Oberfläche neu.
    pub data: u64,
    pub place: Place,
}

/// Wo die Daten liegen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Place {
    /// Beim ersten Start muss die Person erst wählen.
    Undecided,
    /// Nur auf diesem Rechner.
    Local,
    /// Eine Adresse steht fest, aber niemand ist angemeldet.
    SignedOut {
        server: String,
        /// Siehe [`Place::SignedIn`].
        servers: Vec<String>,
    },
    SignedIn {
        /// Mit dieser Adresse arbeitet die App gerade oder versucht es.
        server: String,
        /// Adressen beider Hauptserver, zuerst die von Server 1. Leer, solange es
        /// keinen zweiten gibt.
        servers: Vec<String>,
        /// Springt gerade Server 2 ein? Dann ist nichts endgültig.
        is_provisional: bool,
        /// Einträge, die bisher nur Server 2 hat, siehe
        /// [`Snapshot::saved_on_second`](crate::Snapshot::saved_on_second).
        on_second: BTreeSet<String>,
        id: String,
        name: String,
        is_admin: bool,
        /// Die Namen der Rechte, siehe `Permission::code` in `ep-core`.
        permissions: Vec<String>,
        /// Fehlt bei älteren Servern und ist dann leer.
        projects: RightsByProject,
        link: Link,
        /// Woran der Abgleich scheitert, falls die Person davon wissen muss.
        problem: Option<String>,
        temp_server: Box<TempServer>,
    },
}

/// Wie es um den Abgleich steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Link {
    Connecting,
    Online,
    Offline,
    /// Der Server kennt die Anmeldung nicht mehr.
    Expired,
    /// Unter der Adresse antwortet ein anderer Server als bisher.
    OtherServer,
    Failing,
}

/// Anfrage an den Hauptserver, die die App für die Oberfläche stellt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerRequest {
    pub method: String,
    /// Beginnt mit `api/`.
    pub path: String,
    /// JSON als Text.
    pub body: Option<String>,
}

/// Antwort des Hauptservers. Cookies behält die App für sich.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerAnswer {
    pub status: u16,
    /// JSON als Text. Fehlt, wenn die Antwort kein JSON ist.
    pub body: Option<String>,
}

/// Ein neuerer Stand der App, den der Server anbietet.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvailableUpdate {
    /// Zum Beispiel `0.1.0+1766448000`.
    pub release: String,
    pub commit: Option<String>,
}
