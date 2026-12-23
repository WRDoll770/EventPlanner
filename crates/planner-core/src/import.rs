//! Einlesen von .gdtf (DIN SPEC 15800) und .mvr (DIN SPEC 15801).
use crate::dmx::{SLOTS, parse_address};
use crate::model::*;
use crate::wiring::{self, Device, Link};
use roxmltree::Node as Xml;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{Cursor, Read};

/// Obergrenze je entpackter Datei, schützt vor Zip-Bomben.
const MAX_FILE: u64 = 64 << 20;
/// Vorgabewert der Norm für `Beam/PowerConsumption`. Manche Programme schreiben ihn aus, obwohl niemand etwas
/// angegeben hat. Auch `LampType` hilft nicht beim Unterscheiden, er ist dann oft ebenso falsch.
const DEFAULT_LAMP_WATTS: f64 = 1000.0;
/// Grenzen für Anschlüsse je Gerät, damit eine verfälschte Datei nicht den Speicher füllt.
const MAX_WIRINGS: usize = 10_000;
const MAX_DEPTH: usize = 40;
/// Längster erlaubter Name einer Geometrie, in Bytes. Sonst füllen wenige lange Namen den Speicher.
const MAX_NAME: usize = 255;
/// So viele Schritte darf das Zählen der Kanäle je Datei dauern. Übliche Dateien brauchen einige Tausend. Verweise
/// lassen sich aber so schachteln, dass eine kleine Datei Milliarden davon verlangt.
const MAX_STEPS: u64 = 5_000_000;
/// So viele Angaben darf ein Element haben. `roxmltree` vergleicht jede mit jeder und bräuchte sonst Minuten.
const MAX_ATTRIBUTES: usize = 1000;

#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Mode {
    pub name: String,
    /// Kanalzahl je Break, Schlüssel ist die Break-Nummer.
    pub breaks: BTreeMap<u32, u32>,
    pub watts: Option<f64>,
    pub watts_source: String,
    pub cos_phi: Option<f64>,
    /// Geometrie nicht vollständig ausgewertet: Kanalzahl unsicher, Leistung bleibt leer.
    pub incomplete: bool,
}
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Gdtf {
    pub name: String,
    pub manufacturer: String,
    /// `FixtureTypeID`, wie sie in der Datei steht. Alle Fassungen eines Geräts sollen dieselbe haben.
    pub fixture_type_id: String,
    /// Beschreibung der neuesten `Revision`. Leer, wenn es keine gibt.
    pub revision: String,
    pub modes: Vec<Mode>,
    /// Anschlüsse, auf die Kabelverbindungen im MVR verweisen.
    pub wiring: Vec<Wiring>,
}
/// Ein `WiringObject` mit den Angaben, die für Kabel zählen.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Wiring {
    /// Pfad ab der Geometrieliste, Namen mit Punkt getrennt.
    pub path: String,
    /// `SignalType`, etwa "DMX512" oder "Power".
    pub signal: String,
    /// `ComponentType`, etwa "Input" oder "Output".
    pub component: String,
}
impl Wiring {
    pub fn name(&self) -> &str {
        self.path.rsplit('.').next().unwrap_or(&self.path)
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Import {
    pub types: Vec<FixtureType>,
    pub fixtures: Vec<Fixture>,
    /// Nodes, Splitter und Pulte, an denen übernommene Linien beginnen.
    pub nodes: Vec<Node>,
    /// Aus Kabelverbindungen. Beginnt eine Kette ohne Node, ist `Line::node` leer.
    pub lines: Vec<Line>,
    pub skipped_connections: Vec<Skipped>,
    pub notes: Vec<String>,
}
/// Eine Kabelverbindung, die nicht übernommen wurde.
#[derive(Clone, Debug, Default, Serialize, PartialEq)]
pub struct Skipped {
    pub from: String,
    /// Name des Ziels. Fehlt es in der Datei, steht hier seine Kennung.
    pub to: String,
    pub reason: String,
}

fn open(bytes: &[u8]) -> Result<zip::ZipArchive<Cursor<&[u8]>>, String> {
    zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|_| "Die Datei ist kein lesbares ZIP-Archiv".to_string())
}
/// Name zum Vergleichen: Groß- und Kleinschreibung und Leerzeichen am Rand oder vor der Endung zählen nicht.
fn file_key(name: &str) -> String {
    let name = name.trim().to_lowercase();
    match name.strip_suffix(".gdtf") {
        Some(stem) => format!("{}.gdtf", stem.trim_end()),
        None => name,
    }
}
fn read(z: &mut zip::ZipArchive<Cursor<&[u8]>>, name: &str) -> Result<Vec<u8>, String> {
    let real = z
        .file_names()
        .filter_map(Result::ok)
        .map(|n| n.into_owned())
        .filter(|n| file_key(n) == file_key(name))
        // Bei mehreren ähnlichen Namen gewinnt der genau gleiche.
        .max_by_key(|n| n.eq_ignore_ascii_case(name))
        .ok_or(format!("{name} fehlt im Archiv"))?;
    let f = z.by_name(&real).map_err(|e| format!("{name}: {e}"))?;
    let mut v = vec![];
    f.take(MAX_FILE + 1)
        .read_to_end(&mut v)
        .map_err(|e| format!("{name}: {e}"))?;
    if v.len() as u64 > MAX_FILE {
        return Err(format!("{name} ist entpackt größer als 64 MB"));
    }
    Ok(v)
}
fn text(v: Vec<u8>) -> String {
    let s = String::from_utf8_lossy(&v).into_owned();
    s.trim_start_matches('\u{feff}')
        .trim_end_matches('\0')
        .to_string()
}
fn child<'a, 'i>(n: Xml<'a, 'i>, name: &str) -> Option<Xml<'a, 'i>> {
    n.children().find(|c| c.has_tag_name(name))
}
fn txt(n: Xml, name: &str) -> String {
    child(n, name)
        .and_then(|c| c.text())
        .unwrap_or("")
        .trim()
        .to_string()
}
fn num(n: Xml, a: &str) -> Option<f64> {
    n.attribute(a)?
        .trim()
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
}

/// Versatz einer Geometrie: je Break die Startadresse, dazu die für "Overwrite".
#[derive(Clone, Debug, Default)]
struct Ctx {
    offsets: BTreeMap<u32, u32>,
    overwrite: Option<(u32, u32)>,
    referenced: bool,
}

#[derive(Default)]
struct Walk {
    seen: BTreeMap<String, Vec<Ctx>>,
    consumer: f64,
    consumer_n: u32,
    cos: Option<f64>,
    lamp: f64,
    lamp_n: u32,
    /// Mindestens eine Lichtquelle hat nur den Vorgabewert der Norm.
    lamp_default: bool,
    visits: u32,
    /// Verbleibende Schritte für die ganze Datei, siehe [`MAX_STEPS`].
    steps: u64,
    /// Zu groß oder zu tief verschachtelt, die Summen sind unvollständig.
    cut: bool,
}

impl Walk {
    /// Verbraucht Schritte. `false`, wenn keine mehr übrig sind.
    fn spend(&mut self, steps: usize) -> bool {
        let left = self.steps.checked_sub(steps as u64);
        self.steps = left.unwrap_or(0);
        self.cut |= left.is_none();
        left.is_some()
    }
}

fn walk(top: &BTreeMap<&str, Xml>, g: Xml, ctx: &Ctx, depth: u32, w: &mut Walk) {
    w.visits += 1;
    let steps = 1 + g.attributes().len() + ctx.offsets.len();
    if depth > 40 || w.visits > 50_000 || !w.spend(steps) {
        w.cut = true;
        return;
    }
    w.seen
        .entry(g.attribute("Name").unwrap_or("").to_string())
        .or_default()
        .push(ctx.clone());
    match g.tag_name().name() {
        "Beam" => {
            if let Some(p) = num(g, "PowerConsumption") {
                w.lamp += p.max(0.0);
                w.lamp_n += 1;
                w.lamp_default |= p == DEFAULT_LAMP_WATTS;
            }
        }
        "WiringObject" if g.attribute("ComponentType") == Some("Consumer") => {
            if let Some(p) = num(g, "ElectricalPayLoad").filter(|p| *p > 0.0) {
                w.consumer += p;
                w.consumer_n += 1;
                // Bei mehreren Verbrauchern zählt der schlechteste Leistungsfaktor.
                if let Some(c) = num(g, "CosPhi").filter(|c| *c > 0.0 && *c <= 1.0) {
                    w.cos = Some(w.cos.map_or(c, |o: f64| o.min(c)));
                }
            }
        }
        "GeometryReference" => {
            let Some(t) = g.attribute("Geometry").and_then(|n| top.get(n)) else {
                return;
            };
            let mut c = Ctx {
                referenced: true,
                ..Default::default()
            };
            for b in g.children() {
                if !w.spend(1) {
                    return;
                }
                if !b.has_tag_name("Break") {
                    continue;
                }
                let brk = b
                    .attribute("DMXBreak")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(1);
                let off = b
                    .attribute("DMXOffset")
                    .and_then(parse_address)
                    .and_then(|p| (p.universe - 1).checked_mul(SLOTS)?.checked_add(p.address))
                    .unwrap_or(1);
                c.offsets.insert(brk, off);
                c.overwrite = Some((brk, off)); // Der letzte Break gilt für "Overwrite".
            }
            walk(top, *t, &c, depth + 1, w);
            return;
        }
        _ => {}
    }
    for c in g.children() {
        if !w.spend(1) {
            return;
        }
        if c.is_element() && c.attribute("Name").is_some() {
            walk(top, c, ctx, depth + 1, w);
        }
    }
}

fn wirings(geometries: Xml) -> Vec<Wiring> {
    let mut v = vec![];
    for w in geometries
        .descendants()
        .filter(|n| n.has_tag_name("WiringObject"))
    {
        let mut path: Vec<&str> = w
            .ancestors()
            .take_while(|n| *n != geometries)
            .take(MAX_DEPTH + 1)
            .filter_map(|n| n.attribute("Name"))
            .collect();
        if v.len() >= MAX_WIRINGS {
            break;
        }
        if path.len() > MAX_DEPTH {
            continue;
        }
        path.reverse();
        v.push(Wiring {
            path: path.join("."),
            signal: w.attribute("SignalType").unwrap_or("").into(),
            component: w.attribute("ComponentType").unwrap_or("").into(),
        });
    }
    v
}

/// Liest description.xml. Fehlende Angaben bleiben leer; der Vorgabewert 1000 W der Norm wird nicht übernommen.
pub fn gdtf_xml(xml: &str) -> Result<Gdtf, String> {
    // `<` steht in XML nie in einem Wert, und jede Angabe braucht ein Gleichheitszeichen.
    let attributes = |element: &str| element.bytes().filter(|b| *b == b'=').count();
    if xml.split('<').any(|e| attributes(e) > MAX_ATTRIBUTES) {
        return Err("description.xml: ein Element hat zu viele Angaben".into());
    }
    let doc = roxmltree::Document::parse(xml).map_err(|e| format!("description.xml: {e}"))?;
    let ft = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("FixtureType"))
        .ok_or("description.xml: FixtureType fehlt")?;
    let too_long = |n: Xml| {
        let names = [n.attribute("Name"), n.attribute("Geometry")];
        names.into_iter().flatten().any(|n| n.len() > MAX_NAME)
    };
    if ft.descendants().any(too_long) {
        return Err(format!(
            "description.xml: ein Name ist länger als {MAX_NAME} Bytes"
        ));
    }
    let mut g = Gdtf {
        name: [ft.attribute("LongName"), ft.attribute("Name")]
            .into_iter()
            .flatten()
            .find(|s| !s.trim().is_empty())
            .unwrap_or("Unbenannt")
            .trim()
            .into(),
        manufacturer: ft.attribute("Manufacturer").unwrap_or("").trim().into(),
        fixture_type_id: ft.attribute("FixtureTypeID").unwrap_or("").trim().into(),
        revision: child(ft, "Revisions")
            .iter()
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name("Revision"))
            // Das Datum beginnt mit dem Jahr und sortiert deshalb als Text richtig.
            .max_by_key(|n| n.attribute("Date").unwrap_or("").trim())
            .and_then(|n| n.attribute("Text"))
            .unwrap_or("")
            .trim()
            .into(),
        modes: vec![],
        wiring: child(ft, "Geometries").map(wirings).unwrap_or_default(),
    };
    if let Some(n) = ft.attribute("Name").filter(|n| !n.trim().is_empty()) {
        g.name = n.trim().into();
    }
    let top: BTreeMap<&str, Xml> = child(ft, "Geometries")
        .map(|n| {
            n.children()
                .filter(|c| c.is_element())
                .filter_map(|c| Some((c.attribute("Name")?, c)))
                .collect()
        })
        .unwrap_or_default();
    let mut steps = MAX_STEPS;
    for m in child(ft, "DMXModes")
        .iter()
        .flat_map(|n| n.children())
        .filter(|n| n.has_tag_name("DMXMode"))
    {
        let mut w = Walk {
            steps,
            ..Default::default()
        };
        if let Some(root) = m.attribute("Geometry").and_then(|n| top.get(n)) {
            walk(&top, *root, &Ctx::default(), 0, &mut w);
        }
        let mut mode = Mode {
            name: m.attribute("Name").unwrap_or("").trim().into(),
            ..Default::default()
        };
        for c in child(m, "DMXChannels")
            .iter()
            .flat_map(|n| n.children())
            .filter(|n| n.has_tag_name("DMXChannel"))
        {
            // Ab GDTF 1.0 "Offset", davor "Coarse"/"Fine"/"Ultra".
            let mut off: Vec<u32> = c
                .attribute("Offset")
                .unwrap_or("")
                .split(',')
                .filter_map(|v| v.trim().parse().ok())
                .collect();
            if c.attribute("Offset").is_none() {
                off = ["Coarse", "Fine", "Ultra", "Uber"]
                    .iter()
                    .filter_map(|a| c.attribute(*a)?.trim().parse().ok())
                    .collect();
            }
            let Some(hi) = off.into_iter().filter(|v| *v > 0).max() else {
                continue;
            };
            let b = c.attribute("DMXBreak").unwrap_or("1");
            let direct = [Ctx::default()];
            let geometry = c.attribute("Geometry").unwrap_or("");
            let count = w.seen.get(geometry).map_or(1, Vec::len);
            if !w.spend(count) {
                break;
            }
            let ctxs = w
                .seen
                .get(geometry)
                .map(|v| v.as_slice())
                .unwrap_or(&direct);
            for x in ctxs {
                let (brk, start) = match b.parse::<u32>() {
                    Ok(n) => (
                        n,
                        if x.referenced {
                            x.offsets.get(&n).copied().unwrap_or(1)
                        } else {
                            1
                        },
                    ),
                    Err(_) => x.overwrite.unwrap_or((1, 1)),
                };
                let end = hi.saturating_add(start - 1);
                let e = mode.breaks.entry(brk).or_default();
                *e = (*e).max(end);
            }
        }
        steps = w.steps;
        mode.incomplete = w.cut;
        if w.cut {
            // Eine Teilsumme wäre zu klein und sähe trotzdem gültig aus.
        } else if w.consumer_n > 0 {
            mode.watts = Some(w.consumer);
            mode.watts_source = "gdtf".into();
            mode.cos_phi = w.cos;
        } else if w.lamp_default {
            // Auch gemischt mit echten Angaben wäre die Summe falsch.
            mode.watts_source = "gdtf-vorgabe".into();
        } else if w.lamp_n > 0 && w.lamp > 0.0 {
            mode.watts = Some(w.lamp);
            mode.watts_source = "gdtf-lampe".into();
        }
        g.modes.push(mode);
    }
    Ok(g)
}
pub fn gdtf(bytes: &[u8]) -> Result<Gdtf, String> {
    let mut z = open(bytes)?;
    gdtf_description(read(&mut z, "description.xml")?)
}
/// Wie [`gdtf_xml`], nimmt aber den Inhalt der Datei, wie er im Archiv steht.
pub fn gdtf_description(content: Vec<u8>) -> Result<Gdtf, String> {
    gdtf_xml(&text(content))
}

fn to_type(id: String, g: &Gdtf, m: &Mode) -> FixtureType {
    let name = if g.manufacturer.is_empty()
        || g.name
            .to_lowercase()
            .starts_with(&g.manufacturer.to_lowercase())
    {
        g.name.clone()
    } else {
        format!("{} {}", g.manufacturer, g.name)
    };
    FixtureType {
        id,
        name,
        mode: m.name.clone(),
        watts: m.watts,
        cos_phi: m.cos_phi,
        channels: m.breaks.values().copied().collect(),
        watts_source: m.watts_source.clone(),
        ..Default::default()
    }
}
/// Eine .gdtf-Datei ergibt einen Gerätetyp je DMX-Modus.
pub fn import_gdtf(bytes: &[u8]) -> Result<Import, String> {
    let g = gdtf(bytes)?;
    let mut r = Import {
        types: g
            .modes
            .iter()
            .map(|m| to_type(format!("{}|{}|{}", g.manufacturer, g.name, m.name), &g, m))
            .collect(),
        ..Default::default()
    };
    if r.types.is_empty() {
        return Err("Die GDTF-Datei enthält keinen DMX-Modus".into());
    }
    if g.modes.iter().any(|m| m.incomplete) {
        r.notes.push(incomplete_note(&g.name));
    }
    power_note(&mut r);
    Ok(r)
}
fn incomplete_note(name: &str) -> String {
    format!("{name}: Geometrie zu groß oder verschachtelt, Kanäle und Watt bitte prüfen")
}

type M = [[f64; 3]; 4];
const ID: M = [[1., 0., 0.], [0., 1., 0.], [0., 0., 1.], [0., 0., 0.]];
/// `{u}{v}{w}{o}`, Zeilenvektoren, Millimeter.
fn matrix(s: &str) -> Option<M> {
    let v: Vec<f64> = s
        .split(['{', '}', ',', ' ', '\n', '\t', '\r'])
        .filter(|x| !x.is_empty())
        .map(|x| x.parse::<f64>())
        .collect::<Result<_, _>>()
        .ok()?;
    if v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    match v.len() {
        12 => Some(std::array::from_fn(|r| {
            std::array::from_fn(|c| v[r * 3 + c])
        })),
        16 => Some(std::array::from_fn(|r| {
            std::array::from_fn(|c| v[r * 4 + c])
        })),
        _ => None,
    }
}
fn mul(a: &M, p: &M) -> M {
    std::array::from_fn(|r| {
        std::array::from_fn(|c| {
            (0..3).map(|k| a[r][k] * p[k][c]).sum::<f64>() + if r == 3 { p[3][c] } else { 0.0 }
        })
    })
}

/// Position in Metern, auf Millimeter gerundet.
fn metres(m: &M) -> [f64; 3] {
    m[3].map(|v| v.round() / 1000.0)
}

struct Mvr<'z> {
    z: zip::ZipArchive<Cursor<&'z [u8]>>,
    gdtf: BTreeMap<String, Option<Gdtf>>,
    types: BTreeMap<(String, String), usize>,
    out: Import,
    missing: BTreeSet<String>,
    bad_mode: BTreeSet<String>,
    unpatched: usize,
    unplaced: usize,
    devices: Vec<Device>,
    specs: Vec<String>,
    ids: BTreeSet<String>,
}
const DEVICES: [&str; 6] = [
    "Fixture",
    "VideoScreen",
    "Projector",
    "SceneObject",
    "Truss",
    "Support",
];

impl Mvr<'_> {
    fn list(&mut self, n: Xml, parent: &M, depth: u32) {
        if depth > 60 {
            return;
        }
        for o in n.children().filter(|c| c.is_element()) {
            let m = child(o, "Matrix")
                .and_then(|m| matrix(m.text()?))
                .unwrap_or(ID);
            let m = mul(&m, parent);
            let tag = o.tag_name().name();
            if DEVICES.contains(&tag) {
                let before = self.out.fixtures.len();
                self.device(o, tag, &m);
                self.remember(o, &m, before);
            }
            if let Some(c) = child(o, "ChildList") {
                self.list(c, &m, depth + 1);
            }
        }
    }
    /// Merkt sich das Objekt für die Kabelverbindungen. `before` ist die Zahl der Geräte davor.
    fn remember(&mut self, o: Xml, m: &M, before: usize) {
        self.specs.push(txt(o, "GDTFSpec"));
        self.devices.push(Device {
            uuid: o.attribute("uuid").unwrap_or("").trim().to_lowercase(),
            name: o.attribute("name").unwrap_or("").trim().into(),
            gdtf: None,
            position: metres(m),
            fixture: (self.out.fixtures.len() > before).then_some(before),
            links: child(o, "Connections")
                .iter()
                .flat_map(|c| c.children())
                .filter(|n| n.has_tag_name("Connection"))
                .map(|c| {
                    let get = |a| c.attribute(a).unwrap_or("").trim().to_string();
                    Link {
                        own: get("own"),
                        other: get("other"),
                        to: get("toObject").to_lowercase(),
                    }
                })
                .collect(),
        });
    }
    fn connect(&mut self) {
        let linked: BTreeSet<String> = self
            .devices
            .iter()
            .flat_map(|d| d.links.iter().map(|l| l.to.clone()))
            .collect();
        if linked.is_empty() {
            return;
        }
        let (mut gdtfs, mut known) = (vec![], BTreeMap::new());
        for i in 0..self.devices.len() {
            let d = &self.devices[i];
            if d.links.is_empty() && !linked.contains(&d.uuid) {
                continue;
            }
            let spec = self.specs[i].clone();
            self.load(&spec);
            let key = spec.to_lowercase();
            if let Some(Some(g)) = self.gdtf.get(&key) {
                self.devices[i].gdtf = Some(*known.entry(key).or_insert_with(|| {
                    gdtfs.push(g.clone());
                    gdtfs.len() - 1
                }));
            }
        }
        wiring::connect(&self.devices, &gdtfs, &mut self.out);
    }
    /// Liest eine GDTF-Datei aus dem Archiv, jede nur einmal.
    fn load(&mut self, spec: &str) {
        let key = spec.to_lowercase();
        if self.gdtf.contains_key(&key) {
            return;
        }
        let file = if key.ends_with(".gdtf") {
            spec.to_string()
        } else {
            format!("{spec}.gdtf")
        };
        let g = if spec.is_empty() {
            None
        } else {
            read(&mut self.z, &file).and_then(|b| gdtf(&b)).ok()
        };
        self.gdtf.insert(key, g);
    }
    fn type_for(&mut self, spec: &str, mode: &str, name: &str) -> usize {
        let key = (spec.to_lowercase(), mode.to_string());
        if let Some(&i) = self.types.get(&key) {
            return i;
        }
        if !self.gdtf.contains_key(&key.0) {
            self.load(spec);
            if self.gdtf[&key.0].is_none() {
                self.missing.insert(if spec.is_empty() {
                    name.to_string()
                } else {
                    spec.to_string()
                });
            }
        }
        let id = format!("{spec}|{mode}");
        let t = match &self.gdtf[&key.0] {
            Some(g) => match g
                .modes
                .iter()
                .find(|m| m.name == mode)
                .or_else(|| g.modes.iter().find(|m| m.name.eq_ignore_ascii_case(mode)))
            {
                Some(m) => to_type(id, g, m),
                None => {
                    self.bad_mode.insert(format!("{} / {mode}", g.name));
                    let mut t = to_type(
                        id,
                        g,
                        &Mode {
                            name: mode.into(),
                            ..Default::default()
                        },
                    );
                    // Ein einziger Modus ist eindeutig.
                    if let [m] = g.modes.as_slice() {
                        t = to_type(t.id, g, m);
                    }
                    t
                }
            },
            None => FixtureType {
                id,
                name: if spec.is_empty() {
                    name.into()
                } else {
                    spec.trim_end_matches(".gdtf").replace('@', " ")
                },
                mode: mode.into(),
                ..Default::default()
            },
        };
        if let Some(g) = &self.gdtf[&key.0]
            && g.modes.iter().any(|m| m.name == t.mode && m.incomplete)
        {
            self.out
                .notes
                .push(incomplete_note(&format!("{} / {}", g.name, t.mode)));
        }
        self.out.types.push(t);
        self.types.insert(key, self.out.types.len() - 1);
        self.out.types.len() - 1
    }
    fn device(&mut self, o: Xml, tag: &str, m: &M) {
        let addr: BTreeMap<u32, Option<Patch>> = child(o, "Addresses")
            .iter()
            .flat_map(|a| a.children())
            .filter(|a| a.has_tag_name("Address"))
            .map(|a| {
                (
                    a.attribute("break")
                        .and_then(|b| b.trim().parse().ok())
                        .unwrap_or(0),
                    parse_address(a.text().unwrap_or("")),
                )
            })
            .collect();
        let spec = txt(o, "GDTFSpec");
        // Traversen, Deko usw. zählen nur, wenn sie eine DMX-Adresse haben.
        if tag != "Fixture" && (spec.is_empty() || !addr.values().any(|a| a.is_some())) {
            return;
        }
        let name = o.attribute("name").unwrap_or("").trim().to_string();
        let ti = self.type_for(&spec, &txt(o, "GDTFMode"), &name);
        if child(o, "Matrix").is_none() && m[3] == [0.0; 3] {
            self.unplaced += 1;
        }
        let zero = addr.contains_key(&0);
        // MVR zählt Breaks ab 0, GDTF ab 1. Manche Programme schreiben auch im MVR ab 1.
        let breaks: Vec<u32> = self
            .gdtf
            .get(&spec.to_lowercase())
            .and_then(|g| g.as_ref())
            .and_then(|g| g.modes.iter().find(|x| x.name == self.out.types[ti].mode))
            .map(|m| m.breaks.keys().copied().collect())
            .unwrap_or_else(|| vec![1]);
        let patch: Vec<Option<Patch>> = breaks
            .iter()
            .map(|b| {
                addr.get(&if zero { b.saturating_sub(1) } else { *b })
                    .copied()
                    .flatten()
            })
            .collect();
        if patch.iter().any(|p| p.is_none()) {
            self.unpatched += 1;
        }
        let mut id = o.attribute("uuid").unwrap_or("").trim().to_lowercase();
        if id.is_empty() || !self.ids.insert(id.clone()) {
            let mut n = self.out.fixtures.len();
            loop {
                id = format!("mvr-{n}");
                if self.ids.insert(id.clone()) {
                    break;
                }
                n += 1;
            }
        }
        let fid = [txt(o, "FixtureID"), txt(o, "CustomId")]
            .into_iter()
            .find(|s| !s.is_empty() && s != "0")
            .unwrap_or_default();
        let t = &self.out.types[ti];
        let [x, y, z] = metres(m);
        self.out.fixtures.push(Fixture {
            id,
            name: if name.is_empty() {
                t.name.clone()
            } else {
                name
            },
            fid,
            type_id: t.id.clone(),
            x,
            y,
            z,
            patch,
            shared_address: o
                .attribute("multipatch")
                .is_some_and(|v| !v.trim().is_empty() && v.chars().any(|c| c != '0' && c != '-')),
            ..Default::default()
        });
    }
}

pub fn import_mvr(bytes: &[u8]) -> Result<Import, String> {
    let mut z = open(bytes)?;
    let xml = text(read(&mut z, "GeneralSceneDescription.xml")?);
    let doc = roxmltree::Document::parse(&xml)
        .map_err(|e| format!("GeneralSceneDescription.xml: {e}"))?;
    let layers = child(doc.root_element(), "Scene")
        .and_then(|s| child(s, "Layers"))
        .ok_or("GeneralSceneDescription.xml: Scene/Layers fehlt")?;
    let mut m = Mvr {
        z,
        gdtf: BTreeMap::new(),
        types: BTreeMap::new(),
        out: Import::default(),
        missing: BTreeSet::new(),
        bad_mode: BTreeSet::new(),
        unpatched: 0,
        unplaced: 0,
        devices: vec![],
        specs: vec![],
        ids: BTreeSet::new(),
    };
    for l in layers.children().filter(|n| n.has_tag_name("Layer")) {
        let lm = child(l, "Matrix")
            .and_then(|x| matrix(x.text()?))
            .unwrap_or(ID);
        if let Some(c) = child(l, "ChildList") {
            m.list(c, &lm, 0);
        }
    }
    // Ein Multipatch-Kind teilt die Adresse mit dem Elterngerät, also gilt die Absicht für beide.
    let parents: BTreeSet<String> = doc
        .descendants()
        .filter_map(|n| Some(n.attribute("multipatch")?.trim().to_lowercase()))
        .collect();
    for f in &mut m.out.fixtures {
        if parents.contains(&f.id) {
            f.shared_address = true;
        }
    }
    m.connect();
    let join = |s: &BTreeSet<String>| {
        s.iter().take(5).cloned().collect::<Vec<_>>().join(", ")
            + if s.len() > 5 { " …" } else { "" }
    };
    let mut r = m.out;
    if !m.missing.is_empty() {
        r.notes.push(format!(
            "GDTF-Datei fehlt oder ist unlesbar, Kanäle und Watt bitte eintragen: {}",
            join(&m.missing)
        ));
    }
    if !m.bad_mode.is_empty() {
        r.notes.push(format!(
            "DMX-Modus nicht in der GDTF-Datei gefunden: {}",
            join(&m.bad_mode)
        ));
    }
    if m.unpatched > 0 {
        r.notes.push(format!(
            "{} im MVR ohne vollständige DMX-Adresse",
            devices(m.unpatched)
        ));
    }
    if m.unplaced > 0 {
        r.notes.push(format!(
            "{} ohne Position im MVR, Abstände und Wege stimmen dafür nicht",
            devices(m.unplaced)
        ));
    }
    let loose = r.lines.iter().filter(|l| l.node.is_empty()).count();
    if loose > 0 {
        r.notes.push(format!(
            "DMX-Linien ohne eingezeichneten Node, bitte zuordnen: {loose} von {}",
            r.lines.len()
        ));
    }
    let mut reasons: BTreeMap<&str, usize> = BTreeMap::new();
    for s in &r.skipped_connections {
        *reasons.entry(&s.reason).or_default() += 1;
    }
    for (reason, n) in reasons {
        r.notes
            .push(format!("Kabelverbindungen nicht übernommen: {n}, {reason}"));
    }
    if r.fixtures.is_empty() {
        r.notes.push("Im MVR stehen keine Geräte".into());
    }
    power_note(&mut r);
    Ok(r)
}
fn power_note(r: &mut Import) {
    let none = r.types.iter().filter(|t| t.watts.is_none()).count();
    let lamp = r
        .types
        .iter()
        .filter(|t| t.watts_source == "gdtf-lampe")
        .count();
    if none > 0 {
        r.notes.push(format!(
            "Gerätetypen ohne Wattangabe: {none} von {}",
            r.types.len()
        ));
    }
    if lamp > 0 {
        r.notes.push(format!(
            "Gerätetypen nur mit Leistung der Lichtquelle: {lamp} von {}",
            r.types.len()
        ));
    }
    let default = r
        .types
        .iter()
        .filter(|t| t.watts_source == "gdtf-vorgabe")
        .count();
    if default > 0 {
        r.notes.push(format!(
            "Gerätetypen nur mit dem Vorgabewert der GDTF-Norm (1000 W je Lichtquelle), er wurde nicht übernommen: {default} von {}",
            r.types.len()
        ));
    }
}
