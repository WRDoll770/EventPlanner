use std::{error::Error, fmt};

/// Ein Kalendertag ohne Uhrzeit und Zeitzone, gezählt in Tagen seit dem 1.1.1970.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Day(i32);

impl Day {
    /// Der letzte darstellbare Tag.
    pub const MAX: Self = Self(i32::MAX);

    pub const fn from_days_since_1970(days: i32) -> Self {
        Self(days)
    }

    pub const fn days_since_1970(self) -> i32 {
        self.0
    }

    /// Der Tag danach, außer am letzten darstellbaren Tag.
    pub fn next(self) -> Option<Self> {
        self.0.checked_add(1).map(Self)
    }

    /// Der Tag davor, außer am ersten darstellbaren Tag.
    pub fn previous(self) -> Option<Self> {
        self.0.checked_sub(1).map(Self)
    }
}

/// Ein Zeitraum aus ganzen Tagen. Erster und letzter Tag zählen mit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Period {
    /// Nie nach `last`.
    pub(crate) first: Day,
    pub(crate) last: Day,
}

impl Period {
    pub fn new(first: Day, last: Day) -> Result<Self, ReversedPeriodError> {
        if last < first {
            return Err(ReversedPeriodError);
        }
        Ok(Self { first, last })
    }

    pub const fn first(self) -> Day {
        self.first
    }

    pub const fn last(self) -> Day {
        self.last
    }

    pub fn contains(self, day: Day) -> bool {
        self.first <= day && day <= self.last
    }

    /// Gibt es mindestens einen gemeinsamen Tag?
    pub fn overlaps(self, other: Self) -> bool {
        self.first <= other.last && other.first <= self.last
    }
}

/// Der letzte Tag liegt vor dem ersten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReversedPeriodError;

impl fmt::Display for ReversedPeriodError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der letzte Tag darf nicht vor dem ersten liegen")
    }
}

impl Error for ReversedPeriodError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn period(first: i32, last: i32) -> Period {
        Period::new(Day(first), Day(last)).unwrap()
    }

    #[test]
    fn rejects_last_day_before_first() {
        assert_eq!(Period::new(Day(2), Day(1)), Err(ReversedPeriodError));
        assert!(Period::new(Day(2), Day(2)).is_ok());
    }

    #[test]
    fn first_and_last_day_are_included() {
        let days = period(3, 5);
        let contained: Vec<i32> = (0..10).filter(|&day| days.contains(Day(day))).collect();
        assert_eq!(contained, [3, 4, 5]);
    }

    #[test]
    fn periods_overlap_only_when_they_share_a_day() {
        assert!(period(1, 3).overlaps(period(3, 5)));
        assert!(period(3, 5).overlaps(period(1, 3)));
        assert!(period(1, 9).overlaps(period(4, 4)));
        assert!(!period(1, 3).overlaps(period(4, 5)));
        assert!(!period(4, 5).overlaps(period(1, 3)));
    }
}
