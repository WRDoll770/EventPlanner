//! Was Oberfläche und Desktop-App über den temporären Server austauschen.

use serde::{Deserialize, Serialize};

/// Wie es ohne Hauptserver weitergeht.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TempServer {
    pub state: TempServerState,
    /// Über wen an diesem PC entschieden wird oder schon entschieden ist.
    pub devices: Vec<LocalDevice>,
    pub website: LanWebsite,
    pub bridge: BridgeState,
    #[serde(default)]
    pub carried: CarriedShares,
    /// `None`, wenn dieser PC gerade niemanden weiterreichen kann.
    pub browser_way: Option<BrowserWay>,
    /// Bis zu dieser Größe in Bytes gehen Dateien gerade über das Gerät aus
    /// [`BridgeState::Through`]. `None`, wenn keine darüber gehen.
    #[serde(default)]
    pub file_limit: Option<u64>,
    /// Kennungen der Projekte, deren Chat gerade über den temporären Server geht.
    #[serde(default)]
    pub chats: Vec<String>,
    /// Gehen gerade auch Material und Wiki über den temporären Server?
    #[serde(default)]
    pub has_material_and_wiki: bool,
    /// Gehen gerade auch GDTF-Ablage und Plugins über den temporären Server? Neue Dateien
    /// dafür nimmt die App mit `add_file_part`.
    #[serde(default)]
    pub has_libraries: bool,
    /// Kennungen der Konten, an die Direktnachrichten gerade über den temporären Server
    /// gehen. An alle anderen warten sie auf den Hauptserver.
    #[serde(default)]
    pub direct_messages: Vec<String>,
    /// Kennungen der Projekte, aus denen gerade Dateien vom temporären Server kommen.
    #[serde(default)]
    pub files: Vec<String>,
    /// Projekte, in denen auch neue und geänderte Dateien gerade über den temporären Server
    /// gehen. Ihre Inhalte nimmt die App mit `add_file_part`.
    #[serde(default)]
    pub new_files: Vec<String>,
    /// Projekte, in deren Chat auch Dateien und Sprachnachrichten gerade über den temporären
    /// Server gehen. Auch sie nimmt die App mit `add_file_part`.
    #[serde(default)]
    pub chat_files: Vec<String>,
    /// Konten, an die auch Dateien und Sprachnachrichten direkt über den temporären Server
    /// gehen. Auch sie nimmt die App mit `add_file_part`.
    #[serde(default)]
    pub direct_files: Vec<String>,
    /// Warten neue Dateien, weil auf der Festplatte des temporären Servers kein Platz mehr
    /// ist?
    #[serde(default)]
    pub is_pc_full: bool,
}

/// Wie Browser ohne Internet den Hauptserver über diesen PC erreichen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserWay {
    pub is_allowed: bool,
    /// Eine davon kommt am anderen Gerät in die Einstellungen des WLANs. Leer, solange
    /// es nicht erlaubt ist oder kein Netz da ist.
    pub addresses: Vec<String>,
}

/// Tempshares anderer Geräte, die über das Internet dieses Geräts laufen sollen oder
/// schon laufen.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarriedShares {
    pub shares: Vec<CarriedShare>,
    /// So viele Bytes gingen dafür schon über dieses Gerät.
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CarriedShare {
    pub device: String,
    pub id: String,
    /// Name der Person nach dem Ausweis des Geräts.
    pub name: String,
    pub files: u32,
    /// Alle Dateien zusammen. So viel kostet jeder, der alles lädt.
    pub size: u64,
    /// `None`, solange die Person noch entscheiden muss.
    pub allowed: Option<bool>,
}

/// Wie dieses Gerät mit einem anderen zusammenarbeitet, wenn nur eines von beiden den
/// Hauptserver erreicht.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BridgeState {
    #[default]
    Unused,
    /// Dieses Gerät erreicht den Hauptserver über das einer anderen Person.
    ///
    /// Nur der Abgleich geht darüber und Dateien bis [`TempServer::file_limit`].
    Through(String),
    /// Dieses Gerät erreicht den Hauptserver über den festgelegten PC dieser Person.
    /// Alles geht darüber.
    ThroughPc(String),
    /// Dieser PC ist der festgelegte. So viele Geräte erreichen den Hauptserver gerade
    /// über ihn.
    Serving(u32),
    /// Dieser PC ist der festgelegte und könnte andere weiterreichen, aber die Person
    /// möchte es nicht.
    Closed,
    /// Der temporäre Server ist im Netz, und dieses Gerät könnte weiterleiten. Die
    /// Person muss entscheiden.
    Offered,
    /// Die Person erlaubt es, aber am temporären Server muss noch jemand das Gerät
    /// hereinlassen.
    Waiting,
    /// Dieses Gerät leitet weiter, sobald ein anderes es braucht.
    Active,
    /// Die Person möchte es nicht, oder am temporären Server wurde sie abgelehnt.
    Declined,
}

/// Die Website, die dieser PC als temporärer Server für Browser bereitstellt.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanWebsite {
    /// Leer, solange sie nicht läuft.
    pub addresses: Vec<String>,
    pub browsers: Vec<LocalBrowser>,
}

/// Ein Browser, der an diesem PC angefragt hat.
///
/// Sperren gibt es hier nicht. Ein neues Fenster wäre schon ein neuer Browser.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalBrowser {
    pub id: String,
    /// Selbst eingetippt und nicht geprüft.
    pub name: String,
    /// Steht auch im Browser. So lässt sich vergleichen, wer da fragt.
    pub code: String,
    pub state: LocalDeviceState,
}

/// Was die App gerade am temporären Server tut.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TempServerState {
    #[default]
    Unused,
    /// Dieser PC ist eingesprungen.
    Hosting,
    /// Es klappt gerade nicht, mit Grund.
    Failed(String),
    Searching,
    /// Die Anfrage liegt am PC und ist noch offen.
    Waiting,
    Connected,
    /// Der PC lässt dieses Gerät nicht herein, mit Grund.
    Refused(String),
}

/// Ein Gerät, das an diesem PC angefragt hat.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LocalDevice {
    pub id: String,
    /// Name der Person nach dem Ausweis des Geräts.
    pub name: String,
    pub state: LocalDeviceState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LocalDeviceState {
    Requested,
    /// Darf herein, auch beim nächsten Ausfall ohne neue Anfrage.
    Accepted,
    /// Darf nur bei diesem Ausfall herein.
    AcceptedOnce,
    Rejected,
    Blocked,
}

/// Was die Person am PC mit einem Gerät tut.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceDecision {
    /// Lässt es herein und merkt sich das für die nächsten Ausfälle.
    Accept,
    /// Lässt es nur bei diesem Ausfall herein.
    AcceptOnce,
    /// Lehnt eine Anfrage ab oder wirft ein angenommenes Gerät raus.
    Reject,
    Block,
    Unblock,
}
