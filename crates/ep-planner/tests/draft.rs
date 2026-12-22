//! Eingaben prüfen.

use ep_planner::{FeedDraft, SettingsDraft, TypeDraft, field, number_text, read_count};
use planner_core::model::{Feed, FixtureType, Settings, Trade};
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

proptest! {
    /// Fenster öffnen und speichern ändert keine Zahl.
    #[test]
    fn shown_numbers_are_read_unchanged(milli in 0..1_000_000_000_u32) {
        let watts = f64::from(milli) / 1000.0;
        let checked = draft(&number_text(watts)).check(&FixtureType::default()).unwrap();
        prop_assert_eq!(checked.watts, Some(watts));
    }
}
