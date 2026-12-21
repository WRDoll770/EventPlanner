//! Rechenkern für Strom- und DMX-Planung, ohne Netz, Uhr und Dateizugriff.
//!
//! Die Ergebnisse sind eine Planungshilfe. Eine Elektrofachkraft muss den Plan prüfen.
//! Annahmen und Grenzen stehen in der `README.md` dieses Pakets.
mod wiring;

pub mod dmx;
pub mod import;
pub mod model;
pub mod power;
pub mod voltage_drop;

use serde::Serialize;

/// Gesamtauswertung eines Projekts.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub power: power::PowerReport,
    pub dmx: dmx::DmxReport,
    /// Alle Meldungen aus Strom und DMX, Fehler zuerst.
    pub issues: Vec<model::Issue>,
}

pub fn report(p: &model::Project) -> Report {
    let (power, dmx) = (power::evaluate(p), dmx::evaluate(p));
    let mut issues: Vec<_> = power.issues.iter().chain(&dmx.issues).cloned().collect();
    issues.sort_by_key(|i| i.severity);
    Report { power, dmx, issues }
}
