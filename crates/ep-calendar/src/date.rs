//! Datum und Uhrzeit im gregorianischen Kalender, wie iCalendar sie schreibt.

use ep_core::WallTime;

const MILLIS_PER_DAY: u64 = 24 * 60 * 60 * 1000;

/// Ein Tag, den iCalendar mit vier Jahresziffern schreiben kann.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Date {
    year: u16,
    month: u8,
    day: u8,
}

impl Date {
    /// `None` außerhalb der Jahre 1 bis 9999.
    pub(crate) fn from_days_since_1970(days: i64) -> Option<Self> {
        // Gerechnet wird ab dem 1. März des Jahres 0. So liegt der Schalttag am
        // Ende des Jahres. 400 Jahre haben immer gleich viele Tage.
        const DAYS_PER_400_YEARS: i64 = 146_097;
        const DAYS_FROM_MARCH_OF_YEAR_0_TO_1970: i64 = 719_468;

        let days = days.checked_add(DAYS_FROM_MARCH_OF_YEAR_0_TO_1970)?;
        let cycle = days.div_euclid(DAYS_PER_400_YEARS);
        let day_of_cycle = days.rem_euclid(DAYS_PER_400_YEARS);
        let year_of_cycle = (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524
            - day_of_cycle / (DAYS_PER_400_YEARS - 1))
            / 365;
        let day_of_year =
            day_of_cycle - (365 * year_of_cycle + year_of_cycle / 4 - year_of_cycle / 100);
        // März ist 0, Februar ist 11.
        let month_from_march = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
        let (month, next_year) = if month_from_march < 10 {
            (month_from_march + 3, 0)
        } else {
            (month_from_march - 9, 1)
        };
        let year = cycle * 400 + year_of_cycle + next_year;

        if !(1..=9999).contains(&year) {
            return None;
        }
        Some(Self {
            year: year.try_into().ok()?,
            month: month.try_into().ok()?,
            day: day.try_into().ok()?,
        })
    }

    /// Zum Beispiel `20261221`.
    pub(crate) fn to_ical(self) -> String {
        format!("{:04}{:02}{:02}", self.year, self.month, self.day)
    }
}

/// Zeitpunkt in UTC, zum Beispiel `20261221T231107Z`. `None` nach dem Jahr 9999.
pub(crate) fn utc_time_to_ical(time: WallTime) -> Option<String> {
    let millis = time.as_unix_millis();
    let days = i64::try_from(millis / MILLIS_PER_DAY).ok()?;
    let date = Date::from_days_since_1970(days)?.to_ical();
    let seconds = millis % MILLIS_PER_DAY / 1000;
    let (hour, minute, second) = (seconds / 3600, seconds / 60 % 60, seconds % 60);
    Some(format!("{date}T{hour:02}{minute:02}{second:02}Z"))
}

#[cfg(test)]
mod tests {
    use chrono::{Datelike, NaiveDate};

    use super::*;

    #[test]
    fn every_day_matches_an_independent_calendar() {
        let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
        let mut date = NaiveDate::from_ymd_opt(1, 1, 1).unwrap();
        let mut days = date.signed_duration_since(epoch).num_days();
        assert_eq!(Date::from_days_since_1970(days - 1), None);
        while date.year() <= 9999 {
            let expected = Date {
                year: date.year().try_into().unwrap(),
                month: date.month().try_into().unwrap(),
                day: date.day().try_into().unwrap(),
            };
            assert_eq!(Date::from_days_since_1970(days), Some(expected));
            date = date.succ_opt().unwrap();
            days += 1;
        }
        assert_eq!(Date::from_days_since_1970(days), None);
    }

    #[test]
    fn extreme_days_are_rejected() {
        assert_eq!(Date::from_days_since_1970(i64::MIN), None);
        assert_eq!(Date::from_days_since_1970(i64::MAX), None);
    }

    #[test]
    fn times_are_written_in_utc() {
        let ical = |millis| utc_time_to_ical(WallTime::from_unix_millis(millis));
        assert_eq!(ical(0).as_deref(), Some("19700101T000000Z"));
        assert_eq!(ical(86_399_999).as_deref(), Some("19700101T235959Z"));
        assert_eq!(ical(951_827_696_000).as_deref(), Some("20000229T123456Z"));
        assert_eq!(
            ical(253_402_300_799_999).as_deref(),
            Some("99991231T235959Z")
        );
        assert_eq!(ical(253_402_300_800_000), None);
        assert_eq!(ical(u64::MAX), None);
    }
}
