use std::time::Duration;

/// Mit welchem Server ein Gerät arbeitet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(kani, derive(kani::Arbitrary))]
pub enum Connection {
    /// Server 1.
    First,
    /// Server 2.
    Second,
    /// Der temporäre Server im lokalen Netz.
    Temporary,
}

/// Wie lange ein Server schon ohne Unterbrechung erreichbar ist oder nicht.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Contact {
    ReachableFor(Duration),
    UnreachableFor(Duration),
}

impl Contact {
    const fn is_reachable(self) -> bool {
        matches!(self, Self::ReachableFor(_))
    }

    fn reachable_since(self, needed: Duration) -> bool {
        matches!(self, Self::ReachableFor(time) if time >= needed)
    }

    fn unreachable_since(self, needed: Duration) -> bool {
        matches!(self, Self::UnreachableFor(time) if time >= needed)
    }
}

/// Wartezeiten vor einem Wechsel, damit kurze Aussetzer nichts auslösen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SwitchTimes {
    /// So lange fehlt der bisherige Hauptserver, bevor ein Gerät den anderen nimmt.
    pub to_other: Duration,
    /// So lange ist ein Server stabil erreichbar, bevor es zu ihm zurückgeht.
    pub back: Duration,
    /// So lange fehlen beide Hauptserver, bevor der temporäre Server startet.
    pub to_temporary: Duration,
}

impl Default for SwitchTimes {
    fn default() -> Self {
        Self {
            to_other: Duration::from_secs(10),
            back: Duration::from_secs(60),
            to_temporary: Duration::from_secs(30),
        }
    }
}

/// Mit welchem Server das Gerät ab jetzt arbeitet.
///
/// `second` ist `None`, wenn es keinen zweiten Hauptserver gibt.
/// `temporary_running` heißt: Ein temporärer Server läuft im lokalen Netz und
/// hat dieses Gerät angenommen. Dann arbeiten alle über ihn, auch wer selbst
/// einen Hauptserver erreicht. Wann er startet und die Geräte zurückgibt,
/// entscheidet [`temporary_server_should_run`] auf dem festgelegten PC.
///
/// Ist nichts erreichbar, bleibt das Ergebnis beim Hauptserver. Das Gerät
/// arbeitet dann offline weiter.
pub fn choose_connection(
    current: Connection,
    first: Contact,
    second: Option<Contact>,
    temporary_running: bool,
    times: SwitchTimes,
) -> Connection {
    if temporary_running {
        return Connection::Temporary;
    }
    let second_reachable = second.is_some_and(Contact::is_reachable);
    match current {
        Connection::First => {
            if first.unreachable_since(times.to_other) && second_reachable {
                Connection::Second
            } else {
                Connection::First
            }
        }
        Connection::Second => {
            let Some(second) = second else {
                return Connection::First;
            };
            let second_gone = second.unreachable_since(times.to_other);
            if first.reachable_since(times.back) || (second_gone && first.is_reachable()) {
                Connection::First
            } else {
                Connection::Second
            }
        }
        // Der temporäre Server hat zurückgegeben, es gibt nichts abzuwarten.
        Connection::Temporary => {
            if !first.is_reachable() && second_reachable {
                Connection::Second
            } else {
                Connection::First
            }
        }
    }
}

/// Ob der festgelegte PC gerade temporärer Server sein soll.
///
/// Er startet, wenn lange genug kein Hauptserver erreichbar ist, und gibt an
/// den ersten zurück, der wieder stabil erreichbar ist. Vor dem Beenden muss er
/// alle Änderungen dorthin übertragen.
pub fn temporary_server_should_run(
    running: bool,
    first: Contact,
    second: Option<Contact>,
    times: SwitchTimes,
) -> bool {
    let mut main_servers = std::iter::once(first).chain(second);
    if running {
        !main_servers.any(|server| server.reachable_since(times.back))
    } else {
        main_servers.all(|server| server.unreachable_since(times.to_temporary))
    }
}
