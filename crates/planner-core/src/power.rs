//! Stromplanung, Summen arithmetisch (sichere Seite). U ist die Spannung Außenleiter gegen Neutralleiter.
//!
//! - Einphasig: I = P / (U · cos φ)
//! - Dreiphasig, symmetrisch: I je Phase = P / (3 · U · cos φ).
//!   Das ist P = √3 · U_LL · I · cos φ mit U_LL = √3 · U, Quelle in der `README.md`.
use crate::model::*;
use crate::voltage_drop::{self, DropStatus, VoltageDrop};
use serde::Serialize;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};

const EPS: f64 = 1e-9;

/// Strom eines Geräts, bei dreiphasigen je Phase. `None`, wenn die Wattzahl fehlt oder unbrauchbar ist.
pub fn current(t: &FixtureType, s: &Settings) -> Option<f64> {
    let w = t.watts?;
    let pf = t.cos_phi.unwrap_or(s.cos_phi);
    if !w.is_finite()
        || w < 0.0
        || !(pf > 0.0 && pf <= 1.0)
        || s.voltage.is_nan()
        || s.voltage <= 0.0
    {
        return None;
    }
    let i = w / (s.voltage * pf * phases(t));
    i.is_finite().then_some(i)
}

/// Anzahl der Phasen, auf die ein Gerät seine Leistung verteilt.
fn phases(t: &FixtureType) -> f64 {
    if t.three_phase { 3.0 } else { 1.0 }
}

/// Grundschwingungsanteil im Neutralleiter bei drei um 120° versetzten Strömen gleichen Leistungsfaktors.
pub fn neutral(l: [f64; 3]) -> f64 {
    let [a, b, c] = l;
    (a * a + b * b + c * c - a * b - b * c - c * a)
        .max(0.0)
        .sqrt()
}

#[derive(Clone, Debug, Serialize)]
pub struct CircuitLoad {
    pub id: String,
    pub feed: String,
    /// Phase ab 0, `None` = Drehstromanschluss.
    pub phase: Option<usize>,
    pub number: u32,
    pub amps: f64,
    pub usable: f64,
    /// Strom, bei Drehstromanschlüssen je Phase.
    pub load: f64,
    pub watts: f64,
    pub fixtures: Vec<String>,
    /// Gewerke aller zugeordneten Geräte, auch derer ohne gültige Wattzahl.
    pub trades: BTreeSet<Trade>,
    /// Vom Anschluss bis zum letzten Gerät, also einschließlich der Zuleitung.
    pub voltage_drop: VoltageDrop,
}
#[derive(Clone, Debug, Serialize)]
pub struct FeedLoad {
    pub id: String,
    pub rating: f64,
    pub usable: f64,
    /// Strom je Phase einschließlich Gleichzeitigkeit.
    pub phases: Vec<f64>,
    pub neutral: Option<f64>,
    pub watts: f64,
    /// Nur bis zum Verteiler, auf der ungünstigsten Phase.
    pub voltage_drop: VoltageDrop,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct PowerReport {
    pub feeds: Vec<FeedLoad>,
    pub circuits: Vec<CircuitLoad>,
    pub unassigned: Vec<String>,
    pub missing_watts: Vec<String>,
    /// Einphasige Geräte an einem Drehstromanschluss oder umgekehrt. Sie stehen auch in `unassigned`.
    pub wrong_outlet: Vec<String>,
    pub total_watts: f64,
    /// Summe der Ströme aller Phasen.
    pub total_amps: f64,
    pub usable_amps: f64,
    pub issues: Vec<Issue>,
}

impl Issue {
    fn because_drop(self, drop: &VoltageDrop, s: &Settings) -> Self {
        // Tausendstel Prozent, so wie die Grenze gespeichert wird.
        self.because(
            "drop_milli_percent",
            milli(drop.share.unwrap_or(0.0) * 100.0),
        )
        .because("limit_milli_percent", milli(s.max_voltage_drop * 100.0))
    }
}

fn factor(s: &Settings) -> f64 {
    (1.0 - s.reserve).clamp(0.0, 1.0)
}
fn simult(s: &Settings) -> f64 {
    s.simultaneity.clamp(0.0, 1.0)
}

pub fn evaluate(p: &Project) -> PowerReport {
    let s = &p.settings;
    let types = p.type_map();
    let mut r = PowerReport::default();
    let mut index = BTreeMap::new();
    for (fi, f) in p.feeds.iter().enumerate() {
        for c in f.circuits(fi) {
            index.insert(c.id.clone(), r.circuits.len());
            r.circuits.push(CircuitLoad {
                id: c.id,
                feed: f.id.clone(),
                phase: c.phase,
                number: c.number,
                amps: c.amps,
                usable: c.amps * factor(s),
                load: 0.0,
                watts: 0.0,
                fixtures: vec![],
                trades: BTreeSet::new(),
                voltage_drop: VoltageDrop::default(),
            });
        }
    }
    // Stromkreise mit Geräten, deren Last unten nicht mitzählt.
    let mut incomplete = BTreeSet::new();
    for f in &p.fixtures {
        let circuit = f.circuit.as_ref().and_then(|c| index.get(c)).copied();
        let Some(t) = types.get(f.type_id.as_str()) else {
            incomplete.extend(circuit);
            r.missing_watts.push(f.id.clone());
            continue;
        };
        if let Some(k) = circuit {
            r.circuits[k].trades.insert(t.trade);
        }
        let Some(i) = current(t, s) else {
            incomplete.extend(circuit);
            r.missing_watts.push(f.id.clone());
            continue;
        };
        let w = t.watts.unwrap_or(0.0);
        r.total_watts += w;
        r.total_amps += i * phases(t);
        match circuit {
            Some(k) if r.circuits[k].phase.is_none() != t.three_phase => {
                r.wrong_outlet.push(f.id.clone());
                if i > 0.0 {
                    incomplete.insert(k);
                    r.unassigned.push(f.id.clone());
                }
            }
            Some(k) => {
                let c = &mut r.circuits[k];
                c.load += i;
                c.watts += w;
                c.fixtures.push(f.id.clone());
            }
            // Ein Gerät ohne Leistungsaufnahme braucht keinen Stromkreis.
            None if i > 0.0 => r.unassigned.push(f.id.clone()),
            None => {}
        }
    }
    use Severity::*;
    for f in &p.feeds {
        let mut ph = vec![0.0; f.phase_count()];
        let mut watts = 0.0;
        for c in r.circuits.iter().filter(|c| c.feed == f.id) {
            match c.phase {
                Some(k) => ph[k] += c.load,
                None => ph.iter_mut().for_each(|v| *v += c.load),
            }
            watts += c.watts;
        }
        for v in &mut ph {
            *v *= simult(s);
        }
        let (rating, usable) = (f.rating(), f.rating() * factor(s));
        r.usable_amps += usable * ph.len() as f64;
        for (k, v) in ph.iter().enumerate() {
            if *v > rating + EPS {
                r.issues.push(Issue::new(
                    Error,
                    "strom",
                    "feed_overload",
                    format!(
                        "{}: L{} überlastet, {} A bei höchstens {} A",
                        f.name,
                        k + 1,
                        de(*v),
                        de(rating)
                    ),
                    vec![f.id.clone()],
                ));
            } else if *v > usable + EPS {
                r.issues.push(
                    Issue::new(
                        Warning,
                        "strom",
                        "feed_reserve",
                        format!(
                            "{}: L{} liegt mit {} A in der Reserve (geplant bis {} A)",
                            f.name,
                            k + 1,
                            de(*v),
                            de(usable)
                        ),
                        vec![f.id.clone()],
                    )
                    .because("phase", k + 1)
                    .because("load_ma", milli(*v))
                    .because("usable_ma", milli(usable)),
                );
            }
        }
        if ph.len() == 3 && rating > 0.0 {
            let (lo, hi) = ph
                .iter()
                .fold((f64::MAX, 0.0f64), |(l, h), v| (l.min(*v), h.max(*v)));
            if (hi - lo) / rating > s.max_imbalance + EPS {
                r.issues.push(
                    Issue::new(
                        Warning,
                        "strom",
                        "imbalance",
                        format!(
                            "{}: Schieflast, {} A zwischen stärkster und schwächster Phase",
                            f.name,
                            de(hi - lo)
                        ),
                        vec![f.id.clone()],
                    )
                    .because("difference_ma", milli(hi - lo))
                    .because("rating_ma", milli(rating))
                    .because("limit_milli", milli(s.max_imbalance)),
                );
            }
        }
        let single = f.circuits_per_phase > 0;
        let three = f.three_phase_outlets > 0;
        if f.rating() <= 0.0
            || !(single || three)
            || (single && f.circuit_amps <= 0.0)
            || (three && f.three_phase_amps <= 0.0)
        {
            r.issues.push(Issue::new(
                Error,
                "strom",
                "feed_invalid",
                format!("{}: Nennstrom oder Stromkreise fehlen", f.name),
                vec![f.id.clone()],
            ));
        }
        if three && ph.len() != 3 {
            r.issues.push(Issue::new(
                Error,
                "strom",
                "outlet_without_phases",
                format!(
                    "{}: Drehstromanschlüsse gibt es nur an einer dreiphasigen Zuleitung",
                    f.name
                ),
                vec![f.id.clone()],
            ));
        }
        let neutral = (ph.len() == 3).then(|| neutral([ph[0], ph[1], ph[2]]));
        r.feeds.push(FeedLoad {
            id: f.id.clone(),
            rating,
            usable,
            phases: ph,
            neutral,
            watts,
            voltage_drop: VoltageDrop::default(),
        });
    }
    voltage_drop::check(p, &mut r, &incomplete);
    for f in &p.feeds {
        let own = || r.circuits.iter().filter(|c| c.feed == f.id);
        let trades: BTreeSet<Trade> = own().flat_map(|c| &c.trades).copied().collect();
        if !mixes_sound(&trades) {
            continue;
        }
        // Ein Drehstromanschluss belegt alle Phasen.
        let shared_phase = (0..f.phase_count()).any(|ph| {
            let on = own().filter(|c| c.phase.is_none_or(|p| p == ph));
            mixes_sound(&on.flat_map(|c| &c.trades).copied().collect())
        });
        r.issues.push(
            Issue::new(
                Info,
                "strom",
                "sound_shared_feed",
                format!(
                    "{}: {} an derselben Zuleitung, {}",
                    f.name,
                    trade_names(&trades),
                    if shared_phase {
                        "auch auf derselben Phase"
                    } else {
                        "aber auf getrennten Phasen"
                    }
                ),
                vec![f.id.clone()],
            )
            .because("trades", trade_keys(&trades))
            .because("shared_phase", shared_phase),
        );
    }
    for (f, load) in p.feeds.iter().zip(&r.feeds) {
        if load.voltage_drop.status == DropStatus::TooHigh {
            r.issues.push(
                Issue::new(
                    Warning,
                    "strom",
                    "voltage_drop",
                    format!("{}: {}", f.name, load.voltage_drop.text),
                    vec![f.id.clone()],
                )
                .because_drop(&load.voltage_drop, s),
            );
        }
    }
    for c in &r.circuits {
        let feed = p
            .feeds
            .iter()
            .find(|f| f.id == c.feed)
            .map(|f| f.name.as_str())
            .unwrap_or("");
        let label = match c.phase {
            Some(k) => format!("Stromkreis {feed} L{}.{}", k + 1, c.number),
            None => format!("Drehstromanschluss {feed} {}", c.number),
        };
        let refs = || {
            std::iter::once(c.feed.clone())
                .chain(c.fixtures.iter().cloned())
                .collect::<Vec<_>>()
        };
        if c.load > c.amps + EPS {
            r.issues.push(Issue::new(
                Error,
                "strom",
                "circuit_overload",
                format!(
                    "{label} überlastet, {} A bei {} A Absicherung",
                    de(c.load),
                    de(c.amps)
                ),
                refs(),
            ));
        } else if c.load > c.usable + EPS {
            r.issues.push(
                Issue::new(
                    Warning,
                    "strom",
                    "circuit_reserve",
                    format!(
                        "{label} liegt mit {} A in der Reserve (geplant bis {} A)",
                        de(c.load),
                        de(c.usable)
                    ),
                    refs(),
                )
                .because("circuit", &c.id)
                .because("load_ma", milli(c.load))
                .because("usable_ma", milli(c.usable)),
            );
        }
        if mixes_sound(&c.trades) {
            r.issues.push(
                Issue::new(
                    Warning,
                    "strom",
                    "sound_shared_circuit",
                    format!("{label}: {} am selben Stromkreis", trade_names(&c.trades)),
                    refs(),
                )
                .because("circuit", &c.id)
                .because("trades", trade_keys(&c.trades)),
            );
        }
        if c.voltage_drop.status == DropStatus::TooHigh {
            r.issues.push(
                Issue::new(
                    Warning,
                    "strom",
                    "voltage_drop",
                    format!("{label}: {}", c.voltage_drop.text),
                    refs(),
                )
                .because("circuit", &c.id)
                .because_drop(&c.voltage_drop, s),
            );
        }
        if s.max_per_circuit > 0 && c.fixtures.len() > s.max_per_circuit as usize {
            r.issues.push(
                Issue::new(
                    Warning,
                    "strom",
                    "circuit_count",
                    format!(
                        "{label}: {} Geräte, eingestellt sind höchstens {}",
                        c.fixtures.len(),
                        s.max_per_circuit
                    ),
                    refs(),
                )
                .because("circuit", &c.id)
                .because("count", c.fixtures.len())
                .because("limit", s.max_per_circuit),
            );
        }
    }
    if !r.missing_watts.is_empty() {
        r.issues.push(Issue::new(
            Error,
            "strom",
            "missing_watts",
            format!(
                "{} ohne gültige Wattzahl, fehlt in der Stromrechnung",
                devices(r.missing_watts.len())
            ),
            r.missing_watts.clone(),
        ));
    }
    if !r.wrong_outlet.is_empty() {
        r.issues.push(Issue::new(
            Error,
            "strom",
            "wrong_outlet",
            format!(
                "{} am falschen Anschluss, dreiphasige Geräte brauchen einen Drehstromanschluss, einphasige einen Stromkreis",
                devices(r.wrong_outlet.len())
            ),
            r.wrong_outlet.clone(),
        ));
    }
    if !r.unassigned.is_empty() {
        r.issues.push(Issue::new(
            Error,
            "strom",
            "unassigned",
            format!("{} ohne Stromkreis", devices(r.unassigned.len())),
            r.unassigned.clone(),
        ));
    }
    let lamp_only = |f: &&Fixture| {
        let t = types.get(f.type_id.as_str())?;
        (t.watts_source == "gdtf-lampe").then_some(*t)
    };
    let est: Vec<&Fixture> = p
        .fixtures
        .iter()
        .filter(|f| lamp_only(f).is_some())
        .collect();
    if !est.is_empty() {
        let mut issue = Issue::new(
            Warning,
            "strom",
            "lamp_only",
            format!(
                "{} nur mit der Leistung der Lichtquelle aus GDTF gerechnet, das ganze Gerät braucht meist mehr",
                devices(est.len())
            ),
            est.iter().map(|f| f.id.clone()).collect(),
        );
        for t in est.iter().filter_map(lamp_only) {
            let watts = t.watts.map(milli).unwrap_or_default();
            issue = issue.because(&format!("milliwatts {}", t.id), watts);
        }
        r.issues.push(issue);
    }
    r
}

/// Ton liegt mit etwas anderem zusammen.
fn mixes_sound(t: &BTreeSet<Trade>) -> bool {
    t.contains(&Trade::Sound) && t.len() > 1
}
/// Feste Kennungen für [`Issue::cause`], unabhängig von den Texten der Oberfläche.
fn trade_keys(t: &BTreeSet<Trade>) -> String {
    let keys: Vec<&str> = t
        .iter()
        .map(|t| match t {
            Trade::Light => "light",
            Trade::Sound => "sound",
            Trade::Video => "video",
            Trade::Other => "other",
        })
        .collect();
    keys.join(" ")
}
/// "Licht und Ton", "Licht, Ton und Video".
fn trade_names(t: &BTreeSet<Trade>) -> String {
    let names: Vec<&str> = t.iter().map(|t| t.label()).collect();
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} und {last}", rest.join(", ")),
        _ => names.concat(),
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PowerOutcome {
    pub placed: usize,
    pub unplaced: Vec<String>,
    pub capacity_short: bool,
}

/// Gruppen für die Trennung, als Index in [`Bins::groups`]. Sonstiges zählt wie Licht.
const LIGHT: usize = 0;
const SOUND: usize = 1;
const VIDEO: usize = 2;

fn group(t: Trade) -> usize {
    match t {
        Trade::Light | Trade::Other => LIGHT,
        Trade::Sound => SOUND,
        Trade::Video => VIDEO,
    }
}

/// Reihenfolge beim Verteilen: Ton, dann Video, sonst sind die freien Stromkreise schon weg.
fn rank(group: usize) -> usize {
    [2, 0, 1][group]
}

/// Ein zu verteilendes Gerät: Index, Strom (je Phase), Anschlussart und Gruppe.
#[derive(Clone, Copy)]
struct Item {
    index: usize,
    amps: f64,
    three_phase: bool,
    group: usize,
}

type Placement = Vec<(usize, Option<usize>)>;

#[derive(Clone)]
struct Bins<'a> {
    circuits: Vec<Circuit>,
    load: Vec<f64>,
    count: Vec<u32>,
    phase: BTreeMap<(usize, usize), f64>,
    /// Was je Stromkreis schon dranhängt: [Licht und Sonstiges, Ton, Video].
    groups: Vec<[bool; 3]>,
    /// Welche Phasen (Zuleitung, Phase) dem Ton gehören, `None` = keine Vorgabe.
    sound_phases: Option<BTreeSet<(usize, usize)>>,
    /// So viele Stromkreise darf der Ton höchstens belegen, solange er anderswo unterkommt.
    sound_circuits: usize,
    /// Dasselbe für Video.
    video_circuits: usize,
    p: &'a Project,
}
impl<'a> Bins<'a> {
    fn new(p: &'a Project) -> Self {
        let circuits: Vec<_> = p
            .feeds
            .iter()
            .enumerate()
            .flat_map(|(i, f)| f.circuits(i))
            .collect();
        let n = circuits.len();
        Bins {
            circuits,
            load: vec![0.0; n],
            count: vec![0; n],
            phase: BTreeMap::new(),
            groups: vec![[false; 3]; n],
            sound_phases: None,
            sound_circuits: usize::MAX,
            video_circuits: usize::MAX,
            p,
        }
    }
    /// Phasen, die ein Stromkreis belastet.
    fn phases_of(&self, k: usize) -> std::ops::Range<usize> {
        self.circuits[k].phase.map_or(0..3, |p| p..p + 1)
    }
    /// Last der Phase, bei Drehstromanschlüssen der am stärksten belasteten.
    fn phase_load(&self, k: usize) -> f64 {
        self.phases_of(k)
            .map(|p| {
                self.phase
                    .get(&(self.circuits[k].feed, p))
                    .copied()
                    .unwrap_or(0.0)
            })
            .fold(0.0, f64::max)
    }
    fn fits(&self, k: usize, item: Item) -> bool {
        let amps = item.amps;
        let s = &self.p.settings;
        let c = &self.circuits[k];
        c.phase.is_none() == item.three_phase
            && self.load[k] + amps <= c.amps * factor(s) + EPS
            && (self.phase_load(k) + amps) * simult(s)
                <= self.p.feeds[c.feed].rating() * factor(s) + EPS
            && (s.max_per_circuit == 0 || self.count[k] < s.max_per_circuit)
    }
    /// Zahl der Stromkreise, an denen diese Gruppe hängt.
    fn used_by(&self, group: usize) -> usize {
        self.groups.iter().filter(|g| g[group]).count()
    }
    /// Passt, und Ton liegt nicht mit anderem zusammen.
    fn separate(&self, k: usize, item: Item) -> bool {
        let sound = item.group == SOUND;
        let g = self.groups[k];
        let other = if sound {
            g[LIGHT] || g[VIDEO]
        } else {
            g[SOUND]
        };
        !other
            && (g[SOUND] || !sound || self.used_by(SOUND) < self.sound_circuits)
            && self.sound_phases.as_ref().is_none_or(|s| {
                self.phases_of(k)
                    .all(|ph| s.contains(&(self.circuits[k].feed, ph)) == sound)
            })
            && self.fits(k, item)
    }
    /// Wie [`Bins::separate`], und auch Video und Licht liegen nicht zusammen.
    fn apart(&self, k: usize, item: Item) -> bool {
        let g = self.groups[k];
        (match item.group {
            LIGHT => !g[VIDEO],
            VIDEO => !g[LIGHT] && (g[VIDEO] || self.used_by(VIDEO) < self.video_circuits),
            _ => true,
        }) && self.separate(k, item)
    }
    /// Bester Stromkreis nur für die eigene Gruppe. Geht das nicht, einer mit Video und Licht, zuletzt einer mit Ton
    /// und anderem.
    fn pick(&self, item: Item, by: impl Fn(&usize, &usize) -> Ordering) -> Option<usize> {
        let all = 0..self.circuits.len();
        let best = |ok: &dyn Fn(usize) -> bool| all.clone().filter(|&k| ok(k)).min_by(&by);
        best(&|k| self.apart(k, item))
            .or_else(|| best(&|k| self.separate(k, item)))
            .or_else(|| best(&|k| self.fits(k, item)))
    }
    /// Stromkreise, die Video und Licht zugleich versorgen.
    fn video_shared(&self) -> usize {
        let both = |g: &&[bool; 3]| g[VIDEO] && g[LIGHT];
        self.groups.iter().filter(both).count()
    }
    /// Wie stark Ton und anderes zusammenliegen: gemeinsame Stromkreise, dann Phasen, dann Zuleitungen.
    fn shared(&self) -> [usize; 3] {
        let mut phases: BTreeMap<(usize, usize), [bool; 2]> = BTreeMap::new();
        let mut feeds: BTreeMap<usize, [bool; 2]> = BTreeMap::new();
        let join = |a: &mut [bool; 2], b: &[bool; 2]| *a = [a[0] || b[0], a[1] || b[1]];
        let pairs: Vec<[bool; 2]> = self
            .groups
            .iter()
            .map(|g| [g[LIGHT] || g[VIDEO], g[SOUND]])
            .collect();
        for (k, g) in pairs.iter().enumerate() {
            let f = self.circuits[k].feed;
            join(feeds.entry(f).or_default(), g);
            for ph in self.phases_of(k) {
                join(phases.entry((f, ph)).or_default(), g);
            }
        }
        let both = |g: &&[bool; 2]| g[0] && g[1];
        [
            pairs.iter().filter(both).count(),
            phases.values().filter(both).count(),
            feeds.values().filter(both).count(),
        ]
    }
    fn put(&mut self, k: usize, item: Item) {
        let amps = item.amps;
        self.groups[k][item.group] = true;
        self.load[k] += amps;
        self.count[k] += 1;
        for p in self.phases_of(k) {
            *self.phase.entry((self.circuits[k].feed, p)).or_default() += amps;
        }
    }
    /// Grobe Kabelmenge: je Stromkreis der Weg zum nächsten Gerät plus die Ausdehnung seiner Gerätegruppe.
    fn metres(&self, v: &Placement) -> f64 {
        let mut by: BTreeMap<usize, Vec<[f64; 3]>> = BTreeMap::new();
        for (i, k) in v {
            if let Some(k) = k {
                let f = &self.p.fixtures[*i];
                by.entry(*k).or_default().push([f.x, f.y, f.z]);
            }
        }
        by.iter()
            .map(|(k, pts)| {
                let z = &self.p.feeds[self.circuits[*k].feed];
                let near = pts
                    .iter()
                    .map(|q| (q[0] - z.x).abs() + (q[1] - z.y).abs() + (q[2] - z.z).abs())
                    .fold(f64::MAX, f64::min);
                near + (0..3)
                    .map(|a| {
                        pts.iter().map(|q| q[a]).fold(f64::MIN, f64::max)
                            - pts.iter().map(|q| q[a]).fold(f64::MAX, f64::min)
                    })
                    .sum::<f64>()
            })
            .sum()
    }
    /// Größte Schieflast aller dreiphasigen Zuleitungen, bezogen auf ihre Belastbarkeit.
    fn imbalance(&self) -> f64 {
        self.p
            .feeds
            .iter()
            .enumerate()
            .filter(|(_, f)| f.phase_count() == 3 && f.rating() > 0.0)
            .map(|(i, f)| {
                let l = [0, 1, 2].map(|k| self.phase.get(&(i, k)).copied().unwrap_or(0.0));
                (l.iter().fold(0.0f64, |a, b| a.max(*b))
                    - l.iter().fold(f64::MAX, |a, b| a.min(*b)))
                    * simult(&self.p.settings)
                    / f.rating()
            })
            .fold(0.0, f64::max)
    }
    /// Auslastung der Phase nach dem Zuschalten, für gleichmäßige Verteilung.
    fn util(&self, k: usize, amps: f64) -> f64 {
        let r = self.p.feeds[self.circuits[k].feed].rating();
        if r > 0.0 {
            (self.phase_load(k) + amps) / r
        } else {
            f64::MAX
        }
    }
}

/// Verteilt alle nicht gesperrten Geräte. Überschreitet nie die geplante Belastbarkeit
/// (gesperrte Zuordnungen bleiben, auch wenn sie selbst zu hoch sind).
///
/// Mehrere Läufe: Nachbarn gemeinsam auf einen Kreis (verschieden große Pakete) und
/// die größten Geräte zuerst. Das beste Ergebnis gewinnt. Dreiphasige Geräte kommen immer zuerst dran
/// und nur auf Drehstromanschlüsse. Ein am falschen Anschluss gesperrtes Gerät bleibt dort und zählt als offen.
///
/// Ton bekommt nach Möglichkeit eigene Zuleitungen, sonst eigene Phasen, sonst eigene Stromkreise.
/// Reicht der Platz dafür nicht, liegt er mit anderem zusammen, und [`evaluate`] meldet das.
pub fn suggest(p: &mut Project) -> PowerOutcome {
    let assign = {
        let types = p.type_map();
        let mut base = Bins::new(p);
        let idx: BTreeMap<String, usize> = base
            .circuits
            .iter()
            .enumerate()
            .map(|(i, c)| (c.id.clone(), i))
            .collect();
        let mut free: Vec<Item> = vec![];
        let mut wrong: Vec<usize> = vec![];
        let at = |f: &Fixture| f.circuit.as_ref().and_then(|c| idx.get(c));
        for (i, f) in p.fixtures.iter().enumerate() {
            let Some((t, a)) = types
                .get(f.type_id.as_str())
                .and_then(|t| Some((t, current(t, &p.settings)?)))
            else {
                // Ohne gültige Wattzahl bleibt das Gerät, wo es ist, und zählt nur für die Trennung.
                if let (Some(t), Some(&k)) = (types.get(f.type_id.as_str()), at(f)) {
                    base.groups[k][group(t.trade)] = true;
                }
                continue;
            };
            let item = Item {
                index: i,
                amps: a,
                three_phase: t.three_phase,
                group: group(t.trade),
            };
            match at(f) {
                Some(&k) if f.circuit_locked => {
                    if base.circuits[k].phase.is_none() == t.three_phase {
                        base.put(k, item);
                    } else if a > 0.0 {
                        base.groups[k][item.group] = true;
                        wrong.push(i);
                    }
                }
                _ if a > 0.0 => free.push(item),
                _ => {}
            }
        }
        let need = |x: &Item| x.amps * if x.three_phase { 3.0 } else { 1.0 };
        let short = free.iter().map(need).sum::<f64>() * simult(&p.settings) > {
            (0..p.feeds.len())
                .map(|f| {
                    (0..p.feeds[f].phase_count())
                        .map(|ph| {
                            let used = base.phase.get(&(f, ph)).copied().unwrap_or(0.0)
                                * simult(&p.settings);
                            (p.feeds[f].rating() * factor(&p.settings) - used).max(0.0)
                        })
                        .sum::<f64>()
                })
                .sum::<f64>()
        } + EPS;
        let circuits = base.circuits.clone();
        // Erste Wahl hat am wenigsten offene Geräte, dann Ton möglichst getrennt, dann keine Schieflast über der
        // Warngrenze, dann Video und Licht möglichst getrennt, dann den kürzesten Kabelweg.
        type Score = (usize, [usize; 3], bool, usize, f64, f64, f64);
        let limit = p.settings.max_imbalance;
        let splits = splits(p, &base, &free);
        // `video`: so viele Stromkreise darf Video belegen, `None` = verteilen, als wäre Video auch Licht.
        let attempt = |split: &Split, video: Option<usize>, fill: f64| -> (Score, Placement) {
            let merged = |g: usize| match g {
                SOUND if split.ignore => LIGHT,
                VIDEO if video.is_none() => LIGHT,
                g => g,
            };
            let mut b = base.clone();
            b.sound_phases = split.phases.clone();
            b.sound_circuits = split.circuits;
            b.video_circuits = video.unwrap_or(usize::MAX);
            for (to, from) in b.groups.iter_mut().zip(&base.groups) {
                *to = [false; 3];
                (0..3)
                    .filter(|&g| from[g])
                    .for_each(|g| to[merged(g)] = true);
            }
            let mut items = free.clone();
            items.iter_mut().for_each(|x| x.group = merged(x.group));
            let v = if fill < 0.0 {
                decreasing(&items, &mut b)
            } else {
                grouped(p, &items, &mut b, fill)
            };
            // Bewertet wird mit den wirklichen Gewerken.
            b.groups = base.groups.clone();
            for (i, k) in v.iter().filter_map(|(i, k)| Some((*i, (*k)?))) {
                b.groups[k][group(types[p.fixtures[i].type_id.as_str()].trade)] = true;
            }
            let imbalance = b.imbalance();
            let score = (
                v.iter().filter(|x| x.1.is_none()).count(),
                b.shared(),
                imbalance > limit + EPS,
                b.video_shared(),
                imbalance.max(limit),
                b.metres(&v),
                imbalance,
            );
            (score, v)
        };
        let better = |a: &Score, b: &Score| {
            (a.0, a.1, a.2, a.3)
                .cmp(&(b.0, b.1, b.2, b.3))
                .then(a.4.total_cmp(&b.4))
                .then(a.5.total_cmp(&b.5))
                .then(a.6.total_cmp(&b.6))
                .is_lt()
        };
        let mut best: Option<(Score, Placement, &Split)> = None;
        let consider = |best: &mut Option<_>, split, video| {
            for fill in [1.0, 0.75, 0.5, 0.34, 0.25, 0.0, -1.0] {
                let (score, v) = attempt(split, video, fill);
                if best.as_ref().is_none_or(|(old, _, _)| better(&score, old)) {
                    *best = Some((score, v, split));
                }
            }
        };
        let video = [VIDEO, LIGHT].iter().all(|&g| present(&base, &free, g));
        for split in &splits {
            consider(&mut best, split, None);
            if video {
                consider(&mut best, split, Some(usize::MAX));
            }
        }
        // Liegen Video und Licht noch zusammen, dem Video nur 1, 2, 4, 8 ... Stromkreise geben, damit für das Licht
        // genug übrig bleiben.
        if let Some((_, _, split)) = best.clone().filter(|b| b.0.3 > 0) {
            let mut n = 1;
            while n < circuits.len() {
                consider(&mut best, split, Some(n));
                n *= 2;
            }
        }
        let best = best.map(|x| x.1).unwrap_or_default();
        let named: Vec<(usize, Option<String>)> = best
            .into_iter()
            .map(|(i, k)| (i, k.map(|k| circuits[k].id.clone())))
            .collect();
        (named, short, wrong)
    };
    let mut out = PowerOutcome {
        capacity_short: assign.1,
        ..Default::default()
    };
    out.unplaced
        .extend(assign.2.iter().map(|&i| p.fixtures[i].id.clone()));
    for (i, c) in assign.0 {
        let f = &mut p.fixtures[i];
        f.circuit_locked = false;
        if c.is_some() {
            out.placed += 1
        } else {
            out.unplaced.push(f.id.clone())
        }
        f.circuit = c;
    }
    out
}

/// Ein Versuch, Ton und anderes zu trennen, siehe [`Bins::separate`].
#[derive(Clone)]
struct Split {
    phases: Option<BTreeSet<(usize, usize)>>,
    circuits: usize,
    /// Verteilen, als wäre der Ton auch Licht. So kostet das Trennen nie einem Gerät den Strom.
    ignore: bool,
}

fn present(base: &Bins, free: &[Item], group: usize) -> bool {
    free.iter().any(|x| x.group == group) || base.used_by(group) > 0
}

/// Bis zu dieser Zahl werden alle Aufteilungen durchprobiert (2 hoch n).
const MAX_SPLIT: usize = 6;

/// Aufteilungen, die sich lohnen zu probieren. Ohne Ton oder nur mit Ton gibt es nur eine.
fn splits(p: &Project, base: &Bins, free: &[Item]) -> Vec<Split> {
    let mut v = vec![Split {
        phases: None,
        circuits: usize::MAX,
        ignore: true,
    }];
    let has = |group| present(base, free, group);
    if !(has(SOUND) && (has(LIGHT) || has(VIDEO))) {
        return v;
    }
    // Eigene Zuleitungen für den Ton. Sind es viele, die nächsten 1, 2, 3 ... zum Ton.
    let feeds = p.feeds.len();
    let phases = |f: usize| (0..p.feeds[f].phase_count()).map(move |ph| (f, ph));
    let mut sets: BTreeSet<BTreeSet<(usize, usize)>> = BTreeSet::new();
    if feeds <= MAX_SPLIT {
        for mask in 1..(1usize << feeds) - 1 {
            let own = (0..feeds).filter(|f| mask >> f & 1 == 1);
            sets.insert(own.flat_map(phases).collect());
        }
    } else {
        let distance = |f: usize| -> f64 {
            let z = &p.feeds[f];
            let sound = free
                .iter()
                .filter(|x| x.group == SOUND)
                .map(|x| &p.fixtures[x.index]);
            sound
                .map(|g| (z.x - g.x).abs() + (z.y - g.y).abs() + (z.z - g.z).abs())
                .sum()
        };
        let mut near: Vec<usize> = (0..feeds).collect();
        near.sort_by(|&a, &b| distance(a).total_cmp(&distance(b)));
        for n in 1..feeds {
            sets.insert(near[..n].iter().copied().flat_map(phases).collect());
        }
    }
    // Eigene Phasen für den Ton. Sind es viele, an jeder Zuleitung dieselben.
    let units: Vec<(usize, usize)> = (0..feeds).flat_map(phases).collect();
    if units.len() <= MAX_SPLIT {
        for mask in 1..(1usize << units.len()).saturating_sub(1) {
            let own = (0..units.len()).filter(|u| mask >> u & 1 == 1);
            sets.insert(own.map(|u| units[u]).collect());
        }
    } else {
        for mask in 1..7 {
            let own = units.iter().filter(|u| mask >> u.1 & 1 == 1);
            sets.insert(own.copied().collect());
        }
    }
    v.extend(sets.into_iter().map(|s| Split {
        phases: Some(s),
        circuits: usize::MAX,
        ignore: false,
    }));
    // Nur eigene Stromkreise: 1, 2, 4, 8 ... davon, damit für das Licht genug übrig bleiben.
    let mut n = 1;
    while n < base.circuits.len() {
        v.push(Split {
            phases: None,
            circuits: n,
            ignore: false,
        });
        n *= 2;
    }
    v
}

/// Geräte in räumlicher Reihenfolge (Tiefe in 2-m-Bändern, Höhe, dann links nach rechts) zu Paketen je Stromkreis.
/// `fill` begrenzt, wie voll ein Paket wird: kleinere Pakete verteilen sich gleichmäßiger auf die Phasen.
fn grouped(p: &Project, free: &[Item], bins: &mut Bins, fill: f64) -> Placement {
    let mut order = free.to_vec();
    let key = |i: usize| {
        let f = &p.fixtures[i];
        ((f.y / 2.0).round(), (f.z / 2.0).round(), f.x)
    };
    order.sort_by(|a, b| {
        let first = b.three_phase.cmp(&a.three_phase);
        let first = first.then(rank(a.group).cmp(&rank(b.group)));
        let (a, b) = (key(a.index), key(b.index));
        first
            .then(a.0.total_cmp(&b.0))
            .then(a.1.total_cmp(&b.1))
            .then(a.2.total_cmp(&b.2))
    });
    let mut out = vec![];
    let mut open: Option<(usize, (f64, f64))> = None;
    for item in order {
        let (i, a) = (item.index, item.amps);
        let k3 = key(i);
        // Gleichmäßige Auslastung, dazu ein Zuschlag je Meter Abstand zur Zuleitung.
        let cost = |bins: &Bins, k: usize| {
            let (z, f) = (&p.feeds[bins.circuits[k].feed], &p.fixtures[i]);
            bins.util(k, a) + ((z.x - f.x).abs() + (z.y - f.y).abs() + (z.z - f.z).abs()) / 40.0
        };
        let band = (k3.0, k3.1);
        // Neue Traverse: neuer Kreis, solange noch leere Kreise da sind.
        let stay = open
            .filter(|(k, b)| {
                bins.apart(*k, item)
                    && bins.load[*k] + a
                        <= bins.circuits[*k].amps * factor(&p.settings) * fill + EPS
                    && (*b == band
                        || !bins
                            .count
                            .iter()
                            .enumerate()
                            .any(|(j, n)| *n == 0 && bins.apart(j, item)))
            })
            .map(|x| x.0);
        let pick = stay.or_else(|| {
            bins.pick(item, |&x, &y| {
                (bins.count[x] > 0)
                    .cmp(&(bins.count[y] > 0))
                    .then(cost(bins, x).total_cmp(&cost(bins, y)))
                    .then(x.cmp(&y))
            })
        });
        if let Some(k) = pick {
            bins.put(k, item);
            open = Some((k, band));
        }
        out.push((i, pick));
    }
    out
}

/// Größte zuerst, jeweils in den vollsten Kreis der am wenigsten belasteten Phase, der noch passt.
fn decreasing(free: &[Item], bins: &mut Bins) -> Placement {
    let mut order = free.to_vec();
    order.sort_by(|a, b| {
        b.three_phase
            .cmp(&a.three_phase)
            .then(rank(a.group).cmp(&rank(b.group)))
            .then(b.amps.total_cmp(&a.amps))
            .then(a.index.cmp(&b.index))
    });
    order
        .into_iter()
        .map(|item| {
            let (i, a) = (item.index, item.amps);
            let pick = bins.pick(item, |&x, &y| {
                bins.util(x, a)
                    .total_cmp(&bins.util(y, a))
                    .then(bins.load[y].total_cmp(&bins.load[x]))
                    .then(x.cmp(&y))
            });
            if let Some(k) = pick {
                bins.put(k, item);
            }
            (i, pick)
        })
        .collect()
}
