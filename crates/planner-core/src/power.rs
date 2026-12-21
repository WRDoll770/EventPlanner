//! Stromplanung: I = P / (U · cos φ), Summen arithmetisch (sichere Seite).
use crate::model::*;
use serde::Serialize;
use std::collections::BTreeMap;

const EPS: f64 = 1e-9;

/// Strom eines Geräts. `None`, wenn die Wattzahl fehlt oder unbrauchbar ist.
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
    let i = w / (s.voltage * pf);
    i.is_finite().then_some(i)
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
    pub phase: usize,
    pub number: u32,
    pub amps: f64,
    pub usable: f64,
    pub load: f64,
    pub watts: f64,
    pub fixtures: Vec<String>,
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
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct PowerReport {
    pub feeds: Vec<FeedLoad>,
    pub circuits: Vec<CircuitLoad>,
    pub unassigned: Vec<String>,
    pub missing_watts: Vec<String>,
    pub total_watts: f64,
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
            });
        }
    }
    for f in &p.fixtures {
        let Some(t) = types.get(f.type_id.as_str()) else {
            r.missing_watts.push(f.id.clone());
            continue;
        };
        let Some(i) = current(t, s) else {
            r.missing_watts.push(f.id.clone());
            continue;
        };
        let w = t.watts.unwrap_or(0.0);
        r.total_watts += w;
        r.total_amps += i;
        match f.circuit.as_ref().and_then(|c| index.get(c)) {
            Some(&k) => {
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
            ph[c.phase] += c.load;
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
        if f.rating() <= 0.0 || f.circuits_per_phase == 0 || f.circuit_amps <= 0.0 {
            r.issues.push(Issue::new(
                Error,
                "strom",
                "feed_invalid",
                format!("{}: Nennstrom oder Stromkreise fehlen", f.name),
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
        });
    }
    for c in &r.circuits {
        let feed = p
            .feeds
            .iter()
            .find(|f| f.id == c.feed)
            .map(|f| f.name.as_str())
            .unwrap_or("");
        let label = format!("{feed} L{}.{}", c.phase + 1, c.number);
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
                    "Stromkreis {label} überlastet, {} A bei {} A Absicherung",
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
                    "Stromkreis {label} liegt mit {} A in der Reserve (geplant bis {} A)",
                    de(c.load),
                    de(c.usable)
                ),
                refs(),
            ));
        }
        if s.max_per_circuit > 0 && c.fixtures.len() > s.max_per_circuit as usize {
            r.issues.push(Issue::new(
                Warning,
                "strom",
                "circuit_count",
                format!(
                    "Stromkreis {label}: {} Geräte, eingestellt sind höchstens {}",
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
    fn phase_load(&self, k: usize) -> f64 {
        *self
            .phase
            .get(&(self.circuits[k].feed, self.circuits[k].phase))
            .unwrap_or(&0.0)
    }
    fn fits(&self, k: usize, amps: f64, n: u32) -> bool {
        let s = &self.p.settings;
        let c = &self.circuits[k];
        self.load[k] + amps <= c.amps * factor(s) + EPS
            && (self.phase_load(k) + amps) * simult(s)
                <= self.p.feeds[c.feed].rating() * factor(s) + EPS
            && (s.max_per_circuit == 0 || self.count[k] + n <= s.max_per_circuit)
    }
    fn put(&mut self, k: usize, amps: f64, n: u32) {
        self.load[k] += amps;
        self.count[k] += n;
        *self
            .phase
            .entry((self.circuits[k].feed, self.circuits[k].phase))
            .or_default() += amps;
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
/// die größten Geräte zuerst. Das beste Ergebnis gewinnt.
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
        let mut free: Vec<(usize, f64)> = vec![];
        for (i, f) in p.fixtures.iter().enumerate() {
            let Some(a) = types
                .get(f.type_id.as_str())
                .and_then(|t| current(t, &p.settings))
            else {
                continue;
            };
            match f.circuit.as_ref().and_then(|c| idx.get(c)) {
                Some(&k) if f.circuit_locked => base.put(k, a, 1),
                _ if a > 0.0 => free.push((i, a)),
                _ => {}
            }
        }
        let short = free.iter().map(|x| x.1).sum::<f64>() * simult(&p.settings) > {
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
        (named, short)
    };
    let mut out = PowerOutcome {
        capacity_short: assign.1,
        ..Default::default()
    };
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
fn grouped(p: &Project, free: &[(usize, f64)], bins: &mut Bins, fill: f64) -> Placement {
    let mut order = free.to_vec();
    let key = |i: usize| {
        let f = &p.fixtures[i];
        ((f.y / 2.0).round(), (f.z / 2.0).round(), f.x)
    };
    order.sort_by(|a, b| {
        let (a, b) = (key(a.0), key(b.0));
        a.0.total_cmp(&b.0)
            .then(a.1.total_cmp(&b.1))
            .then(a.2.total_cmp(&b.2))
    });
    let mut out = vec![];
    let mut open: Option<(usize, (f64, f64))> = None;
    for (i, a) in order {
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
                bins.fits(*k, a, 1)
                    && bins.load[*k] + a
                        <= bins.circuits[*k].amps * factor(&p.settings) * fill + EPS
                    && (*b == band
                        || !bins
                            .count
                            .iter()
                            .enumerate()
                            .any(|(j, n)| *n == 0 && bins.fits(j, a, 1)))
            })
            .map(|x| x.0);
        let pick = stay.or_else(|| {
            (0..bins.circuits.len())
                .filter(|&k| bins.fits(k, a, 1))
                .min_by(|&x, &y| {
                    (bins.count[x] > 0)
                        .cmp(&(bins.count[y] > 0))
                        .then(cost(bins, x).total_cmp(&cost(bins, y)))
                        .then(x.cmp(&y))
                })
        });
        if let Some(k) = pick {
            bins.put(k, a, 1);
            open = Some((k, band));
        }
        out.push((i, pick));
    }
    out
}

/// Größte zuerst, jeweils in den vollsten Kreis der am wenigsten belasteten Phase, der noch passt.
fn decreasing(free: &[(usize, f64)], bins: &mut Bins) -> Placement {
    let mut order = free.to_vec();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    order
        .into_iter()
        .map(|(i, a)| {
            let pick = (0..bins.circuits.len())
                .filter(|&k| bins.fits(k, a, 1))
                .min_by(|&x, &y| {
                    bins.util(x, a)
                        .total_cmp(&bins.util(y, a))
                        .then(bins.load[y].total_cmp(&bins.load[x]))
                        .then(x.cmp(&y))
                });
            if let Some(k) = pick {
                bins.put(k, a, 1);
            }
            (i, pick)
        })
        .collect()
}
