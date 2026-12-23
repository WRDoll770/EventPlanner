//! Ton, Video und Licht auf getrenntem Strom.
use planner_core::{model::*, power::*};
use proptest::prelude::*;
use std::collections::BTreeSet;

use Trade::*;

fn feed(id: &str, amps: f64, phases: u8, circuits: u32) -> Feed {
    Feed {
        id: id.into(),
        name: id.into(),
        amps,
        phases,
        circuits_per_phase: circuits,
        ..Default::default()
    }
}
/// Je Gerät Watt (cos φ 1) und Gewerk, im Abstand von einem Meter nebeneinander.
fn project(feeds: Vec<Feed>, devices: &[(f64, Trade)]) -> Project {
    Project {
        feeds,
        types: devices
            .iter()
            .enumerate()
            .map(|(i, (w, trade))| FixtureType {
                id: format!("t{i}"),
                watts: Some(*w),
                cos_phi: Some(1.0),
                trade: *trade,
                ..Default::default()
            })
            .collect(),
        fixtures: (0..devices.len())
            .map(|i| Fixture {
                id: format!("f{i}"),
                type_id: format!("t{i}"),
                x: i as f64,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}
/// Meldungen zur Trennung als (Art, Text).
fn messages(p: &Project) -> Vec<(Severity, String)> {
    let all = evaluate(p).issues.into_iter();
    all.filter(|i| i.code.starts_with("sound_shared"))
        .map(|i| (i.severity, i.text))
        .collect()
}
fn place(p: &mut Project, circuits: &[&str]) {
    for (f, c) in p.fixtures.iter_mut().zip(circuits) {
        f.circuit = Some(c.to_string());
    }
}
/// Zuleitungen, an denen Geräte dieses Gewerks hängen.
fn feeds_of(p: &Project, trade: Trade) -> BTreeSet<String> {
    let r = evaluate(p);
    let on = r.circuits.iter().filter(|c| c.trades.contains(&trade));
    on.map(|c| c.feed.clone()).collect()
}

#[test]
fn ton_bekommt_eine_eigene_zuleitung() {
    // Der Ton steht mitten zwischen den Lampen, die 16-A-Zuleitung reicht ihm.
    let mut p = project(
        vec![feed("Groß", 63.0, 3, 6), feed("Klein", 16.0, 1, 1)],
        &[
            (2000.0, Light),
            (1000.0, Sound),
            (2000.0, Light),
            (1500.0, Sound),
            (2000.0, Light),
            (500.0, Video),
        ],
    );
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(feeds_of(&p, Sound), BTreeSet::from(["Klein".into()]));
    assert_eq!(feeds_of(&p, Light), BTreeSet::from(["Groß".into()]));
    assert_eq!(messages(&p), []);
}
#[test]
fn eigene_phase_an_einer_zuleitung() {
    let mut p = project(
        vec![feed("S", 32.0, 3, 2)],
        &[(2000.0, Light), (2000.0, Sound), (2000.0, Light)],
    );
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(
        messages(&p),
        [(
            Severity::Info,
            "S: Licht und Ton an derselben Zuleitung, aber auf getrennten Phasen".into()
        )]
    );
}
#[test]
fn eigene_stromkreise_an_einer_phase() {
    let mut p = project(
        vec![feed("S", 32.0, 1, 3)],
        &[(1000.0, Light), (1000.0, Sound), (2000.0, Light)],
    );
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(
        messages(&p),
        [(
            Severity::Info,
            "S: Licht und Ton an derselben Zuleitung, auch auf derselben Phase".into()
        )]
    );
}
#[test]
fn ein_einziger_stromkreis_wird_geteilt_und_gemeldet() {
    let mut p = project(
        vec![feed("S", 16.0, 1, 1)],
        &[(1000.0, Light), (1000.0, Sound)],
    );
    assert_eq!(suggest(&mut p).placed, 2);
    let m = messages(&p);
    assert!(m.contains(&(
        Severity::Warning,
        "Stromkreis S L1.1: Licht und Ton am selben Stromkreis".into()
    )));
    assert_eq!(m.len(), 2); // dazu der Hinweis zur Zuleitung
}
#[test]
fn nur_so_viel_gemischt_wie_noetig() {
    // Je Kreis passen 2944 W. Licht braucht zwei volle Kreise, der Rest teilt sich den dritten.
    let mut p = project(
        vec![feed("S", 63.0, 1, 3)],
        &[
            (2900.0, Light),
            (2900.0, Light),
            (1000.0, Light),
            (1000.0, Sound),
        ],
    );
    assert!(suggest(&mut p).unplaced.is_empty());
    let r = evaluate(&p);
    assert_eq!(r.circuits.iter().filter(|c| c.trades.len() > 1).count(), 1);
}
#[test]
fn von_hand_zusammengelegt() {
    let feeds = || vec![feed("S", 32.0, 3, 2)];
    let mut p = project(feeds(), &[(100.0, Sound), (100.0, Video), (100.0, Light)]);
    place(&mut p, &["S/L1/1", "S/L1/1", "S/L1/1"]);
    let m = messages(&p);
    assert_eq!(
        m[1].1,
        "Stromkreis S L1.1: Licht, Ton und Video am selben Stromkreis"
    );
    // Auch ohne Wattzahl
    p.types[0].watts = None;
    assert_eq!(messages(&p).len(), 2);
    // Alles außer Ton darf zusammenliegen.
    let mut p = project(feeds(), &[(100.0, Other), (100.0, Video), (100.0, Light)]);
    place(&mut p, &["S/L1/1", "S/L1/1", "S/L1/1"]);
    assert_eq!(messages(&p), []);
}
#[test]
fn gesperrtes_licht_haelt_den_ton_fern() {
    let mut p = project(
        vec![feed("A", 16.0, 1, 1), feed("B", 16.0, 1, 1)],
        &[(500.0, Light), (500.0, Sound)],
    );
    place(&mut p, &["B/L1/1"]);
    p.fixtures[0].circuit_locked = true;
    // Der Ton steht direkt an B, geht aber zu A.
    (p.feeds[0].x, p.feeds[1].x) = (30.0, 1.0);
    suggest(&mut p);
    assert_eq!(p.fixtures[1].circuit.as_deref(), Some("A/L1/1"));
    // Dasselbe, wenn beim Licht nur die Wattzahl fehlt
    p.fixtures[0].circuit_locked = false;
    p.types[0].watts = None;
    suggest(&mut p);
    assert_eq!(p.fixtures[1].circuit.as_deref(), Some("A/L1/1"));
}
#[test]
fn dreiphasiger_ton_belegt_alle_phasen() {
    let mut p = project(
        vec![feed("S", 32.0, 3, 1)],
        &[(6000.0, Sound), (500.0, Light)],
    );
    p.types[0].three_phase = true;
    p.feeds[0].three_phase_outlets = 1;
    assert!(suggest(&mut p).unplaced.is_empty());
    assert!(messages(&p)[0].1.ends_with("auch auf derselben Phase"));
    // Mit einer zweiten Zuleitung geht es getrennt.
    p.feeds.push(feed("T", 16.0, 1, 1));
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(messages(&p), []);
}
#[test]
fn gewerk_in_projektdateien() {
    let t: FixtureType = serde_json::from_str(r#"{"id":"a"}"#).unwrap();
    assert_eq!(t.trade, Light);
    let t: FixtureType = serde_json::from_str(r#"{"id":"a","trade":"sound"}"#).unwrap();
    assert_eq!(t.trade, Sound);
}
#[test]
fn grosses_projekt_wird_ganz_getrennt() {
    let devices: Vec<_> = (0..300)
        .map(|i| (400.0, if i % 5 == 0 { Sound } else { Light }))
        .collect();
    let feeds = (0..8).map(|i| feed(&format!("Z{i}"), 63.0, 3, 6)).collect();
    let mut p = project(feeds, &devices);
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(messages(&p), []);
}

/// Stromkreise, die Video zusammen mit Licht oder Sonstigem versorgen.
fn video_shared(p: &Project) -> usize {
    let r = evaluate(p);
    let mixed = r.circuits.iter().filter(|c| {
        c.trades.contains(&Video) && (c.trades.contains(&Light) || c.trades.contains(&Other))
    });
    mixed.count()
}
#[test]
fn video_bekommt_eigene_stromkreise() {
    // Alles passt auf einen Kreis, trotzdem wird getrennt. Der Weg über einen Kreis wäre kürzer.
    for other in [Light, Other] {
        let mut p = project(
            vec![feed("S", 32.0, 1, 2)],
            &[
                (300.0, other),
                (300.0, Video),
                (300.0, other),
                (300.0, Video),
            ],
        );
        assert!(suggest(&mut p).unplaced.is_empty());
        assert_eq!(video_shared(&p), 0);
        assert!(evaluate(&p).issues.is_empty());
    }
}
#[test]
fn video_laesst_dem_licht_genug_stromkreise() {
    // Das Video steht weit verteilt und bekäme ohne Grenze mehrere Kreise, das Licht braucht aber drei von vier.
    let mut devices = vec![(2900.0, Light); 3];
    devices.extend([(200.0, Video); 4]);
    let mut p = project(vec![feed("S", 63.0, 1, 4)], &devices);
    for (i, f) in p.fixtures.iter_mut().enumerate() {
        f.y = 10.0 * i as f64;
    }
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(video_shared(&p), 0);
}
#[test]
fn zu_wenig_stromkreise_video_und_licht_teilen_ohne_meldung() {
    let mut p = project(
        vec![feed("S", 16.0, 1, 1)],
        &[(500.0, Light), (500.0, Video)],
    );
    assert_eq!(suggest(&mut p).placed, 2);
    assert_eq!(video_shared(&p), 1);
    assert!(evaluate(&p).issues.is_empty());
}
#[test]
fn ton_geht_vor_video() {
    // Zwei Kreise für drei Gewerke: Der Ton bleibt allein, Video und Licht teilen sich den anderen.
    let mut p = project(
        vec![feed("S", 32.0, 1, 2)],
        &[(500.0, Light), (500.0, Sound), (500.0, Video)],
    );
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(video_shared(&p), 1);
    assert!(messages(&p).iter().all(|m| m.0 == Severity::Info));
}
#[test]
fn gesperrtes_video_haelt_das_licht_fern() {
    let mut p = project(
        vec![feed("A", 16.0, 1, 1), feed("B", 16.0, 1, 1)],
        &[(500.0, Video), (500.0, Light)],
    );
    place(&mut p, &["B/L1/1"]);
    p.fixtures[0].circuit_locked = true;
    // Das Licht steht direkt an B, geht aber zu A.
    (p.feeds[0].x, p.feeds[1].x) = (30.0, 1.0);
    suggest(&mut p);
    assert_eq!(p.fixtures[1].circuit.as_deref(), Some("A/L1/1"));
}
#[test]
fn grosses_projekt_mit_ton_und_video_wird_ganz_getrennt() {
    let trades = [Sound, Video, Light, Light, Light];
    let devices: Vec<_> = (0..300).map(|i| (400.0, trades[i % 5])).collect();
    let feeds = (0..8).map(|i| feed(&format!("Z{i}"), 63.0, 3, 6)).collect();
    let mut p = project(feeds, &devices);
    assert!(suggest(&mut p).unplaced.is_empty());
    assert_eq!(messages(&p), []);
    assert_eq!(video_shared(&p), 0);
}

fn arb() -> impl Strategy<Value = Project> {
    let trade = prop_oneof![Just(Light), Just(Sound), Just(Video)];
    (
        prop::collection::vec((16.0..63.0f64, any::<bool>(), 1..4u32), 1..4),
        prop::collection::vec((10.0..3500.0f64, trade), 0..25),
    )
        .prop_map(|(feeds, devices)| {
            let feeds = feeds.iter().enumerate();
            let feeds = feeds.map(|(i, (a, three, n))| {
                feed(&format!("Z{i}"), *a, if *three { 3 } else { 1 }, *n)
            });
            project(feeds.collect(), &devices)
        })
}
proptest! {
    /// Trennen kostet kein Gerät den Strom und führt nie zu Überlast.
    #[test] fn trennung_laesst_kein_geraet_offen(mut p in arb()) {
        let mut plain = p.clone();
        for t in &mut plain.types {
            t.trade = Light;
        }
        let (with, without) = (suggest(&mut p), suggest(&mut plain));
        prop_assert!(with.unplaced.len() <= without.unplaced.len());
        let r = evaluate(&p);
        prop_assert!(r.issues.iter().all(|i| !i.code.contains("overload") && !i.code.contains("reserve")));
    }
    /// Video zu trennen lässt kein Gerät offen, mischt nicht mehr Ton und bringt ohne Ton keine neue Schieflast.
    #[test] fn video_trennen_ist_nachrangig(mut p in arb()) {
        let mut plain = p.clone();
        for t in plain.types.iter_mut().filter(|t| t.trade == Video) {
            t.trade = Light;
        }
        let rank = |p: &mut Project| {
            let open = suggest(p).unplaced.len();
            let r = evaluate(p);
            let count = |code: &str| r.issues.iter().filter(|i| i.code == code).count();
            let sound = p.types.iter().any(|t| t.trade == Sound);
            (open, count("sound_shared_circuit"), !sound && count("imbalance") > 0)
        };
        prop_assert!(rank(&mut p) <= rank(&mut plain));
    }
    /// Jeder gemischte Stromkreis wird gemeldet, kein anderer.
    #[test] fn jede_mischung_wird_gemeldet(mut p in arb(), at in prop::collection::vec(0..20usize, 25)) {
        let ids: Vec<String> = p.feeds.iter().enumerate()
            .flat_map(|(i, f)| f.circuits(i)).map(|c| c.id).collect();
        for (f, n) in p.fixtures.iter_mut().zip(at) {
            f.circuit = ids.get(n).cloned();
        }
        let mixed = ids.iter().filter(|id| {
            let on = |sound: bool| p.fixtures.iter().zip(&p.types)
                .any(|(f, t)| f.circuit.as_ref() == Some(id) && (t.trade == Sound) == sound);
            on(true) && on(false)
        }).count();
        let warned = messages(&p).iter().filter(|m| m.0 == Severity::Warning).count();
        prop_assert_eq!(warned, mixed);
    }
}
