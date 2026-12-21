use planner_core::{model::*, report};

#[test]
fn meldungen_aus_strom_und_dmx_fehler_zuerst() {
    let p = Project {
        types: vec![FixtureType {
            id: "t".into(),
            watts: Some(3000.0),
            watts_source: "gdtf-lampe".into(),
            channels: vec![10],
            ..Default::default()
        }],
        fixtures: vec![Fixture {
            id: "f".into(),
            type_id: "t".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let r = report(&p);
    assert!(r.issues.iter().any(|i| i.area == "strom"));
    assert!(r.issues.iter().any(|i| i.area == "dmx"));
    assert_eq!(r.issues.len(), r.power.issues.len() + r.dmx.issues.len());
    assert!(r.issues.is_sorted_by_key(|i| i.severity));
}
