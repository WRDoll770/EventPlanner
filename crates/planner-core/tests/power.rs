use planner_core::{model::*, power::*};
use proptest::prelude::*;

fn ty(id: &str, w: Option<f64>) -> FixtureType {
    FixtureType {
        id: id.into(),
        name: id.into(),
        watts: w,
        cos_phi: Some(1.0),
        channels: vec![10],
        ..Default::default()
    }
}
fn fx(i: usize, t: &str) -> Fixture {
    Fixture {
        id: format!("f{i}"),
        name: format!("G{i}"),
        type_id: t.into(),
        x: i as f64,
        ..Default::default()
    }
}
fn feed(id: &str, amps: f64, phases: u8, n: u32, ca: f64) -> Feed {
    Feed {
        id: id.into(),
        name: id.into(),
        amps,
        phases,
        circuits_per_phase: n,
        circuit_amps: ca,
        ..Default::default()
    }
}
fn proj(feeds: Vec<Feed>, watts: &[f64]) -> Project {
    Project {
        feeds,
        types: watts
            .iter()
            .enumerate()
            .map(|(i, w)| ty(&format!("t{i}"), Some(*w)))
            .collect(),
        fixtures: (0..watts.len()).map(|i| fx(i, &format!("t{i}"))).collect(),
        ..Default::default()
    }
}
fn codes(p: &Project) -> Vec<String> {
    evaluate(p).issues.into_iter().map(|i| i.code).collect()
}
fn close(a: f64, b: f64) {
    assert!((a - b).abs() < 1e-6, "{a} != {b}");
}

#[test]
fn strom_von_hand() {
    let s = Settings::default();
    close(current(&ty("a", Some(2300.0)), &s).unwrap(), 10.0);
    let mut t = ty("a", Some(1035.0));
    t.cos_phi = None; // 1035 / (230 · 0,9) = 5
    close(current(&t, &s).unwrap(), 5.0);
}
#[test]
fn unbrauchbare_werte_ergeben_keinen_strom() {
    let s = Settings::default();
    for w in [None, Some(-1.0), Some(f64::NAN), Some(f64::INFINITY)] {
        assert_eq!(current(&ty("a", w), &s), None);
    }
    for pf in [0.0, -0.5, 1.1, f64::NAN] {
        let mut t = ty("a", Some(100.0));
        t.cos_phi = Some(pf);
        assert_eq!(current(&t, &s), None);
    }
    let s0 = Settings { voltage: 0.0, ..s };
    assert_eq!(current(&ty("a", Some(100.0)), &s0), None);
}
#[test]
fn neutralleiter() {
    close(neutral([10.0, 10.0, 10.0]), 0.0);
    close(neutral([10.0, 0.0, 0.0]), 10.0);
    close(neutral([10.0, 10.0, 0.0]), 10.0);
    close(neutral([16.0, 10.0, 4.0]), 108f64.sqrt());
}
#[test]
fn grenze_genau_erreicht_ist_keine_ueberlast() {
    // 16 A · 230 V = 3680 W
    let mut p = proj(vec![feed("S", 16.0, 1, 1, 16.0)], &[3680.0]);
    p.fixtures[0].circuit = Some("S/L1/1".into());
    let c = codes(&p);
    assert!(!c.contains(&"circuit_overload".into()));
    assert!(c.contains(&"circuit_reserve".into()));
    p.types[0].watts = Some(3681.0);
    assert!(codes(&p).contains(&"circuit_overload".into()));
    p.types[0].watts = Some(2944.0); // genau 80 %
    assert!(codes(&p).is_empty(), "{:?}", codes(&p));
}
#[test]
fn sicherung_begrenzt_zuleitung() {
    let mut f = feed("S", 63.0, 3, 6, 16.0);
    close(f.rating(), 63.0);
    f.fuse = Some(35.0);
    close(f.rating(), 35.0);
    f.fuse = Some(80.0);
    close(f.rating(), 63.0);
    f.fuse = Some(0.0);
    close(f.rating(), 63.0);
    f.fuse = Some(10.0);
    assert!(f.circuits(0).iter().all(|c| c.amps == 10.0));
}
#[test]
fn phase_ueberlastet_obwohl_kreise_passen() {
    // 32 A Phase, drei Kreise zu je 12 A
    let mut p = proj(vec![feed("S", 32.0, 3, 3, 16.0)], &[2760.0; 3]);
    for (i, f) in p.fixtures.iter_mut().enumerate().take(3) {
        f.circuit = Some(format!("S/L1/{}", i + 1));
    }
    let c = codes(&p);
    assert!(c.contains(&"feed_overload".into()));
    assert!(!c.contains(&"circuit_overload".into()));
    assert!(c.contains(&"imbalance".into()));
    p.settings.simultaneity = 0.7; // 36 · 0,7 = 25,2 A
    let r = evaluate(&p);
    close(r.feeds[0].phases[0], 25.2);
    assert!(!codes(&p).contains(&"feed_overload".into()));
}
#[test]
fn gleichzeitigkeit_entlastet_endstromkreis_nicht() {
    let mut p = proj(vec![feed("S", 63.0, 3, 1, 16.0)], &[2300.0, 2300.0]);
    p.settings.simultaneity = 0.1;
    for f in &mut p.fixtures {
        f.circuit = Some("S/L1/1".into());
    }
    assert!(codes(&p).contains(&"circuit_overload".into()));
}
#[test]
fn fehlende_watt_werden_gemeldet_nie_als_null_gerechnet() {
    let mut p = proj(vec![feed("S", 16.0, 1, 1, 16.0)], &[100.0]);
    p.types[0].watts = None;
    let r = evaluate(&p);
    assert_eq!(r.missing_watts, ["f0"]);
    assert!(codes(&p).contains(&"missing_watts".into()));
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(p.fixtures[0].circuit, None);
    p.fixtures[0].type_id = "weg".into();
    assert_eq!(evaluate(&p).missing_watts, ["f0"]);
}
#[test]
fn leeres_projekt() {
    let mut p = Project::default();
    assert!(codes(&p).is_empty());
    assert_eq!(suggest(&mut p).placed, 0);
}
#[test]
fn unbekannter_stromkreis_zaehlt_als_offen() {
    let mut p = proj(vec![feed("S", 16.0, 1, 1, 16.0)], &[100.0]);
    p.fixtures[0].circuit = Some("weg/L1/1".into());
    assert_eq!(evaluate(&p).unassigned, ["f0"]);
    suggest(&mut p);
    assert_eq!(p.fixtures[0].circuit.as_deref(), Some("S/L1/1"));
}
#[test]
fn zu_grosses_geraet_bleibt_offen() {
    let mut p = proj(vec![feed("S", 63.0, 3, 6, 16.0)], &[3500.0, 100.0]);
    let o = suggest(&mut p);
    assert_eq!(o.unplaced, ["f0"]);
    assert_eq!(o.placed, 1);
    assert!(!o.capacity_short);
}
#[test]
fn zu_wenig_leistung_wird_erkannt() {
    let mut p = proj(vec![feed("S", 16.0, 1, 1, 16.0)], &[1500.0, 1500.0, 1500.0]);
    let o = suggest(&mut p);
    assert!(o.capacity_short);
    assert_eq!(o.placed, 1); // 6,5 A je Gerät, 12,8 A nutzbar
}
#[test]
fn gesperrte_bleiben() {
    let mut p = proj(vec![feed("S", 32.0, 3, 2, 16.0)], &[500.0; 6]);
    p.fixtures[3].circuit = Some("S/L3/2".into());
    p.fixtures[3].circuit_locked = true;
    suggest(&mut p);
    assert_eq!(p.fixtures[3].circuit.as_deref(), Some("S/L3/2"));
    assert!(p.fixtures[3].circuit_locked);
    assert!(codes(&p).is_empty());
}
#[test]
fn symmetrisch_bei_gleichen_geraeten() {
    let mut p = proj(vec![feed("S", 63.0, 3, 6, 16.0)], &[1000.0; 24]);
    assert_eq!(suggest(&mut p).placed, 24);
    let r = evaluate(&p);
    let f = &r.feeds[0].phases;
    close(f[0], f[1]);
    close(f[1], f[2]);
    assert!(r.issues.is_empty());
}
#[test]
fn nachbarn_teilen_sich_einen_kreis() {
    let mut p = proj(vec![feed("S", 63.0, 3, 6, 16.0)], &[500.0; 24]);
    for (i, f) in p.fixtures.iter_mut().enumerate() {
        f.x = (i % 8) as f64;
        f.y = (i / 8) as f64 * 6.0;
        f.z = 6.0;
    }
    suggest(&mut p);
    let r = evaluate(&p);
    assert!(r.issues.is_empty());
    for c in r.circuits.iter().filter(|c| !c.fixtures.is_empty()) {
        let y: std::collections::BTreeSet<i64> = c
            .fixtures
            .iter()
            .map(|id| p.fixtures.iter().find(|f| &f.id == id).unwrap().y as i64)
            .collect();
        assert_eq!(y.len(), 1, "{:?}", c.fixtures);
    }
}
fn three(mut p: Project, which: &[usize], outlets: u32, amps: f64) -> Project {
    for &i in which {
        p.types[i].three_phase = true;
    }
    for f in &mut p.feeds {
        (f.three_phase_outlets, f.three_phase_amps) = (outlets, amps);
    }
    p
}
#[test]
fn drehstrom_von_hand() {
    let s = Settings::default();
    let mut t = ty("a", Some(6900.0));
    t.three_phase = true;
    close(current(&t, &s).unwrap(), 10.0); // 6900 / (3 · 230)
    t.watts = Some(4140.0);
    t.cos_phi = Some(0.8);
    close(current(&t, &s).unwrap(), 7.5); // 4140 / (3 · 230 · 0,8)
    // Aufgabe aus der in der README genannten Quelle: 400 V, 7,19 A, cos φ 1 ergeben 4,98 kW.
    t.watts = Some(4980.0);
    t.cos_phi = Some(1.0);
    let s = Settings {
        voltage: 400.0 / 3f64.sqrt(),
        ..s
    };
    assert!((current(&t, &s).unwrap() - 7.19).abs() < 0.005);
}
#[test]
fn drehstrom_und_einphasig_an_derselben_zuleitung() {
    // 6,9 kW dreiphasig (10 A je Phase), dazu 2300 W (10 A) auf L1 und 1150 W (5 A) auf L2
    let mut p = three(
        proj(vec![feed("S", 32.0, 3, 2, 16.0)], &[6900.0, 2300.0, 1150.0]),
        &[0],
        1,
        16.0,
    );
    for (f, c) in p.fixtures.iter_mut().zip(["S/3P/1", "S/L1/1", "S/L2/1"]) {
        f.circuit = Some(c.into());
    }
    let r = evaluate(&p);
    for (got, want) in r.feeds[0].phases.iter().zip([20.0, 15.0, 10.0]) {
        close(*got, want);
    }
    // Die symmetrische Last hebt sich im Neutralleiter auf.
    close(r.feeds[0].neutral.unwrap(), neutral([10.0, 5.0, 0.0]));
    close(r.total_amps, 45.0);
    close(r.total_watts, 10350.0);
    close(r.feeds[0].watts, 10350.0);
    assert!(r.unassigned.is_empty() && r.wrong_outlet.is_empty());
    let c = r.circuits.iter().find(|c| c.id == "S/3P/1").unwrap();
    close(c.load, 10.0);
    assert_eq!(c.phase, None);
}
#[test]
fn falscher_anschluss_wird_gemeldet() {
    let mut p = three(
        proj(vec![feed("S", 32.0, 3, 2, 16.0)], &[3000.0, 500.0]),
        &[0],
        1,
        16.0,
    );
    p.fixtures[0].circuit = Some("S/L1/1".into());
    p.fixtures[1].circuit = Some("S/3P/1".into());
    let r = evaluate(&p);
    assert_eq!(r.wrong_outlet, ["f0", "f1"]);
    assert_eq!(r.unassigned, ["f0", "f1"]);
    assert!(codes(&p).contains(&"wrong_outlet".into()));
    assert!(r.circuits.iter().all(|c| c.load == 0.0));
    let mut free = p.clone();
    assert_eq!(suggest(&mut free).placed, 2);
    assert_eq!(free.fixtures[0].circuit.as_deref(), Some("S/3P/1"));
    assert!(evaluate(&free).wrong_outlet.is_empty());
    // Gesperrt bleibt gesperrt, das Gerät zählt aber als offen.
    p.fixtures[0].circuit_locked = true;
    let o = suggest(&mut p);
    assert_eq!((o.placed, o.unplaced), (1, vec!["f0".to_string()]));
    assert_eq!(p.fixtures[0].circuit.as_deref(), Some("S/L1/1"));
}
#[test]
fn drehstromgeraet_ohne_passenden_anschluss_bleibt_offen() {
    let w = &[3000.0];
    let mut p = three(proj(vec![feed("S", 63.0, 3, 6, 16.0)], w), &[0], 0, 16.0);
    assert_eq!(suggest(&mut p).unplaced, ["f0"]);
    // Drehstromanschlüsse an einer einphasigen Zuleitung gibt es nicht.
    let mut p = three(proj(vec![feed("S", 63.0, 1, 6, 16.0)], w), &[0], 2, 16.0);
    assert_eq!(suggest(&mut p).unplaced, ["f0"]);
    assert!(codes(&p).contains(&"outlet_without_phases".into()));
    // Eine Zuleitung nur mit Drehstromanschlüssen ist gültig.
    let mut p = three(proj(vec![feed("S", 32.0, 3, 0, 0.0)], w), &[0], 1, 32.0);
    assert!(suggest(&mut p).unplaced.is_empty());
    assert!(codes(&p).is_empty(), "{:?}", codes(&p));
}
#[test]
fn drehstromanschluss_grenze_und_ueberlast() {
    // 16 A je Phase = 11040 W, 80 % davon 8832 W
    let mut p = three(
        proj(vec![feed("S", 63.0, 3, 1, 16.0)], &[8832.0]),
        &[0],
        1,
        16.0,
    );
    assert!(suggest(&mut p).unplaced.is_empty());
    assert!(codes(&p).is_empty(), "{:?}", codes(&p));
    p.types[0].watts = Some(11040.0);
    assert_eq!(codes(&p), ["circuit_reserve"]);
    p.types[0].watts = Some(11041.0);
    let i = evaluate(&p).issues;
    assert_eq!(i[0].code, "circuit_overload");
    assert!(
        i[0].text.starts_with("Drehstromanschluss S 1 "),
        "{}",
        i[0].text
    );
}
#[test]
fn zu_wenig_leistung_zaehlt_drehstrom_dreifach() {
    // 32 A · 80 % · 3 = 76,8 A nutzbar, gebraucht werden 3 · 3 · 10 A = 90 A
    let mut p = three(
        proj(vec![feed("S", 32.0, 3, 1, 16.0)], &[6900.0; 3]),
        &[0, 1, 2],
        3,
        16.0,
    );
    let o = suggest(&mut p);
    assert!(o.capacity_short);
    assert_eq!(o.placed, 2);
}
/// So wie vor der Einführung gespeichert: ohne die neuen Felder.
#[test]
fn alte_projekte_rechnen_wie_bisher() {
    let mut p: Project = serde_json::from_str(
        r#"{"types":[{"id":"t","name":"Spot","watts":2300,"cos_phi":1.0,"channels":[10]}],
        "fixtures":[{"id":"f","type_id":"t"}],
        "feeds":[{"id":"S","name":"S","amps":32,"phases":3,"circuits_per_phase":2,"circuit_amps":16}]}"#,
    )
    .unwrap();
    assert!(!p.types[0].three_phase);
    assert_eq!(p.feeds[0].three_phase_outlets, 0);
    assert_eq!(p.feeds[0].circuits(0).len(), 6);
    assert_eq!(suggest(&mut p).placed, 1);
    let r = evaluate(&p);
    close(r.total_amps, 10.0);
    assert_eq!(p.fixtures[0].circuit.as_deref(), Some("S/L1/1"));
}
#[test]
fn hoechstzahl_je_kreis() {
    let mut p = proj(vec![feed("S", 16.0, 1, 2, 16.0)], &[10.0; 7]);
    p.settings.max_per_circuit = 3;
    let o = suggest(&mut p);
    assert_eq!(o.placed, 6);
    assert!(evaluate(&p).circuits.iter().all(|c| c.fixtures.len() == 3));
}

fn legs(three: bool) -> f64 {
    if three { 3.0 } else { 1.0 }
}
fn arb() -> impl Strategy<Value = Project> {
    let f = (
        prop_oneof![Just(16.0), Just(32.0), Just(63.0), Just(125.0)],
        prop_oneof![Just(1u8), Just(3u8)],
        1u32..7,
        prop::option::of(5.0..130.0f64),
        prop_oneof![Just(10.0), Just(16.0), Just(32.0)],
        (0u32..4, prop_oneof![Just(16.0), Just(32.0)]),
    );
    (
        prop::collection::vec(f, 0..4),
        prop::collection::vec(
            (
                0.0..4000.0f64,
                any::<bool>(),
                0usize..60,
                -20.0..20.0f64,
                prop::bool::weighted(0.25),
            ),
            0..60,
        ),
        0.0..0.5f64,
        0.3..1.0f64,
        0u32..6,
    )
        .prop_map(|(fs, gs, res, sim, mpc)| {
            let mut p = proj(
                fs.iter()
                    .enumerate()
                    .map(|(i, x)| {
                        let mut f = feed(&format!("S{i}"), x.0, x.1, x.2, x.4);
                        f.fuse = x.3;
                        (f.three_phase_outlets, f.three_phase_amps) = x.5;
                        f
                    })
                    .collect(),
                &gs.iter().map(|g| g.0).collect::<Vec<_>>(),
            );
            for (t, g) in p.types.iter_mut().zip(&gs) {
                t.three_phase = g.4;
                if g.4 {
                    t.watts = t.watts.map(|w| w * 4.0);
                }
            }
            p.settings.reserve = res;
            p.settings.simultaneity = sim;
            p.settings.max_per_circuit = mpc;
            let all: Vec<String> = p
                .feeds
                .iter()
                .enumerate()
                .flat_map(|(i, f)| f.circuits(i))
                .map(|c| c.id)
                .collect();
            for (f, g) in p.fixtures.iter_mut().zip(&gs) {
                f.x = g.3;
                if g.1 && !all.is_empty() && g.2 < 8 {
                    f.circuit = Some(all[g.2 % all.len()].clone());
                    f.circuit_locked = true;
                }
            }
            p
        })
}
proptest! {
    #![proptest_config(ProptestConfig { cases: 3000, failure_persistence: None, ..Default::default() })]
    /// Ohne gesperrte Geräte liefert der Vorschlag nie eine Überlast oder einen Griff in die Reserve.
    #[test] fn vorschlag_ueberlastet_nie(mut p in arb()) {
        for f in &mut p.fixtures { f.circuit_locked = false; }
        let o = suggest(&mut p); let r = evaluate(&p);
        for c in &r.circuits { prop_assert!(c.load <= c.usable + 1e-6); }
        for f in &r.feeds { for v in &f.phases { prop_assert!(*v <= f.usable + 1e-6); } }
        prop_assert_eq!(&o.unplaced.len(), &r.unassigned.len());
        if p.settings.max_per_circuit > 0 { prop_assert!(r.circuits.iter().all(|c| c.fixtures.len() <= p.settings.max_per_circuit as usize)); }
    }
    /// Mit gesperrten Geräten: Sperren bleiben, und kein Kreis wird durch neue Geräte über die Planung gehoben.
    #[test] fn sperren_bleiben(mut p in arb()) {
        let before = p.clone(); let mut only = p.clone(); only.fixtures.retain(|f| f.circuit_locked);
        let base = evaluate(&only); suggest(&mut p); let r = evaluate(&p);
        for (a, b) in before.fixtures.iter().zip(&p.fixtures) { if a.circuit_locked { prop_assert_eq!(&a.circuit, &b.circuit); prop_assert!(b.circuit_locked); } }
        for (a, b) in base.circuits.iter().zip(&r.circuits) { prop_assert!(b.load <= b.usable.max(a.load) + 1e-6); }
        for (a, b) in base.feeds.iter().zip(&r.feeds) { for (x, y) in a.phases.iter().zip(&b.phases) { prop_assert!(*y <= b.usable.max(*x) + 1e-6); } }
    }
    /// Kein Gerät geht verloren: Summe der Kreise + offene = Summe aller Geräte.
    #[test] fn bilanz(mut p in arb()) {
        suggest(&mut p); let r = evaluate(&p);
        let open: f64 = p.fixtures.iter().filter(|f| r.unassigned.contains(&f.id)).map(|f| { let t = p.type_map()[f.type_id.as_str()]; current(t, &p.settings).unwrap() * legs(t.three_phase) }).sum();
        prop_assert!((r.circuits.iter().map(|c| c.load * legs(c.phase.is_none())).sum::<f64>() + open - r.total_amps).abs() < 1e-6);
    }
    /// Offen bleibt ein Gerät nur, wenn es wirklich in keinen Kreis mehr passt.
    #[test] fn offen_nur_wenn_nichts_passt(mut p in arb()) {
        let o = suggest(&mut p); let r = evaluate(&p); let s = &p.settings;
        for id in &o.unplaced {
            let f = p.fixtures.iter().find(|f| &f.id == id).unwrap(); let a = current(p.type_map()[f.type_id.as_str()], s).unwrap();
            let three = p.type_map()[f.type_id.as_str()].three_phase;
            if r.wrong_outlet.contains(id) { prop_assert!(f.circuit_locked); continue; }
            for c in r.circuits.iter().filter(|c| c.phase.is_none() == three) { let fl = r.feeds.iter().find(|f| f.id == c.feed).unwrap();
                let most = c.phase.map_or(0..3, |k| k..k + 1).map(|k| fl.phases[k]).fold(0.0, f64::max);
                let fits = c.load + a <= c.usable - 1e-6 && most + a * s.simultaneity <= fl.usable - 1e-6 && (s.max_per_circuit == 0 || c.fixtures.len() < s.max_per_circuit as usize);
                prop_assert!(!fits, "{} passt noch in {}", id, c.id); }
        }
    }
    /// Neutralleiterstrom: unabhängig nachgerechnet über komplexe Zeiger.
    #[test] fn neutral_zeiger(a in 0.0..200.0f64, b in 0.0..200.0f64, c in 0.0..200.0f64) {
        let t = 2.0 * std::f64::consts::PI / 3.0;
        let (re, im) = (a + b * t.cos() + c * (2.0 * t).cos(), b * t.sin() + c * (2.0 * t).sin());
        prop_assert!((neutral([a, b, c]) - re.hypot(im)).abs() < 1e-6);
    }
}

/// Vergleich mit vollständiger Suche: Wie oft findet das Verfahren die größtmögliche Gerätezahl?
#[test]
fn gegen_vollstaendige_suche() {
    fn best(w: &[f64], load: &mut Vec<f64>, cap: f64) -> usize {
        let Some((x, rest)) = w.split_first() else {
            return 0;
        };
        let mut b = best(rest, load, cap);
        for k in 0..load.len() {
            if load[k] + x <= cap + 1e-9 {
                load[k] += x;
                b = b.max(1 + best(rest, load, cap));
                load[k] -= x;
            }
        }
        b
    }
    let (mut same, mut n, mut seed) = (0, 0, 7u64);
    for _ in 0..400 {
        let w: Vec<f64> = (0..7)
            .map(|_| {
                seed = seed
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                300.0 + ((seed >> 33) % 2300) as f64
            })
            .collect();
        let mut p = proj(vec![feed("S", 16.0, 3, 1, 16.0)], &w);
        let got = suggest(&mut p).placed;
        let opt = best(
            &w.iter().map(|x| x / 230.0).collect::<Vec<_>>(),
            &mut vec![0.0; 3],
            12.8,
        );
        assert!(got <= opt);
        assert!(got + 2 >= opt, "{got} statt {opt}");
        n += 1;
        same += (got == opt) as u32;
    }
    println!("Optimum getroffen: {same} von {n}");
    assert!(same * 10 >= n * 6);
}
