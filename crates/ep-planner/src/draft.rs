//! Eingaben aus Formularen. Zahlen kommen als Text, wie die Person sie tippt.

use planner_core::model::{Cable, Feed, FixtureType, Settings, Trade};

use crate::field::*;

/// So viele Geräte lassen sich auf einmal anlegen.
pub const MAX_NEW_FIXTURES: u32 = 500;

const MAX_NAME: usize = 200;
const MAX_AMPS: f64 = 1000.0;
const MAX_WATTS: f64 = 1_000_000.0;
const MAX_CIRCUITS: u32 = 100;
const MAX_LENGTH_M: f64 = 10_000.0;
const MAX_AREA_MM2: f64 = 1000.0;

/// Namen der beiden Eingaben einer Leitung in [`Problem`]. Gespeichert werden
/// sie zusammen in einem Feld.
pub const CABLE_LENGTH: &str = "cable.length";
pub const CABLE_AREA: &str = "cable.area";

/// Was an einer Eingabe nicht stimmt: das Feld aus [`crate::field`],
/// [`CABLE_LENGTH`] oder [`CABLE_AREA`], und der Text dazu.
pub type Problem = (&'static str, String);

/// Zahl zum Bearbeiten, mit Komma und ohne überflüssige Nullen.
pub fn number_text(number: f64) -> String {
    let text = format!("{number:.3}").replace('.', ",");
    text.trim_end_matches('0').trim_end_matches(',').to_owned()
}

/// Liest eine Zahl ohne Vorzeichen.
///
/// Punkte sind nicht erlaubt: „1.500“ kann 1500 oder 1,5 heißen, und beim
/// Strom wäre ein Fehler um das Tausendfache gefährlich.
fn read_decimal(text: &str) -> Option<f64> {
    let (whole, fraction) = text.split_once(',').unwrap_or((text, "0"));
    let is_digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if !is_digits(whole) || !is_digits(fraction) {
        return None;
    }
    format!("{whole}.{fraction}").parse().ok()
}

/// Eine ganze Zahl bis `max`. Leer zählt als 0.
pub fn read_count(text: &str, max: u32) -> Option<u32> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0);
    }
    let is_digits = text.bytes().all(|byte| byte.is_ascii_digit());
    let count = text.parse().ok().filter(|_| is_digits)?;
    (count <= max).then_some(count)
}

/// Sammelt alle Fehler auf einmal.
#[derive(Default)]
struct Checker(Vec<Problem>);

impl Checker {
    fn fail(&mut self, field: &'static str, text: impl Into<String>) {
        self.0.push((field, text.into()));
    }

    fn name(&mut self, field: &'static str, text: &str) -> String {
        let text = text.trim();
        if text.is_empty() {
            self.fail(field, "Bitte gib einen Namen ein.");
        } else if text.chars().count() > MAX_NAME {
            let error = format!("Das ist zu lang. Erlaubt sind {MAX_NAME} Zeichen.");
            self.fail(field, error);
        }
        text.to_owned()
    }

    /// Leer ergibt `None`.
    fn optional(&mut self, field: &'static str, text: &str, min: f64, max: f64) -> Option<f64> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        let number = read_decimal(text).filter(|number| (min..=max).contains(number));
        if number.is_none() {
            let (min, max) = (number_text(min), number_text(max));
            self.fail(
                field,
                format!("Bitte gib eine Zahl von {min} bis {max} ein, ohne Tausenderpunkt."),
            );
        }
        number
    }

    fn required(&mut self, field: &'static str, text: &str, min: f64, max: f64) -> f64 {
        if text.trim().is_empty() {
            self.fail(field, "Bitte gib eine Zahl ein.");
        }
        self.optional(field, text, min, max).unwrap_or_default()
    }

    fn count(&mut self, field: &'static str, text: &str, max: u32) -> u32 {
        read_count(text, max).unwrap_or_else(|| {
            self.fail(field, format!("Bitte gib eine ganze Zahl bis {max} ein."));
            0
        })
    }

    fn cable(&mut self, draft: &CableDraft) -> Cable {
        Cable {
            length_m: self.optional(CABLE_LENGTH, &draft.length, 0.0, MAX_LENGTH_M),
            area_mm2: self.optional(CABLE_AREA, &draft.area, 0.1, MAX_AREA_MM2),
        }
    }

    fn finish<T>(self, value: T) -> Result<T, Vec<Problem>> {
        if self.0.is_empty() {
            Ok(value)
        } else {
            Err(self.0)
        }
    }
}

/// Eingaben für eine Leitung. Leer heißt unbekannt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CableDraft {
    pub length: String,
    pub area: String,
}

impl From<&Cable> for CableDraft {
    fn from(cable: &Cable) -> Self {
        Self {
            length: cable.length_m.map(number_text).unwrap_or_default(),
            area: cable.area_mm2.map(number_text).unwrap_or_default(),
        }
    }
}

impl CableDraft {
    pub fn check(&self) -> Result<Cable, Vec<Problem>> {
        let mut checker = Checker::default();
        let cable = checker.cable(self);
        checker.finish(cable)
    }
}

/// Eingaben für eine Zuleitung.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedDraft {
    pub name: String,
    pub amps: String,
    pub three_phase: bool,
    pub fuse: String,
    pub circuits_per_phase: String,
    pub circuit_amps: String,
    pub outlets: String,
    pub outlet_amps: String,
    pub cable: CableDraft,
}

impl From<&Feed> for FeedDraft {
    fn from(feed: &Feed) -> Self {
        Self {
            name: feed.name.clone(),
            amps: number_text(feed.amps),
            three_phase: feed.phases == 3,
            fuse: feed.fuse.map(number_text).unwrap_or_default(),
            circuits_per_phase: feed.circuits_per_phase.to_string(),
            circuit_amps: number_text(feed.circuit_amps),
            outlets: feed.three_phase_outlets.to_string(),
            outlet_amps: number_text(feed.three_phase_amps),
            cable: (&feed.cable).into(),
        }
    }
}

impl FeedDraft {
    pub fn check(&self) -> Result<Feed, Vec<Problem>> {
        let mut checker = Checker::default();
        let default = Feed::default();
        let name = checker.name(FEED_NAME, &self.name);
        let amps = checker.required(FEED_MILLIAMPS, &self.amps, 1.0, MAX_AMPS);
        let fuse = checker.optional(FEED_FUSE, &self.fuse, 1.0, MAX_AMPS);
        let circuits_per_phase =
            checker.count(FEED_CIRCUITS, &self.circuits_per_phase, MAX_CIRCUITS);
        // Was gerade ausgeblendet ist, darf das Speichern nicht aufhalten.
        let (three_phase_outlets, three_phase_amps) = if self.three_phase {
            (
                checker.count(FEED_OUTLETS, &self.outlets, MAX_CIRCUITS),
                checker.required(FEED_OUTLET_MILLIAMPS, &self.outlet_amps, 1.0, MAX_AMPS),
            )
        } else {
            (0, default.three_phase_amps)
        };
        let circuit_amps =
            checker.required(FEED_CIRCUIT_MILLIAMPS, &self.circuit_amps, 1.0, MAX_AMPS);
        let cable = checker.cable(&self.cable);
        if checker.0.is_empty() && circuits_per_phase == 0 && three_phase_outlets == 0 {
            checker.fail(
                FEED_CIRCUITS,
                "Ohne Stromkreise lässt sich nichts anschließen.",
            );
        }
        checker.finish(Feed {
            name,
            amps,
            phases: if self.three_phase { 3 } else { 1 },
            fuse,
            circuits_per_phase,
            circuit_amps,
            three_phase_outlets,
            three_phase_amps,
            cable,
            ..default
        })
    }
}

/// Eingaben für einen Gerätetyp.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TypeDraft {
    pub name: String,
    pub trade: Trade,
    /// Leer heißt unbekannt, nicht 0 W.
    pub watts: String,
    pub cos_phi: String,
    pub three_phase: bool,
}

impl From<&FixtureType> for TypeDraft {
    fn from(kind: &FixtureType) -> Self {
        Self {
            name: kind.name.clone(),
            trade: kind.trade,
            watts: kind.watts.map(number_text).unwrap_or_default(),
            cos_phi: kind.cos_phi.map(number_text).unwrap_or_default(),
            three_phase: kind.three_phase,
        }
    }
}

impl TypeDraft {
    /// `before` liefert alles, was nicht im Formular steht.
    pub fn check(&self, before: &FixtureType) -> Result<FixtureType, Vec<Problem>> {
        let mut checker = Checker::default();
        let name = checker.name(TYPE_NAME, &self.name);
        let watts = checker.optional(TYPE_MILLIWATTS, &self.watts, 0.0, MAX_WATTS);
        let cos_phi = checker.optional(TYPE_COS_PHI, &self.cos_phi, 0.1, 1.0);
        let is_unchanged = self.watts.trim() == Self::from(before).watts;
        checker.finish(FixtureType {
            name,
            trade: self.trade,
            watts: if is_unchanged { before.watts } else { watts },
            cos_phi,
            three_phase: self.three_phase,
            watts_source: if is_unchanged {
                before.watts_source.clone()
            } else if watts.is_some() {
                "manuell".to_owned()
            } else {
                String::new()
            },
            ..before.clone()
        })
    }
}

/// Eingaben für die Annahmen. Anteile stehen in Prozent.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SettingsDraft {
    pub voltage: String,
    pub cos_phi: String,
    pub reserve: String,
    pub simultaneity: String,
    pub max_imbalance: String,
    /// Leer heißt unbegrenzt.
    pub max_per_circuit: String,
    pub max_voltage_drop: String,
}

impl From<&Settings> for SettingsDraft {
    fn from(settings: &Settings) -> Self {
        let percent = |share: f64| number_text(share * 100.0);
        Self {
            voltage: number_text(settings.voltage),
            cos_phi: number_text(settings.cos_phi),
            reserve: percent(settings.reserve),
            simultaneity: percent(settings.simultaneity),
            max_imbalance: percent(settings.max_imbalance),
            max_per_circuit: match settings.max_per_circuit {
                0 => String::new(),
                max => max.to_string(),
            },
            max_voltage_drop: percent(settings.max_voltage_drop),
        }
    }
}

impl SettingsDraft {
    /// `before` liefert alles, was nicht im Formular steht.
    pub fn check(&self, before: &Settings) -> Result<Settings, Vec<Problem>> {
        let mut checker = Checker::default();
        // 400 V wären die Spannung zwischen zwei Außenleitern. Damit käme zu
        // wenig Strom heraus.
        let voltage = checker.required(VOLTAGE, &self.voltage, 100.0, 277.0);
        let cos_phi = checker.required(COS_PHI, &self.cos_phi, 0.1, 1.0);
        let reserve = checker.required(RESERVE, &self.reserve, 0.0, 90.0);
        let simultaneity = checker.required(SIMULTANEITY, &self.simultaneity, 1.0, 100.0);
        let max_imbalance = checker.required(IMBALANCE, &self.max_imbalance, 0.0, 100.0);
        let max_per_circuit = checker.count(MAX_PER_CIRCUIT, &self.max_per_circuit, 1000);
        let max_voltage_drop =
            checker.required(MAX_VOLTAGE_DROP, &self.max_voltage_drop, 0.1, 10.0);
        checker.finish(Settings {
            voltage,
            cos_phi,
            reserve: reserve / 100.0,
            simultaneity: simultaneity / 100.0,
            max_imbalance: max_imbalance / 100.0,
            max_per_circuit,
            max_voltage_drop: max_voltage_drop / 100.0,
            ..before.clone()
        })
    }
}
