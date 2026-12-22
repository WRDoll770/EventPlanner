//! Wann ein Backup zu Google Drive soll und welche dort wegkönnen.
//!
//! Hier wird keine Uhr gelesen und nichts übertragen. Zeitzonen stehen im
//! Programm selbst, deshalb gilt die Umstellung auf Sommerzeit überall gleich.

use std::{collections::BTreeSet, time::SystemTime};

use jiff::{
    Timestamp, ToSpan,
    civil::{Time, Weekday},
    tz::{TimeZone, TimeZoneDatabase},
};
use serde::{Deserialize, Serialize};

use crate::backup::schedule;

const MAX_KEEP: usize = 365;

/// Wann der Server hochlädt und wie viel in Drive liegen bleibt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// Uhrzeit in der eingestellten Zeitzone, `HH:MM`.
    pub time: String,
    /// Name der Zeitzone, zum Beispiel `Europe/Berlin`.
    pub zone: String,
    /// Wochentage, 1 ist Montag und 7 Sonntag.
    pub weekdays: BTreeSet<i8>,
    /// So viele Backups bleiben in Drive.
    pub keep: usize,
}

impl Default for Plan {
    fn default() -> Self {
        Self {
            time: "04:00".to_owned(),
            zone: "Europe/Berlin".to_owned(),
            weekdays: (1..=7).collect(),
            keep: 7,
        }
    }
}

impl Plan {
    /// Prüft alle Angaben. Der Fehler ist ein Text für die Person.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.time().is_none() {
            return Err("Die Uhrzeit fehlt oder stimmt nicht, richtig ist zum Beispiel 04:00");
        }
        if self.time_zone().is_none() {
            return Err("Diese Zeitzone gibt es nicht, richtig ist zum Beispiel Europe/Berlin");
        }
        if self.weekdays.is_empty() || !self.weekdays.iter().all(|day| (1..=7).contains(day)) {
            return Err("Bitte wähl mindestens einen Wochentag");
        }
        if !(1..=MAX_KEEP).contains(&self.keep) {
            return Err("In Google Drive können 1 bis 365 Backups bleiben");
        }
        Ok(())
    }

    fn time(&self) -> Option<Time> {
        // Dieselbe Schreibweise wie bei `EP_BACKUP_TIME`.
        self.time.parse::<schedule::TimeOfDay>().ok()?;
        let (hour, minute) = self.time.split_once(':')?;
        Time::new(hour.parse().ok()?, minute.parse().ok()?, 0, 0).ok()
    }

    fn time_zone(&self) -> Option<TimeZone> {
        TimeZoneDatabase::bundled().get(&self.zone).ok()
    }

    /// Alle geplanten Zeitpunkte rund um `now`, aufsteigend. Mindestens einer
    /// liegt davor und einer danach.
    ///
    /// Fällt die Uhrzeit bei der Umstellung auf Sommerzeit aus, gilt der
    /// Zeitpunkt eine Stunde später. Gibt es sie im Herbst zweimal, zählt die
    /// erste.
    fn around(&self, now: SystemTime) -> Vec<SystemTime> {
        let (Some(time), Some(zone), Ok(now)) =
            (self.time(), self.time_zone(), Timestamp::try_from(now))
        else {
            return Vec::new();
        };
        let today = zone.to_datetime(now).date();
        (-8..=8_i32)
            .filter_map(|days| today.checked_add(days.days()).ok())
            .filter(|date| self.includes(date.weekday()))
            .filter_map(|date| {
                let planned = zone.to_ambiguous_timestamp(date.to_datetime(time));
                SystemTime::try_from(planned.compatible().ok()?).ok()
            })
            .collect()
    }

    fn includes(&self, weekday: Weekday) -> bool {
        self.weekdays.contains(&weekday.to_monday_one_offset())
    }

    /// Ob seit dem letzten geplanten Zeitpunkt noch nichts angekommen ist.
    ///
    /// Wie bei den Backups selbst holt der Server Verpasstes gleich nach, und
    /// Zeiten aus der Zukunft zählen nicht.
    pub fn is_due(&self, last: Option<SystemTime>, now: SystemTime) -> bool {
        let Some(last) = last.filter(|last| *last <= now) else {
            return true;
        };
        let planned = self.around(now).into_iter().rfind(|time| *time <= now);
        planned.is_some_and(|planned| last < planned)
    }

    pub fn next(&self, now: SystemTime) -> Option<SystemTime> {
        self.around(now).into_iter().find(|time| *time > now)
    }
}

/// Alle außer den `keep` neuesten Backups, die ältesten zuletzt. Dateien mit
/// anderen Namen fasst der Server nicht an.
pub fn surplus<T>(files: &[T], name: impl Fn(&T) -> &str, keep: usize) -> impl Iterator<Item = &T> {
    let mut backups: Vec<_> = files
        .iter()
        .filter_map(|file| Some((schedule::parse_file_name(name(file))?, file)))
        .collect();
    backups.sort_by_key(|(time, _)| std::cmp::Reverse(*time));
    backups.into_iter().skip(keep).map(|(_, file)| file)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, UNIX_EPOCH};

    use proptest::{collection::btree_set, prelude::*};

    use super::*;

    fn at(text: &str) -> SystemTime {
        humantime::parse_rfc3339(text).unwrap()
    }

    fn plan(time: &str, weekdays: &[i8]) -> Plan {
        Plan {
            time: time.to_owned(),
            weekdays: weekdays.iter().copied().collect(),
            ..Plan::default()
        }
    }

    #[test]
    fn unusable_plans_are_refused() {
        assert_eq!(Plan::default().check(), Ok(()));
        let good = Plan::default;
        for bad in [
            plan("4:00", &[1]),
            plan("24:00", &[1]),
            plan("", &[1]),
            plan("04:00", &[]),
            plan("04:00", &[0]),
            plan("04:00", &[1, 8]),
            Plan { keep: 0, ..good() },
            Plan {
                keep: 366,
                ..good()
            },
            Plan {
                zone: "Europa/Berlin".to_owned(),
                ..good()
            },
            Plan {
                zone: String::new(),
                ..good()
            },
        ] {
            assert!(bad.check().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn upload_is_due_once_per_planned_time() {
        // In Berlin ist es im Winter eine Stunde später als in UTC.
        let plan = Plan::default();
        let yesterday = Some(at("2026-12-21T03:00:05Z"));
        assert!(plan.is_due(None, at("2026-12-21T00:00:00Z")));
        assert!(!plan.is_due(yesterday, at("2026-12-22T02:59:59Z")));
        assert!(plan.is_due(yesterday, at("2026-12-22T03:00:00Z")));
        let done = Some(at("2026-12-22T03:00:00Z"));
        assert!(!plan.is_due(done, at("2026-12-22T03:00:00Z")));
        // Verpasst, weil der Server aus war.
        assert!(plan.is_due(yesterday, at("2027-03-01T12:00:00Z")));
        // Die Uhr ging falsch.
        assert!(plan.is_due(Some(at("2036-01-01T00:00:00Z")), at("2026-12-22T12:00:00Z")));
    }

    #[test]
    fn only_chosen_weekdays_count() {
        // Der 21.12.2026 ist ein Montag.
        let plan = plan("04:00", &[1]);
        let monday = at("2026-12-21T03:00:00Z");
        assert!(!plan.is_due(Some(monday), at("2026-12-28T02:59:59Z")));
        assert!(plan.is_due(Some(monday), at("2026-12-28T03:00:00Z")));
        assert_eq!(plan.next(monday), Some(at("2026-12-28T03:00:00Z")));
    }

    #[test]
    fn local_time_stays_the_same_in_summer() {
        let plan = Plan::default();
        let next = |now| plan.next(at(now)).unwrap();
        assert_eq!(next("2026-03-28T12:00:00Z"), at("2026-03-29T02:00:00Z"));
        assert_eq!(next("2026-10-24T12:00:00Z"), at("2026-10-25T03:00:00Z"));
    }

    #[test]
    fn missing_and_repeated_hours_happen_exactly_once() {
        let plan = plan("02:30", &[1, 2, 3, 4, 5, 6, 7]);
        // Am 29.3. springt die Uhr von 2 auf 3 Uhr.
        let spring = at("2026-03-29T01:30:00Z");
        assert_eq!(plan.next(at("2026-03-28T12:00:00Z")), Some(spring));
        assert_eq!(plan.next(spring), Some(at("2026-03-30T00:30:00Z")));
        // Am 25.10. gibt es 2:30 Uhr zweimal.
        let autumn = at("2026-10-25T00:30:00Z");
        assert_eq!(plan.next(at("2026-10-24T12:00:00Z")), Some(autumn));
        assert_eq!(plan.next(autumn), Some(at("2026-10-26T01:30:00Z")));
    }

    #[test]
    fn only_the_oldest_backups_are_surplus() {
        let files = [
            "event-planner-2026-12-20T02-00-00Z.tar.age",
            "urlaub.jpg",
            "event-planner-2026-12-22T02-00-00Z.tar.age",
            "event-planner-2026-12-21T02-00-00Z.tar.age",
        ];
        let gone = |keep| -> Vec<_> { surplus(&files, |name| name, keep).copied().collect() };
        assert_eq!(gone(1), [files[3], files[0]]);
        assert_eq!(gone(2), [files[0]]);
        assert!(gone(3).is_empty());
    }

    proptest! {
        #[test]
        fn a_planned_time_is_always_near(
            seconds in 1_000_000_000..3_000_000_000_u64,
            minutes in 0..1440_u32,
            weekdays in btree_set(1..=7_i8, 1..=7),
            zone in prop::sample::select(vec![
                "Europe/Berlin", "UTC", "America/New_York", "Asia/Kolkata",
            ]),
        ) {
            let plan = Plan {
                time: format!("{:02}:{:02}", minutes / 60, minutes % 60),
                zone: zone.to_owned(),
                weekdays,
                keep: 1,
            };
            prop_assert_eq!(plan.check(), Ok(()));
            let now = UNIX_EPOCH + Duration::from_secs(seconds);
            let next = plan.next(now).unwrap();
            // Eine Woche, dazu höchstens ein Tag wegen Umstellungen der Uhr.
            let day = Duration::from_secs(86_400);
            prop_assert!(next > now && next <= now + 8 * day);
            // Direkt danach ist das Hochladen wieder fällig, vorher nicht.
            prop_assert!(!plan.is_due(Some(now), next - Duration::from_secs(1)));
            prop_assert!(plan.is_due(Some(now), next));
            prop_assert!(!plan.is_due(Some(next), next));
        }

        #[test]
        fn surplus_never_touches_what_should_stay(
            days in btree_set(0..400_u64, 0..30),
            keep in 1..20_usize,
        ) {
            let files: Vec<_> = days
                .iter()
                .map(|day| schedule::file_name(UNIX_EPOCH + Duration::from_secs(day * 86_400)))
                .collect();
            let gone: Vec<_> = surplus(&files, |name| name, keep).collect();
            prop_assert_eq!(gone.len(), files.len().saturating_sub(keep));
            // `files` ist aufsteigend sortiert.
            prop_assert!(files.iter().rev().take(keep).all(|file| !gone.contains(&file)));
        }
    }
}
