use std::time::Duration;

const FIRST: Duration = Duration::from_secs(1);
const LONGEST: Duration = Duration::from_secs(30);

/// Pausen zwischen den Versuchen, eine Verbindung aufzubauen.
///
/// Sie verdoppeln sich bis zu einer Obergrenze. Ein zufälliger Anteil sorgt
/// dafür, dass nach einem Ausfall nicht alle Geräte im selben Moment kommen.
#[derive(Debug, Default)]
pub struct Retry {
    failures: u32,
}

impl Retry {
    /// `random` darf jeder Wert sein. Die Pause liegt zwischen der Hälfte und
    /// dem Ganzen der aktuellen Stufe.
    pub fn next_pause(&mut self, random: u32) -> Duration {
        let factor = 2u32.saturating_pow(self.failures);
        self.failures = self.failures.saturating_add(1);
        let full = FIRST.saturating_mul(factor).min(LONGEST);
        full / 2 + (full / 2).mul_f64(f64::from(random) / f64::from(u32::MAX))
    }

    pub fn reset(&mut self) {
        self.failures = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pauses_grow_up_to_the_limit_and_start_over_after_success() {
        let mut retry = Retry::default();
        for _ in 0..2 {
            let pauses: Vec<_> = (0..7)
                .map(|_| retry.next_pause(u32::MAX).as_secs())
                .collect();
            assert_eq!(pauses, [1, 2, 4, 8, 16, 30, 30]);
            retry.reset();
        }
    }

    #[test]
    fn random_part_is_at_most_half() {
        assert_eq!(Retry::default().next_pause(0), Duration::from_millis(500));
        let mut endless = Retry { failures: u32::MAX };
        assert_eq!(endless.next_pause(0), LONGEST / 2);
        assert_eq!(endless.next_pause(u32::MAX), LONGEST);
    }
}
