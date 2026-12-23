//! Nachrichten zwischen Originalgerät und Server beim Tempshare.
//!
//! Alles läuft als JSON über einen WebSocket, nur der Inhalt der Dateien als
//! Bytes, siehe [`PartHeader`]. Den Ablauf beschreibt `docs/server.md`.
//!
//! Schlüssel, Links und Nachrichten haben bewusst kein `Debug`, damit weder
//! Geheimnisse noch Dateinamen in einem Protokoll landen.

use std::{error::Error, fmt, str::FromStr};

use ep_core::{Chunk, FileStamp, Id, WallTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    Fault, Unreadable,
    hex::{Hex, IdText},
    message::to_json,
};

mod encryption;
mod place;
mod shares;

pub use encryption::ShareKeys;
pub use place::{Place, Ways};
pub use shares::{
    Approved, AtTempServer, DirectPassword, Online, Over, Share, Shares, Status, Transfer,
    TransferState, millis,
};

/// Hier meldet sich das Originalgerät an.
pub const PATH: &str = "/api/temp-shares";
/// Davor steht die Adresse des Servers, dahinter der [`Link`].
pub const PAGE_PATH: &str = "/s/";

/// So viele Bytes gehören höchstens zu einer Prüfsumme (`blake3`), siehe
/// [`ServerMessage::Checksum`]. Teilt der Empfänger eine große Datei in solche Blöcke,
/// lässt sich jede Prüfsumme schnell berechnen und ein Abbruch kostet wenig.
pub const CHECKSUM_BLOCK: u64 = 256 * 1024 * 1024;

/// Grenzen, die der Server durchsetzt.
pub mod limits {
    /// Dateien in einem Tempshare.
    pub const FILES: usize = 100;
    /// Zeichen eines Dateinamens.
    pub const NAME: usize = 255;
    /// Zeichen eines Passworts.
    pub const PASSWORD: usize = 256;
    /// Gleichzeitige Tempshares eines Kontos, auch abgelaufene.
    pub const SHARES: usize = 20;
    /// Gleichzeitige Downloads aus allen Tempshares eines Kontos.
    pub const DOWNLOADS: usize = 10;
    /// Gleichzeitige Vorschauen aus allen Tempshares eines Kontos. Weitere warten
    /// kurz. Sie zählen nicht als Downloads und nehmen ihnen keinen Platz weg.
    pub const PREVIEWS: usize = 8;
    /// Eine ganze Nachricht. Ein Stück einer Datei hat darin Platz.
    pub const MESSAGE: usize = 2 * 1024 * 1024;
}

/// Zeiten für die Verbindung zum temporären Server. Sie sind kürzer als beim
/// Hauptserver, damit ein Wechsel seiner Adresse schnell auffällt.
pub mod lan_times {
    use std::time::Duration;

    pub const PING_EVERY: Duration = Duration::from_secs(5);
    /// Auch bei langsamem WLAN kommt in dieser Zeit ein ganzes Stück an.
    pub const SILENCE: Duration = Duration::from_secs(20);
}

/// Damit weist sich das Originalgerät als Absender aus.
///
/// Er muss zufällig sein und bleibt auf dem Gerät. Der [`Link`] ist daraus
/// berechnet, aber nicht umgekehrt. Wer nur den Link hat, kann deshalb nach einem
/// Neustart des Servers nichts anderes unter ihm anbieten.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ShareKey(Hex<[u8; 32]>);

impl ShareKey {
    pub const fn from_bytes(random: [u8; 32]) -> Self {
        Self(Hex(random))
    }

    pub fn link(&self) -> Link {
        let digest = self.derive("link");
        let (secret, _) = digest.split_at(16);
        let secret = secret.try_into().expect("das sind 16 Bytes");
        Link(IdText(Id::from_u128(u128::from_be_bytes(secret))))
    }

    /// Steht nach dem richtigen Passwort im Cookie, wenn die Seite aus dem lokalen Netz
    /// kommt. Beim Hauptserver gilt ein anderer Wert, denn hier kann jemand mitlesen.
    pub fn local_access(&self, password: &str) -> [u8; 32] {
        self.derive(&format!("direct access {password}"))
    }

    /// Ein eigener Wert für jeden `purpose`. Aus einem lassen sich weder die
    /// anderen noch der Schlüssel berechnen.
    pub fn derive(&self, purpose: &str) -> [u8; 32] {
        Sha256::new()
            .chain_update("EventPlanner temp share v1 ")
            .chain_update(self.0.0)
            .chain_update(purpose)
            .finalize()
            .into()
    }
}

/// Das Geheimnis im Link, 128 Bit. Wer es hat, darf laden.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Link(IdText);

impl Link {
    /// Der Teil der Adresse nach dem Servernamen.
    pub fn path(self) -> String {
        format!("{PAGE_PATH}{}", self.0.0)
    }
}

impl FromStr for Link {
    type Err = InvalidLink;

    fn from_str(text: &str) -> Result<Self, InvalidLink> {
        text.parse()
            .map(|id| Self(IdText(id)))
            .map_err(|_| InvalidLink)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidLink;

impl fmt::Display for InvalidLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Dieser Link ist unvollständig")
    }
}

impl Error for InvalidLink {}

/// Was die Seite hinter einem Link einer App statt HTML nennt.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedPage {
    /// Wer teilt.
    pub sender: String,
    /// Die Nummer einer Datei ist ihre Stelle in dieser Liste, von 0 an.
    pub files: Vec<SharedPageFile>,
    /// Fehlt noch das richtige Passwort?
    pub needs_password: bool,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedPageFile {
    pub name: String,
    pub size: u64,
}

impl SharedPage {
    /// Mit diesem Wert in der Kopfzeile `Accept` kommt sie statt der HTML-Seite.
    pub const MEDIA_TYPE: &str = "application/json";

    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        serde_json::from_str(text).map_err(Unreadable)
    }
}

/// Eine Datei, die das Originalgerät anbietet.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OfferedFile {
    /// Ohne Ordner.
    pub name: String,
    pub size: u64,
    /// Millisekunden seit 1970.
    pub modified_at: u64,
}

impl OfferedFile {
    pub const fn stamp(&self) -> FileStamp {
        FileStamp {
            size: self.size,
            modified_at: WallTime::from_unix_millis(self.modified_at),
        }
    }
}

/// Dateien, die die Person im Fenster des Systems gewählt hat. Die Oberfläche der
/// Desktop-App erfährt davon nur dies und nie, wo sie liegen.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChosenFiles {
    /// Damit teilt die Oberfläche genau diese Auswahl.
    pub id: String,
    pub files: Vec<OfferedFile>,
}

/// Alles zum Teilen, was die Desktop-App ihrer Oberfläche zeigt.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ShareOverview {
    /// Steigt mit jeder Änderung.
    pub version: u64,
    pub shares: Shares,
    pub is_connected: bool,
    /// Ist die Verbindung weg oder gar nicht erst zustande gekommen?
    pub is_broken: bool,
    /// Woran die Verbindung scheitert, falls es nicht am Netz liegt.
    pub problem: Option<String>,
    /// Zuletzt aus [`ServerMessage::LocalAddress`].
    pub local_address: Option<String>,
    /// Vorhanden, solange dieser Rechner die Dateien im lokalen Netz selbst anbietet.
    pub direct: Option<DirectAccess>,
    /// Vorhanden, solange ein temporärer Server die Dateien weiterreicht.
    #[serde(default)]
    pub temp_server: Option<TempServerAccess>,
    /// Wem das Gerät gehört, über das sich Dateien online anbieten lassen, obwohl dieses
    /// kein Internet hat.
    #[serde(default)]
    pub online_through: Option<String>,
    /// Läuft die Verbindung zum Hauptserver gerade über dieses andere Gerät? Dann kennt er
    /// nur, was dort erlaubt ist.
    #[serde(default)]
    pub is_detour: bool,
    /// Die Person will die App schließen, obwohl sie noch teilt.
    pub asks_to_close: bool,
}

/// Wie die Dateien über den temporären Server zu den Empfängern kommen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TempServerAccess {
    /// Dieser Rechner ist es selbst. Seine Adressen stehen in
    /// [`ShareOverview::direct`].
    Here,
    /// Dieses Gerät ist mit ihm verbunden.
    Connected {
        /// Dort erreichen ihn die Empfänger, etwa `http://192.168.1.7:8481`. Fehlt,
        /// solange er noch keinen Zugang geöffnet hat.
        address: Option<String>,
    },
}

/// Der Zugang, den die Desktop-App im lokalen Netz selbst öffnet, wenn dort kein
/// Server steht.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectAccess {
    /// Die vermutlich passende steht vorn. Leer, solange der Rechner in keinem Netz
    /// ist.
    pub addresses: Vec<DirectAddress>,
    /// Hat ihn schon ein anderes Gerät erreicht? Dann blockiert keine Firewall.
    pub was_reached: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectAddress {
    /// Zum Beispiel `http://192.168.1.7:8481`.
    pub server: String,
    /// So nennt das System den Netzwerkanschluss, etwa „WLAN“ oder `en0`.
    pub network: String,
}

/// Vom Originalgerät an den Server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DeviceMessage {
    /// Legt einen Tempshare an oder meldet ihn nach einem Abbruch wieder an.
    ///
    /// Kennt der Server ihn noch, gelten Dauer und Passwort von damals weiter.
    /// Sonst zählt diese Nachricht, zum Beispiel nach einem Neustart des Servers.
    /// Deshalb gehört hier immer die restliche Zeit hinein.
    Offer {
        key: ShareKey,
        files: Vec<OfferedFile>,
        password: Option<String>,
        duration_ms: u64,
        /// Versteht das Gerät [`ServerMessage::Checksum`]? Ältere Apps und Seiten
        /// kennen das nicht und nennen es deshalb auch nicht.
        #[serde(default)]
        has_checksums: bool,
    },
    /// Verlängert, auch nach dem Ablauf.
    Extend { link: Link, duration_ms: u64 },
    /// Beendet sofort, auch laufende Downloads.
    End { link: Link },
    /// Antwort auf [`ServerMessage::Read`], wenn das Lesen nicht geht.
    Failed { request: u64, problem: ReadProblem },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReadProblem {
    /// Das Gerät merkt selbst, dass sich die Datei geändert hat.
    FileChanged,
    /// Die Datei fehlt oder lässt sich nicht lesen.
    #[serde(other)]
    Unreadable,
}

/// Vom Server an das Originalgerät.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    /// Antwort auf `Offer` und `Extend`. Bei 0 ist der Tempshare abgelaufen und
    /// lässt sich noch verlängern.
    Shared { link: Link, remaining_ms: u64 },
    /// Antwort auf `Offer` und `Extend`, wenn es nicht geht.
    Refused { link: Link, reason: Refusal },
    /// Der Tempshare ist beendet, auf Wunsch oder weil das Recht fehlt. Auch alle
    /// Downloads daraus sind abgebrochen.
    Ended { link: Link },
    /// Das Gerät soll diesen Teil lesen und mit einem [`PartHeader`] und den
    /// Bytes antworten.
    ///
    /// Bei `length` 0 will der Server nur Größe und Änderungszeit wissen. Darauf
    /// wartet ein neuer Empfänger, deshalb gehört diese Antwort vor alle Stücke,
    /// die noch nicht gelesen sind.
    Read {
        request: u64,
        link: Link,
        /// Stelle in der Liste aus `Offer`, von 0 an.
        file: usize,
        start: u64,
        length: u64,
    },
    /// Das Gerät soll die Prüfsumme (`blake3`) dieses Teils berechnen und wie bei
    /// `Read` antworten, nur mit ihren 32 Bytes statt des Inhalts. Der Teil ist
    /// höchstens [`CHECKSUM_BLOCK`] lang.
    ///
    /// Kommt nur, wenn das Gerät es im `Offer` angekündigt hat. Ein älteres würde nie
    /// antworten.
    Checksum {
        request: u64,
        link: Link,
        file: usize,
        start: u64,
        length: u64,
    },
    /// Jemand lädt. `start` und `end` sind der verlangte Teil der Datei.
    DownloadStarted {
        download: u64,
        link: Link,
        file: usize,
        start: u64,
        end: u64,
    },
    /// Bis hierhin hat der Server die Datei weitergereicht.
    DownloadProgress { download: u64, position: u64 },
    /// Danach kommt zu diesem Download nichts mehr.
    DownloadEnded {
        download: u64,
        result: DownloadResult,
    },
    /// Kommt vom Hauptserver nach dem Verbinden zuerst und danach bei jeder Änderung.
    /// Der temporäre Server nennt sie, sobald er seinen Zugang geöffnet hat.
    LocalAddress {
        /// Unter dieser Adresse erreichen Geräte im selben Netz den Server, etwa
        /// `https://lan.example.com`. Fehlt, solange keine eingetragen ist.
        address: Option<String>,
    },
    /// Der temporäre Server hört auf, weil ein Hauptserver zurück ist. Er reicht nur noch
    /// zu Ende, was gerade jemand lädt, und trennt danach.
    Closing,
    /// Letzte Nachricht vor dem Trennen.
    Fault { fault: Fault },
    /// Von einem neueren Server.
    #[serde(other)]
    Unknown,
}

/// Warum der Server einen Tempshare nicht anlegt oder verlängert.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Refusal {
    /// Das Recht „Kurz teilen“ fehlt.
    NotAllowed,
    /// Das Konto teilt schon zu viel gleichzeitig, siehe [`limits::SHARES`].
    TooMany,
    /// Anzahl oder Namen der Dateien oder das Passwort passen nicht.
    BadOffer,
    /// Diesen Tempshare gibt es nicht oder er ist beendet.
    NotFound,
    #[serde(other)]
    Unknown,
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotAllowed => "Dir fehlt das Recht „Kurz teilen“",
            Self::TooMany => "Du teilst schon zu viel gleichzeitig. Bitte beende zuerst etwas",
            Self::BadOffer => "Diese Dateien oder dieses Passwort gehen so nicht",
            Self::NotFound => "Das Teilen wurde schon beendet",
            Self::Unknown => "Der Server lehnt das Teilen ab",
        })
    }
}

impl Error for Refusal {}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadResult {
    /// Alles ist weitergereicht.
    Finished,
    ShareEnded,
    FileChanged,
    Unreadable,
    /// Der Empfänger hat abgebrochen oder lange nichts abgenommen.
    RecipientGone,
    #[serde(other)]
    Failed,
}

impl fmt::Display for DownloadResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Finished => "Fertig geladen",
            Self::ShareEnded => "Das Teilen wurde beendet",
            Self::FileChanged => "Die Datei wurde während des Downloads geändert",
            Self::Unreadable => "Die Datei lässt sich nicht mehr lesen",
            Self::RecipientGone => "Der Empfänger hat abgebrochen",
            Self::Failed => "Bei der Übertragung ist ein Fehler aufgetreten",
        })
    }
}

/// Steht vor den Bytes, die das Originalgerät schickt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PartHeader {
    /// Aus [`ServerMessage::Read`].
    pub request: u64,
    /// Stand der Datei direkt nach dem Lesen.
    pub file: FileStamp,
}

impl PartHeader {
    pub const LENGTH: usize = 24;

    /// Eine ganze Antwort: Kopf und Inhalt.
    pub fn frame(self, content: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(Self::LENGTH + content.len());
        for number in [
            self.request,
            self.file.size,
            self.file.modified_at.as_unix_millis(),
        ] {
            frame.extend(number.to_be_bytes());
        }
        frame.extend(content);
        frame
    }

    /// Der Inhalt beginnt nach [`Self::LENGTH`] Bytes.
    pub fn decode(frame: &[u8]) -> Option<Self> {
        let (numbers, _) = frame.get(..Self::LENGTH)?.as_chunks();
        let [request, size, modified_at] = numbers else {
            return None;
        };
        Some(Self {
            request: u64::from_be_bytes(*request),
            file: FileStamp {
                size: u64::from_be_bytes(*size),
                modified_at: WallTime::from_unix_millis(u64::from_be_bytes(*modified_at)),
            },
        })
    }
}

impl DeviceMessage {
    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        serde_json::from_str(text).map_err(Unreadable)
    }
}

impl ServerMessage {
    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &str) -> Result<Self, Unreadable> {
        serde_json::from_str(text).map_err(Unreadable)
    }

    pub const fn read(request: u64, link: Link, file: usize, chunk: Chunk) -> Self {
        Self::Read {
            request,
            link,
            file,
            start: chunk.start,
            length: chunk.length,
        }
    }

    pub const fn checksum(request: u64, link: Link, file: usize, chunk: Chunk) -> Self {
        Self::Checksum {
            request,
            link,
            file,
            start: chunk.start,
            length: chunk.length,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key() -> ShareKey {
        ShareKey::from_bytes([7; 32])
    }

    #[test]
    fn link_belongs_to_exactly_one_key() {
        let link = key().link();
        assert!(link == key().link());
        assert!(link != ShareKey::from_bytes([8; 32]).link());

        // Diese Form darf sich nie ändern, sonst gelten gedruckte Codes nicht mehr.
        assert_eq!(link.path(), "/s/3deda66706db505be359a17cf3315c45");
        let text = link.path().replace(PAGE_PATH, "");
        assert!(text.parse() == Ok(link));
        for wrong in ["", "abc", &text.to_uppercase(), &format!("{text}0")] {
            assert!(wrong.parse::<Link>().is_err(), "{wrong}");
        }
        // Der Schlüssel lässt sich aus nichts ablesen, was der Server zeigt.
        assert_ne!(key().derive("link"), key().derive("access"));
    }

    #[test]
    fn messages_survive_as_json() {
        let link = key().link();
        let offer = DeviceMessage::Offer {
            key: key(),
            files: vec![OfferedFile {
                name: "Plan ä.pdf".into(),
                size: u64::MAX,
                modified_at: 5,
            }],
            password: None,
            duration_ms: 1,
            has_checksums: true,
        };
        let failed = DeviceMessage::Failed {
            request: 3,
            problem: ReadProblem::FileChanged,
        };
        for message in [offer, failed, DeviceMessage::End { link }] {
            assert!(DeviceMessage::from_json(&message.to_json()).unwrap() == message);
        }
        let chunk = Chunk {
            start: 1,
            length: 2,
        };
        for message in [
            ServerMessage::read(9, link, 0, chunk),
            ServerMessage::checksum(9, link, 0, chunk),
            ServerMessage::Ended { link },
            ServerMessage::Refused {
                link,
                reason: Refusal::TooMany,
            },
            ServerMessage::LocalAddress { address: None },
            ServerMessage::LocalAddress {
                address: Some("https://lan.example.com".to_owned()),
            },
        ] {
            assert!(ServerMessage::from_json(&message.to_json()).unwrap() == message);
        }
    }

    #[test]
    fn old_apps_survive_new_messages() {
        let message = ServerMessage::from_json(r#"{"type":"neu","link":1}"#).unwrap();
        assert!(message == ServerMessage::Unknown);
        let old = r#"{"type":"offer","key":KEY,"files":[],"password":null,"duration_ms":1}"#;
        let key = serde_json::to_string(&key()).unwrap();
        let offer = DeviceMessage::from_json(&old.replace("KEY", &key)).unwrap();
        let has_checksums =
            matches!(offer, DeviceMessage::Offer { has_checksums, .. } if has_checksums);
        assert!(!has_checksums);
        assert!(DeviceMessage::from_json(r#"{"type":"neu"}"#).is_err());
        assert!(DeviceMessage::from_json(r#"{"type":"end","link":"kurz"}"#).is_err());
    }

    #[test]
    fn parts_carry_the_state_of_the_file() {
        let header = PartHeader {
            request: 1,
            file: FileStamp {
                size: u64::MAX,
                modified_at: WallTime::from_unix_millis(3),
            },
        };
        let frame = header.frame(b"Inhalt");
        assert_eq!(PartHeader::decode(&frame), Some(header));
        assert_eq!(&frame[PartHeader::LENGTH..], b"Inhalt");
        assert_eq!(PartHeader::decode(&frame[..23]), None);
    }
}
