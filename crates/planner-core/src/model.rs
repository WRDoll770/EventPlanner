//! Datenmodell. Längen in Metern, Leistung in Watt, Strom in Ampere.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    /// Spannung Außenleiter gegen Neutralleiter.
    pub voltage: f64,
    /// Leistungsfaktor, wenn der Gerätetyp keinen eigenen hat.
    pub cos_phi: f64,
    /// Anteil des Nennstroms, der frei bleiben soll (0,2 = 20 %).
    pub reserve: f64,
    /// Gleichzeitigkeit, wirkt nur auf die Zuleitung, nie auf den Endstromkreis.
    pub simultaneity: f64,
    /// Ab dieser Abweichung (größte minus kleinste Phase, bezogen auf die Belastbarkeit) wird gewarnt.
    pub max_imbalance: f64,
    /// Ab diesem Spannungsfall bis zum Gerät wird gewarnt, Anteil der Nennspannung.
    pub max_voltage_drop: f64,
    /// Höchstzahl Geräte je Stromkreis (Einschaltstrom), 0 = keine Grenze.
    pub max_per_circuit: u32,
    /// Höchstzahl DMX-Geräte je Linie.
    pub max_per_line: u32,
    /// Höchstlänge einer DMX-Linie.
    pub max_line_m: f64,
    /// Zugabe je Kabelstück.
    pub slack_m: f64,
}
impl Default for Settings {
    fn default() -> Self {
        Settings {
            voltage: 230.0,
            cos_phi: 0.9,
            reserve: 0.2,
            simultaneity: 1.0,
            max_imbalance: 0.25,
            max_voltage_drop: 0.04,
            max_per_circuit: 0,
            max_per_line: 24,
            max_line_m: 300.0,
            slack_m: 1.0,
        }
    }
}

/// Gewerk. Ton soll getrennten Strom bekommen, alle anderen dürfen sich Stromkreise teilen.
#[derive(
    Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Hash,
)]
#[serde(rename_all = "lowercase")]
pub enum Trade {
    #[default]
    Light,
    Sound,
    Video,
    Other,
}
impl Trade {
    pub fn label(self) -> &'static str {
        match self {
            Trade::Light => "Licht",
            Trade::Sound => "Ton",
            Trade::Video => "Video",
            Trade::Other => "Sonstiges",
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct FixtureType {
    pub id: String,
    pub name: String,
    pub mode: String,
    pub trade: Trade,
    pub watts: Option<f64>,
    pub cos_phi: Option<f64>,
    /// Drehstromanschluss mit gleicher Last auf allen drei Phasen, etwa Kettenzüge oder große Dimmer.
    /// `watts` ist dann die Leistung des ganzen Geräts.
    pub three_phase: bool,
    /// Kanalzahl je DMX-Break, in Reihenfolge der Breaks.
    pub channels: Vec<u32>,
    /// Woher die Wattzahl stammt: "manuell", "gdtf", "gdtf-lampe" oder leer.
    /// "gdtf-vorgabe": In der Datei stand nur der Vorgabewert der Norm, `watts` ist deshalb leer.
    pub watts_source: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Patch {
    pub universe: u32,
    pub address: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Fixture {
    pub id: String,
    pub name: String,
    pub fid: String,
    pub type_id: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Ein Eintrag je Break des Typs, null = nicht gepatcht.
    pub patch: Vec<Option<Patch>>,
    /// Stromkreis-Kennung, siehe [`Feed::circuits`].
    pub circuit: Option<String>,
    pub circuit_locked: bool,
    /// Teilt sich die Adresse absichtlich mit anderen (Multipatch).
    pub shared_address: bool,
}

/// Kupferleitung. Fehlt eine Angabe, wird der Spannungsfall nicht geprüft.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Cable {
    /// Einfache Länge, 0 = keine Leitung dazwischen.
    pub length_m: Option<f64>,
    /// Querschnitt je Leiter in mm².
    pub area_mm2: Option<f64>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Feed {
    pub id: String,
    pub name: String,
    /// Nennstrom der Steckvorrichtung.
    pub amps: f64,
    /// 1 oder 3.
    pub phases: u8,
    /// Vorgeschaltete Sicherung, falls kleiner als der Nennstrom.
    pub fuse: Option<f64>,
    /// Endstromkreise je Phase am Verteiler.
    pub circuits_per_phase: u32,
    /// Absicherung eines Endstromkreises.
    pub circuit_amps: f64,
    /// Drehstromanschlüsse am Verteiler für dreiphasige Geräte, nur bei `phases` = 3.
    pub three_phase_outlets: u32,
    /// Absicherung je Phase eines Drehstromanschlusses.
    pub three_phase_amps: f64,
    /// Leitung vom Anschluss bis zum Verteiler.
    pub cable: Cable,
    pub x: f64,
    pub y: f64,
    pub z: f64,
}
impl Default for Feed {
    fn default() -> Self {
        Feed {
            id: String::new(),
            name: String::new(),
            amps: 16.0,
            phases: 1,
            fuse: None,
            circuits_per_phase: 1,
            circuit_amps: 16.0,
            three_phase_outlets: 0,
            three_phase_amps: 16.0,
            cable: Cable::default(),
            x: 0.0,
            y: 0.0,
            z: 0.0,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Circuit {
    pub id: String,
    pub feed: usize,
    /// Phase ab 0, `None` = Drehstromanschluss auf allen dreien.
    pub phase: Option<usize>,
    pub number: u32,
    /// Absicherung je Phase.
    pub amps: f64,
}

impl Feed {
    /// Strom je Phase, den die Zuleitung höchstens liefern darf.
    pub fn rating(&self) -> f64 {
        match self.fuse {
            Some(f) if f > 0.0 => f.min(self.amps),
            _ => self.amps,
        }
        .max(0.0)
    }
    pub fn phase_count(&self) -> usize {
        if self.phases == 3 { 3 } else { 1 }
    }
    /// Kennung eines Stromkreises: `<Zuleitung>/L<Phase>/<Nummer>`,
    /// eines Drehstromanschlusses: `<Zuleitung>/3P/<Nummer>`.
    pub fn circuits(&self, index: usize) -> Vec<Circuit> {
        let amps = self.circuit_amps.max(0.0).min(self.rating());
        let mut v = vec![];
        for n in 1..=self.circuits_per_phase.min(200) {
            for p in 0..self.phase_count() {
                v.push(Circuit {
                    id: format!("{}/L{}/{}", self.id, p + 1, n),
                    feed: index,
                    phase: Some(p),
                    number: n,
                    amps,
                });
            }
        }
        if self.phase_count() == 3 {
            let amps = self.three_phase_amps.max(0.0).min(self.rating());
            v.extend((1..=self.three_phase_outlets.min(200)).map(|n| Circuit {
                id: format!("{}/3P/{}", self.id, n),
                feed: index,
                phase: None,
                number: n,
                amps,
            }));
        }
        v
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// Universum je Ausgang, null = frei wählbar.
    pub ports: Vec<Option<u32>>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Line {
    pub id: String,
    pub node: String,
    /// Ausgang ab 0.
    pub port: usize,
    pub universe: u32,
    /// Geräte in Reihenfolge der Verkabelung.
    pub fixtures: Vec<String>,
    pub locked: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Project {
    pub name: String,
    pub settings: Settings,
    pub types: Vec<FixtureType>,
    pub fixtures: Vec<Fixture>,
    pub feeds: Vec<Feed>,
    /// Leitung vom Verteiler bis zum letzten Gerät, Schlüssel ist die Stromkreis-Kennung.
    pub circuit_cables: BTreeMap<String, Cable>,
    pub nodes: Vec<Node>,
    pub lines: Vec<Line>,
}

impl Project {
    pub fn type_map(&self) -> BTreeMap<&str, &FixtureType> {
        self.types.iter().map(|t| (t.id.as_str(), t)).collect()
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Issue {
    pub severity: Severity,
    pub area: String,
    pub code: String,
    pub text: String,
    /// Betroffene Geräte, Zuleitungen, Nodes oder Linien.
    pub refs: Vec<String>,
    /// Die Werte hinter einer Warnung oder einem Hinweis, etwa `load_ma` = `14500`.
    /// Fehler haben keine, denn sie lassen sich nicht bestätigen.
    ///
    /// Bestätigungen in der Checkliste hängen an `code`, `refs` und diesen Werten.
    /// Ändert sich ihre Schreibweise, sind alle alten Bestätigungen ungültig.
    #[serde(default)]
    pub cause: BTreeMap<String, String>,
}
impl Issue {
    pub fn new(
        severity: Severity,
        area: &str,
        code: &str,
        text: String,
        refs: Vec<String>,
    ) -> Self {
        Issue {
            severity,
            area: area.into(),
            code: code.into(),
            text,
            refs,
            cause: BTreeMap::new(),
        }
    }
    pub(crate) fn because(mut self, name: &str, value: impl ToString) -> Self {
        self.cause.insert(name.into(), value.to_string());
        self
    }
}

/// Tausendstel für [`Issue::cause`]. Gerundet, damit die Reihenfolge beim
/// Zusammenzählen nichts ausmacht.
pub(crate) fn milli(v: f64) -> i64 {
    (v * 1000.0).round() as i64
}

/// Deutsche Zahl mit höchstens einer Nachkommastelle.
pub fn de(v: f64) -> String {
    let r = (v * 10.0).round() / 10.0;
    if r.fract() == 0.0 {
        format!("{r:.0}")
    } else {
        format!("{r:.1}").replace('.', ",")
    }
}

/// "1 Gerät", "2 Geräte".
pub fn devices(n: usize) -> String {
    if n == 1 {
        "1 Gerät".into()
    } else {
        format!("{n} Geräte")
    }
}
