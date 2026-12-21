//! Stromplanung, Summen arithmetisch (sichere Seite). U ist die Spannung Außenleiter gegen Neutralleiter.
//!
//! - Einphasig: I = P / (U · cos φ)
//! - Dreiphasig, symmetrisch: I je Phase = P / (3 · U · cos φ).
//!   Das ist P = √3 · U_LL · I · cos φ mit U_LL = √3 · U, Quelle in der `README.md`.
use crate::model::*;
use crate::voltage_drop::{self, DropStatus, VoltageDrop};
use serde::Serialize;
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
                r.issues.push(Issue::new(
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
                ));
            }
        }
        if ph.len() == 3 && rating > 0.0 {
            let (lo, hi) = ph
                .iter()
                .fold((f64::MAX, 0.0f64), |(l, h), v| (l.min(*v), h.max(*v)));
            if (hi - lo) / rating > s.max_imbalance + EPS {
                r.issues.push(Issue::new(
                    Warning,
                    "strom",
                    "imbalance",
                    format!(
                        "{}: Schieflast, {} A zwischen stärkster und schwächster Phase",
                        f.name,
                        de(hi - lo)
                    ),
                    vec![f.id.clone()],
                ));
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
    for (f, load) in p.feeds.iter().zip(&r.feeds) {
        if load.voltage_drop.status == DropStatus::TooHigh {
            r.issues.push(Issue::new(
                Warning,
                "strom",
                "voltage_drop",
                format!("{}: {}", f.name, load.voltage_drop.text),
                vec![f.id.clone()],
            ));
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
            r.issues.push(Issue::new(
                Warning,
                "strom",
                "circuit_reserve",
                format!(
                    "{label} liegt mit {} A in der Reserve (geplant bis {} A)",
                    de(c.load),
                    de(c.usable)
                ),
                refs(),
            ));
        }
        if c.voltage_drop.status == DropStatus::TooHigh {
            r.issues.push(Issue::new(
                Warning,
                "strom",
                "voltage_drop",
                format!("{label}: {}", c.voltage_drop.text),
                refs(),
            ));
        }
        if s.max_per_circuit > 0 && c.fixtures.len() > s.max_per_circuit as usize {
            r.issues.push(Issue::new(
                Warning,
                "strom",
                "circuit_count",
                format!(
                    "{label}: {} Geräte, eingestellt sind höchstens {}",
                    c.fixtures.len(),
                    s.max_per_circuit
                ),
                refs(),
            ));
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
    let est: Vec<String> = p
        .fixtures
        .iter()
        .filter(|f| {
            types
                .get(f.type_id.as_str())
                .is_some_and(|t| t.watts_source == "gdtf-lampe")
        })
        .map(|f| f.id.clone())
        .collect();
    if !est.is_empty() {
        r.issues.push(Issue::new(Warning, "strom", "lamp_only", format!("{} nur mit der Leistung der Lichtquelle aus GDTF gerechnet, das ganze Gerät braucht meist mehr", devices(est.len())), est));
    }
    r
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct PowerOutcome {
    pub placed: usize,
    pub unplaced: Vec<String>,
    pub capacity_short: bool,
}

/// Ein zu verteilendes Gerät: Index, Strom (je Phase) und Anschlussart.
#[derive(Clone, Copy)]
struct Item {
    index: usize,
    amps: f64,
    three_phase: bool,
}

type Placement = Vec<(usize, Option<usize>)>;

#[derive(Clone)]
struct Bins<'a> {
    circuits: Vec<Circuit>,
    load: Vec<f64>,
    count: Vec<u32>,
    phase: BTreeMap<(usize, usize), f64>,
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
    fn put(&mut self, k: usize, amps: f64) {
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
        for (i, f) in p.fixtures.iter().enumerate() {
            let Some((t, a)) = types
                .get(f.type_id.as_str())
                .and_then(|t| Some((t, current(t, &p.settings)?)))
            else {
                continue;
            };
            match f.circuit.as_ref().and_then(|c| idx.get(c)) {
                Some(&k) if f.circuit_locked => {
                    if base.circuits[k].phase.is_none() == t.three_phase {
                        base.put(k, a);
                    } else if a > 0.0 {
                        wrong.push(i);
                    }
                }
                _ if a > 0.0 => free.push(Item {
                    index: i,
                    amps: a,
                    three_phase: t.three_phase,
                }),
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
        // Erste Wahl hat am wenigsten offene Geräte, dann keine Schieflast über der Warngrenze, dann den kürzesten Kabelweg.
        let mut best: Option<((usize, f64, f64, f64), Placement)> = None;
        for fill in [1.0, 0.75, 0.5, 0.34, 0.25, 0.0, -1.0] {
            let mut b = base.clone();
            let v = if fill < 0.0 {
                decreasing(&free, &mut b)
            } else {
                grouped(p, &free, &mut b, fill)
            };
            let score = (
                v.iter().filter(|x| x.1.is_none()).count(),
                b.imbalance().max(p.settings.max_imbalance),
                b.metres(&v),
                b.imbalance(),
            );
            let better = best.as_ref().is_none_or(|(o, _)| {
                score
                    .0
                    .cmp(&o.0)
                    .then(score.1.total_cmp(&o.1))
                    .then(score.2.total_cmp(&o.2))
                    .then(score.3.total_cmp(&o.3))
                    .is_lt()
            });
            if better {
                best = Some((score, v));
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
                bins.fits(*k, item)
                    && bins.load[*k] + a
                        <= bins.circuits[*k].amps * factor(&p.settings) * fill + EPS
                    && (*b == band
                        || !bins
                            .count
                            .iter()
                            .enumerate()
                            .any(|(j, n)| *n == 0 && bins.fits(j, item)))
            })
            .map(|x| x.0);
        let pick = stay.or_else(|| {
            (0..bins.circuits.len())
                .filter(|&k| bins.fits(k, item))
                .min_by(|&x, &y| {
                    (bins.count[x] > 0)
                        .cmp(&(bins.count[y] > 0))
                        .then(cost(bins, x).total_cmp(&cost(bins, y)))
                        .then(x.cmp(&y))
                })
        });
        if let Some(k) = pick {
            bins.put(k, a);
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
            .then(b.amps.total_cmp(&a.amps))
            .then(a.index.cmp(&b.index))
    });
    order
        .into_iter()
        .map(|item| {
            let (i, a) = (item.index, item.amps);
            let pick = (0..bins.circuits.len())
                .filter(|&k| bins.fits(k, item))
                .min_by(|&x, &y| {
                    bins.util(x, a)
                        .total_cmp(&bins.util(y, a))
                        .then(bins.load[y].total_cmp(&bins.load[x]))
                        .then(x.cmp(&y))
                });
            if let Some(k) = pick {
                bins.put(k, a);
            }
            (i, pick)
        })
        .collect()
}
