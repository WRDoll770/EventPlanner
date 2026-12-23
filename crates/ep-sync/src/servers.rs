//! Welchen Hauptservern ein Gerät vertraut und welchen davon es gerade nimmt.
//!
//! Ohne Netz, Uhr und Datenbank, damit Desktop-App und Website dieselben Regeln
//! nutzen.

use std::{error::Error, fmt, time::Duration};

use ep_core::{
    Connection, ListComparison, Role, ServerList, ServerWatch, SignedServerList, SwitchTimes, Term,
    compare_lists,
};

use serde::{Deserialize, Serialize};

use crate::{
    PublicKey, Standing, Welcome, accept_lists,
    message::{to_json, wire},
};

/// Was das Gerät über die Hauptserver gespeichert hat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KnownServers {
    /// Der Server der letzten Verbindung und die Nummer seiner Serverliste. Fehlt
    /// vor dem ersten Abgleich.
    pub last: Option<(PublicKey, Term)>,
    /// Alle geprüften Serverlisten, die älteste zuerst.
    pub lists: Vec<SignedServerList>,
}

/// Serverlisten als JSON, um sie auf dem Gerät zu speichern.
pub fn lists_to_json(lists: &[SignedServerList]) -> String {
    #[derive(Serialize)]
    #[serde(transparent)]
    struct Lists<'a>(
        #[serde(serialize_with = "wire::server_lists::serialize")] &'a [SignedServerList],
    );

    to_json(&Lists(lists))
}

/// Das Gegenstück zu [`lists_to_json`]. Prüft keine Unterschriften.
pub fn lists_from_json(text: &str) -> Option<Vec<SignedServerList>> {
    #[derive(Deserialize)]
    #[serde(transparent)]
    struct Lists(#[serde(with = "wire::server_lists")] Vec<SignedServerList>);

    serde_json::from_str(text).ok().map(|Lists(lists)| lists)
}

/// Warum das Gerät einem Server nicht vertraut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distrust {
    /// Hier antwortet ein anderer Server als bisher.
    OtherServer,
    /// Seine Serverliste ist älter als die bekannte.
    Outdated,
    /// Eine Serverliste hat keine gültige Unterschrift.
    BadSignature,
    /// Er bestätigt anders, als es nach der neuesten Liste seine Rolle ist.
    WrongRole,
}

impl fmt::Display for Distrust {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::OtherServer => "Hier antwortet ein anderer Server als bisher",
            Self::Outdated => "Der Server kennt nicht die neueste Serverliste",
            Self::BadSignature => "Die Unterschrift einer Serverliste ist ungültig",
            Self::WrongRole => "Der Server hat nicht die Rolle, die er behauptet",
        })
    }
}

impl Error for Distrust {}

impl KnownServers {
    /// Die geltende Serverliste.
    pub fn list(&self) -> Option<&ServerList> {
        self.lists.last().map(|signed| &signed.list)
    }

    /// Prüft, ob das Gerät sich diesem Server zu erkennen geben darf.
    ///
    /// Beim ersten Verbinden bürgt die Verschlüsselung für die Adresse. Danach
    /// vertraut das Gerät nur noch demselben Schlüssel und allen aus der neuesten
    /// Serverliste.
    pub fn check(&self, welcome: &Welcome) -> Result<(), Distrust> {
        let Some((key, term)) = self.last else {
            return Ok(());
        };
        let list = self.list();
        let is_listed = list.is_some_and(|list| list.role_of(welcome.server.into()).is_some());
        if key != welcome.server && !is_listed {
            return Err(Distrust::OtherServer);
        }
        let newest = list.map_or(term, |list| term.max(list.term()));
        if welcome.term < newest {
            return Err(Distrust::Outdated);
        }
        Ok(())
    }

    /// Prüft neuere Listen und danach, ob der Server die Rolle hat, die er
    /// behauptet. `received` sind alle Listen, die er kennt.
    ///
    /// Liefert, was das Gerät danach weiß.
    pub fn accept(
        &self,
        welcome: &Welcome,
        received: Vec<SignedServerList>,
    ) -> Result<Self, Distrust> {
        if let ListComparison::Conflict(_) = compare_lists(&self.lists, &received) {
            return Err(Distrust::OtherServer);
        }
        let current = self.list();
        let is_new = |term: Term| current.is_none_or(|current| term > current.term());
        let missing: Vec<_> = received
            .into_iter()
            .filter(|signed| is_new(signed.list.term()))
            .collect();
        // Jede neue muss ein Server aus der Liste davor unterschrieben haben.
        let newest = accept_lists(current, &missing).map_err(|_| Distrust::BadSignature)?;
        let term = newest.as_ref().map_or(welcome.term, ServerList::term);
        if let Some(list) = &newest {
            let role = list.role_of(welcome.server.into());
            let expected = match role.ok_or(Distrust::OtherServer)? {
                Role::First => Standing::Final,
                Role::Second => Standing::Provisional,
            };
            if welcome.standing != expected || welcome.term != term {
                return Err(Distrust::WrongRole);
            }
        }
        Ok(Self {
            last: Some((welcome.server, term)),
            lists: [self.lists.as_slice(), &missing].concat(),
        })
    }

    /// Wer eine endgültige Bestätigung mit dieser Nummer unterschrieben haben muss:
    /// der Server, der damals Server 1 war. Ohne passende Liste ist es `connected`,
    /// der Server am anderen Ende.
    pub fn signer(&self, term: Term, connected: PublicKey) -> PublicKey {
        self.lists
            .iter()
            .find(|signed| signed.list.term() == term)
            .and_then(|signed| PublicKey::from_bytes(&signed.list.first().key.0))
            .unwrap_or(connected)
    }
}

/// Mit welcher Adresse sich ein Gerät gerade verbindet.
///
/// Alle Zeiten zählen ab einem beliebigen, aber festen Zeitpunkt.
#[derive(Clone, Debug)]
pub struct ServerChoice {
    /// Adressen, die das Gerät schon vor der ersten Serverliste kannte.
    entered: Vec<String>,
    first: Vec<String>,
    second: Option<String>,
    term: Option<Term>,
    times: SwitchTimes,
    watch: ServerWatch,
}

impl ServerChoice {
    /// `entered` darf nicht leer sein. Ist die erste davon die Adresse von Server 2,
    /// beginnt das Gerät mit ihm.
    pub fn new(
        entered: Vec<String>,
        list: Option<&ServerList>,
        times: SwitchTimes,
        now: Duration,
    ) -> Self {
        let mut choice = Self {
            first: entered.clone(),
            second: None,
            term: None,
            times,
            watch: ServerWatch::new(Connection::First, false, now, times),
            entered,
        };
        if let Some(list) = list {
            choice.read(list);
            let start = choice.entered.first().cloned().unwrap_or_default();
            choice.watch = choice.new_watch(&start, now);
        }
        choice
    }

    /// Unter diesen Adressen ist der gewählte Server zu finden, die beste zuerst.
    pub fn addresses(&self) -> &[String] {
        match self.watch.current() {
            Connection::Second => self.second.as_slice(),
            _ => &self.first,
        }
    }

    pub fn current(&self) -> Connection {
        self.watch.current()
    }

    /// Der Server, den das Gerät gerade nicht nimmt.
    pub fn other(&self) -> Option<(Connection, &str)> {
        let second = self.second.as_deref()?;
        Some(match self.watch.current() {
            Connection::Second => (Connection::First, self.first.first()?),
            _ => (Connection::Second, second),
        })
    }

    /// Die Adressen beider Server, zuerst die von Server 1. Leer, solange es keinen
    /// zweiten gibt.
    pub fn both(&self) -> Vec<String> {
        let Some(second) = &self.second else {
            return Vec::new();
        };
        self.first
            .first()
            .into_iter()
            .chain([second])
            .cloned()
            .collect()
    }

    /// Nach jedem Verbinden aufrufen. `used` ist die Adresse, über die das Gerät
    /// gerade verbunden ist. Bei ihr bleibt es auch, wenn die Rollen getauscht sind.
    pub fn connected(&mut self, list: Option<&ServerList>, used: &str, now: Duration) {
        if let Some(list) = list
            && self.term != Some(list.term())
        {
            self.read(list);
            self.watch = self.new_watch(used, now);
        }
        self.watch.observe(self.watch.current(), true, now);
    }

    pub fn observe(&mut self, server: Connection, is_reachable: bool, now: Duration) {
        self.watch.observe(server, is_reachable, now);
    }

    /// Siehe [`ServerWatch::choose`].
    pub fn choose(&mut self, now: Duration) -> bool {
        self.watch.choose(now)
    }

    /// Siehe [`ServerWatch::until_switch`].
    pub fn until_switch(&self, now: Duration) -> Option<Duration> {
        self.watch.until_switch(now)
    }

    fn read(&mut self, list: &ServerList) {
        self.term = Some(list.term());
        self.second = list.second().map(|second| second.address.clone());
        let first = list.first().address.clone();
        // Stimmt die Adresse in der Liste nicht, hilft noch die eingetragene.
        let is_listed = |address: &String| {
            let listed = self.second.iter().chain([&first]);
            listed
                .into_iter()
                .any(|known| is_same_address(known, address))
        };
        let entered = self.entered.iter().filter(|address| !is_listed(address));
        self.first = std::iter::once(&first).chain(entered).cloned().collect();
    }

    fn new_watch(&self, used: &str, now: Duration) -> ServerWatch {
        let is_second = |second: &String| is_same_address(second, used);
        let current = if self.second.as_ref().is_some_and(is_second) {
            Connection::Second
        } else {
            Connection::First
        };
        ServerWatch::new(current, self.second.is_some(), now, self.times)
    }
}

/// Führen beide Adressen zum selben Server? Groß- und Kleinschreibung, ein
/// Schrägstrich am Ende und der übliche Anschluss sind egal.
pub fn is_same_address(one: &str, other: &str) -> bool {
    let normalize = |address: &str| {
        let address = address.trim_end_matches('/').to_ascii_lowercase();
        let usual_port = if address.starts_with("https://") {
            ":443"
        } else {
            ":80"
        };
        match address.strip_suffix(usual_port) {
            Some(short) => short.to_owned(),
            None => address,
        }
    };
    normalize(one) == normalize(other)
}

#[cfg(test)]
mod tests {
    use ep_core::{Id, MainServer, Signature, WallTime};

    use super::*;
    use crate::SecretKey;

    fn key(number: u8) -> SecretKey {
        SecretKey::from_bytes(&[number; 32])
    }

    fn address(number: u8) -> String {
        format!("https://s{number}.example.com")
    }

    fn list(revision: u32, first: u8, second: Option<u8>) -> ServerList {
        let server = |number: u8| MainServer {
            key: key(number).public().into(),
            address: address(number),
        };
        let term = Term {
            promotions: 0,
            revision,
        };
        ServerList::from_parts(term, server(first), second.map(server)).unwrap()
    }

    fn welcome(server: u8, standing: Standing, revision: u32) -> Welcome {
        Welcome {
            version: 1,
            server: key(server).public(),
            nonce: [0; 32],
            standing,
            term: Term {
                promotions: 0,
                revision,
            },
            time: WallTime::from_unix_millis(1),
            account: Id::from_u128(1),
            signature: Signature::from_bytes(vec![]),
        }
    }

    fn both_known() -> KnownServers {
        let lists = vec![
            key(1).sign_list(list(0, 1, None)),
            key(1).sign_list(list(1, 1, Some(2))),
        ];
        let first = welcome(1, Standing::Final, 1);
        KnownServers::default().accept(&first, lists).unwrap()
    }

    #[test]
    fn only_listed_servers_in_their_role_are_trusted() {
        use Standing::{Final, Provisional};
        let known = both_known();
        assert_eq!(known.check(&welcome(1, Final, 1)), Ok(()));
        assert_eq!(known.check(&welcome(2, Provisional, 1)), Ok(()));
        let other = Err(Distrust::OtherServer);
        assert_eq!(known.check(&welcome(9, Final, 1)), other);
        assert_eq!(known.check(&welcome(1, Final, 0)), Err(Distrust::Outdated));

        let lists = known.lists.clone();
        let accept = |welcome| known.accept(&welcome, lists.clone()).map(drop);
        assert_eq!(accept(welcome(2, Provisional, 1)), Ok(()));
        // Sonst könnte Server 2 den Postausgang leeren.
        let wrong = Err(Distrust::WrongRole);
        assert_eq!(accept(welcome(2, Final, 1)), wrong);
        assert_eq!(accept(welcome(1, Provisional, 1)), wrong);
        assert_eq!(accept(welcome(1, Final, 2)), wrong);
        assert_eq!(accept(welcome(9, Final, 1)), other);
    }

    #[test]
    fn swapped_roles_need_a_signature_of_a_known_server() {
        let known = both_known();
        let swapped = list(2, 2, Some(1));
        let welcome = welcome(2, Standing::Final, 2);
        let accept =
            |signer: u8| known.accept(&welcome, vec![key(signer).sign_list(swapped.clone())]);
        assert_eq!(accept(9), Err(Distrust::BadSignature));
        let new = accept(1).unwrap();
        assert_eq!(new.list(), Some(&swapped));
        assert_eq!(new.last, Some((key(2).public(), swapped.term())));
        // Alte Bestätigungen stammen weiter vom alten Server 1.
        let signer = |revision| {
            let term = Term {
                promotions: 0,
                revision,
            };
            new.signer(term, key(7).public())
        };
        assert_eq!(signer(1), key(1).public());
        assert_eq!(signer(2), key(2).public());
        assert_eq!(signer(5), key(7).public());
    }

    #[test]
    fn lists_survive_being_stored() {
        let lists = both_known().lists;
        assert_eq!(lists_from_json(&lists_to_json(&lists)), Some(lists));
        assert_eq!(lists_from_json("[]"), Some(Vec::new()));
        assert_eq!(lists_from_json("[{}]"), None);
    }

    const fn at(seconds: u64) -> Duration {
        Duration::from_secs(seconds)
    }

    fn choice(entered: &[&str], list: Option<&ServerList>) -> ServerChoice {
        let entered = entered.iter().map(|&address| address.to_owned()).collect();
        ServerChoice::new(entered, list, SwitchTimes::default(), at(0))
    }

    #[test]
    fn one_address_is_enough_and_the_list_brings_the_second() {
        let (one, two) = (address(1), address(2));
        let mut choice = choice(&[&one], None);
        assert_eq!(choice.addresses(), std::slice::from_ref(&one));
        assert_eq!((choice.other(), choice.both().len()), (None, 0));

        choice.connected(Some(&list(1, 1, Some(2))), &one, at(5));
        assert_eq!(choice.other(), Some((Connection::Second, two.as_str())));
        assert_eq!(choice.both(), [one.clone(), two.clone()]);

        choice.observe(Connection::First, false, at(20));
        choice.observe(Connection::Second, true, at(20));
        assert!(choice.choose(at(30)));
        assert_eq!(choice.addresses(), [two]);
        assert_eq!(choice.other(), Some((Connection::First, one.as_str())));
    }

    #[test]
    fn entered_address_outside_of_the_list_still_helps() {
        let entered = "https://planer.example.com";
        let choice = choice(&[entered], Some(&list(1, 1, Some(2))));
        assert_eq!(choice.addresses(), [address(1), entered.to_owned()]);
    }

    #[test]
    fn swapped_roles_do_not_break_the_connection() {
        let mut choice = choice(&[&address(1)], Some(&list(1, 1, Some(2))));
        choice.connected(Some(&list(2, 2, Some(1))), &address(1), at(5));
        // Es bleibt erst bei derselben Adresse und wechselt später in Ruhe.
        assert_eq!(choice.current(), Connection::Second);
        assert_eq!(choice.addresses(), [address(1)]);
        choice.observe(Connection::First, true, at(6));
        assert!(!choice.choose(at(65)));
        assert!(choice.choose(at(66)));
        assert_eq!(choice.addresses(), [address(2)]);
    }

    #[test]
    fn restart_goes_on_with_the_server_used_last() {
        let choice = choice(&["https://S2.example.com:443/"], Some(&list(1, 1, Some(2))));
        assert_eq!(choice.current(), Connection::Second);
        assert_eq!(choice.both(), [address(1), address(2)]);
    }

    #[test]
    fn different_servers_have_different_addresses() {
        for (one, other, expected) in [
            (
                "https://s1.example.com",
                "https://S1.example.com:443/",
                true,
            ),
            ("http://localhost:80", "http://localhost", true),
            ("https://s1.example.com", "https://s2.example.com", false),
            ("https://s1.example.com", "http://s1.example.com", false),
            (
                "https://s1.example.com",
                "https://s1.example.com:8443",
                false,
            ),
            ("https://s1.example.com:80", "https://s1.example.com", false),
        ] {
            assert_eq!(is_same_address(one, other), expected, "{one} {other}");
        }
    }
}
