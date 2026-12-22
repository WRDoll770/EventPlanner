use std::fmt;

use crate::Day;

/// Ein Tag im gregorianischen Kalender, zum Anzeigen und Eingeben.
///
/// Gerechnet wird mit [`Day`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: i32,
    /// 1 bis 12
    pub month: u8,
    /// 1 bis 31
    pub day: u8,
}

/// Tage vom 1.3.0000 bis zum 1.1.1970.
const DAYS_TO_1970: i64 = 719_468;
/// Nach 400 Jahren wiederholt sich der Kalender.
const DAYS_PER_CYCLE: i64 = 146_097;

impl Date {
    /// Der zugehörige Tag, falls es dieses Datum gibt.
    ///
    /// Angenommen werden die Jahre 1 bis 9999, denn nur sie haben als Text eine
    /// eindeutige vierstellige Schreibweise.
    pub fn to_day(self) -> Option<Day> {
        let is_valid = (1..=9999).contains(&self.year)
            && (1..=12).contains(&self.month)
            && (1..=days_in_month(self.year, self.month)).contains(&self.day);
        if !is_valid {
            return None;
        }
        // Das Jahr beginnt hier im März. So liegt der Schalttag am Jahresende
        // und verschiebt keinen anderen Tag.
        let month = i64::from(self.month);
        let year = i64::from(self.year) - i64::from(month <= 2);
        let months_since_march = (month + 9) % 12;
        let days_before_month = (153 * months_since_march + 2) / 5;
        let days = 365 * year + year.div_euclid(4) - year.div_euclid(100)
            + year.div_euclid(400)
            + days_before_month
            + i64::from(self.day)
            - 1
            - DAYS_TO_1970;
        i32::try_from(days).ok().map(Day::from_days_since_1970)
    }

    /// Liest genau die Form `2027-01-31`.
    pub fn from_iso(text: &str) -> Option<Self> {
        let bytes = text.as_bytes();
        let is_iso = bytes.len() == 10
            && bytes.iter().enumerate().all(|(index, byte)| match index {
                4 | 7 => *byte == b'-',
                _ => byte.is_ascii_digit(),
            });
        if !is_iso {
            return None;
        }
        Some(Self {
            year: text[..4].parse().ok()?,
            month: text[5..7].parse().ok()?,
            day: text[8..].parse().ok()?,
        })
    }
}

/// Schreibt die Form, die [`Date::from_iso`] liest.
impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl From<Day> for Date {
    fn from(day: Day) -> Self {
        let days = i64::from(day.days_since_1970()) + DAYS_TO_1970;
        let cycle = days.div_euclid(DAYS_PER_CYCLE);
        let day_of_cycle = days.rem_euclid(DAYS_PER_CYCLE);
        let year_of_cycle = (day_of_cycle - day_of_cycle / 1_460 + day_of_cycle / 36_524
            - day_of_cycle / 146_096)
            / 365;
        let day_of_year =
            day_of_cycle - (365 * year_of_cycle + year_of_cycle / 4 - year_of_cycle / 100);
        let months_since_march = (5 * day_of_year + 2) / 153;
        let day = day_of_year - (153 * months_since_march + 2) / 5 + 1;
        let month = (months_since_march + 2) % 12 + 1;
        let year = 400 * cycle + year_of_cycle + i64::from(month <= 2);
        // Alle drei Werte passen: Das Jahr bleibt unter sechs Millionen.
        Self {
            year: year as i32,
            month: month as u8,
            day: day as u8,
        }
    }
}

fn days_in_month(year: i32, month: u8) -> u8 {
    let is_leap_year = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match month {
        2 if is_leap_year => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(year: i32, month: u8, day: u8) -> Date {
        Date { year, month, day }
    }

    /// Geht alle Tage der Jahre 1 bis 9999 durch und zählt daneben einfach
    /// Tag, Monat und Jahr hoch.
    #[test]
    fn every_date_matches_counting_day_by_day() {
        let mut expected = date(1, 1, 1);
        let mut day = expected.to_day().unwrap();
        while expected.year <= 9999 {
            assert_eq!(Date::from(day), expected);
            assert_eq!(expected.to_day(), Some(day));
            if expected.day < days_in_month(expected.year, expected.month) {
                expected.day += 1;
            } else if expected.month < 12 {
                expected = date(expected.year, expected.month + 1, 1);
            } else {
                expected = date(expected.year + 1, 1, 1);
            }
            day = day.next().unwrap();
        }
    }

    #[test]
    fn known_dates() {
        let number = |year, month, day| date(year, month, day).to_day().unwrap().days_since_1970();
        assert_eq!(number(1970, 1, 1), 0);
        assert_eq!(number(1969, 12, 31), -1);
        assert_eq!(number(2000, 2, 29), 11_016);
        assert_eq!(number(2026, 12, 21), 20_808);
    }

    #[test]
    fn dates_that_do_not_exist_are_rejected() {
        for missing in [
            date(2027, 2, 29),
            date(1900, 2, 29),
            date(2027, 4, 31),
            date(2027, 1, 0),
            date(2027, 0, 1),
            date(2027, 13, 1),
            date(0, 1, 1),
            date(10_000, 1, 1),
        ] {
            assert_eq!(missing.to_day(), None, "{missing}");
        }
    }

    #[test]
    fn extreme_days_do_not_overflow() {
        for days in [i32::MIN, i32::MAX] {
            let date = Date::from(Day::from_days_since_1970(days));
            assert!((1..=12).contains(&date.month) && (1..=31).contains(&date.day));
        }
    }

    #[test]
    fn text_form_survives_round_trip() {
        for text in ["2027-01-31", "0001-12-01"] {
            assert_eq!(Date::from_iso(text).unwrap().to_string(), text);
        }
        for text in [
            "",
            "2027-1-31",
            "27-01-31",
            "02027-01-31",
            "2027/01/31",
            "+027-01-31",
            "2027-01-3ä",
        ] {
            assert_eq!(Date::from_iso(text), None, "{text:?}");
        }
    }
}
