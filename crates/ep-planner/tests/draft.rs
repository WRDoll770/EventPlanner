//! Eingaben prüfen.

use ep_planner::{
    CABLE_AREA, CABLE_LENGTH, CableDraft, FeedDraft, SettingsDraft, TypeDraft, field, number_text,
    read_count,
};
use planner_core::model::{Cable, Feed, FixtureType, Settings, Trade};
use proptest::prelude::*;

fn fields<T: std::fmt::Debug>(result: Result<T, Vec<(&'static str, String)>>) -> Vec<&'static str> {
    result
        .unwrap_err()
        .into_iter()
        .map(|(field, _)| field)
        .collect()
}

fn draft(watts: &str) -> TypeDraft {
    TypeDraft {
        name: "Box".to_owned(),
        trade: Trade::Sound,
        watts: watts.to_owned(),
        ..Default::default()
    }
}

#[test]
fn empty_power_is_unknown_and_not_zero() {
    let base = FixtureType::default();
    let watts = |text: &str| draft(text).check(&base).unwrap().watts;
    assert_eq!(watts("  "), None);
    assert_eq!(watts("0"), Some(0.0));
    assert_eq!(watts(" 1200,5 "), Some(1200.5));
}

#[test]
fn ambiguous_or_wrong_numbers_are_refused() {
    for wrong in [
        "1.500", "1.5", "-5", "+5", "1e3", "5 W", ",5", "5,", "NaN", "inf", "1000001",
    ] {
        let result = draft(wrong).check(&FixtureType::default());
        assert_eq!(fields(result), [field::TYPE_MILLIWATTS], "{wrong}");
    }
}

#[test]
fn source_of_the_power_follows_the_edit() {
    let imported = FixtureType {
        name: "Spot".to_owned(),
        watts: Some(400.0),
        watts_source: "gdtf-lampe".to_owned(),
        ..Default::default()
    };
    let mut draft = TypeDraft::from(&imported);
    draft.trade = Trade::Video;
    assert_eq!(draft.check(&imported).unwrap().watts_source, "gdtf-lampe");
    draft.watts = "500".to_owned();
    assert_eq!(draft.check(&imported).unwrap().watts_source, "manuell");
    draft.watts.clear();
    assert_eq!(draft.check(&imported).unwrap().watts_source, "");
}

#[test]
fn feed_reports_all_problems_at_once() {
    let wrong = FeedDraft {
        three_phase: true,
        outlets: "viele".to_owned(),
        ..Default::default()
    };
    assert_eq!(
        fields(wrong.check()),
        [
            field::FEED_NAME,
            field::FEED_MILLIAMPS,
            field::FEED_OUTLETS,
            field::FEED_OUTLET_MILLIAMPS,
            field::FEED_CIRCUIT_MILLIAMPS,
        ]
    );
}

#[test]
fn hidden_three_phase_inputs_do_not_matter() {
    let mut draft = FeedDraft::from(&Feed {
        name: "Bühne".to_owned(),
        phases: 3,
        three_phase_outlets: 2,
        ..Default::default()
    });
    assert_eq!(draft.check().unwrap().three_phase_outlets, 2);
    draft.three_phase = false;
    draft.outlet_amps = "falsch".to_owned();
    let feed = draft.check().unwrap();
    assert_eq!((feed.phases, feed.three_phase_outlets), (1, 0));
    draft.circuits_per_phase = "0".to_owned();
    assert_eq!(fields(draft.check()), [field::FEED_CIRCUITS]);
}

#[test]
fn voltage_between_two_phases_is_refused() {
    let settings = Settings::default();
    let mut draft = SettingsDraft::from(&settings);
    assert_eq!(draft.check(&settings).unwrap(), settings);
    draft.voltage = "400".to_owned();
    assert_eq!(fields(draft.check(&settings)), [field::VOLTAGE]);
}

#[test]
fn counts_have_a_limit() {
    assert_eq!(read_count("", 5), Some(0));
    assert_eq!(read_count(" 5 ", 5), Some(5));
    for wrong in ["6", "-1", "+1", "1,5", "eins", "99999999999"] {
        assert_eq!(read_count(wrong, 5), None, "{wrong}");
    }
}

#[test]
fn unknown_cable_stays_unknown() {
    let check = |length: &str, area: &str| {
        CableDraft {
            length: length.to_owned(),
            area: area.to_owned(),
        }
        .check()
    };
    assert_eq!(check("", " "), Ok(Cable::default()));
    let cable = |length_m, area_mm2| Cable { length_m, area_mm2 };
    assert_eq!(check("12,5", ""), Ok(cable(Some(12.5), None)));
    assert_eq!(check("0", "2,5"), Ok(cable(Some(0.0), Some(2.5))));
    assert_eq!(fields(check("-1", "0")), [CABLE_LENGTH, CABLE_AREA]);
    assert_eq!(fields(check("1.000", "1.5")), [CABLE_LENGTH, CABLE_AREA]);
}

#[test]
fn feed_checks_its_cable() {
    let feed = Feed {
        name: "Bühne".to_owned(),
        cable: Cable {
            length_m: Some(50.0),
            area_mm2: Some(16.0),
        },
        ..Default::default()
    };
    let mut draft = FeedDraft::from(&feed);
    assert_eq!(draft.check().unwrap(), feed);
    draft.cable.area = "dick".to_owned();
    assert_eq!(fields(draft.check()), [CABLE_AREA]);
}

#[test]
fn limit_for_the_voltage_drop_cannot_be_switched_off() {
    let settings = Settings::default();
    let mut draft = SettingsDraft::from(&settings);
    assert_eq!(draft.max_voltage_drop, "4");
    draft.max_voltage_drop = "3,25".to_owned();
    let share = draft.check(&settings).unwrap().max_voltage_drop;
    assert!((share - 0.0325).abs() < 1e-12);
    for wrong in ["", "0", "10,1", "100"] {
        draft.max_voltage_drop = wrong.to_owned();
        let found = fields(draft.check(&settings));
        assert!(found.contains(&field::MAX_VOLTAGE_DROP), "{wrong}");
    }
}

proptest! {
    /// Fenster öffnen und speichern ändert keine Zahl.
    #[test]
    fn shown_numbers_are_read_unchanged(milli in 0..1_000_000_000_u32) {
        let watts = f64::from(milli) / 1000.0;
        let checked = draft(&number_text(watts)).check(&FixtureType::default()).unwrap();
        prop_assert_eq!(checked.watts, Some(watts));
    }
}
