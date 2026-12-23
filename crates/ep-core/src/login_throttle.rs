use std::{collections::HashMap, error::Error, fmt, hash::Hash, time::Duration};

use crate::{AccountName, WallTime};

/// So viele Fehlversuche sind ohne Wartezeit möglich.
const FREE_ATTEMPTS: u32 = 5;
const FIRST_WAIT: Duration = Duration::from_secs(5);
/// Kurz genug, dass niemand sein Konto lange verliert, wenn ein anderer
/// absichtlich falsche Passwörter eingibt.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// Danach zählen alte Fehlversuche nicht mehr. Deutlich länger als die längste
/// Wartezeit, damit sich Abwarten für Angreifer nicht lohnt.
const FORGET_AFTER: Duration = Duration::from_secs(15 * 60);
/// Begrenzt den Speicher, wenn jemand massenhaft Namen durchprobiert.
const MAX_KEYS: usize = 10_000;

/// Bremst das Durchprobieren von Passwörtern, getrennt für jeden Schlüssel, zum
/// Beispiel für jeden Link.
#[derive(Debug)]
pub struct Throttle<K> {
    attempts: HashMap<K, Attempts>,
}

/// Bremst das Durchprobieren von Passwörtern bei der Anmeldung.
///
/// Gezählt wird je Name, auch wenn es das Konto nicht gibt. Sonst verriete die
/// Wartezeit, welche Konten es gibt.
#[derive(Debug, Default)]
pub struct LoginThrottle {
    names: Throttle<String>,
}

/// Fehlversuche bei einem einzelnen Passwort.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Attempts {
    count: u32,
    last: WallTime,
}

impl Attempts {
    pub(crate) const fn none(now: WallTime) -> Self {
        Self {
            count: 0,
            last: now,
        }
    }

    /// Zählt einen Versuch oder nennt die Wartezeit, siehe [`Throttle::begin`].
    pub(crate) fn begin(&mut self, now: WallTime) -> Result<(), MustWait> {
        // Wurde die Uhr zurückgestellt, beginnt die Wartezeit neu. Sonst dauerte
        // sie, bis die Uhr den alten Stand wieder erreicht.
        self.last = self.last.min(now);

        let elapsed = since(self.last, now);
        if elapsed >= FORGET_AFTER {
            self.count = 0;
        }
        let wait = wait_after(self.count).saturating_sub(elapsed);
        if !wait.is_zero() {
            return Err(MustWait(wait));
        }
        self.count = self.count.saturating_add(1);
        self.last = now;
        Ok(())
    }
}

impl<K> Default for Throttle<K> {
    fn default() -> Self {
        Self {
            attempts: HashMap::new(),
        }
    }
}

impl<K: Clone + Eq + Hash> Throttle<K> {
    /// Vor jeder Passwortprüfung aufrufen.
    ///
    /// Der Versuch zählt sofort als gescheitert, bis [`Self::succeeded`] folgt.
    /// So hilft es nicht, viele Versuche gleichzeitig zu schicken. Versuche
    /// während der Wartezeit verlängern sie nicht.
    pub fn begin(&mut self, key: K, now: WallTime) -> Result<(), MustWait> {
        if !self.attempts.contains_key(&key) && self.attempts.len() >= MAX_KEYS {
            self.make_room(now);
        }
        self.attempts
            .entry(key)
            .or_insert(Attempts::none(now))
            .begin(now)
    }

    /// Das Passwort war richtig, frühere Fehlversuche zählen nicht mehr.
    pub fn succeeded(&mut self, key: &K) {
        self.attempts.remove(key);
    }

    fn make_room(&mut self, now: WallTime) {
        self.attempts
            .retain(|_, attempts| since(attempts.last, now) < FORGET_AFTER);
        if self.attempts.len() < MAX_KEYS {
            return;
        }
        let oldest = self
            .attempts
            .iter()
            .min_by_key(|(_, attempts)| attempts.last);
        if let Some(key) = oldest.map(|(key, _)| key.clone()) {
            self.attempts.remove(&key);
        }
    }
}

impl LoginThrottle {
    /// Vor jeder Passwortprüfung aufrufen, siehe [`Throttle::begin`].
    pub fn begin(&mut self, name: &AccountName, now: WallTime) -> Result<(), MustWait> {
        self.names.begin(name.key(), now)
    }

    /// Das Passwort war richtig, frühere Fehlversuche zählen nicht mehr.
    pub fn succeeded(&mut self, name: &AccountName) {
        self.names.succeeded(&name.key());
    }
}

fn since(earlier: WallTime, now: WallTime) -> Duration {
    Duration::from_millis(
        now.as_unix_millis()
            .saturating_sub(earlier.as_unix_millis()),
    )
}

/// Wartezeit nach `count` Fehlversuchen. Sie verdoppelt sich bis zur Obergrenze.
fn wait_after(count: u32) -> Duration {
    match count.checked_sub(FREE_ATTEMPTS) {
        None => Duration::ZERO,
        Some(doublings) => FIRST_WAIT
            .saturating_mul(2_u32.saturating_pow(doublings))
            .min(LONGEST_WAIT),
    }
}

/// Zu viele Fehlversuche. Der nächste Versuch ist erst nach dieser Zeit möglich.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MustWait(pub Duration);

impl MustWait {
    /// Aufgerundet, damit ein Versuch nach dieser Zeit sicher erlaubt ist.
    pub fn as_whole_seconds(self) -> u64 {
        self.0.as_millis().div_ceil(1000) as u64
    }
}

impl fmt::Display for MustWait {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Zu viele Fehlversuche. Bitte warte {} Sekunden",
            self.as_whole_seconds()
        )
    }
}

impl Error for MustWait {}

#[cfg(test)]
mod tests {
    use proptest::{collection::vec, prelude::*};

    use super::*;

    const START: u64 = 1_000_000_000;

    fn name(text: &str) -> AccountName {
        AccountName::new(text).unwrap()
    }

    fn at(seconds: u64) -> WallTime {
        WallTime::from_unix_millis(START + seconds * 1000)
    }

    fn wait(seconds: u64) -> Result<(), MustWait> {
        Err(MustWait(Duration::from_secs(seconds)))
    }

    /// Fünf Fehlversuche bei Sekunde 0.
    fn used_up(kim: &AccountName) -> LoginThrottle {
        let mut throttle = LoginThrottle::default();
        for _ in 0..FREE_ATTEMPTS {
            assert_eq!(throttle.begin(kim, at(0)), Ok(()));
        }
        throttle
    }

    #[test]
    fn waiting_time_doubles_up_to_the_limit() {
        let kim = name("Kim");
        let mut throttle = used_up(&kim);
        let mut now = 0;
        for expected in [5, 10, 20, 40, 60, 60, 60] {
            assert_eq!(throttle.begin(&kim, at(now)), wait(expected));
            // Der abgelehnte Versuch verlängert nichts.
            assert_eq!(throttle.begin(&kim, at(now + expected - 1)), wait(1));
            now += expected;
            assert_eq!(throttle.begin(&kim, at(now)), Ok(()));
        }
    }

    #[test]
    fn success_clears_only_the_own_name() {
        let (kim, alex) = (name("Kim"), name("Alex"));
        let mut throttle = used_up(&kim);
        assert_eq!(throttle.begin(&name("KIM"), at(0)), wait(5));
        assert_eq!(throttle.begin(&alex, at(0)), Ok(()));
        throttle.succeeded(&alex);
        assert_eq!(throttle.begin(&kim, at(0)), wait(5));
        throttle.succeeded(&kim);
        assert_eq!(throttle.begin(&kim, at(0)), Ok(()));
    }

    #[test]
    fn old_attempts_are_forgotten() {
        let kim = name("Kim");
        let mut throttle = used_up(&kim);
        for _ in 0..FREE_ATTEMPTS {
            assert_eq!(throttle.begin(&kim, at(FORGET_AFTER.as_secs())), Ok(()));
        }
        assert_eq!(throttle.begin(&kim, at(FORGET_AFTER.as_secs())), wait(5));
    }

    #[test]
    fn clock_set_back_does_not_lock_for_long() {
        let kim = name("Kim");
        let mut throttle = LoginThrottle::default();
        for _ in 0..FREE_ATTEMPTS {
            throttle.begin(&kim, at(100_000)).unwrap();
        }
        assert_eq!(throttle.begin(&kim, at(0)), wait(5));
        assert_eq!(throttle.begin(&kim, at(5)), Ok(()));
    }

    #[test]
    fn many_names_do_not_fill_the_memory() {
        let kim = name("Kim");
        let mut throttle = LoginThrottle::default();
        for number in 0..MAX_KEYS {
            throttle.begin(&name(&number.to_string()), at(0)).unwrap();
        }
        for _ in 0..FREE_ATTEMPTS {
            throttle.begin(&kim, at(1)).unwrap();
        }
        // Verdrängt werden die ältesten Namen, nicht Kim.
        for number in 0..100 {
            throttle.begin(&name(&format!("x{number}")), at(2)).unwrap();
        }
        assert_eq!(throttle.names.attempts.len(), MAX_KEYS);
        assert_eq!(throttle.begin(&kim, at(2)), wait(4));

        throttle
            .begin(&name("neu"), at(2 + FORGET_AFTER.as_secs()))
            .unwrap();
        assert_eq!(throttle.names.attempts.len(), 1);
    }

    #[test]
    fn remaining_time_is_rounded_up() {
        for (millis, seconds) in [(1, 1), (1000, 1), (1001, 2)] {
            let wait = MustWait(Duration::from_millis(millis));
            assert_eq!(wait.as_whole_seconds(), seconds);
        }
    }

    proptest! {
        /// Egal wie die Versuche verteilt sind: Über lange Zeit kommt höchstens
        /// etwa einer pro Minute durch.
        #[test]
        fn number_of_guesses_is_limited(pauses in vec(0_u64..200_000, 1..400)) {
            let kim = name("Kim");
            let mut throttle = LoginThrottle::default();
            let mut now = START;
            let mut allowed = 0;
            for pause in pauses {
                now += pause;
                if throttle.begin(&kim, WallTime::from_unix_millis(now)).is_ok() {
                    allowed += 1;
                }
            }
            // Die ersten Versuche warten kürzer: 5 freie, danach 5, 10, 20 und 40
            // Sekunden.
            let minutes = (now - START) / 60_000;
            prop_assert!(allowed <= 10 + minutes, "{allowed} in {minutes} Minuten");
        }
    }
}
