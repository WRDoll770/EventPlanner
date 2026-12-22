use std::{error::Error, fmt};

use crate::Id;

/// Uhrzeit in Millisekunden seit dem 1.1.1970 (UTC).
///
/// Der Wert kommt immer von außen, dieses Paket liest keine Uhr.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct WallTime(u64);

impl WallTime {
    pub const fn from_unix_millis(millis: u64) -> Self {
        Self(millis)
    }

    pub const fn as_unix_millis(self) -> u64 {
        self.0
    }
}

/// Zeitstempel einer Änderung.
///
/// Verglichen wird erst die Uhrzeit, dann der Zähler, dann das Gerät. Zwei
/// verschiedene Zeitstempel haben dadurch immer genau eine Reihenfolge, und
/// alle Geräte kommen zur selben.
// Die abgeleitete Ordnung vergleicht die Felder von oben nach unten. Ihre
// Reihenfolge hier legt also fest, welche Änderung als neuer gilt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Timestamp {
    time: WallTime,
    counter: u32,
    device: Id,
}

impl Timestamp {
    /// Setzt einen gespeicherten oder empfangenen Zeitstempel wieder zusammen.
    ///
    /// Für eine neue Änderung ist [`Timestamp::next`] da.
    pub const fn from_parts(time: WallTime, counter: u32, device: Id) -> Self {
        Self {
            time,
            counter,
            device,
        }
    }

    /// Berechnet den Zeitstempel für eine neue Änderung auf `device`.
    ///
    /// `latest_known` ist der größte Zeitstempel, den das Gerät kennt, egal ob
    /// selbst vergeben oder empfangen. Das Ergebnis ist immer größer, auch wenn
    /// `now` davor liegt, weil eine Uhr zurückgestellt wurde.
    ///
    /// Damit kein Zeitstempel doppelt entsteht, muss `latest_known` auch nach
    /// einem Neustart noch bekannt sein.
    pub fn next(
        latest_known: Option<Self>,
        now: WallTime,
        device: Id,
    ) -> Result<Self, TimestampsExhausted> {
        let (time, counter) = match latest_known {
            Some(latest) if now <= latest.time => match latest.counter.checked_add(1) {
                Some(counter) => (latest.time, counter),
                // Der Zähler ist voll, also weiter mit der nächsten Millisekunde.
                None => {
                    let millis = latest.time.0.checked_add(1).ok_or(TimestampsExhausted)?;
                    (WallTime(millis), 0)
                }
            },
            _ => (now, 0),
        };
        Ok(Self::from_parts(time, counter, device))
    }

    /// Legt am Hauptserver die endgültige Zeit einer empfangenen Änderung fest.
    ///
    /// Normalerweise bleibt der Zeitstempel des Geräts. Lag dessen Uhr in der
    /// Zukunft, würde die Änderung aber zu Unrecht lange als die neueste gelten.
    /// Dann zählt der Empfang bei `now`. Dasselbe gilt, wenn sie nicht nach
    /// `newest_seen` liegt, der neuesten Änderung, auf die sie sich bezieht.
    ///
    /// `latest` ist der größte endgültige Zeitstempel. So behalten mehrere
    /// Änderungen aus der Zukunft die Reihenfolge, in der sie ankommen.
    pub fn settle(
        self,
        now: WallTime,
        newest_seen: Option<Self>,
        latest: Option<Self>,
    ) -> Result<Self, TimestampsExhausted> {
        if self.time <= now && newest_seen < Some(self) {
            Ok(self)
        } else {
            Self::next(latest.max(newest_seen), now, self.device)
        }
    }

    pub const fn time(self) -> WallTime {
        self.time
    }

    pub const fn counter(self) -> u32 {
        self.counter
    }

    pub const fn device(self) -> Id {
        self.device
    }
}

/// Nach dem letzten bekannten Zeitstempel gibt es keinen größeren mehr.
///
/// Mit echten Uhrzeiten kommt das nicht vor, wohl aber mit beschädigten oder
/// absichtlich falschen Daten.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TimestampsExhausted;

impl fmt::Display for TimestampsExhausted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Der letzte bekannte Zeitstempel ist schon der größtmögliche"
        )
    }
}

impl Error for TimestampsExhausted {}

/// Gemessene Abweichung zwischen der Uhr des Geräts und der des Servers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockOffset {
    server_time: WallTime,
    received_at: WallTime,
}

impl ClockOffset {
    /// `server_time` ist die Uhrzeit, die der Server in seine Antwort schreibt,
    /// `received_at` die Uhrzeit des Geräts beim Empfang dieser Antwort.
    ///
    /// Die Laufzeit der Antwort wird absichtlich nicht dazugerechnet. Sie lässt
    /// sich nur schätzen, und eine zu hohe Schätzung ergäbe Zeiten, die nach der
    /// des Servers liegen.
    pub const fn from_server_reply(server_time: WallTime, received_at: WallTime) -> Self {
        Self {
            server_time,
            received_at,
        }
    }

    /// Rechnet eine Uhrzeit des Geräts in die Zeit des Servers um.
    ///
    /// Das Ergebnis liegt höchstens um die Laufzeit der Antwort vor der Zeit des
    /// Servers und nie danach. Das gilt, solange beide Uhren seit der Messung
    /// gleich schnell laufen. Wird die Uhr des Geräts verstellt, muss neu
    /// gemessen werden.
    pub const fn correct(self, local: WallTime) -> WallTime {
        let server = self.server_time.0;
        let received = self.received_at.0;
        WallTime(if local.0 >= received {
            server.saturating_add(local.0 - received)
        } else {
            server.saturating_sub(received - local.0)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEVICE_A: Id = Id::from_u128(0xa);
    const DEVICE_B: Id = Id::from_u128(0xb);
    const NOON: u64 = 1_800_000_000_000;
    const HOUR: u64 = 3_600_000;

    fn at(millis: u64) -> WallTime {
        WallTime::from_unix_millis(millis)
    }

    fn stamp(millis: u64, counter: u32, device: Id) -> Timestamp {
        Timestamp::from_parts(at(millis), counter, device)
    }

    #[test]
    fn time_decides_before_counter_and_counter_before_device() {
        let sorted = [
            stamp(1, 0, DEVICE_A),
            stamp(1, 0, DEVICE_B),
            stamp(1, 1, DEVICE_A),
            stamp(1, u32::MAX, DEVICE_B),
            stamp(2, 0, DEVICE_A),
        ];
        assert!(sorted.is_sorted_by(|a, b| a < b));
    }

    #[test]
    fn first_timestamp_uses_the_clock() {
        assert_eq!(
            Timestamp::next(None, at(NOON), DEVICE_A),
            Ok(stamp(NOON, 0, DEVICE_A))
        );
    }

    #[test]
    fn running_clock_resets_the_counter() {
        assert_eq!(
            Timestamp::next(Some(stamp(NOON, 7, DEVICE_B)), at(NOON + 1), DEVICE_A),
            Ok(stamp(NOON + 1, 0, DEVICE_A))
        );
    }

    #[test]
    fn same_time_raises_the_counter() {
        // Auch nach einem Gerät mit größerer Kennung.
        let latest = stamp(NOON, 7, DEVICE_B);
        let next = Timestamp::next(Some(latest), at(NOON), DEVICE_A).unwrap();
        assert_eq!(next, stamp(NOON, 8, DEVICE_A));
        assert!(next > latest);
    }

    #[test]
    fn same_time_on_two_devices_is_ordered_by_device() {
        let a = Timestamp::next(None, at(NOON), DEVICE_A).unwrap();
        let b = Timestamp::next(None, at(NOON), DEVICE_B).unwrap();
        assert!(a < b);
    }

    #[test]
    fn clock_set_back_never_goes_backwards() {
        let mut latest = stamp(NOON, 0, DEVICE_A);
        for now in [NOON - HOUR, 0, NOON - 1] {
            let next = Timestamp::next(Some(latest), at(now), DEVICE_A).unwrap();
            assert!(next > latest);
            assert_eq!(next.time(), at(NOON));
            latest = next;
        }
    }

    #[test]
    fn change_from_a_clock_in_the_future_can_still_be_followed() {
        let from_future = stamp(NOON + 365 * 24 * HOUR, 0, DEVICE_B);
        let next = Timestamp::next(Some(from_future), at(NOON), DEVICE_A).unwrap();
        assert_eq!(next, stamp(NOON + 365 * 24 * HOUR, 1, DEVICE_A));
    }

    #[test]
    fn full_counter_moves_on_to_the_next_millisecond() {
        let latest = stamp(NOON, u32::MAX, DEVICE_A);
        for now in [NOON - HOUR, NOON] {
            assert_eq!(
                Timestamp::next(Some(latest), at(now), DEVICE_A),
                Ok(stamp(NOON + 1, 0, DEVICE_A))
            );
        }
    }

    #[test]
    fn largest_timestamp_gives_an_error_instead_of_wrapping() {
        let largest = stamp(u64::MAX, u32::MAX, DEVICE_A);
        assert_eq!(
            Timestamp::next(Some(largest), at(NOON), DEVICE_A),
            Err(TimestampsExhausted)
        );
    }

    #[test]
    fn plausible_timestamp_is_final() {
        let written = stamp(NOON, 3, DEVICE_A);
        let latest = Some(stamp(NOON + HOUR, 0, DEVICE_B));
        for now in [NOON, NOON + HOUR] {
            for seen in [None, Some(stamp(NOON, 2, DEVICE_B))] {
                assert_eq!(written.settle(at(now), seen, latest), Ok(written));
            }
        }
    }

    #[test]
    fn timestamps_from_the_future_move_to_the_arrival_and_keep_their_order() {
        let latest = stamp(NOON - HOUR, 0, DEVICE_B);
        let first = stamp(NOON + HOUR, 0, DEVICE_A);
        let second = stamp(NOON + HOUR, 1, DEVICE_A);
        let first = first.settle(at(NOON), None, Some(latest)).unwrap();
        assert_eq!(first, stamp(NOON, 0, DEVICE_A));
        let second = second.settle(at(NOON), Some(first), Some(first)).unwrap();
        assert_eq!(second, stamp(NOON, 1, DEVICE_A));
    }

    #[test]
    fn final_timestamp_follows_everything_it_refers_to() {
        let seen = stamp(NOON, 5, DEVICE_B);
        let written = stamp(NOON - HOUR, 0, DEVICE_A);
        assert_eq!(
            written.settle(at(NOON), Some(seen), Some(seen)),
            Ok(stamp(NOON, 6, DEVICE_A))
        );
    }

    #[test]
    fn correction_removes_the_offset() {
        // Uhr des Geräts, während der Server zwölf Uhr meldet.
        for local in [NOON - HOUR, NOON, NOON + HOUR] {
            let offset = ClockOffset::from_server_reply(at(NOON), at(local));
            assert_eq!(offset.correct(at(local)), at(NOON));
            assert_eq!(offset.correct(at(local + 5)), at(NOON + 5));
            assert_eq!(offset.correct(at(local - 5)), at(NOON - 5));
        }
    }

    #[test]
    fn correction_stops_at_the_limits() {
        let ahead = ClockOffset::from_server_reply(at(10), at(NOON));
        assert_eq!(ahead.correct(at(0)), at(0));
        let behind = ClockOffset::from_server_reply(at(NOON), at(0));
        assert_eq!(behind.correct(at(u64::MAX)), at(u64::MAX));
    }
}

/// Beweise für alle möglichen Werte. Ausführen mit `cargo kani -p ep-core`.
#[cfg(kani)]
mod proofs {
    use super::*;

    fn any_time() -> WallTime {
        WallTime(kani::any())
    }

    fn any_timestamp() -> Timestamp {
        Timestamp::from_parts(any_time(), kani::any(), Id::from_u128(kani::any()))
    }

    /// Von „kleiner“, „gleich“ und „größer“ trifft immer genau eines zu, und
    /// „gleich“ nur, wenn alle Teile übereinstimmen.
    #[kani::proof]
    fn different_timestamps_have_exactly_one_order() {
        let (a, b) = (any_timestamp(), any_timestamp());
        let same_parts = a.time.0 == b.time.0
            && a.counter == b.counter
            && a.device.as_u128() == b.device.as_u128();
        assert_eq!(a == b, same_parts);
        assert_eq!(u8::from(a < b) + u8::from(a == b) + u8::from(a > b), 1);
        assert_eq!(a < b, b > a);
    }

    /// Ohne diese Eigenschaft könnten drei Änderungen im Kreis „neuer“ sein.
    #[kani::proof]
    fn order_is_transitive() {
        let (a, b, c) = (any_timestamp(), any_timestamp(), any_timestamp());
        kani::assume(a < b && b < c);
        assert!(a < c);
    }

    /// Der nächste Zeitstempel ist größer als der letzte bekannte und liegt nie
    /// vor der übergebenen Uhrzeit. Einen Fehler gibt es nur ganz am Ende.
    #[kani::proof]
    fn next_is_always_greater() {
        let latest = any_timestamp();
        let now = any_time();
        let device = Id::from_u128(kani::any());
        match Timestamp::next(Some(latest), now, device) {
            Ok(next) => {
                assert!(next > latest);
                assert!(next.time >= now);
                assert!(next.device == device);
            }
            Err(TimestampsExhausted) => {
                assert!(latest.time.0 == u64::MAX && latest.counter == u32::MAX);
            }
        }
    }

    /// Die endgültige Zeit liegt nach allem, worauf sich die Änderung bezieht,
    /// und nie später als der Empfang oder das schon Gespeicherte. War der
    /// Zeitstempel des Geräts möglich, bleibt er.
    #[kani::proof]
    fn settled_timestamp_is_plausible() {
        let written = any_timestamp();
        let now = any_time();
        let latest = any_timestamp();
        let seen = kani::any::<bool>().then(any_timestamp);
        kani::assume(latest.counter < u32::MAX);
        kani::assume(seen.is_none_or(|seen| seen <= latest));

        let settled = written.settle(now, seen, Some(latest)).unwrap();
        assert!(seen.is_none_or(|seen| settled > seen));
        assert!(settled.time <= now.max(latest.time));
        assert!(settled.device == written.device);
        if written.time <= now && seen.is_none_or(|seen| written > seen) {
            assert!(settled == written);
        }
    }

    /// Gleich schnelle Uhren vorausgesetzt, liegt die korrigierte Zeit nie nach
    /// der des Servers und höchstens um die Laufzeit der Antwort davor.
    #[kani::proof]
    fn corrected_time_is_never_after_the_server() {
        let sent: u64 = kani::any();
        let delay: u64 = kani::any();
        let received_at: u64 = kani::any();
        let local: u64 = kani::any();

        let server_now =
            i128::from(sent) + i128::from(delay) + i128::from(local) - i128::from(received_at);
        // Beide Zeiten müssen darstellbar sein.
        kani::assume(sent.checked_add(delay).is_some());
        kani::assume((0..=i128::from(u64::MAX)).contains(&server_now));

        let corrected = ClockOffset::from_server_reply(WallTime(sent), WallTime(received_at))
            .correct(WallTime(local));
        let corrected = i128::from(corrected.0);
        assert!(corrected <= server_now);
        assert!(server_now - corrected <= i128::from(delay));
    }
}
