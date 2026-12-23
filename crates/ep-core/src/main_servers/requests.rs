use std::{error::Error, fmt, time::Duration};

use crate::Id;

/// So lange gilt eine Anfrage, nachdem der neue Server zuletzt nachgefragt hat.
const EXPIRES_AFTER: Duration = Duration::from_secs(10 * 60);
/// Mehr Anfragen warten nie gleichzeitig. Stellen kann sie jeder, auch ohne
/// Anmeldung.
const MAX_WAITING: usize = 5;

/// Ein neuer Server möchte Server 2 werden.
#[derive(Clone, PartialEq, Eq)]
pub struct SecondServerRequest {
    /// Unter dieser Adresse erreicht ihn Server 1.
    pub address: String,
    /// Unter dieser Adresse hat er Server 1 erreicht.
    pub first_address: String,
    /// Kennen nur diese beiden Server. Damit weisen sie sich beim Verbinden aus.
    ///
    /// Das Geheimnis gehört in kein Protokoll, darum gibt es hier kein `Debug`.
    pub secret: [u8; 32],
}

/// Zeigt nur der neue Server. Ein Admin tippt sie auf Server 1 ab und beweist
/// damit, dass er genau diesen Server meint.
///
/// Server 1 legt sie fest. Wer eine fremde Anfrage unterschieben will, kann sie
/// deshalb nicht so wählen, dass sie zu der auf dem echten Server passt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CheckNumber(u32);

impl CheckNumber {
    const COUNT: u32 = 1_000_000;

    pub const fn from_random(random: u32) -> Self {
        Self(random % Self::COUNT)
    }

    /// Leerzeichen sind egal.
    fn matches(self, typed: &str) -> bool {
        let digits = typed.chars().filter(|c| !c.is_whitespace());
        digits.eq(format!("{:06}", self.0).chars())
    }
}

impl fmt::Display for CheckNumber {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:03} {:03}", self.0 / 1000, self.0 % 1000)
    }
}

/// Was Server 1 dem neuen Server antwortet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestState {
    /// Ein Admin muss noch entscheiden.
    Waiting(CheckNumber),
    Declined,
}

/// Warum es mit einer Anfrage nicht weitergeht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RequestRejected {
    TooMany,
    /// Abgelaufen, abgelehnt oder nie gestellt.
    Gone,
    WrongNumber,
}

impl fmt::Display for RequestRejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::TooMany => {
                "Bei Server 1 warten schon zu viele Anfragen. Ein Admin kann sie dort ablehnen, \
                 sonst verfallen sie nach zehn Minuten"
            }
            Self::Gone => {
                "Diese Anfrage gilt nicht mehr. Starte sie auf dem neuen Server noch einmal"
            }
            Self::WrongNumber => {
                "Die Zahl stimmt nicht. Tipp sie so ab, wie sie auf dem neuen Server steht. Zeigt \
                 er keine, lehn die Anfrage ab"
            }
        })
    }
}

impl Error for RequestRejected {}

struct Pending {
    id: Id,
    request: SecondServerRequest,
    state: RequestState,
    seen: Duration,
}

/// Alle Anfragen neuer Server bei Server 1.
///
/// Alle Zeiten zählen ab einem beliebigen, aber festen Zeitpunkt.
#[derive(Default)]
pub struct SecondServerRequests(Vec<Pending>);

impl SecondServerRequests {
    /// Stellt eine Anfrage oder fragt nach, was daraus geworden ist. Beides ist
    /// derselbe Aufruf, damit es nach einem Neustart von Server 1 weitergeht.
    ///
    /// `id` und `number` gelten nur, wenn die Anfrage neu ist.
    pub fn submit(
        &mut self,
        request: SecondServerRequest,
        id: Id,
        number: CheckNumber,
        now: Duration,
    ) -> Result<RequestState, RequestRejected> {
        self.forget_expired(now);
        if let Some(known) = self.0.iter_mut().find(|known| known.request == request) {
            known.seen = now;
            return Ok(known.state);
        }
        if self.waiting().count() >= MAX_WAITING {
            return Err(RequestRejected::TooMany);
        }
        let state = RequestState::Waiting(number);
        self.0.push(Pending {
            id,
            request,
            state,
            seen: now,
        });
        Ok(state)
    }

    /// Über diese Anfragen muss ein Admin noch entscheiden, die älteste zuerst.
    pub fn open(&mut self, now: Duration) -> impl Iterator<Item = (Id, &SecondServerRequest)> {
        self.forget_expired(now);
        self.waiting()
            .map(|(pending, _)| (pending.id, &pending.request))
    }

    /// Liefert die Anfrage, wenn der Admin die richtige Zahl abgetippt hat. Sie
    /// bleibt offen, bis das Verbinden geklappt hat.
    pub fn check(
        &mut self,
        id: Id,
        typed: &str,
        now: Duration,
    ) -> Result<&SecondServerRequest, RequestRejected> {
        self.forget_expired(now);
        let mut waiting = self.waiting();
        let found = waiting.find(|(pending, _)| pending.id == id);
        let (pending, number) = found.ok_or(RequestRejected::Gone)?;
        if !number.matches(typed) {
            return Err(RequestRejected::WrongNumber);
        }
        Ok(&pending.request)
    }

    /// Der neue Server erfährt davon, sobald er wieder nachfragt.
    pub fn decline(&mut self, id: Id, now: Duration) -> Result<(), RequestRejected> {
        self.forget_expired(now);
        let mut all = self.0.iter_mut();
        let pending = all.find(|pending| pending.id == id);
        pending.ok_or(RequestRejected::Gone)?.state = RequestState::Declined;
        Ok(())
    }

    /// Vergisst eine Anfrage, zu der es den neuen Server so nicht mehr gibt.
    pub fn remove(&mut self, id: Id) {
        self.0.retain(|pending| pending.id != id);
    }

    /// Es gibt jetzt einen zweiten Server.
    pub fn clear(&mut self) {
        self.0.clear();
    }

    fn waiting(&self) -> impl Iterator<Item = (&Pending, CheckNumber)> {
        self.0.iter().filter_map(|pending| match pending.state {
            RequestState::Waiting(number) => Some((pending, number)),
            RequestState::Declined => None,
        })
    }

    fn forget_expired(&mut self, now: Duration) {
        self.0
            .retain(|pending| now.saturating_sub(pending.seen) < EXPIRES_AFTER);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn request(number: u8) -> SecondServerRequest {
        SecondServerRequest {
            address: format!("https://s{number}.example.com"),
            first_address: "https://s1.example.com".to_owned(),
            secret: [number; 32],
        }
    }

    fn id(number: u8) -> Id {
        Id::from_u128(number.into())
    }

    const NUMBER: CheckNumber = CheckNumber::from_random(7_001_234);
    const START: Duration = Duration::from_secs(1000);

    fn submit(
        requests: &mut SecondServerRequests,
        number: u8,
        now: Duration,
    ) -> Result<RequestState, RequestRejected> {
        requests.submit(request(number), id(number), NUMBER, now)
    }

    #[test]
    fn number_always_has_six_digits() {
        for (random, text) in [
            (0, "000 000"),
            (1_234, "001 234"),
            (999_999, "999 999"),
            (1_000_000, "000 000"),
        ] {
            assert_eq!(CheckNumber::from_random(random).to_string(), text);
        }
    }

    #[test]
    fn only_the_right_number_is_accepted() {
        let mut requests = SecondServerRequests::default();
        submit(&mut requests, 2, START).unwrap();
        for typed in ["001234", "001 234", " 001 234 "] {
            let found = requests.check(id(2), typed, START);
            assert!(found.is_ok_and(|found| *found == request(2)), "{typed}");
        }
        for typed in ["", "1234", "001235", "0012345", "00123", "001-234"] {
            let found = requests.check(id(2), typed, START).err();
            assert_eq!(found, Some(RequestRejected::WrongNumber), "{typed}");
        }
        let unknown = requests.check(id(3), "001234", START).err();
        assert_eq!(unknown, Some(RequestRejected::Gone));
    }

    #[test]
    fn asking_again_keeps_the_number() {
        let mut requests = SecondServerRequests::default();
        let first = submit(&mut requests, 2, START).unwrap();
        let other = CheckNumber::from_random(5);
        let again = requests.submit(request(2), id(9), other, START);
        assert_eq!(again, Ok(first));
        let open: Vec<_> = requests.open(START).map(|(id, _)| id).collect();
        assert_eq!(open, [id(2)]);
    }

    /// Sonst könnte sich jemand an eine Anfrage hängen, deren Adresse er kennt.
    #[test]
    fn same_address_with_another_secret_is_another_request() {
        let mut requests = SecondServerRequests::default();
        submit(&mut requests, 2, START).unwrap();
        let foreign = SecondServerRequest {
            secret: [9; 32],
            ..request(2)
        };
        let number = CheckNumber::from_random(5);
        let state = requests.submit(foreign, id(9), number, START);
        assert_eq!(state, Ok(RequestState::Waiting(number)));
        assert!(requests.check(id(9), "001234", START).is_err());
    }

    #[test]
    fn declined_request_stays_declined() {
        let mut requests = SecondServerRequests::default();
        submit(&mut requests, 2, START).unwrap();
        requests.decline(id(2), START).unwrap();
        assert_eq!(requests.open(START).count(), 0);
        assert_eq!(
            requests.check(id(2), "001234", START).err(),
            Some(RequestRejected::Gone)
        );
        let again = submit(&mut requests, 2, START);
        assert_eq!(again, Ok(RequestState::Declined));
        assert_eq!(requests.decline(id(3), START), Err(RequestRejected::Gone));
    }

    #[test]
    fn request_expires_only_when_nobody_asks_again() {
        let mut requests = SecondServerRequests::default();
        submit(&mut requests, 2, START).unwrap();
        submit(&mut requests, 3, START).unwrap();
        let almost = START + EXPIRES_AFTER - Duration::from_secs(1);
        submit(&mut requests, 2, almost).unwrap();
        let later = START + EXPIRES_AFTER;
        let open: Vec<_> = requests.open(later).map(|(id, _)| id).collect();
        assert_eq!(open, [id(2)]);
    }

    #[test]
    fn number_of_requests_is_limited() {
        let mut requests = SecondServerRequests::default();
        for number in 0..5 {
            submit(&mut requests, number, START).unwrap();
        }
        assert_eq!(
            submit(&mut requests, 9, START),
            Err(RequestRejected::TooMany)
        );
        // Wer schon wartet, darf weiter nachfragen.
        assert!(submit(&mut requests, 0, START).is_ok());
        requests.decline(id(0), START).unwrap();
        assert!(submit(&mut requests, 9, START).is_ok());
        requests.remove(id(9));
        assert!(submit(&mut requests, 10, START).is_ok());
        requests.clear();
        assert_eq!(requests.open(START).count(), 0);
    }

    proptest! {
        /// Ohne die Zahl kommt niemand an eine Anfrage, egal was vorher geschah.
        #[test]
        fn never_opens_without_the_number(
            steps in prop::collection::vec((0_u8..3, 0_u8..8, 0_u64..700), 0..60),
        ) {
            let mut requests = SecondServerRequests::default();
            let mut now = START;
            for (action, number, pause) in steps {
                now += Duration::from_secs(pause);
                match action {
                    0 => drop(submit(&mut requests, number, now)),
                    1 => drop(requests.decline(id(number), now)),
                    _ => requests.remove(id(number)),
                }
                prop_assert!(requests.open(now).count() <= MAX_WAITING);
                let open: Vec<_> = requests.open(now).map(|(id, _)| id).collect();
                for number in 0..8 {
                    prop_assert!(requests.check(id(number), "001235", now).is_err());
                    let is_open = open.contains(&id(number));
                    prop_assert_eq!(requests.check(id(number), "001234", now).is_ok(), is_open);
                }
            }
        }
    }
}
