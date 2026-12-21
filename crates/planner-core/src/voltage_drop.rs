//! Spannungsfall auf Kupferleitungen bis 16 mm², die ganze Last am Leitungsende gerechnet.
//!
//! Alle Anteile beziehen sich auf die Nennspannung, I · cos φ ist der Wirkstrom:
//!
//! - Einphasig: Δu = 2 · l · I · cos φ / (κ · S · U)
//! - Dreiphasig, symmetrisch: Δu = √3 · l · I · cos φ / (κ · S · U_LL) = l · I · cos φ / (κ · S · U)
//! - Dreiphasig, ungleich belastet: Zum Wirkstrom der Phase kommt der ganze Strom im Neutralleiter dazu.
//!   Das rechnet eher zu viel als zu wenig.
//!
//! Quellen stehen in der `README.md`.
use crate::model::*;
use crate::power::PowerReport;
use serde::Serialize;
use std::collections::BTreeSet;

/// Leitfähigkeit von Kupfer in m/(Ω·mm²).
pub const COPPER: f64 = 56.0;
/// Darüber zählt auch der induktive Widerstand der Leitung, den die Formel nicht kennt.
pub const MAX_AREA_MM2: f64 = 16.0;

const EPS: f64 = 1e-9;

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum DropStatus {
    /// Es fehlt eine Angabe. Das heißt ausdrücklich nicht, dass alles in Ordnung ist.
    #[default]
    NotChecked,
    Ok,
    TooHigh,
}

/// Ergebnis für eine Leitung oder den ganzen Weg bis zum Gerät.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct VoltageDrop {
    pub status: DropStatus,
    /// Anteil der Nennspannung (0,04 = 4 %). Bei `NotChecked` leer.
    /// Bei `TooHigh` kann eine Angabe fehlen, dann ist es der Mindestwert.
    pub share: Option<f64>,
    /// Zum Anzeigen, etwa "nicht geprüft: Länge fehlt".
    pub text: String,
}

/// Widerstand eines Leiters in Ohm oder der Grund, warum er sich nicht berechnen lässt.
pub fn resistance(c: &Cable) -> Result<f64, &'static str> {
    match (c.length_m, c.area_mm2) {
        (Some(l), _) if !l.is_finite() || l < 0.0 => Err("Länge ist ungültig"),
        (_, Some(a)) if !a.is_finite() || a <= 0.0 => Err("Querschnitt ist ungültig"),
        (Some(0.0), _) => Ok(0.0),
        (None, None) => Err("Länge und Querschnitt fehlen"),
        (None, _) => Err("Länge fehlt"),
        (_, None) => Err("Querschnitt fehlt"),
        (_, Some(a)) if a > MAX_AREA_MM2 => Err("Formel gilt nur bis 16 mm²"),
        (Some(l), Some(a)) => Ok(l / (COPPER * a)),
    }
}

/// Bewertet die bekannten Teilstücke. Liegt schon ihre Summe über der Grenze, wird auch
/// mit fehlenden Angaben gewarnt.
fn judge(parts: &[Result<f64, String>], limit: f64) -> VoltageDrop {
    let open = |why: &str| VoltageDrop {
        text: format!("nicht geprüft: {why}"),
        ..Default::default()
    };
    if !limit.is_finite() || limit < 0.0 {
        return open("Grenzwert ist ungültig");
    }
    let share: f64 = parts.iter().flatten().sum();
    // Vergleiche mit NaN sind immer falsch und sähen sonst wie "in Ordnung" aus.
    if !share.is_finite() {
        return open("Ergebnis ist keine Zahl");
    }
    let missing = parts.iter().find_map(|p| p.as_ref().err());
    let percent = de(share * 100.0);
    if share > limit + EPS {
        let least = if missing.is_some() { "mindestens " } else { "" };
        return VoltageDrop {
            status: DropStatus::TooHigh,
            share: Some(share),
            text: format!(
                "Spannungsfall {least}{percent} %, eingestellt sind höchstens {} %",
                de(limit * 100.0)
            ),
        };
    }
    match missing {
        Some(why) => open(why),
        None => VoltageDrop {
            status: DropStatus::Ok,
            share: Some(share),
            text: format!("Spannungsfall {percent} %"),
        },
    }
}

/// Trägt den Spannungsfall in die fertige Stromrechnung ein.
/// `incomplete` sind Stromkreise, deren Last nicht vollständig bekannt ist.
pub(crate) fn check(p: &Project, r: &mut PowerReport, incomplete: &BTreeSet<usize>) {
    let s = &p.settings;
    let limit = s.max_voltage_drop;
    let load_open = "Last ist nicht vollständig bekannt";
    let none = Cable::default();
    for (feed, load) in p.feeds.iter().zip(&mut r.feeds) {
        let own: Vec<usize> = (0..r.circuits.len())
            .filter(|&k| r.circuits[k].feed == feed.id)
            .collect();
        // Wirkstrom je Phase, Gleichzeitigkeit wie bei der Zuleitung.
        let mut active = vec![0.0; load.phases.len()];
        for &k in &own {
            let c = &r.circuits[k];
            match c.phase {
                Some(ph) => active[ph] += c.watts / s.voltage,
                None => active
                    .iter_mut()
                    .for_each(|v| *v += c.watts / s.voltage / 3.0),
            }
        }
        for v in &mut active {
            *v *= s.simultaneity.clamp(0.0, 1.0);
        }
        // Strom, der durch den Neutralleiter zurückfließt.
        let back = |ph: usize| load.neutral.unwrap_or(active[ph]);
        let supply = |ph: usize| -> Result<f64, String> {
            let ohm = resistance(&feed.cable).map_err(|e| format!("Zuleitung, {e}"))?;
            if ohm == 0.0 {
                return Ok(0.0);
            }
            if own.iter().any(|k| incomplete.contains(k)) {
                return Err(load_open.into());
            }
            Ok(ohm * (active[ph] + back(ph)) / s.voltage)
        };
        let supplies: Vec<_> = (0..active.len()).map(supply).collect();
        let worst = |v: &[Result<f64, String>]| {
            v.iter()
                .cloned()
                .reduce(|a, b| Ok(a?.max(b?)))
                .unwrap_or(Ok(0.0))
        };
        load.voltage_drop = judge(&[worst(&supplies)], limit);
        for &k in &own {
            let c = &mut r.circuits[k];
            if c.fixtures.is_empty() && !incomplete.contains(&k) {
                c.voltage_drop.text = "nicht geprüft: kein Gerät angeschlossen".into();
                continue;
            }
            let cable = p.circuit_cables.get(&c.id).unwrap_or(&none);
            let own_drop = resistance(cable).map_err(String::from).and_then(|ohm| {
                if ohm > 0.0 && incomplete.contains(&k) {
                    return Err(load_open.into());
                }
                let amps = c.watts / s.voltage;
                // Einphasig hin und zurück, dreiphasig ein Drittel je Phase ohne Rückweg.
                let amps = if c.phase.is_some() {
                    amps * 2.0
                } else {
                    amps / 3.0
                };
                Ok(ohm * amps / s.voltage)
            });
            let before = match c.phase {
                Some(ph) => supplies[ph].clone(),
                None => worst(&supplies),
            };
            c.voltage_drop = judge(&[own_drop, before], limit);
        }
    }
}
