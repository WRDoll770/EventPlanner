//! Was der Server über ein Update der Desktop-App sagt. Den Ablauf beschreibt
//! `docs/APP-UPDATES.md`.
//!
//! Nichts davon ist vertrauenswürdig, bevor die App die Unterschrift des Pakets
//! geprüft hat.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

/// Antwortet mit einem [`AppUpdate`]. Ohne Pakete bleibt die Antwort leer (`204`).
/// Darunter liegen die Pakete, zum Beispiel `/api/app-update/app.AppImage`.
pub const PATH: &str = "/api/app-update";

/// Die Pakete eines Stands. So steht es auch in `updates.json` neben ihnen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppUpdate {
    /// Zum Beispiel `0.1.0+1766448000`. Muss zu den Unterschriften passen.
    pub release: String,
    /// Der kurze Commit, nur zum Anzeigen.
    pub commit: Option<String>,
    /// Je System und Art der Installation, benannt wie bei Tauri, zum Beispiel
    /// `windows-x86_64-nsis`.
    pub packages: BTreeMap<String, AppPackage>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppPackage {
    /// Dateiname ohne Ordner.
    pub file: String,
    /// In Bytes. In `updates.json` fehlt die Größe, der Server ergänzt sie.
    #[serde(default)]
    pub size: u64,
    /// Von `tauri signer sign`, also Minisign in Base64.
    pub signature: String,
}

/// Besteht der Name nur aus Zeichen, die in jeder Adresse und auf jedem System
/// harmlos sind? Damit führt er nie aus dem Ordner heraus.
pub fn is_plain_file_name(name: &str) -> bool {
    let is_plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
    (1..=200).contains(&name.len()) && !name.starts_with('.') && name.bytes().all(is_plain)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_stay_in_their_folder() {
        assert!(is_plain_file_name("event-planner_0.1.0_x64-setup.exe"));
        for name in [
            "", ".", "..", ".sig", "a/b", "a\\b", "a b", "ä", "a%2Fb", "c:a",
        ] {
            assert!(!is_plain_file_name(name), "{name}");
        }
        assert!(!is_plain_file_name(&"a".repeat(201)));
    }
}
