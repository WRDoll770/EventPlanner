//! Rechnet Tage in Positionen auf der Zeitleiste um.

use ep_core::{Date, Day, Period};

use crate::format::{days_between, month};

/// Mehr Beschriftungen passen auf einem Handy nicht nebeneinander.
const MAX_LABELS: i64 = 4;

/// Ausschnitt aus ganzen Monaten. Alle Positionen sind Prozent der Breite.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timeline {
    first_month: i64,
    months: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub left: f64,
    pub text: String,
}

impl Timeline {
    /// Der kleinste Ausschnitt, der alle Zeiträume enthält. Ohne Zeitraum gibt
    /// es keinen.
    pub fn around(periods: impl IntoIterator<Item = Period>) -> Option<Self> {
        let (first, last) = periods
            .into_iter()
            .map(|period| (period.first(), period.last()))
            .reduce(|(first, last), (a, b)| (first.min(a), last.max(b)))?;
        let first_month = month_number(first);
        Some(Self {
            first_month,
            months: month_number(last) - first_month + 1,
        })
    }

    pub fn labels(self) -> Vec<Label> {
        let step = (self.months + MAX_LABELS - 1) / MAX_LABELS;
        let mut year = None;
        (0..self.months)
            .step_by(step as usize)
            .map(|offset| {
                let date = month_start(self.first_month + offset);
                let text = if year.replace(date.year) == Some(date.year) {
                    month(date).to_owned()
                } else {
                    format!("{} {}", month(date), date.year)
                };
                Label {
                    left: self.position(days_from_civil(date)),
                    text,
                }
            })
            .collect()
    }

    /// Linke Kante und Breite eines Balkens.
    pub fn bar(self, period: Period) -> (f64, f64) {
        let left = self.position(number(period.first()));
        let right = self.position(number(period.last()) + 1);
        (left, right - left)
    }

    /// Position eines Tages, falls er im Ausschnitt liegt.
    pub fn marker(self, day: Day) -> Option<f64> {
        let position = self.position(number(day));
        (0.0..100.0).contains(&position).then_some(position)
    }

    fn position(self, day: i64) -> f64 {
        let start = days_from_civil(month_start(self.first_month));
        let end = days_from_civil(month_start(self.first_month + self.months));
        (day - start) as f64 / (end - start) as f64 * 100.0
    }
}

fn number(day: Day) -> i64 {
    days_between(Day::from_days_since_1970(0), day)
}

/// Monate seit dem Jahr 0, damit sich mit ihnen rechnen lässt.
fn month_number(day: Day) -> i64 {
    let date = Date::from(day);
    i64::from(date.year) * 12 + i64::from(date.month) - 1
}

fn month_start(number: i64) -> Date {
    Date {
        year: number.div_euclid(12) as i32,
        month: number.rem_euclid(12) as u8 + 1,
        day: 1,
    }
}

/// Auch für den Januar 10000, an dem ein Ausschnitt enden kann.
fn days_from_civil(date: Date) -> i64 {
    match date.to_day() {
        Some(day) => number(day),
        None => {
            let last_year = Date {
                year: date.year - 1,
                ..date
            };
            last_year.to_day().map_or(0, number) + 365
        }
    }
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
    fn covers_whole_months() {
        let line = Timeline::around([
            span("2027-02-10", "2027-02-12"),
            span("2026-12-11", "2026-12-27"),
        ])
        .unwrap();
        // 31 + 31 + 28 Tage
        let (left, width) = line.bar(span("2026-12-01", "2027-02-28"));
        assert_eq!((left, width), (0.0, 100.0));
        let (left, width) = line.bar(span("2026-12-10", "2026-12-18"));
        assert!((left - 10.0).abs() < 1e-9 && (width - 10.0).abs() < 1e-9);
        let texts: Vec<String> = line.labels().into_iter().map(|label| label.text).collect();
        assert_eq!(texts, ["Dez. 2026", "Jan. 2027", "Feb."]);
    }

    #[test]
    fn marker_only_inside() {
        let line = Timeline::around([span("2027-01-10", "2027-01-12")]).unwrap();
        assert_eq!(line.marker(day("2027-01-01")), Some(0.0));
        assert!(line.marker(day("2027-01-31")).is_some());
        assert_eq!(line.marker(day("2027-02-01")), None);
        assert_eq!(line.marker(day("2026-12-31")), None);
        assert_eq!(Timeline::around([]), None);
    }

    #[test]
    fn huge_ranges_keep_few_labels() {
        let everything = span("0001-01-01", "9999-12-31");
        let line = Timeline::around([everything]).unwrap();
        assert!(line.labels().len() <= MAX_LABELS as usize);
        assert_eq!(line.bar(everything), (0.0, 100.0));
    }
}
