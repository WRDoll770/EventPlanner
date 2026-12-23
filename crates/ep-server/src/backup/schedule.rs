//! Wann ein Backup fällig ist und welche alten wegkönnen.
//!
//! Hier wird keine Uhr gelesen. Die aktuelle Zeit kommt als Wert herein.

use std::{
    str::FromStr,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// So viele der neuesten Backups bleiben immer, egal wie alt sie sind. Sonst
/// bliebe nach einer langen Pause nur eines übrig.
const ALWAYS_KEEP: usize = 3;

const NAME_START: &str = "event-planner-";
const NAME_END: &str = ".tar.age";

/// Uhrzeit in UTC, auf die Minute genau.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimeOfDay {
    since_midnight: Duration,
}

impl FromStr for TimeOfDay {
    type Err = InvalidTimeOfDay;

    /// Liest genau die Schreibweise `HH:MM`.
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let &[
            h1 @ b'0'..=b'9',
            h2 @ b'0'..=b'9',
            b':',
            m1 @ b'0'..=b'9',
            m2 @ b'0'..=b'9',
        ] = text.as_bytes()
        else {
            return Err(InvalidTimeOfDay);
        };
        let number = |tens: u8, ones: u8| u64::from(tens - b'0') * 10 + u64::from(ones - b'0');
        let (hours, minutes) = (number(h1, h2), number(m1, m2));
        if hours > 23 || minutes > 59 {
            return Err(InvalidTimeOfDay);
        }
        Ok(Self {
            since_midnight: Duration::from_secs((hours * 60 + minutes) * 60),
        })
    }
}

/// Der Text ist keine Uhrzeit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InvalidTimeOfDay;

/// Ob seit dem letzten geplanten Zeitpunkt noch kein Backup entstanden ist.
///
/// War der Server zur geplanten Zeit aus, ist es damit gleich nach dem Start
/// fällig. Backups aus der Zukunft zählen nicht. Es gibt sie nur, wenn die Uhr
/// falsch ging.
pub fn is_due(backups: &[SystemTime], now: SystemTime, time: TimeOfDay) -> bool {
    let newest = backups.iter().filter(|backup| **backup <= now).max();
    newest.is_none_or(|newest| *newest < latest_planned(now, time))
}

/// Der letzte geplante Zeitpunkt, der nicht nach `now` liegt.
fn latest_planned(now: SystemTime, time: TimeOfDay) -> SystemTime {
    let since_epoch = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let midnight = DAY * u32::try_from(since_epoch.as_secs() / DAY.as_secs()).unwrap_or(u32::MAX);
    let mut planned = midnight + time.since_midnight;
    if planned > since_epoch {
        planned = planned.saturating_sub(DAY);
    }
    UNIX_EPOCH + planned
}

/// Der nächste geplante Zeitpunkt nach `now`.
pub fn next_planned(now: SystemTime, time: TimeOfDay) -> SystemTime {
    latest_planned(now, time) + DAY
}

/// Alle Backups, die älter als `keep_days` Tage sind, außer den drei neuesten.
pub fn expired(backups: &[SystemTime], now: SystemTime, keep_days: u32) -> Vec<SystemTime> {
    let mut newest_first = backups.to_vec();
    newest_first.sort_unstable_by(|a, b| b.cmp(a));
    let max_age = DAY * keep_days;
    newest_first
        .into_iter()
        .skip(ALWAYS_KEEP)
        .filter(|backup| now.duration_since(*backup).is_ok_and(|age| age > max_age))
        .collect()
}

/// Zeit als Teil eines Dateinamens, zum Beispiel `2026-12-21T02-00-00Z`.
///
/// Windows erlaubt dort keine Doppelpunkte.
pub fn time_text(time: SystemTime) -> String {
    humantime::format_rfc3339_seconds(time)
        .to_string()
        .replace(':', "-")
}

/// Dateiname eines fertigen Backups. Nach Namen sortiert sind Backups auch nach
/// Zeit sortiert.
pub fn file_name(time: SystemTime) -> String {
    format!("{NAME_START}{}{NAME_END}", time_text(time))
}

/// Die Zeit aus einem Namen, den genau so nur [`file_name`] vergibt.
pub fn parse_file_name(name: &str) -> Option<SystemTime> {
    let text = name.strip_prefix(NAME_START)?.strip_suffix(NAME_END)?;
    let (date, time) = text.split_once('T')?;
    let time = humantime::parse_rfc3339(&format!("{date}T{}", time.replace('-', ":"))).ok()?;
    (file_name(time) == name).then_some(time)
}

#[cfg(test)]
mod tests {
    use proptest::{collection::btree_set, prelude::*};

    use super::*;

    fn at(text: &str) -> SystemTime {
        humantime::parse_rfc3339(text).unwrap()
    }

    fn two() -> TimeOfDay {
        "02:00".parse().unwrap()
    }

    #[test]
    fn time_of_day_has_one_spelling() {
        let minutes = |text: &str| {
            let time: Result<TimeOfDay, _> = text.parse();
            time.map(|time| time.since_midnight.as_secs() / 60)
        };
        assert_eq!(minutes("00:00"), Ok(0));
        assert_eq!(minutes("23:59"), Ok(1439));
        for text in [
            "", "2:00", "02:0", "24:00", "02:60", "02:00 ", "+2:00", "0200", "ä2:00",
        ] {
            assert_eq!(minutes(text), Err(InvalidTimeOfDay), "{text}");
        }
    }

    #[test]
    fn backup_is_due_once_per_day() {
        let before = at("2026-12-21T01:59:59Z");
        let planned = at("2026-12-21T02:00:00Z");
        let yesterday = at("2026-12-20T02:00:00Z");
        assert!(is_due(&[], before, two()));
        assert!(!is_due(&[yesterday], before, two()));
        assert!(is_due(&[yesterday], planned, two()));
        assert!(!is_due(&[yesterday, planned], planned, two()));
        // Auch ein Backup vor einem Update zählt.
        assert!(!is_due(
            &[at("2026-12-21T15:00:00Z")],
            at("2026-12-22T01:00:00Z"),
            two()
        ));
    }

    #[test]
    fn missed_backup_is_due_right_after_the_start() {
        let old = at("2026-12-10T02:00:00Z");
        assert!(is_due(&[old], at("2026-12-21T17:00:00Z"), two()));
    }

    #[test]
    fn backups_from_the_future_do_not_stop_new_ones() {
        let future = at("2036-01-01T02:00:00Z");
        assert!(is_due(&[future], at("2026-12-21T17:00:00Z"), two()));
    }

    #[test]
    fn old_backups_expire_but_three_always_stay() {
        let now = at("2026-12-21T02:00:00Z");
        let days_ago = |days: u32| now - DAY * days;
        let all: Vec<_> = (0..20).map(days_ago).collect();
        assert_eq!(
            expired(&all, now, 14),
            (15..20).map(days_ago).collect::<Vec<_>>()
        );

        let after_a_pause = [now, days_ago(90), days_ago(91), days_ago(92)];
        assert_eq!(expired(&after_a_pause, now, 14), [days_ago(92)]);
        assert!(expired(&after_a_pause[..3], now, 1).is_empty());
    }

    #[test]
    fn only_own_names_are_recognized() {
        let time = at("2026-12-21T02:03:04Z");
        let name = "event-planner-2026-12-21T02-03-04Z.tar.age";
        assert_eq!(file_name(time), name);
        assert_eq!(parse_file_name(name), Some(time));
        for name in [
            "event-planner-2026-12-21T02-03-04Z.tar.age.partial",
            "event-planner-2026-12-21T02:03:04Z.tar.age",
            "event-planner-2026-12-21T02-03-04.5Z.tar.age",
            "event-planner-2026-12-32T02-03-04Z.tar.age",
            "event-planner-.tar.age",
            "event-planner-wichtig.tar.age",
            "urlaub.tar.age",
        ] {
            assert_eq!(parse_file_name(name), None, "{name}");
        }
    }

    proptest! {
        #[test]
        fn names_survive_a_round_trip(seconds in 0..4_000_000_000_u64) {
            let time = UNIX_EPOCH + Duration::from_secs(seconds);
            prop_assert_eq!(parse_file_name(&file_name(time)), Some(time));
        }

        #[test]
        fn planned_time_is_at_most_a_day_ago(
            seconds in 200_000..4_000_000_000_u64,
            minutes in 0..1440_u64,
        ) {
            let now = UNIX_EPOCH + Duration::from_secs(seconds);
            let time = TimeOfDay { since_midnight: Duration::from_secs(minutes * 60) };
            let planned = latest_planned(now, time);
            prop_assert!(planned <= now && now < planned + DAY);
            let since_epoch = planned.duration_since(UNIX_EPOCH).unwrap().as_secs();
            prop_assert_eq!(since_epoch % DAY.as_secs(), minutes * 60);
        }

        #[test]
        fn expiry_keeps_everything_recent(
            // Ohne doppelte Zeiten, denn die Zeit steht im Dateinamen.
            ages in btree_set(0..100_u32, 0..30),
            keep_days in 1..60_u32,
        ) {
            let now = at("2026-12-21T02:00:00Z");
            let backups: Vec<_> = ages.iter().map(|days| now - DAY * *days).collect();
            let gone = expired(&backups, now, keep_days);
            prop_assert!(backups.len() - gone.len() >= backups.len().min(ALWAYS_KEEP));
            prop_assert!(gone.iter().all(|backup| now - DAY * keep_days > *backup));
            prop_assert!(gone.iter().all(|backup| Some(backup) != backups.iter().max()));
        }
    }
}
