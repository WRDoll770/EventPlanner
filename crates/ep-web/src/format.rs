//! Zeiträume und Anzahlen als deutscher Text.

use ep_core::{Date, Day, Period};

const MONTHS: [&str; 12] = [
    "Jan.", "Feb.", "März", "Apr.", "Mai", "Juni", "Juli", "Aug.", "Sept.", "Okt.", "Nov.", "Dez.",
];

pub fn month(date: Date) -> &'static str {
    MONTHS[usize::from(date.month) - 1]
}

pub fn day(day: Day) -> String {
    let date = Date::from(day);
    format!("{}. {} {}", date.day, month(date), date.year)
}

/// Zum Beispiel „14. bis 18. Jan. 2027“. Was gleich ist, steht nur einmal da.
pub fn period(period: Period) -> String {
    let (first, last) = (Date::from(period.first()), Date::from(period.last()));
    let end = day(period.last());
    if first == last {
        end
    } else if first.year != last.year {
        let start = day(period.first());
        format!("{start} bis {end}")
    } else if first.month != last.month {
        format!("{}. {} bis {end}", first.day, month(first))
    } else {
        format!("{}. bis {end}", first.day)
    }
}

/// Die Größe einer Datei in Megabyte, zum Beispiel „1,1 MB“.
pub fn megabytes(bytes: f64) -> String {
    let megabytes = (bytes / 1e6).max(0.1);
    format!("{megabytes:.1} MB").replace('.', ",")
}

/// Höchstens eine Nachkommastelle, zum Beispiel „1,5“ oder „2“.
pub fn decimal(number: f64) -> String {
    let rounded = (number * 10.0).round() / 10.0;
    // Aus -0 wird 0.
    (rounded + 0.0).to_string().replace('.', ",")
}

/// Die genaue Größe einer Datei, zum Beispiel „1,5 GB“. Gerechnet wird mit 1000
/// wie auf der Seite für die Empfänger.
pub fn file_size(bytes: u64) -> String {
    let units = [
        ("TB", 1_000_000_000_000),
        ("GB", 1_000_000_000),
        ("MB", 1_000_000),
        ("KB", 1_000),
    ];
    for (unit, size) in units {
        if bytes >= size {
            return format!("{},{} {unit}", bytes / size, bytes % size * 10 / size);
        }
    }
    format!("{bytes} Bytes")
}

pub fn length(period: Period) -> String {
    count(
        days_between(period.first(), period.last()) + 1,
        "Tag",
        "Tage",
    )
}

/// Wo das Projekt heute steht, zum Beispiel „Beginnt in 3 Tagen“.
pub fn progress(period: Period, today: Day) -> String {
    if today < period.first() {
        match days_between(today, period.first()) {
            1 => "Beginnt morgen".to_owned(),
            days => format!("Beginnt in {days} Tagen"),
        }
    } else if period.contains(today) {
        let day = days_between(period.first(), today) + 1;
        let total = days_between(period.first(), period.last()) + 1;
        if total == 1 {
            "Ist heute".to_owned()
        } else {
            format!("Läuft, Tag {day} von {total}")
        }
    } else {
        "Vorbei".to_owned()
    }
}

pub fn count(number: i64, one: &str, many: &str) -> String {
    format!("{number} {}", if number == 1 { one } else { many })
}

pub fn days_between(from: Day, to: Day) -> i64 {
    i64::from(to.days_since_1970()) - i64::from(from.days_since_1970())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> Day {
        Date::from_iso(text).unwrap().to_day().unwrap()
    }

    fn span(first: &str, last: &str) -> Period {
        Period::new(day(first), day(last)).unwrap()
    }

    #[test]
    fn period_names_shared_parts_once() {
        for (first, last, expected) in [
            ("2027-01-14", "2027-01-14", "14. Jan. 2027"),
            ("2027-01-14", "2027-01-18", "14. bis 18. Jan. 2027"),
            ("2027-01-30", "2027-02-02", "30. Jan. bis 2. Feb. 2027"),
            ("2026-12-30", "2027-01-02", "30. Dez. 2026 bis 2. Jan. 2027"),
        ] {
            assert_eq!(period(span(first, last)), expected);
        }
    }

    #[test]
    fn first_and_last_day_count() {
        assert_eq!(length(span("2027-01-14", "2027-01-14")), "1 Tag");
        assert_eq!(length(span("2027-01-14", "2027-01-18")), "5 Tage");
    }

    #[test]
    fn progress_changes_on_the_right_days() {
        let project = span("2027-01-14", "2027-01-16");
        for (today, expected) in [
            ("2027-01-11", "Beginnt in 3 Tagen"),
            ("2027-01-13", "Beginnt morgen"),
            ("2027-01-14", "Läuft, Tag 1 von 3"),
            ("2027-01-16", "Läuft, Tag 3 von 3"),
            ("2027-01-17", "Vorbei"),
        ] {
            assert_eq!(progress(project, day(today)), expected);
        }
        let single = span("2027-01-14", "2027-01-14");
        assert_eq!(progress(single, day("2027-01-14")), "Ist heute");
    }

    #[test]
    fn decimals_are_short() {
        for (number, expected) in [(-0.04, "0"), (1.26, "1,3"), (-3.0, "-3")] {
            assert_eq!(decimal(number), expected);
        }
    }

    #[test]
    fn file_sizes_never_read_as_nothing() {
        assert_eq!(megabytes(1_123_476.0), "1,1 MB");
        assert_eq!(megabytes(12.0), "0,1 MB");
    }

    #[test]
    fn file_sizes_use_the_largest_fitting_unit() {
        for (bytes, expected) in [
            (0, "0 Bytes"),
            (999, "999 Bytes"),
            (1_000, "1,0 KB"),
            (4_294_967_296, "4,2 GB"),
            (u64::MAX, "18446744,0 TB"),
        ] {
            assert_eq!(file_size(bytes), expected);
        }
    }
}
