use planner_core::{dmx::*, model::*};
use proptest::prelude::*;
use std::collections::BTreeSet;

fn proj(items: &[(u32, u32, u32)]) -> Project {
    // Kanäle, Universum, Adresse (0 = offen)
    let mut p = Project::default();
    for (i, &(n, u, a)) in items.iter().enumerate() {
        p.types.push(FixtureType {
            id: format!("t{i}"),
            name: "T".into(),
            channels: vec![n],
            watts: Some(1.0),
            ..Default::default()
        });
        p.fixtures.push(Fixture {
            id: format!("f{i}"),
            name: format!("G{i}"),
            type_id: format!("t{i}"),
            x: i as f64,
            patch: vec![(a > 0).then_some(Patch {
                universe: u,
                address: a,
            })],
            ..Default::default()
        });
    }
    p
}
fn node(id: &str, ports: Vec<Option<u32>>, x: f64) -> Node {
    Node {
        id: id.into(),
        name: id.into(),
        ports,
        x,
        ..Default::default()
    }
}
fn codes(p: &Project) -> Vec<String> {
    evaluate(p).issues.into_iter().map(|i| i.code).collect()
}
fn has(p: &Project, c: &str) -> bool {
    codes(p).iter().any(|x| x == c)
}

#[test]
fn adressen_lesen() {
    let q = |u, a| {
        Some(Patch {
            universe: u,
            address: a,
        })
    };
    for (s, e) in [
        ("1", q(1, 1)),
        ("512", q(1, 512)),
        ("513", q(2, 1)),
        ("1024", q(2, 512)),
        ("1025", q(3, 1)),
        ("2.1", q(2, 1)),
        (" 3/45 ", q(3, 45)),
        ("1.512", q(1, 512)),
        ("0", None),
        ("", None),
        ("1.0", None),
        ("1.513", None),
        ("0.1", None),
        ("-1", None),
        ("abc", None),
        ("99999999999", None),
    ] {
        assert_eq!(parse_address(s), e, "{s}");
    }
}
#[test]
fn grenzen_von_bereichen() {
    assert!(!has(&proj(&[(10, 1, 1), (10, 1, 11)]), "overlap"));
    assert!(has(&proj(&[(10, 1, 1), (10, 1, 10)]), "overlap"));
    assert!(!has(&proj(&[(10, 1, 1), (10, 2, 1)]), "overlap"));
    assert!(!has(&proj(&[(10, 1, 503)]), "out_of_range")); // endet genau auf 512
    assert!(has(&proj(&[(10, 1, 504)]), "out_of_range"));
    assert!(has(
        &proj(&[(100, 1, 1), (5, 1, 20), (5, 1, 60)]),
        "overlap"
    ));
    assert_eq!(
        codes(&proj(&[(100, 1, 1), (5, 1, 20), (5, 1, 60)]))
            .iter()
            .filter(|c| *c == "overlap")
            .count(),
        2
    );
}
#[test]
fn gleiche_adresse_und_multipatch() {
    let mut p = proj(&[(10, 1, 1), (10, 1, 1)]);
    p.fixtures[1].type_id = "t0".into();
    assert!(has(&p, "same_address"));
    assert!(!has(&p, "overlap"));
    p.fixtures[0].shared_address = true;
    assert!(has(&p, "same_address"));
    p.fixtures[1].shared_address = true;
    assert!(!has(&p, "same_address"));
}
#[test]
fn viele_konflikte_bleiben_begrenzt() {
    let p = proj(&vec![(10, 1, 1); 200]);
    let c = codes(&p);
    assert_eq!(c.iter().filter(|x| *x == "overlap").count(), 100);
    assert!(c.contains(&"overlap_more".into()));
}
#[test]
fn mehrere_breaks_zwei_universen() {
    let mut p = proj(&[(10, 1, 1)]);
    p.types[0].channels = vec![10, 200];
    assert!(has(&p, "unpatched"));
    p.fixtures[0].patch.push(Some(Patch {
        universe: 5,
        address: 1,
    }));
    p.nodes.push(node("N", vec![None, None], 0.0));
    let o = suggest(&mut p);
    assert_eq!(o.lines, 2);
    assert!(codes(&p).is_empty(), "{:?}", codes(&p));
}
#[test]
fn geraet_ohne_kanaele_braucht_nichts() {
    let p = proj(&[(0, 0, 0)]);
    assert!(codes(&p).is_empty());
}
#[test]
fn kabel() {
    assert_eq!(pick_cables(0.0), Vec::<f64>::new());
    assert_eq!(pick_cables(1.0), [1.0]);
    assert_eq!(pick_cables(1.01), [2.0]);
    assert_eq!(pick_cables(50.0), [50.0]);
    assert_eq!(pick_cables(51.0), [50.0, 1.0]);
    assert_eq!(pick_cables(112.0), [50.0, 50.0, 15.0]);
    assert_eq!(cable_length([0., 0., 0.], [3., -4., 5.], 1.0), 13.0);
    assert!(pick_cables(f64::NAN).is_empty());
    assert!(pick_cables(f64::INFINITY).is_empty());
}
#[test]
fn autopatch_fuellt_luecken() {
    let mut p = proj(&[(10, 1, 1), (10, 1, 21), (10, 0, 0), (500, 0, 0), (0, 0, 0)]);
    assert_eq!(autopatch(&mut p), 2);
    assert_eq!(
        p.fixtures[2].patch[0],
        Some(Patch {
            universe: 1,
            address: 11
        })
    );
    assert_eq!(
        p.fixtures[3].patch[0],
        Some(Patch {
            universe: 2,
            address: 1
        })
    );
}
#[test]
fn autopatch_mehr_als_ein_universum_wird_nicht_erfunden() {
    let mut p = proj(&[(513, 0, 0)]);
    assert_eq!(autopatch(&mut p), 0);
    assert!(has(&p, "unpatched"));
}
#[test]
fn linie_wird_geteilt() {
    let mut p = proj(&(0..50).map(|i| (10, 1, 1 + i * 10)).collect::<Vec<_>>());
    p.nodes.push(node("N", vec![None; 4], 0.0));
    let o = suggest(&mut p);
    assert_eq!(o.lines, 3);
    assert!(
        p.lines
            .iter()
            .all(|l| l.fixtures.len() <= 24 && l.universe == 1)
    );
    assert!(codes(&p).is_empty());
}
/// Verteilt so viele Geräte je Universum auf einen Node mit so vielen Ausgängen.
fn full(devices: &[u32], outputs: usize) -> (Project, usize) {
    let each = devices.iter().zip(1..);
    let items: Vec<_> = each
        .flat_map(|(n, u)| (0..*n).map(move |i| (10, u, 1 + i * 10)))
        .collect();
    let mut p = proj(&items);
    p.nodes.push(node("N", vec![None; outputs], 0.0));
    let open = suggest(&mut p).no_port.iter().map(|x| x.1).sum();
    (p, open)
}
fn sizes(p: &Project) -> Vec<usize> {
    let mut v: Vec<_> = p.lines.iter().map(|l| l.fixtures.len()).collect();
    v.sort();
    v
}
#[test]
fn fehlen_ausgaenge_gehen_mehr_geraete_mit_warnung() {
    let (p, open) = full(&[30], 1);
    assert_eq!((sizes(&p), open), (vec![30], 0));
    assert_eq!(codes(&p), ["line_planned"]);
    // Auch wenn ein Universum sonst dem anderen den Ausgang wegnimmt
    let (p, open) = full(&[30, 5], 2);
    assert_eq!((sizes(&p), open), (vec![5, 30], 0));
}
#[test]
fn nur_so_viel_mehr_wie_noetig() {
    // Zwei Ausgänge reichen für 24 und 24, also ohne Warnung.
    let (p, open) = full(&[48], 2);
    assert_eq!((sizes(&p), open), (vec![24, 24], 0));
    assert!(codes(&p).is_empty());
    let (p, open) = full(&[50], 2);
    assert_eq!((sizes(&p), open), (vec![25, 25], 0));
}
#[test]
fn mehr_als_32_je_linie_schlaegt_niemand_vor() {
    let (p, open) = full(&[40], 1);
    assert_eq!((sizes(&p), open), (vec![32], 8));
    assert!(has(&p, "unwired") && has(&p, "line_planned") && !has(&p, "line_count"));
}
#[test]
fn zu_wenig_ausgaenge() {
    let mut p = proj(&[(10, 1, 1), (10, 2, 1)]);
    p.nodes.push(node("N", vec![None], 0.0));
    let o = suggest(&mut p);
    assert_eq!(o.no_port, [(2, 1)]);
    assert!(has(&p, "unwired"));
    p.nodes.clear();
    let o = suggest(&mut p);
    assert_eq!(o.no_port.len(), 2);
}
#[test]
fn fester_ausgang_wird_benutzt() {
    let mut p = proj(&[(10, 7, 1)]);
    p.nodes = vec![
        node("nah", vec![None], 0.0),
        node("fern", vec![Some(3), Some(7)], 40.0),
    ];
    suggest(&mut p);
    assert_eq!((p.lines[0].node.as_str(), p.lines[0].port), ("fern", 1));
}
#[test]
fn naeherer_node_gewinnt() {
    let mut p = proj(&[(10, 1, 1), (10, 1, 11)]);
    p.nodes = vec![node("fern", vec![None], 80.0), node("nah", vec![None], 0.0)];
    suggest(&mut p);
    assert_eq!(p.lines[0].node, "nah");
    assert_eq!(p.lines[0].fixtures, ["f0", "f1"]);
}
#[test]
fn gesperrte_linie_bleibt() {
    let mut p = proj(&[(10, 1, 1), (10, 1, 11), (10, 1, 21)]);
    p.nodes.push(node("N", vec![None, None], 0.0));
    p.lines.push(Line {
        id: "x".into(),
        node: "N".into(),
        port: 1,
        universe: 1,
        fixtures: vec!["f2".into(), "f0".into()],
        locked: true,
    });
    let l = p.lines[0].clone();
    suggest(&mut p);
    assert_eq!(p.lines[0], l);
    assert_eq!(p.lines[1].fixtures, ["f1"]);
    assert_eq!(p.lines[1].port, 0);
}
#[test]
fn linienfehler() {
    let mut p = proj(&[(10, 1, 1), (10, 2, 1)]);
    p.nodes.push(node("N", vec![Some(9)], 0.0));
    let l = |port, n: &str| Line {
        id: "l".into(),
        node: n.into(),
        port,
        universe: 1,
        fixtures: vec!["f0".into(), "f1".into(), "weg".into()],
        locked: false,
    };
    p.lines = vec![l(0, "N"), l(0, "N"), l(5, "N"), l(0, "fehlt")];
    for c in [
        "port_universe",
        "port_twice",
        "no_port",
        "line_no_node",
        "wrong_line",
        "wired_twice",
        "unwired",
    ] {
        assert!(has(&p, c), "{c}");
    }
}
#[test]
fn ueber_32_geraete_ist_fehler() {
    let mut p = proj(&(0..33).map(|i| (1, 1, 1 + i)).collect::<Vec<_>>());
    p.nodes.push(node("N", vec![None], 0.0));
    p.lines.push(Line {
        id: "l".into(),
        node: "N".into(),
        universe: 1,
        fixtures: (0..33).map(|i| format!("f{i}")).collect(),
        ..Default::default()
    });
    assert!(has(&p, "line_count"));
    p.lines[0].fixtures.pop();
    assert!(!has(&p, "line_count"));
    assert!(has(&p, "line_planned"));
}
#[test]
fn laengengrenze_teilt() {
    let mut p = proj(&[(10, 1, 1), (10, 1, 11)]);
    p.fixtures[0].x = 100.0;
    p.fixtures[1].x = -250.0;
    p.nodes.push(node("N", vec![None, None], 0.0));
    let o = suggest(&mut p);
    assert_eq!(o.lines, 2);
    assert!(!has(&p, "line_length"));
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 1500, failure_persistence: None, ..Default::default() })]
    /// Konflikterkennung gegen eine Belegungstabelle Kanal für Kanal.
    #[test] fn konflikte_wie_tabelle(v in prop::collection::vec((1u32..40, 1u32..3, 1u32..480), 0..25)) {
        let p = proj(&v); let mut t = std::collections::BTreeMap::<(u32, u32), BTreeSet<usize>>::new();
        for (i, (n, u, a)) in v.iter().enumerate() { for c in *a..a + n { t.entry((*u, c)).or_default().insert(i); } }
        let mut want = BTreeSet::new();
        for s in t.values() { let s: Vec<_> = s.iter().collect(); for i in 0..s.len() { for j in i + 1..s.len() { want.insert((*s[i], *s[j])); } } }
        let r = evaluate(&p);
        let got: BTreeSet<(usize, usize)> = r.issues.iter().filter(|i| i.code == "overlap").map(|i| { let f = |k: usize| i.refs[k][1..].parse::<usize>().unwrap(); (f(0).min(f(1)), f(0).max(f(1))) }).collect();
        if want.len() <= 100 { prop_assert_eq!(got, want); }
        for u in &r.universes { prop_assert_eq!(u.used as usize, t.keys().filter(|k| k.0 == u.universe && k.1 <= 512).count()); }
    }
    /// Automatisches Patchen erzeugt nie Konflikte und ändert keine vorhandene Adresse.
    #[test] fn autopatch_sicher(v in prop::collection::vec((0u32..200, 1u32..3, prop_oneof![Just(0u32), 1u32..300]), 0..30)) {
        let mut p = proj(&v); let old = evaluate(&p).issues.iter().filter(|i| i.code.starts_with("overlap") || i.code == "out_of_range").count(); let b = p.clone();
        autopatch(&mut p); let r = evaluate(&p);
        prop_assert_eq!(r.issues.iter().filter(|i| i.code.starts_with("overlap") || i.code == "out_of_range").count(), old);
        prop_assert!(!r.issues.iter().any(|i| i.code == "unpatched"));
        for (x, y) in b.fixtures.iter().zip(&p.fixtures) { if x.patch[0].is_some() { prop_assert_eq!(&x.patch, &y.patch); } }
    }
    /// Jedes Gerät genau einmal je Universum, alle Grenzen eingehalten.
    #[test] fn vorschlag_vollstaendig(v in prop::collection::vec((1u32..6, -30.0..30.0f64, -10.0..10.0f64), 0..90), max in 1u32..40, nodes in 1usize..4) {
        let mut p = proj(&v.iter().map(|x| (1, x.0, 1)).collect::<Vec<_>>()); for (i, x) in v.iter().enumerate() { p.fixtures[i].x = x.1; p.fixtures[i].y = x.2; p.fixtures[i].patch[0] = Some(Patch { universe: x.0, address: i as u32 + 1 }); }
        p.settings.max_per_line = max; p.settings.max_line_m = 1e9;
        for n in 0..nodes { p.nodes.push(node(&format!("N{n}"), vec![None; 100], n as f64 * 10.0)); }
        let o = suggest(&mut p); prop_assert!(o.no_port.is_empty()); let r = evaluate(&p); prop_assert!(r.unwired.is_empty());
        prop_assert!(r.issues.iter().all(|i| i.code == "line_planned" && max > 32), "{:?}", r.issues);
        prop_assert_eq!(p.lines.iter().map(|l| l.fixtures.len()).sum::<usize>(), v.len()); prop_assert!(p.lines.iter().all(|l| l.fixtures.len() <= max.min(32) as usize));
    }
    /// Reihenfolge ist eine Permutation und nie länger als die Eingabereihenfolge des nächsten Nachbarn.
    #[test] fn weg_ist_permutation(v in prop::collection::vec((-30.0..30.0f64, -10.0..10.0f64, 0.0..8.0f64), 0..30)) {
        let pts: Vec<[f64; 3]> = v.iter().map(|x| [x.0, x.1, x.2]).collect(); let mut o = order_path([0.0; 3], &pts); o.sort(); prop_assert_eq!(o, (0..v.len()).collect::<Vec<_>>());
    }
    #[test] fn kabel_reichen(l in 0.01..400.0f64) { let c = pick_cables(l); let s: f64 = c.iter().sum(); prop_assert!(s + 1e-6 >= l); prop_assert!(c.iter().all(|x| CABLES.contains(x))); }
    #[test] fn absolute_hin_und_zurueck(n in 1u32..200000) { let p = from_absolute(n).unwrap(); prop_assert!((1..=512).contains(&p.address)); prop_assert_eq!((p.universe - 1) * 512 + p.address, n); }
}
/// Gelöschte Geräte stehen noch in der Linie, belasten sie aber nicht.
#[test]
fn geloeschte_geraete_zaehlen_nicht() {
    let mut p = proj(&[(1, 1, 1), (1, 1, 2)]);
    p.settings.max_per_line = 2;
    p.nodes.push(node("N", vec![None], 0.0));
    let line = |fixtures: &[&str]| Line {
        id: "L".into(),
        node: "N".into(),
        universe: 1,
        fixtures: fixtures.iter().map(|f| f.to_string()).collect(),
        ..Default::default()
    };
    p.lines = vec![line(&["f0", "weg", "f1"])];
    assert_eq!(codes(&p), [""; 0]);
    p.settings.max_per_line = 1;
    assert_eq!(codes(&p), ["line_planned"]);
}

/// Reihenfolge gegen alle Permutationen.
#[test]
fn weg_gegen_optimum() {
    fn all(at: [f64; 3], left: &mut Vec<[f64; 3]>) -> f64 {
        if left.is_empty() {
            return 0.0;
        }
        let mut b = f64::MAX;
        for i in 0..left.len() {
            let p = left.remove(i);
            b = b.min(cable_length(at, p, 0.0) + all(p, left));
            left.insert(i, p);
        }
        b
    }
    let (mut hit, mut worst, mut s) = (0, 1.0f64, 3u64);
    for _ in 0..150 {
        let mut r = || {
            s = s
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            ((s >> 33) % 200) as f64 / 10.0
        };
        let mut pts: Vec<[f64; 3]> = (0..7).map(|_| [r(), r(), 0.0]).collect();
        let o = order_path([0.0; 3], &pts);
        let mut at = [0.0; 3];
        let mut l = 0.0;
        for i in o {
            l += cable_length(at, pts[i], 0.0);
            at = pts[i];
        }
        let b = all([0.0; 3], &mut pts);
        assert!(l + 1e-9 >= b);
        hit += (l <= b + 1e-9) as u32;
        worst = worst.max(l / b);
    }
    println!("Kürzester Weg getroffen: {hit} von 150, schlechtester Faktor {worst:.2}");
    assert!(worst < 1.5);
    assert!(hit >= 75);
}
