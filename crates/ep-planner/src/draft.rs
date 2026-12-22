//! Eingaben aus Formularen. Zahlen kommen als Text, wie die Person sie tippt.

use planner_core::{
    dmx::{SLOTS, parse_address},
    model::{Cable, Feed, Fixture, FixtureType, Node, Patch, Settings, Trade},
};

use crate::field::*;

/// So viele Geräte lassen sich auf einmal anlegen.
pub const MAX_NEW_FIXTURES: u32 = 500;

/// So viele Ausgänge darf ein Node haben.
pub const MAX_OUTPUTS: u32 = 64;
/// Namen der drei Eingaben einer Position in [`Problem`].
pub const AXES: [&str; 3] = ["x", "y", "z"];

/// Mehr Universen kennt sACN nicht (ANSI E1.31).
const MAX_UNIVERSE: u32 = 63_999;
const MAX_METRES: f64 = 10_000.0;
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

/// Wie [`read_decimal`], auch mit Minus davor. Leer zählt als 0.
fn read_metres(text: &str) -> Option<f64> {
    let text = text.trim();
    if text.is_empty() {
        return Some(0.0);
    }
    let positive = text.strip_prefix(['-', '−']);
    let metres = read_decimal(positive.unwrap_or(text))?;
    let is_allowed = metres <= MAX_METRES;
    is_allowed.then_some(if positive.is_some() { -metres } else { metres })
}

fn metres_text(metres: f64) -> String {
    let text = number_text(metres);
    if text == "-0" { "0".to_owned() } else { text }
}

/// Zum Beispiel „2.101“ für Universum 2, Adresse 101.
pub fn patch_text(patch: Patch) -> String {
    format!("{}.{}", patch.universe, patch.address)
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

    fn position(&mut self, texts: &[String; 3]) -> [f64; 3] {
        let mut position = [0.0; 3];
        for ((axis, text), metres) in AXES.into_iter().zip(texts).zip(&mut position) {
            match read_metres(text) {
                Some(read) => *metres = read,
                None => self.fail(
                    axis,
                    "Bitte gib Meter ein, zum Beispiel 2,5 oder -4, ohne Tausenderpunkt.",
                ),
            }
        }
        position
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
    /// Belegt ein Gerät mehrere Bereiche, stehen sie mit Plus dazwischen.
    pub channels: String,
}

impl From<&FixtureType> for TypeDraft {
    fn from(kind: &FixtureType) -> Self {
        Self {
            name: kind.name.clone(),
            trade: kind.trade,
            watts: kind.watts.map(number_text).unwrap_or_default(),
            cos_phi: kind.cos_phi.map(number_text).unwrap_or_default(),
            three_phase: kind.three_phase,
            channels: channels_text(&kind.channels),
        }
    }
}

fn channels_text(channels: &[u32]) -> String {
    let channels: Vec<String> = channels.iter().map(u32::to_string).collect();
    channels.join(" + ")
}

/// Leer heißt: braucht kein DMX.
fn read_channels(text: &str) -> Option<Vec<u32>> {
    if text.trim().is_empty() {
        return Some(Vec::new());
    }
    text.split('+')
        .map(|part| read_count(part, SLOTS).filter(|channels| *channels > 0))
        .collect()
}

impl TypeDraft {
    /// `before` liefert alles, was nicht im Formular steht.
    pub fn check(&self, before: &FixtureType) -> Result<FixtureType, Vec<Problem>> {
        let mut checker = Checker::default();
        let name = checker.name(TYPE_NAME, &self.name);
        let watts = checker.optional(TYPE_MILLIWATTS, &self.watts, 0.0, MAX_WATTS);
        let cos_phi = checker.optional(TYPE_COS_PHI, &self.cos_phi, 0.1, 1.0);
        let original = Self::from(before);
        let is_unchanged = self.watts.trim() == original.watts;
        let channels = if self.channels == original.channels {
            before.channels.clone()
        } else {
            read_channels(&self.channels).unwrap_or_else(|| {
                checker.fail(
                    TYPE_CHANNELS,
                    format!("Bitte gib eine Zahl von 1 bis {SLOTS} ein, mehrere Bereiche mit +."),
                );
                Vec::new()
            })
        };
        checker.finish(FixtureType {
            name,
            trade: self.trade,
            watts: if is_unchanged { before.watts } else { watts },
            cos_phi,
            three_phase: self.three_phase,
            channels,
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

/// Eingaben für Position und Adressen eines Geräts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PatchDraft {
    /// In Metern, siehe [`AXES`].
    pub position: [String; 3],
    /// Eine je Bereich des Gerätetyps. Leer heißt: noch keine Adresse.
    pub addresses: Vec<String>,
    pub shared_address: bool,
}

impl PatchDraft {
    pub fn new(fixture: &Fixture, kind: &FixtureType) -> Self {
        let address = |index| fixture.patch.get(index).copied().flatten();
        Self {
            position: [fixture.x, fixture.y, fixture.z].map(metres_text),
            addresses: (0..kind.channels.len())
                .map(|index| address(index).map(patch_text).unwrap_or_default())
                .collect(),
            shared_address: fixture.shared_address,
        }
    }

    /// `before` liefert alles, was nicht im Formular steht.
    pub fn check(&self, before: &Fixture, kind: &FixtureType) -> Result<Fixture, Vec<Problem>> {
        let mut checker = Checker::default();
        let [x, y, z] = checker.position(&self.position);
        let original = Self::new(before, kind);
        let mut patch = before.patch.clone();
        for (index, text) in self.addresses.iter().enumerate() {
            if original.addresses.get(index) == Some(text) {
                continue;
            }
            if patch.len() <= index {
                patch.resize(index + 1, None);
            }
            let channels = kind.channels.get(index).copied().unwrap_or(1);
            match read_patch(text, channels) {
                Ok(read) => patch[index] = read,
                Err(error) => checker.fail(FIXTURE_PATCH, error),
            }
        }
        checker.finish(Fixture {
            x,
            y,
            z,
            patch,
            shared_address: self.shared_address,
            ..before.clone()
        })
    }
}

fn read_patch(text: &str, channels: u32) -> Result<Option<Patch>, String> {
    if text.trim().is_empty() {
        return Ok(None);
    }
    let patch = parse_address(text)
        .filter(|patch| patch.universe <= MAX_UNIVERSE)
        .ok_or("Bitte gib Universum und Adresse ein, zum Beispiel 2.101.")?;
    let last = (SLOTS + 1).saturating_sub(channels).max(1);
    if patch.address > last {
        return Err(format!(
            "Mit {channels} Kanälen passt das Gerät höchstens auf Adresse {}.{last}.",
            patch.universe
        ));
    }
    Ok(Some(patch))
}

/// Eingaben für einen Node.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct NodeDraft {
    pub name: String,
    pub position: [String; 3],
    /// Festes Universum je Ausgang. Leer heißt: frei wählbar.
    pub outputs: Vec<String>,
}

impl From<&Node> for NodeDraft {
    fn from(node: &Node) -> Self {
        Self {
            name: node.name.clone(),
            position: [node.x, node.y, node.z].map(metres_text),
            outputs: node
                .ports
                .iter()
                .map(|port| {
                    port.map(|universe| universe.to_string())
                        .unwrap_or_default()
                })
                .collect(),
        }
    }
}

impl NodeDraft {
    pub fn check(&self) -> Result<Node, Vec<Problem>> {
        let mut checker = Checker::default();
        let name = checker.name(NODE_NAME, &self.name);
        let [x, y, z] = checker.position(&self.position);
        if self.outputs.is_empty() || self.outputs.len() > MAX_OUTPUTS as usize {
            checker.fail(
                NODE_OUTPUTS,
                format!("Ein Node braucht 1 bis {MAX_OUTPUTS} Ausgänge."),
            );
        }
        let mut ports = Vec::new();
        for (text, number) in self.outputs.iter().zip(1..) {
            let universe = read_count(text, MAX_UNIVERSE);
            if universe.is_none() {
                checker.fail(
                    NODE_OUTPUTS,
                    format!("Ausgang {number}: Bitte gib ein Universum bis {MAX_UNIVERSE} ein."),
                );
            }
            ports.push(universe.filter(|universe| *universe > 0));
        }
        checker.finish(Node {
            id: String::new(),
            name,
            x,
            y,
            z,
            ports,
        })
    }
}

/// Eingaben für die Grenzen einer DMX-Linie.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LimitsDraft {
    pub max_per_line: String,
    pub max_line_m: String,
    pub slack_m: String,
}

impl From<&Settings> for LimitsDraft {
    fn from(settings: &Settings) -> Self {
        Self {
            max_per_line: settings.max_per_line.to_string(),
            max_line_m: number_text(settings.max_line_m),
            slack_m: number_text(settings.slack_m),
        }
    }
}

impl LimitsDraft {
    /// `before` liefert alles, was nicht im Formular steht.
    pub fn check(&self, before: &Settings) -> Result<Settings, Vec<Problem>> {
        let mut checker = Checker::default();
        // Mehr als 32 Empfänger erlaubt RS-485 ohne Splitter nicht.
        let max_per_line = checker.count(MAX_PER_LINE, &self.max_per_line, 32);
        if checker.0.is_empty() && max_per_line == 0 {
            checker.fail(MAX_PER_LINE, "Bitte gib mindestens 1 ein.");
        }
        let max_line_m = checker.required(MAX_LINE_LENGTH, &self.max_line_m, 1.0, MAX_METRES);
        let slack_m = checker.required(CABLE_SLACK, &self.slack_m, 0.0, 100.0);
        checker.finish(Settings {
            max_per_line,
            max_line_m,
            slack_m,
            ..before.clone()
        })
    }
}
