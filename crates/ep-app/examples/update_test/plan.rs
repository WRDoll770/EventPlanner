//! Was der Test und die App voneinander wissen müssen.
//!
//! Es steht in einer Datei, weil die App unter Windows vom Installationsprogramm
//! neu gestartet wird und Umgebungsvariablen dabei verloren gehen können.

use std::{env, path::PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
pub struct Plan {
    pub server: String,
    /// Einmalcode für die Einrichtung.
    pub code: String,
    /// Auf diesen Stand soll sich die App bringen.
    pub target: String,
}

pub fn folder() -> PathBuf {
    env::temp_dir().join("event-planner-update-test")
}

pub fn plan_file() -> PathBuf {
    folder().join("plan.json")
}

/// Hier meldet die App ihr Ergebnis.
pub fn result_file() -> PathBuf {
    folder().join("ergebnis.txt")
}

pub const SUCCESS: &str = "Das Update hat geklappt.";
