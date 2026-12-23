//! DMX: Adressprüfung, automatisches Patchen, Linienvorschlag, Kabellängen.
use crate::model::*;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

pub const SLOTS: u32 = 512;
/// So viele Konfliktpaare werden einzeln gemeldet, der Rest als Summe.
const MAX_PAIRS: usize = 100;
/// Handelsübliche Kabellängen für die Stückliste (Annahme).
pub const CABLES: [f64; 9] = [1.0, 2.0, 3.0, 5.0, 10.0, 15.0, 20.0, 30.0, 50.0];

/// Absolute Adresse ab 1 in Universum und Adresse.
pub fn from_absolute(n: u32) -> Option<Patch> {
    (n > 0).then(|| Patch {
        universe: (n - 1) / SLOTS + 1,
        address: (n - 1) % SLOTS + 1,
    })
}
/// Liest "513", "2.1" oder "2/1". 0 und Unsinn ergeben `None`.
pub fn parse_address(s: &str) -> Option<Patch> {
    let s = s.trim();
    match s.split_once(['.', '/', ':']) {
        Some((u, a)) => {
            let (universe, address) = (u.trim().parse().ok()?, a.trim().parse().ok()?);
            (universe >= 1 && (1..=SLOTS).contains(&address)).then_some(Patch { universe, address })
        }
        None => from_absolute(s.parse().ok()?),
    }
}

#[derive(Clone, Debug)]
struct Span {
    universe: u32,
    from: u32,
    to: u32,
    fixture: usize,
    brk: usize,
}

fn spans(p: &Project) -> Vec<Span> {
    let types = p.type_map();
    let mut v = vec![];
    for (i, f) in p.fixtures.iter().enumerate() {
        let Some(t) = types.get(f.type_id.as_str()) else {
            continue;
        };
        for (b, &n) in t.channels.iter().enumerate() {
            if let (Some(Some(a)), true) = (f.patch.get(b), n > 0) {
                v.push(Span {
                    universe: a.universe,
                    from: a.address,
                    to: a.address.saturating_add(n - 1),
                    fixture: i,
                    brk: b,
                });
            }
        }
    }
    v
}

/// Universen, die ein Gerät belegt. Nur Breaks mit Kanälen zählen.
pub fn universes_of(f: &Fixture, t: &FixtureType) -> BTreeSet<u32> {
    t.channels
        .iter()
        .enumerate()
        .filter(|(_, n)| **n > 0)
        .filter_map(|(b, _)| f.patch.get(b).copied().flatten().map(|a| a.universe))
        .collect()
}

#[derive(Clone, Debug, Serialize)]
pub struct UniverseReport {
    pub universe: u32,
    pub used: u32,
    pub highest: u32,
    pub fixtures: usize,
    pub blocks: Vec<Block>,
}
#[derive(Clone, Debug, Serialize)]
pub struct Block {
    pub from: u32,
    pub to: u32,
    pub fixture: String,
    pub conflict: bool,
}
#[derive(Clone, Debug, Serialize)]
pub struct LineReport {
    pub id: String,
    pub length: f64,
    pub segments: Vec<f64>,
    pub cables: Vec<f64>,
}
#[derive(Clone, Debug, Default, Serialize)]
pub struct DmxReport {
    pub universes: Vec<UniverseReport>,
    pub lines: Vec<LineReport>,
    pub cables: Vec<(f64, u32)>,
    pub unwired: Vec<String>,
    pub issues: Vec<Issue>,
}

/// Kabelweg: entlang der Achsen (Traversen), plus Zugabe.
pub fn cable_length(a: [f64; 3], b: [f64; 3], slack: f64) -> f64 {
    (0..3).map(|i| (a[i] - b[i]).abs()).sum::<f64>() + slack.max(0.0)
}
/// Kürzeste Kombination: ganze 50-m-Stücke, dann das kleinste, das den Rest deckt.
pub fn pick_cables(len: f64) -> Vec<f64> {
    let max = CABLES[CABLES.len() - 1];
    let mut v = vec![];
    let mut rest = if len.is_finite() {
        len.min(5000.0)
    } else {
        0.0
    };
    while rest > max + 1e-9 {
        v.push(max);
        rest -= max;
    }
    if rest > 0.0 {
        v.push(*CABLES.iter().find(|c| **c + 1e-9 >= rest).unwrap_or(&max));
    }
    v
}

fn pos(f: &Fixture) -> [f64; 3] {
    [f.x, f.y, f.z]
}

pub fn evaluate(p: &Project) -> DmxReport {
    use Severity::*;
    let types = p.type_map();
    let mut r = DmxReport::default();
    let mut sp = spans(p);
    sp.sort_by_key(|s| (s.universe, s.from, s.to, s.fixture));
    let label = |i: usize| {
        let f = &p.fixtures[i];
        if f.fid.is_empty() {
            f.name.clone()
        } else {
            format!("{} ({})", f.name, f.fid)
        }
    };

    // Überschneidungen: sortiert nach Beginn reicht der Vergleich mit allen noch offenen Bereichen.
    let mut conflict = BTreeSet::new();
    let mut active: Vec<usize> = vec![];
    let mut pairs = 0usize;
    for i in 0..sp.len() {
        let s = &sp[i];
        active.retain(|&j| sp[j].universe == s.universe && sp[j].to >= s.from);
        for &j in &active {
            let o = &sp[j];
            let (fa, fb) = (&p.fixtures[o.fixture], &p.fixtures[s.fixture]);
            let same = o.from == s.from
                && o.to == s.to
                && fa.type_id == fb.type_id
                && o.brk == s.brk
                && o.fixture != s.fixture;
            if same && fa.shared_address && fb.shared_address {
                continue;
            }
            conflict.insert((o.fixture, o.brk));
            conflict.insert((s.fixture, s.brk));
            pairs += 1;
            if pairs > MAX_PAIRS {
                continue;
            }
            let refs = vec![fa.id.clone(), fb.id.clone()];
            let where_ = format!("{}.{} bis {}", s.universe, s.from, s.to.min(o.to));
            r.issues.push(if same {
                Issue::new(
                    Warning,
                    "dmx",
                    "same_address",
                    format!(
                        "Gleiche Adresse {}.{}: {} und {}. Bei Absicht als Multipatch markieren",
                        s.universe,
                        s.from,
                        label(o.fixture),
                        label(s.fixture)
                    ),
                    refs,
                )
                .because("universe", s.universe)
                .because("address", s.from)
            } else {
                Issue::new(
                    Error,
                    "dmx",
                    "overlap",
                    format!(
                        "Adresskonflikt {where_}: {} und {}",
                        label(o.fixture),
                        label(s.fixture)
                    ),
                    refs,
                )
            });
        }
        active.push(i);
    }
    if pairs > MAX_PAIRS {
        r.issues.push(Issue::new(
            Error,
            "dmx",
            "overlap_more",
            format!("{} weitere Adresskonflikte", pairs - MAX_PAIRS),
            vec![],
        ));
    }
    for s in &sp {
        if s.from < 1 || s.to > SLOTS || s.universe < 1 {
            r.issues.push(Issue::new(
                Error,
                "dmx",
                "out_of_range",
                format!(
                    "{}: Adresse {}.{} mit {} Kanälen passt nicht ins Universum",
                    label(s.fixture),
                    s.universe,
                    s.from,
                    s.to - s.from + 1
                ),
                vec![p.fixtures[s.fixture].id.clone()],
            ));
        }
    }
    let mut by: BTreeMap<u32, Vec<&Span>> = BTreeMap::new();
    for s in &sp {
        by.entry(s.universe).or_default().push(s);
    }
    for (u, v) in by {
        let mut slots = vec![false; SLOTS as usize + 1];
        for s in &v {
            for a in s.from.max(1)..=s.to.min(SLOTS) {
                slots[a as usize] = true;
            }
        }
        r.universes.push(UniverseReport {
            universe: u,
            used: slots.iter().filter(|x| **x).count() as u32,
            highest: v.iter().map(|s| s.to.min(SLOTS)).max().unwrap_or(0),
            fixtures: v.iter().map(|s| s.fixture).collect::<BTreeSet<_>>().len(),
            blocks: v
                .iter()
                .map(|s| Block {
                    from: s.from,
                    to: s.to.min(SLOTS),
                    fixture: p.fixtures[s.fixture].id.clone(),
                    conflict: conflict.contains(&(s.fixture, s.brk)),
                })
                .collect(),
        });
    }

    let (mut unpatched, mut no_ch) = (vec![], vec![]);
    let mut need: BTreeSet<(String, u32)> = BTreeSet::new();
    for f in &p.fixtures {
        let Some(t) = types.get(f.type_id.as_str()) else {
            no_ch.push(f.id.clone());
            continue;
        };
        if t.channels
            .iter()
            .enumerate()
            .any(|(b, n)| *n > 0 && f.patch.get(b).copied().flatten().is_none())
        {
            unpatched.push(f.id.clone());
        }
        for u in universes_of(f, t) {
            need.insert((f.id.clone(), u));
        }
    }
    if !no_ch.is_empty() {
        r.issues.push(Issue::new(
            Error,
            "geraete",
            "no_type",
            format!("{} ohne Gerätetyp", devices(no_ch.len())),
            no_ch,
        ));
    }
    if !unpatched.is_empty() {
        r.issues.push(Issue::new(
            Error,
            "dmx",
            "unpatched",
            format!("{} ohne vollständige DMX-Adresse", devices(unpatched.len())),
            unpatched,
        ));
    }

    let s = &p.settings;
    let fx: BTreeMap<&str, &Fixture> = p.fixtures.iter().map(|f| (f.id.as_str(), f)).collect();
    let mut stock: BTreeMap<u64, u32> = BTreeMap::new();
    let mut ports: BTreeMap<(&str, usize), u32> = BTreeMap::new();
    let mut wired: BTreeSet<(String, u32)> = BTreeSet::new();
    for l in &p.lines {
        let Some(node) = p.nodes.iter().find(|n| n.id == l.node) else {
            r.issues.push(Issue::new(
                Error,
                "dmx",
                "line_no_node",
                "Eine DMX-Linie hat keinen Node mehr".into(),
                vec![l.id.clone()],
            ));
            continue;
        };
        let name = format!("{} Ausgang {}", node.name, l.port + 1);
        if l.port >= node.ports.len() {
            r.issues.push(Issue::new(
                Error,
                "dmx",
                "no_port",
                format!("{name} gibt es nicht"),
                vec![l.id.clone()],
            ));
        }
        if node
            .ports
            .get(l.port)
            .copied()
            .flatten()
            .is_some_and(|u| u != l.universe)
        {
            r.issues.push(Issue::new(
                Error,
                "dmx",
                "port_universe",
                format!(
                    "{name} sendet Universum {}, die Linie braucht {}",
                    node.ports[l.port].unwrap_or(0),
                    l.universe
                ),
                vec![l.id.clone(), node.id.clone()],
            ));
        }
        let n = ports.entry((l.node.as_str(), l.port)).or_default();
        *n += 1;
        if *n == 2 {
            r.issues.push(Issue::new(
                Error,
                "dmx",
                "port_twice",
                format!("{name} ist mehrfach belegt"),
                vec![node.id.clone(), l.id.clone()],
            ));
        }
        let mut at = [node.x, node.y, node.z];
        let mut seg = vec![];
        let mut cables = vec![];
        for id in &l.fixtures {
            let Some(f) = fx.get(id.as_str()) else {
                continue;
            };
            let d = cable_length(at, pos(f), s.slack_m);
            for c in pick_cables(d) {
                cables.push(c);
                *stock.entry((c * 10.0) as u64).or_default() += 1;
            }
            seg.push(d);
            at = pos(f);
            let hit = types
                .get(f.type_id.as_str())
                .is_some_and(|t| universes_of(f, t).contains(&l.universe));
            if !hit {
                r.issues.push(Issue::new(
                    Error,
                    "dmx",
                    "wrong_line",
                    format!(
                        "{} hängt an {name}, ist aber nicht auf Universum {} gepatcht",
                        if f.fid.is_empty() {
                            f.name.clone()
                        } else {
                            format!("{} ({})", f.name, f.fid)
                        },
                        l.universe
                    ),
                    vec![f.id.clone(), l.id.clone()],
                ));
            }
            if !wired.insert((id.clone(), l.universe)) {
                r.issues.push(Issue::new(
                    Error,
                    "dmx",
                    "wired_twice",
                    format!(
                        "{} ist im Universum {} doppelt verkabelt",
                        f.name, l.universe
                    ),
                    vec![f.id.clone()],
                ));
            }
        }
        let len: f64 = seg.iter().sum();
        // Gelöschte Geräte stehen noch in der Linie, zählen aber nicht mehr.
        let count = seg.len();
        if count > MAX_RECEIVERS {
            r.issues.push(Issue::new(
                Error,
                "dmx",
                "line_count",
                format!(
                    "{name}: {} Geräte, mehr als 32 Empfänger erlaubt RS-485 ohne Splitter nicht",
                    count
                ),
                vec![l.id.clone()],
            ));
        } else if count > s.max_per_line as usize {
            r.issues.push(
                Issue::new(
                    Warning,
                    "dmx",
                    "line_planned",
                    format!(
                        "{name}: {} Geräte, geplant sind höchstens {}",
                        count, s.max_per_line
                    ),
                    vec![l.id.clone()],
                )
                .because("count", count)
                .because("limit", s.max_per_line),
            );
        }
        if len > s.max_line_m + 1e-9 {
            r.issues.push(
                Issue::new(
                    Warning,
                    "dmx",
                    "line_length",
                    format!(
                        "{name}: {} m Kabel, eingestellt sind höchstens {} m",
                        de(len),
                        de(s.max_line_m)
                    ),
                    vec![l.id.clone()],
                )
                .because("length_mm", milli(len))
                .because("limit_mm", milli(s.max_line_m)),
            );
        }
        r.lines.push(LineReport {
            id: l.id.clone(),
            length: len,
            segments: seg,
            cables,
        });
    }
    let open: BTreeMap<u32, Vec<String>> =
        need.difference(&wired)
            .fold(BTreeMap::new(), |mut m, (f, u)| {
                m.entry(*u).or_insert_with(Vec::new).push(f.clone());
                m
            });
    for (u, v) in open {
        r.issues.push(Issue::new(
            Error,
            "dmx",
            "unwired",
            format!(
                "Universum {u}: {} noch an keiner DMX-Linie",
                devices(v.len())
            ),
            v.clone(),
        ));
        r.unwired.extend(v);
    }
    r.unwired.sort();
    r.unwired.dedup();
    r.cables = stock
        .into_iter()
        .map(|(k, n)| (k as f64 / 10.0, n))
        .collect();
    r
}

/// Gibt allen Breaks ohne Adresse einen freien Bereich, fortlaufend ohne Rücksprung in frühere Universen. Vorhandene Adressen bleiben.
pub fn autopatch(p: &mut Project) -> usize {
    let mut used: BTreeMap<u32, Vec<bool>> = BTreeMap::new();
    let blank = || vec![false; SLOTS as usize + 1];
    for s in spans(p) {
        let v = used.entry(s.universe).or_insert_with(blank);
        for a in s.from.max(1)..=s.to.min(SLOTS) {
            v[a as usize] = true;
        }
    }
    let ch: BTreeMap<String, Vec<u32>> = p
        .types
        .iter()
        .map(|t| (t.id.clone(), t.channels.clone()))
        .collect();
    let mut order: Vec<usize> = (0..p.fixtures.len()).collect();
    // Nach Traverse (2-m-Bänder), dann Typ und Nummer: Nachbarn landen im selben Universum.
    let band = |v: f64| (v / 2.0).round() as i64;
    order.sort_by_cached_key(|&i| {
        let f = &p.fixtures[i];
        (
            -band(f.y),
            -band(f.z),
            f.type_id.clone(),
            f.fid.parse::<u64>().unwrap_or(u64::MAX),
            i,
        )
    });
    let mut current = 1;
    let mut done = 0;
    for i in order {
        let f = &mut p.fixtures[i];
        let Some(ch) = ch.get(&f.type_id) else {
            continue;
        };
        if f.patch.len() < ch.len() {
            f.patch.resize(ch.len(), None);
        }
        for (b, &n) in ch.iter().enumerate() {
            if n == 0 || n > SLOTS || f.patch[b].is_some() {
                continue;
            }
            let mut u = current;
            loop {
                let v = used.entry(u).or_insert_with(blank);
                let mut run = 0;
                let hit = (1..=SLOTS).find(|&a| {
                    run = if v[a as usize] { 0 } else { run + 1 };
                    run == n
                });
                if let Some(end) = hit {
                    let start = end - n + 1;
                    for a in start..=end {
                        v[a as usize] = true;
                    }
                    f.patch[b] = Some(Patch {
                        universe: u,
                        address: start,
                    });
                    done += 1;
                    current = u;
                    break;
                }
                u += 1;
            }
        }
    }
    done
}

/// Offener Weg ab `start`: nächster Nachbar, danach 2-opt, bis nichts mehr kürzer wird.
pub fn order_path(start: [f64; 3], pts: &[[f64; 3]]) -> Vec<usize> {
    let d = |a: [f64; 3], b: [f64; 3]| cable_length(a, b, 0.0);
    let mut left: Vec<usize> = (0..pts.len()).collect();
    let mut out = vec![];
    let mut at = start;
    while !left.is_empty() {
        let k = (0..left.len())
            .min_by(|&a, &b| {
                d(at, pts[left[a]])
                    .total_cmp(&d(at, pts[left[b]]))
                    .then(left[a].cmp(&left[b]))
            })
            .unwrap();
        let i = left.remove(k);
        at = pts[i];
        out.push(i);
    }
    let n = out.len();
    for _ in 0..60 {
        let mut better = false;
        for i in 0..n {
            for j in i + 1..n {
                let prev = if i == 0 { start } else { pts[out[i - 1]] };
                let mut gain = d(prev, pts[out[i]]) - d(prev, pts[out[j]]);
                if j + 1 < n {
                    let nx = pts[out[j + 1]];
                    gain += d(pts[out[j]], nx) - d(pts[out[i]], nx);
                }
                if gain > 1e-9 {
                    out[i..=j].reverse();
                    better = true;
                }
            }
        }
        if !better {
            break;
        }
    }
    out
}
fn path_len(start: [f64; 3], pts: &[[f64; 3]], o: &[usize], slack: f64) -> f64 {
    let mut at = start;
    let mut l = 0.0;
    for &i in o {
        l += cable_length(at, pts[i], slack);
        at = pts[i];
    }
    l
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct DmxOutcome {
    pub lines: usize,
    pub no_port: Vec<(u32, usize)>,
}

/// So viele Empfänger erlaubt RS-485 an einer Linie ohne Splitter.
const MAX_RECEIVERS: usize = 32;

/// Schlägt Linien je Universum vor. Gesperrte Linien und fest eingestellte Ausgänge bleiben.
///
/// Mehr Geräte je Linie als eingestellt gibt es nur, wenn sonst welche ohne Ausgang blieben.
/// [`evaluate`] warnt dann davor.
pub fn suggest(p: &mut Project) -> DmxOutcome {
    let open = |out: &DmxOutcome| out.no_port.iter().map(|x| x.1).sum::<usize>();
    let max = p.settings.max_per_line.clamp(1, MAX_RECEIVERS as u32) as usize;
    let mut best = suggest_with(p, max, true);
    // Erst die Linien ganz füllen, dann Schritt für Schritt über die eingestellte Zahl hinaus.
    for (max, even) in (max..=MAX_RECEIVERS).flat_map(|max| [(max, true), (max, false)]) {
        if open(&best.0) == 0 {
            break;
        }
        let next = suggest_with(p, max, even);
        if open(&next.0) < open(&best.0) {
            best = next;
        }
    }
    p.lines = best.1;
    best.0
}

/// Ein Vorschlag mit höchstens `max` Geräten je Linie. `even` verteilt sie gleichmäßig auf die
/// Linien, sonst wird jede so voll wie möglich.
fn suggest_with(p: &Project, max: usize, even: bool) -> (DmxOutcome, Vec<Line>) {
    let mut out = DmxOutcome::default();
    let mut lines: Vec<Line> = p.lines.iter().filter(|l| l.locked).cloned().collect();
    let (slack, max_m) = (p.settings.slack_m, p.settings.max_line_m);
    {
        let types = p.type_map();
        let mut taken: BTreeSet<(String, usize)> =
            lines.iter().map(|l| (l.node.clone(), l.port)).collect();
        let fixed: BTreeSet<(String, u32)> = lines
            .iter()
            .flat_map(|l| l.fixtures.iter().map(|f| (f.clone(), l.universe)))
            .collect();
        let mut by: BTreeMap<u32, Vec<&Fixture>> = BTreeMap::new();
        for f in &p.fixtures {
            let Some(t) = types.get(f.type_id.as_str()) else {
                continue;
            };
            for u in universes_of(f, t) {
                if !fixed.contains(&(f.id.clone(), u)) {
                    by.entry(u).or_default().push(f);
                }
            }
        }
        for (u, fs) in by {
            let mut rest = fs;
            while !rest.is_empty() {
                let pts: Vec<_> = rest.iter().map(|f| pos(f)).collect();
                // Je Node nur der erste passende freie Ausgang; feste Universen haben Vorrang.
                let cand: Vec<(&Node, usize, bool)> = p
                    .nodes
                    .iter()
                    .filter_map(|n| {
                        let free = |want: Option<u32>| {
                            n.ports
                                .iter()
                                .enumerate()
                                .find(|(i, x)| **x == want && !taken.contains(&(n.id.clone(), *i)))
                                .map(|x| x.0)
                        };
                        free(Some(u))
                            .map(|i| (n, i, true))
                            .or_else(|| free(None).map(|i| (n, i, false)))
                    })
                    .collect();
                if cand.is_empty() {
                    out.no_port.push((u, rest.len()));
                    break;
                }
                let has_fixed = cand.iter().any(|c| c.2);
                // Vom Weg durch alle offenen Geräte das erste Stück nehmen, das Anzahl und Länge einhält.
                let need = rest.len().div_ceil(max);
                let best = cand
                    .iter()
                    .filter(|c| c.2 || !has_fixed)
                    .map(|(n, port, _)| {
                        let start = [n.x, n.y, n.z];
                        let o = order_path(start, &pts);
                        let mut take = max.min(o.len());
                        if even && need > 1 {
                            take = rest.len().div_ceil(need).min(max);
                        }
                        while take > 1 && path_len(start, &pts, &o[..take], slack) > max_m {
                            take -= 1;
                        }
                        let o: Vec<usize> = {
                            let sub: Vec<_> = o[..take].iter().map(|&i| pts[i]).collect();
                            order_path(start, &sub).into_iter().map(|k| o[k]).collect()
                        };
                        let cost = path_len(start, &pts, &o, slack) / take as f64;
                        (cost, *n, *port, o)
                    })
                    .min_by(|a, b| a.0.total_cmp(&b.0))
                    .unwrap();
                let (_, n, port, o) = best;
                taken.insert((n.id.clone(), port));
                lines.push(Line {
                    id: format!("{}:{}", n.id, port + 1),
                    node: n.id.clone(),
                    port,
                    universe: u,
                    fixtures: o.iter().map(|&i| rest[i].id.clone()).collect(),
                    locked: false,
                });
                let gone: BTreeSet<usize> = o.into_iter().collect();
                rest = rest
                    .into_iter()
                    .enumerate()
                    .filter(|(i, _)| !gone.contains(i))
                    .map(|x| x.1)
                    .collect();
            }
        }
    }
    out.lines = lines.len();
    (out, lines)
}
