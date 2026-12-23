//! Tempshare: reicht Dateien vom Originalgerät an Empfänger weiter, ohne sie zu
//! speichern.
//!
//! Das tut der Hauptserver für alle Geräte und die Desktop-App für ihre eigenen
//! Dateien, wenn im lokalen Netz kein Server steht. Als temporärer Server tut sie es
//! auch für andere. Beide bringen nur mit, was sie unterscheidet, siehe [`Host`].
//!
//! Dateinamen, Links und Schlüssel gehören nicht ins Protokoll.

pub mod attachment;
mod checksum;
mod download;
pub mod link_page;
mod page;
mod relay;

use std::{
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use axum::{
    http::{HeaderMap, header::COOKIE},
    response::Response,
};
use ep_core::{Id, WallTime};
use ep_sync::temp_share::{OfferedFile, limits};

pub use checksum::checksum;
pub use download::download;
pub use page::{enter_password, show};
pub use relay::{ConnectionId, Device, Part, PasswordGate, Relay, ToDevice, Wanted};

/// Die Seite hinter einem Link. Dazu gehören [`show`] und [`enter_password`].
pub const PAGE: &str = "/s/{link}";
/// Eine Datei daraus, siehe [`download`].
pub const FILE: &str = "/s/{link}/{file}";

/// Prüfsumme eines Teils davon, siehe [`checksum`](checksum()).
pub const CHECKSUM: &str = "/s/{link}/{file}/checksum";

/// Wer etwas teilt.
pub trait Owner: Send + Sync + 'static {
    fn account(&self) -> Id;
    /// Den sehen Empfänger.
    fn name(&self) -> &str;
}

/// Wer Seite und Dateien ausliefert.
pub trait Host: Clone + Send + Sync + 'static {
    type Owner: Owner;

    fn relay(&self) -> &Arc<Relay<Self::Owner>>;

    /// Passt das Passwort zu [`PasswordGate::hash`]? Lässt es sich gerade nicht
    /// prüfen, bekommt der Empfänger die Antwort aus dem Fehler.
    fn matches(
        &self,
        password: String,
        hash: String,
    ) -> impl Future<Output = Result<bool, Response>> + Send;

    /// Kommt diese Anfrage über HTTPS?
    fn is_protected(&self, headers: &HeaderMap) -> bool;
}

pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(';'))
        .find_map(|pair| {
            let (found, value) = pair.trim().split_once('=')?;
            (found == name).then_some(value)
        })
}

/// Ersetzt, was einen Pfad ergäbe oder den Namen anders aussehen ließe, als er
/// ist. Mit umgekehrter Schreibrichtung sähe `fdp.exe` sonst aus wie `exe.pdf`.
pub fn safe_name(name: &str) -> String {
    let is_unsafe = |character: char| {
        character.is_control()
            || matches!(
                character,
                '/' | '\\'
                    | '\u{61c}'
                    | '\u{200b}'..='\u{200f}'
                    | '\u{2028}'..='\u{202e}'
                    | '\u{2060}'..='\u{2069}'
                    | '\u{feff}'
            )
    };
    name.trim().replace(is_unsafe, "_")
}

/// Hält das Angebot die Grenzen aus [`limits`] ein?
pub fn is_valid_offer(files: &[OfferedFile], password: Option<&str>) -> bool {
    let is_length = |text: &str, longest| (1..=longest).contains(&text.chars().count());
    (1..=limits::FILES).contains(&files.len())
        && files
            .iter()
            .all(|file| is_length(file.name.trim(), limits::NAME))
        && password.is_none_or(|password| is_length(password, limits::PASSWORD))
}

fn now() -> WallTime {
    // Eine Uhr vor 1970 ist verstellt. Dann gilt 1970.
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    WallTime::from_unix_millis(since_epoch.as_millis() as u64)
}
