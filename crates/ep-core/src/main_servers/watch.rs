use std::time::Duration;

use super::{Connection, Contact, SwitchTimes, choose_connection};

/// Merkt sich, seit wann welcher Hauptserver erreichbar ist, und wählt danach
/// einen davon.
///
/// Alle Zeiten zählen ab einem beliebigen, aber festen Zeitpunkt.
#[derive(Clone, Debug)]
pub struct ServerWatch {
    times: SwitchTimes,
    current: Connection,
    first: Observation,
    second: Option<Observation>,
}

#[derive(Clone, Copy, Debug)]
struct Observation {
    is_reachable: bool,
    since: Duration,
}

impl Observation {
    fn update(&mut self, is_reachable: bool, now: Duration) {
        if self.is_reachable != is_reachable {
            *self = Self {
                is_reachable,
                since: now,
            };
        }
    }

    fn contact(self, now: Duration) -> Contact {
        let time = now.saturating_sub(self.since);
        if self.is_reachable {
            Contact::ReachableFor(time)
        } else {
            Contact::UnreachableFor(time)
        }
    }
}

impl ServerWatch {
    /// Solange nichts anderes bekannt ist, gilt jeder Server ab `now` als nicht
    /// erreichbar.
    pub fn new(current: Connection, has_second: bool, now: Duration, times: SwitchTimes) -> Self {
        let unknown = Observation {
            is_reachable: false,
            since: now,
        };
        Self {
            times,
            current,
            first: unknown,
            second: has_second.then_some(unknown),
        }
    }

    /// Mit diesem Server arbeitet das Gerät gerade.
    pub const fn current(&self) -> Connection {
        self.current
    }

    /// Hält fest, ob `server` zur Zeit `now` geantwortet hat.
    pub fn observe(&mut self, server: Connection, is_reachable: bool, now: Duration) {
        let observation = match server {
            Connection::First => Some(&mut self.first),
            Connection::Second => self.second.as_mut(),
            Connection::Temporary => None,
        };
        if let Some(observation) = observation {
            observation.update(is_reachable, now);
        }
    }

    pub fn first(&self, now: Duration) -> Contact {
        self.first.contact(now)
    }

    /// `None`, wenn es keinen zweiten Hauptserver gibt.
    pub fn second(&self, now: Duration) -> Option<Contact> {
        self.second.map(|second| second.contact(now))
    }

    /// Wählt neu, siehe [`choose_connection`]. Liefert, ob sich etwas geändert hat.
    ///
    /// Der temporäre Server steht hier nicht zur Wahl. Über ihn gleicht die App
    /// zusätzlich ab, während sie weiter beide Hauptserver versucht, siehe
    /// [`temporary_server_should_run`](super::temporary_server_should_run).
    pub fn choose(&mut self, now: Duration) -> bool {
        let (first, second) = (self.first(now), self.second(now));
        let chosen = choose_connection(self.current, first, second, false, self.times);
        let has_changed = chosen != self.current;
        self.current = chosen;
        has_changed
    }

    /// So lange dauert es noch, bis das Gerät wegen eines Ausfalls den anderen
    /// Server nehmen darf. `None`, wenn das nicht ansteht.
    pub fn until_switch(&self, now: Duration) -> Option<Duration> {
        let second = self.second(now)?;
        let current = match self.current {
            Connection::First => self.first(now),
            Connection::Second => second,
            Connection::Temporary => return None,
        };
        match current {
            Contact::UnreachableFor(time) if time < self.times.to_other => {
                Some(self.times.to_other - time)
            }
            _ => None,
        }
    }
}
