//! Was ein Browser am temporären Server sieht. Er kann dort nur lesen.

use serde::{Deserialize, Serialize};

/// Adresse der Schnittstelle am temporären Server.
pub const LAN_API: &str = "/api/local";
/// So heißt die Angabe in der Startseite, an der die Oberfläche merkt, dass sie
/// von einem temporären Server stammt.
pub const LAN_MARKER: &str = "temporary-server";

/// Wie es um einen Browser steht.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanAnswer {
    /// Ändert sich mit jeder neuen Angabe hier.
    pub version: u64,
    pub state: LanState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LanState {
    /// Er hat noch nicht angefragt oder wurde mit allen anderen rausgeworfen.
    New,
    /// Am PC steht derselbe Code. So lässt niemand den Falschen herein.
    Waiting {
        code: String,
    },
    Rejected,
    Accepted(LanProjects),
    /// Der PC ist nicht mehr der temporäre Server.
    Closed,
}

/// Alles, was ein angenommener Browser zu sehen bekommt.
///
/// Es ist fertiger Text und nicht der Verlauf. So verlässt nichts den PC, was die
/// Seite nicht zeigt, etwa alte Werte oder wer etwas geändert hat.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanProjects {
    /// Dorthin geht es, sobald ein Hauptserver wieder da ist, zuerst Server 1.
    pub main_servers: Vec<String>,
    pub projects: Vec<LanProject>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanProject {
    pub id: String,
    pub name: String,
    pub location: String,
    /// Erster und letzter Tag, gezählt ab dem 1. Januar 1970.
    pub period: Option<(i32, i32)>,
    pub note: String,
    pub tasks: Vec<LanTask>,
    pub packing: Vec<LanPacking>,
    pub fixtures: Vec<LanFixture>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanTask {
    pub title: String,
    pub done: bool,
}

/// Eine Zeile der Packliste.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanPacking {
    pub title: String,
    pub quantity: u32,
    pub packed: bool,
    pub returned: bool,
}

/// Ein Gerät aus Strom- und DMX-Planer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanFixture {
    pub name: String,
    /// Leer, solange keiner zugeteilt ist.
    pub circuit: String,
    /// Universum und Adresse. Leer, solange es keine gibt.
    pub address: String,
}

impl LanAnswer {
    /// `None`, wenn der Text von etwas anderem stammt.
    pub fn from_json(text: &str) -> Option<Self> {
        serde_json::from_str(text).ok()
    }
}
