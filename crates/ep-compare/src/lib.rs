//! Erkennt die Art einer Datei am Inhalt und vergleicht zwei Texte
//! zeilenweise oder zwei ZIP-Archive Eintrag für Eintrag, für die Entscheidung
//! bei einem Dateikonflikt.
//!
//! Die Dateien kommen von anderen und können beliebig gebaut sein. Deshalb
//! wird hier nichts ausgeführt, aufgelöst oder nachgeladen: XML, HTML und SVG
//! sind einfach Text. Zu große Dateien werden abgelehnt, bevor der Vergleich
//! beginnt.
//!
//! Dieses Paket greift nicht auf Netz, Uhr oder Dateien zu und läuft auch im
//! Browser.

mod archive;
mod compare;
mod kind;
mod matches;
mod text;

pub use archive::{Archive, ArchiveEntry, ArchiveError, EntryChange, EntryKind};
pub use compare::{Comparison, Row, Section, Side};
pub use kind::FileKind;
pub use text::{Encoding, Line, LineEnding, Text, TextError};
