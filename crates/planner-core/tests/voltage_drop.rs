use planner_core::{model::*, power::*, voltage_drop::*};
use proptest::prelude::*;

fn cable(length: f64, area: f64) -> Cable {
    Cable {
        length_m: Some(length),
        area_mm2: Some(area),
    }
}
/// Eine Zuleitung 32 A dreiphasig ohne Leitung davor. Je Gerät: Watt, cos φ, Stromkreis.
fn project(devices: &[(f64, f64, &str)], cables: &[(&str, Cable)]) -> Project {
    Project {
        feeds: vec![Feed {
            id: "S".into(),
            name: "S".into(),
            amps: 32.0,
            phases: 3,
            circuits_per_phase: 2,
            three_phase_outlets: 1,
            cable: cable(0.0, 6.0),
            ..Default::default()
        }],
        types: devices
            .iter()
            .enumerate()
            .map(|(i, (w, pf, c))| FixtureType {
                id: format!("t{i}"),
                watts: Some(*w),
                cos_phi: Some(*pf),
                three_phase: c.contains("3P"),
                ..Default::default()
            })
            .collect(),
        fixtures: devices
            .iter()
            .enumerate()
            .map(|(i, (_, _, c))| Fixture {
                id: format!("f{i}"),
                type_id: format!("t{i}"),
                circuit: Some(c.to_string()),
                ..Default::default()
            })
            .collect(),
        circuit_cables: cables
            .iter()
            .map(|(k, c)| (k.to_string(), c.clone()))
            .collect(),
        ..Default::default()
    }
}
fn at(p: &Project, id: &str) -> VoltageDrop {
    let r = evaluate(p);
    r.circuits
        .into_iter()
        .find(|c| c.id == id)
        .unwrap()
        .voltage_drop
}
/// Vergleicht mit einem von Hand auf vier Stellen gerechneten Prozentwert.
fn percent(d: &VoltageDrop, want: f64) {
    let got = d.share.unwrap() * 100.0;
    assert!((got - want).abs() < 1e-4, "{got} statt {want}");
}
fn warnings(p: &Project) -> usize {
    evaluate(p)
        .issues
        .iter()
        .filter(|i| i.code == "voltage_drop")
        .count()
}

#[test]
fn einphasig_von_hand() {
    // 2300 W / 230 V = 10 A; 2 · 20 m · 10 A / (56 · 2,5) = 2,8571 V; / 230 V = 1,2422 %
    let p = project(&[(2300.0, 1.0, "S/L1/1")], &[("S/L1/1", cable(20.0, 2.5))]);
    percent(&at(&p, "S/L1/1"), 1.2422);
    // 5 A; 2 · 30 · 5 / (56 · 1,5) = 3,5714 V; 1,5528 %
    let p = project(&[(1150.0, 1.0, "S/L2/1")], &[("S/L2/1", cable(30.0, 1.5))]);
    percent(&at(&p, "S/L2/1"), 1.5528);
}
#[test]
fn leistungsfaktor_von_hand() {
    // 1840 W bei cos φ 0,8 sind 10 A, davon 8 A Wirkstrom; 2 · 40 · 8 / (56 · 1,5) = 7,6190 V; 3,3126 %
    let p = project(&[(1840.0, 0.8, "S/L1/1")], &[("S/L1/1", cable(40.0, 1.5))]);
    percent(&at(&p, "S/L1/1"), 3.3126);
}
#[test]
fn mehrere_geraete_am_selben_kreis_von_hand() {
    // 1150 W und 690 W sind 8 A Wirkstrom; 2 · 25 · 8 / (56 · 2,5) = 2,8571 V; 1,2422 %
    let p = project(
        &[(1150.0, 1.0, "S/L1/1"), (690.0, 0.6, "S/L1/1")],
        &[("S/L1/1", cable(25.0, 2.5))],
    );
    percent(&at(&p, "S/L1/1"), 1.2422);
}
#[test]
fn dreiphasig_von_hand() {
    // 6900 W sind 10 A je Phase; √3 · 50 · 10 / (56 · 2,5) = 6,1859 V; / 398,37 V = 1,5528 %
    let p = project(&[(6900.0, 1.0, "S/3P/1")], &[("S/3P/1", cable(50.0, 2.5))]);
    percent(&at(&p, "S/3P/1"), 1.5528);
}
#[test]
fn zuleitung_kommt_dazu() {
    // Gleichmäßig: 25 · 10 / (56 · 6) = 0,7440 V = 0,3235 %, dazu 1,2422 % aus dem Stromkreis
    let c = || cable(20.0, 2.5);
    let mut p = project(
        &[
            (2300.0, 1.0, "S/L1/1"),
            (2300.0, 1.0, "S/L2/1"),
            (2300.0, 1.0, "S/L3/1"),
        ],
        &[("S/L1/1", c()), ("S/L2/1", c()), ("S/L3/1", c())],
    );
    p.feeds[0].cable = cable(25.0, 6.0);
    percent(&evaluate(&p).feeds[0].voltage_drop, 0.3235);
    percent(&at(&p, "S/L3/1"), 1.5657);
    // Nur L1 belastet: Der Strom fließt ganz über den Neutralleiter zurück, 2 · 0,3235 = 0,6470 %
    p.fixtures.truncate(1);
    percent(&evaluate(&p).feeds[0].voltage_drop, 0.6470);
    percent(&at(&p, "S/L1/1"), 1.8892);
    // Einphasige Zuleitung: dieselbe Rechnung
    p.feeds[0].phases = 1;
    percent(&at(&p, "S/L1/1"), 1.8892);
    // Halbe Gleichzeitigkeit wirkt nur auf die Zuleitung.
    p.settings.simultaneity = 0.5;
    percent(&at(&p, "S/L1/1"), 1.5657);
}
#[test]
fn gegenprobe_herstellertabelle() {
    // ABB nennt für 1,5 mm², 16 A und 3 % höchstens 17 m einphasig und 34 m dreiphasig (warmer Leiter).
    // Mit dem Wert für kalten Leiter muss etwas mehr herauskommen: 18,1 m und 36,2 m.
    let longest = |w: f64, id: &str| {
        let p = project(&[(w, 1.0, id)], &[(id, cable(1.0, 1.5))]);
        0.03 / at(&p, id).share.unwrap()
    };
    assert!((longest(3680.0, "S/L1/1") - 18.1).abs() < 0.05);
    assert!((longest(11040.0, "S/3P/1") - 36.2).abs() < 0.05);
}
#[test]
fn warnung_erst_ueber_der_grenze() {
    // 4 % von 230 V sind 9,2 V, erreicht bei 9,2 · 56 · 2,5 / (2 · 10) = 64,4 m
    let mut p = project(&[(2300.0, 1.0, "S/L1/1")], &[("S/L1/1", cable(64.4, 2.5))]);
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::Ok);
    assert_eq!(warnings(&p), 0);
    p.circuit_cables.insert("S/L1/1".into(), cable(64.5, 2.5));
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::TooHigh);
    assert_eq!(warnings(&p), 1);
    p.settings.max_voltage_drop = 0.05;
    assert_eq!(warnings(&p), 0);
    p.settings.max_voltage_drop = f64::NAN;
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::NotChecked);
}
#[test]
fn fehlende_angaben_heissen_nicht_geprueft() {
    let c = |length_m, area_mm2| Cable { length_m, area_mm2 };
    for (cable, why) in [
        (c(None, None), "Länge und Querschnitt fehlen"),
        (c(None, Some(2.5)), "Länge fehlt"),
        (c(Some(20.0), None), "Querschnitt fehlt"),
        (c(Some(-1.0), Some(2.5)), "Länge ist ungültig"),
        (c(Some(f64::NAN), Some(2.5)), "Länge ist ungültig"),
        (c(Some(20.0), Some(0.0)), "Querschnitt ist ungültig"),
        (c(Some(20.0), Some(25.0)), "Formel gilt nur bis 16 mm²"),
    ] {
        let mut p = project(&[(2300.0, 1.0, "S/L1/1")], &[("S/L1/1", cable.clone())]);
        let d = at(&p, "S/L1/1");
        assert_eq!((d.status, d.share), (DropStatus::NotChecked, None));
        assert_eq!(d.text, format!("nicht geprüft: {why}"));
        // Dasselbe, wenn die Angabe an der Zuleitung fehlt.
        p.circuit_cables
            .insert("S/L1/1".into(), c(Some(1.0), Some(2.5)));
        p.feeds[0].cable = cable;
        for d in [at(&p, "S/L1/1"), evaluate(&p).feeds[0].voltage_drop.clone()] {
            assert_eq!(d.status, DropStatus::NotChecked);
            assert_eq!(d.text, format!("nicht geprüft: Zuleitung, {why}"));
        }
    }
    let p = project(&[(2300.0, 1.0, "S/L1/1")], &[]);
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::NotChecked);
    assert_eq!(at(&p, "S/L2/1").status, DropStatus::NotChecked); // ohne Gerät
}
#[test]
fn ergebnis_ohne_zahl_heisst_nicht_geprueft() {
    let mut p = project(&[(2300.0, 1.0, "S/L1/1")], &[("S/L1/1", cable(20.0, 2.5))]);
    p.feeds[0].cable = cable(10.0, 6.0);
    p.settings.simultaneity = f64::NAN;
    for d in [at(&p, "S/L1/1"), evaluate(&p).feeds[0].voltage_drop.clone()] {
        assert_eq!((d.status, d.share), (DropStatus::NotChecked, None));
        assert_eq!(d.text, "nicht geprüft: Ergebnis ist keine Zahl");
    }
    // Eine unendlich große Summe ist ebenso unbrauchbar.
    p.settings.simultaneity = 1.0;
    p.feeds[0].cable = cable(f64::MAX, f64::MIN_POSITIVE);
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::NotChecked);
}
#[test]
fn unbekannte_last_heisst_nicht_geprueft() {
    let mut p = project(
        &[(230.0, 1.0, "S/L1/1"), (230.0, 1.0, "S/L1/1")],
        &[("S/L1/1", cable(20.0, 2.5))],
    );
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::Ok);
    p.types[1].watts = None;
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::NotChecked);
    // Dreiphasiges Gerät am einphasigen Stromkreis zählt nicht mit.
    p.types[1].watts = Some(230.0);
    p.types[1].three_phase = true;
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::NotChecked);
    p.fixtures[1].type_id = "gibt es nicht".into();
    assert_eq!(at(&p, "S/L1/1").status, DropStatus::NotChecked);
    p.feeds[0].cable = cable(10.0, 6.0);
    assert_eq!(
        evaluate(&p).feeds[0].voltage_drop.status,
        DropStatus::NotChecked
    );
}
#[test]
fn bekannter_teil_ueber_der_grenze_warnt_trotzdem() {
    let mut p = project(&[(2300.0, 1.0, "S/L1/1")], &[("S/L1/1", cable(100.0, 2.5))]);
    p.feeds[0].cable = Cable::default();
    let d = at(&p, "S/L1/1");
    assert_eq!(d.status, DropStatus::TooHigh);
    assert!(d.text.contains("mindestens 6,2 %"), "{}", d.text);
}
#[test]
fn alte_projekte_bleiben_lesbar() {
    let p: Project =
        serde_json::from_str(r#"{"settings":{"voltage":230.0},"feeds":[{"id":"S","amps":16}]}"#)
            .unwrap();
    assert_eq!(p.settings.max_voltage_drop, 0.04);
    assert_eq!(p.feeds[0].cable, Cable::default());
    assert!(p.circuit_cables.is_empty());
}

proptest! {
    /// Die vereinfachte Rechnung für ungleiche Phasen liegt nie unter der genauen Zeigerrechnung.
    #[test] fn ungleiche_phasen_nie_zu_niedrig(
        w in prop::array::uniform3(0.0..3000.0f64), pf in 0.3..1.0f64, length in 1.0..200.0f64
    ) {
        let ids = ["S/L1/1", "S/L2/1", "S/L3/1"];
        let zero = || cable(0.0, 2.5);
        let mut p = project(
            &[(w[0], pf, ids[0]), (w[1], pf, ids[1]), (w[2], pf, ids[2])],
            &[(ids[0], zero()), (ids[1], zero()), (ids[2], zero())],
        );
        p.feeds[0].cable = cable(length, 6.0);
        let ohm = length / (56.0 * 6.0);
        let phi = pf.acos();
        let turn = 2.0 * std::f64::consts::PI / 3.0;
        for k in 0..3 {
            let own = w[k] / 230.0;
            // Anteil des Neutralleiterstroms in Richtung der Spannung dieser Phase
            let back: f64 = (0..3)
                .map(|j| w[j] / (230.0 * pf) * ((j as f64 - k as f64) * turn + phi).cos())
                .sum();
            let exact = ohm * (own + back) / 230.0;
            let got = at(&p, ids[k]).share.unwrap();
            prop_assert!(got + 1e-9 >= exact, "{got} < {exact}");
        }
    }
    /// „In Ordnung“ gibt es nur mit vollständigen Angaben.
    #[test] fn in_ordnung_nur_mit_allen_angaben(
        l in prop::option::of(-1.0..80.0f64), a in prop::option::of(-1.0..30.0f64),
        fl in prop::option::of(-1.0..80.0f64), fa in prop::option::of(-1.0..30.0f64),
    ) {
        let c = Cable { length_m: l, area_mm2: a };
        let mut p = project(&[(1000.0, 0.9, "S/L1/1")], &[("S/L1/1", c)]);
        p.feeds[0].cable = Cable { length_m: fl, area_mm2: fa };
        let known = |l: Option<f64>, a: Option<f64>| {
            l.is_some_and(|l| l >= 0.0) && a.is_some_and(|a| a > 0.0 && a <= 16.0)
        };
        if at(&p, "S/L1/1").status == DropStatus::Ok {
            prop_assert!(known(l, a) && known(fl, fa));
        }
    }
}
