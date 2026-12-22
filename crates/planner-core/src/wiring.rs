//! Kabelverbindungen aus einer MVR-Datei zu DMX-Linien zusammensetzen.
//!
//! Übernommen wird nur, was eindeutig ist. Alles andere kommt mit Grund in die Liste der
//! nicht übernommenen Verbindungen.
use crate::dmx::universes_of;
use crate::import::{Gdtf, Import, Skipped, Wiring};
use crate::model::*;
use std::collections::{BTreeMap, BTreeSet};

/// Ein Objekt aus der MVR-Datei, auch ohne DMX-Adresse.
#[derive(Default)]
pub(crate) struct Device {
    pub uuid: String,
    pub name: String,
    pub gdtf: Option<usize>,
    pub position: [f64; 3],
    /// Stelle in `Import::fixtures`, wenn das Objekt als Gerät übernommen wurde.
    pub fixture: Option<usize>,
    pub links: Vec<Link>,
}
/// `<Connection own="…" other="…" toObject="…"/>`
pub(crate) struct Link {
    pub own: String,
    pub other: String,
    pub to: String,
}

/// Anschluss an einem Gerät. Derselbe Anschluss ergibt immer denselben Wert.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Plug {
    device: usize,
    path: String,
}
/// DMX-Kabel vom Ausgang zum Eingang.
struct Cable {
    from: Plug,
    to: Plug,
}

/// Sucht den Anschluss über den vollen Pfad ab der Geometrieliste oder, wenn es ihn nur einmal gibt, über den Namen.
fn find<'a>(g: Option<&'a Gdtf>, link: &str) -> Option<&'a Wiring> {
    let all = &g?.wiring;
    all.iter().find(|w| w.path == link).or_else(|| {
        let name = link.rsplit('.').next().unwrap_or(link);
        let mut hits = all.iter().filter(|w| w.name() == name);
        hits.next().filter(|_| hits.next().is_none())
    })
}
fn is_dmx(w: &Wiring) -> bool {
    w.signal.trim().to_ascii_uppercase().starts_with("DMX")
}
/// `Some(true)` = Ausgang, `Some(false)` = Eingang.
fn is_output(w: Option<&Wiring>) -> Option<bool> {
    match w?.component.trim() {
        "Output" | "NetworkOutput" | "NetworkProvider" => Some(true),
        "Input" | "NetworkInput" => Some(false),
        _ => None,
    }
}

/// Prüft eine Verbindung für sich und bestimmt ihre Richtung.
fn cable(a: (Plug, Option<&Wiring>), b: (Plug, Option<&Wiring>)) -> Result<Cable, String> {
    let known = || [a.1, b.1].into_iter().flatten();
    if let Some(w) = known().find(|w| !w.signal.trim().is_empty() && !is_dmx(w)) {
        return Err(match w.signal.trim() {
            "Power" => "Stromkabel werden nicht übernommen".into(),
            s => format!("kein DMX, sondern {s}"),
        });
    }
    if !known().any(is_dmx) {
        return Err("Signalart steht nicht in der GDTF-Datei".into());
    }
    if a.0.device == b.0.device {
        return Err("verbindet ein Gerät mit sich selbst".into());
    }
    match (is_output(a.1), is_output(b.1)) {
        (Some(true), Some(true)) => Err("verbindet zwei Ausgänge".into()),
        (Some(false), Some(false)) => Err("verbindet zwei Eingänge".into()),
        (None, None) => Err("Ein- und Ausgang sind nicht zu unterscheiden".into()),
        (Some(true), _) | (_, Some(false)) => Ok(Cable { from: a.0, to: b.0 }),
        _ => Ok(Cable { from: b.0, to: a.0 }),
    }
}

pub(crate) fn connect(devices: &[Device], gdtfs: &[Gdtf], out: &mut Import) {
    let mut by_uuid: BTreeMap<&str, Option<usize>> = BTreeMap::new();
    for (i, d) in devices
        .iter()
        .enumerate()
        .filter(|(_, d)| !d.uuid.is_empty())
    {
        by_uuid
            .entry(&d.uuid)
            .and_modify(|v| *v = None)
            .or_insert(Some(i));
    }
    let gdtf = |i: usize| devices[i].gdtf.map(|g| &gdtfs[g]);
    let plug = |device: usize, link: &str| {
        let w = find(gdtf(device), link);
        let path = w.map_or(link, |w| w.path.as_str()).to_string();
        (Plug { device, path }, w)
    };
    let name = |i: usize| match devices[i].fixture.map(|f| &out.fixtures[f]) {
        Some(f) if !f.fid.is_empty() => format!("{} ({})", f.name, f.fid),
        Some(f) => f.name.clone(),
        None if devices[i].name.is_empty() => "Objekt ohne Namen".into(),
        None => devices[i].name.clone(),
    };

    let mut skipped: Vec<Skipped> = vec![];
    let mut cables: Vec<Cable> = vec![];
    // Beide Geräte können dasselbe Kabel nennen, es zählt trotzdem nur einmal.
    let mut seen: BTreeSet<(Plug, Plug)> = BTreeSet::new();
    for (i, d) in devices.iter().enumerate() {
        for l in &d.links {
            let j = match by_uuid.get(l.to.as_str()) {
                Some(Some(j)) => *j,
                other => {
                    skipped.push(Skipped {
                        from: name(i),
                        to: l.to.clone(),
                        reason: match other {
                            Some(_) => "Kennung des Ziels ist mehrfach vergeben",
                            None => "Zielgerät fehlt in der Datei",
                        }
                        .into(),
                    });
                    continue;
                }
            };
            let (a, b) = (plug(i, &l.own), plug(j, &l.other));
            let key = (a.0.clone().min(b.0.clone()), a.0.clone().max(b.0.clone()));
            if !seen.insert(key) {
                continue;
            }
            match cable(a, b) {
                Ok(c) => cables.push(c),
                Err(reason) => skipped.push(Skipped {
                    from: name(i),
                    to: name(j),
                    reason,
                }),
            }
        }
    }

    // Universen eines Geräts, `None` = kein DMX-Empfänger, also Node, Splitter oder Pult.
    let types = out.types.iter().map(|t| (t.id.as_str(), t));
    let types: BTreeMap<&str, &FixtureType> = types.collect();
    let universes = |i: usize| -> Option<BTreeSet<u32>> {
        let f = &out.fixtures[devices[i].fixture?];
        let t = types[f.type_id.as_str()];
        if t.channels.iter().any(|n| *n > 0) {
            return Some(universes_of(f, t));
        }
        let patched: BTreeSet<u32> = f.patch.iter().flatten().map(|a| a.universe).collect();
        // Ohne GDTF-Datei ist unbekannt, ob das Gerät DMX empfängt.
        (gdtf(i).is_none() || !patched.is_empty()).then_some(patched)
    };

    // Kabel je Empfänger zu Ketten verbinden. Kabel aus einem Node trennen die Ketten voneinander.
    let mut skip = |c: &Cable, reason: &str| {
        skipped.push(Skipped {
            from: name(c.from.device),
            to: name(c.to.device),
            reason: reason.into(),
        })
    };
    let ends: BTreeSet<usize> = cables
        .iter()
        .flat_map(|c| [c.from.device, c.to.device])
        .collect();
    let receivers: BTreeMap<usize, BTreeSet<u32>> = ends
        .into_iter()
        .filter_map(|i| Some((i, universes(i)?)))
        .collect();
    let mut plug_use: BTreeMap<&Plug, usize> = BTreeMap::new();
    let mut touching: BTreeMap<usize, Vec<usize>> = BTreeMap::new();
    for (k, c) in cables.iter().enumerate() {
        if !receivers.contains_key(&c.to.device) {
            skip(
                c,
                "führt zu einem Gerät ohne DMX-Kanäle, etwa Node oder Splitter",
            );
            continue;
        }
        *plug_use.entry(&c.from).or_default() += 1;
        for d in [c.from.device, c.to.device] {
            if receivers.contains_key(&d) {
                touching.entry(d).or_default().push(k);
            }
        }
    }
    let mut done: BTreeSet<usize> = BTreeSet::new();
    let mut lines: Vec<(Option<Plug>, Vec<usize>, u32)> = vec![];
    for &start in touching.keys() {
        if !done.insert(start) {
            continue;
        }
        let (mut group, mut own) = (vec![start], BTreeSet::new());
        let mut next = 0;
        while let Some(d) = group.get(next).copied() {
            next += 1;
            for &k in &touching[&d] {
                own.insert(k);
                for o in [cables[k].from.device, cables[k].to.device] {
                    if receivers.contains_key(&o) && done.insert(o) {
                        group.push(o);
                    }
                }
            }
        }
        match chain(&cables, &receivers, &plug_use, &group, &own) {
            Ok(line) => lines.push(line),
            Err(reason) => own.iter().for_each(|&k| skip(&cables[k], reason)),
        }
    }

    // Linien und die Nodes, an denen sie beginnen.
    let mut nodes: BTreeMap<usize, (Node, Vec<String>)> = BTreeMap::new();
    let mut made = vec![];
    for (from, chain, universe) in lines {
        let ids: Vec<String> = chain
            .iter()
            .filter_map(|&d| Some(out.fixtures[devices[d].fixture?].id.clone()))
            .collect();
        let (node, port) = match &from {
            None => (String::new(), 0),
            Some(p) => {
                let (n, ports) = nodes.entry(p.device).or_insert_with(|| {
                    let d = &devices[p.device];
                    let ports: Vec<String> = gdtf(p.device)
                        .iter()
                        .flat_map(|g| &g.wiring)
                        .filter(|w| is_dmx(w) && is_output(Some(w)) == Some(true))
                        .map(|w| w.path.clone())
                        .collect();
                    // Die Kennung aus der Datei bleibt gleich, wenn sie später noch einmal geladen wird.
                    let is_unique = by_uuid.get(d.uuid.as_str()) == Some(&Some(p.device));
                    let node = Node {
                        id: if is_unique {
                            d.uuid.clone()
                        } else {
                            format!("mvr-node-{}", p.device)
                        },
                        name: name(p.device),
                        x: d.position[0],
                        y: d.position[1],
                        z: d.position[2],
                        ports: vec![],
                    };
                    (node, ports)
                });
                let port = ports.iter().position(|q| *q == p.path).unwrap_or_else(|| {
                    ports.push(p.path.clone());
                    ports.len() - 1
                });
                (n.id.clone(), port)
            }
        };
        made.push(Line {
            id: format!("mvr-line-{}", made.len()),
            node,
            port,
            universe,
            fixtures: ids,
            locked: true,
        });
    }
    out.nodes = nodes
        .into_values()
        .map(|(n, ports)| Node {
            ports: vec![None; ports.len()],
            ..n
        })
        .collect();
    out.lines = made;
    out.skipped_connections = skipped;
}

/// Macht aus zusammenhängenden Geräten eine Linie: Anfang am Node (falls eingezeichnet), Geräte in Reihenfolge, Universum.
#[allow(clippy::type_complexity)]
fn chain(
    cables: &[Cable],
    receivers: &BTreeMap<usize, BTreeSet<u32>>,
    plug_use: &BTreeMap<&Plug, usize>,
    group: &[usize],
    own: &BTreeSet<usize>,
) -> Result<(Option<Plug>, Vec<usize>, u32), &'static str> {
    let (mut before, mut after) = (BTreeMap::new(), BTreeMap::new());
    for c in own.iter().map(|&k| &cables[k]) {
        if plug_use[&c.from] > 1
            || before.insert(c.to.device, c).is_some()
            || (receivers.contains_key(&c.from.device) && after.insert(c.from.device, c).is_some())
        {
            return Err("Kette verzweigt sich, die Reihenfolge ist nicht eindeutig");
        }
    }
    // Jedes Gerät hat höchstens einen Vorgänger, also gibt es genau einen Anfang oder einen Ring.
    let first = group
        .iter()
        .find(|d| {
            before
                .get(d)
                .is_none_or(|c| !receivers.contains_key(&c.from.device))
        })
        .ok_or("Kabel bilden eine Schleife")?;
    let mut order = vec![*first];
    while let Some(c) = after.get(&order[order.len() - 1]) {
        order.push(c.to.device);
    }
    let mut common: Option<BTreeSet<u32>> = None;
    for u in order
        .iter()
        .map(|d| &receivers[d])
        .filter(|u| !u.is_empty())
    {
        common = Some(match common {
            Some(c) => &c & u,
            None => u.clone(),
        });
    }
    let common = common.ok_or("Geräte haben keine DMX-Adresse, das Universum ist unbekannt")?;
    let mut it = common.iter();
    match (it.next(), it.next()) {
        (Some(u), None) => Ok((before.get(first).map(|c| c.from.clone()), order, *u)),
        (None, _) => Err("Geräte der Kette haben kein gemeinsames Universum"),
        _ => Err("Geräte der Kette haben mehrere gemeinsame Universen"),
    }
}
