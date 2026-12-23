use std::time::Duration;

use proptest::prelude::*;

use super::*;
use crate::{Account, Id, InitialSetup, Permission, PermissionSet, Person, Signature};

const A: PublicKey = PublicKey([1; 32]);
const B: PublicKey = PublicKey([2; 32]);
const C: PublicKey = PublicKey([3; 32]);

fn server(key: PublicKey) -> MainServer {
    MainServer {
        key,
        address: format!("s{}.example.com", key.0[0]),
    }
}

fn admin() -> Person {
    let account = Account::new(Id::from_u128(1), PermissionSet::EMPTY);
    let mut setup = InitialSetup::open();
    setup.complete(account.id()).unwrap();
    Person::from_local_login(account, &setup)
}

/// Hat jedes Einzelrecht, ist aber kein Admin.
fn user() -> Person {
    let account = Account::new(Id::from_u128(2), Permission::ALL.into_iter().collect());
    Person::from_local_login(account, &InitialSetup::open())
}

/// Server A ist Server 1, Server B ist Server 2.
fn two_servers() -> ServerList {
    ServerList::new(server(A))
        .connect_second(admin(), A, server(B))
        .unwrap()
}

/// Nachgemachte Unterschrift aus Schlüssel und Inhalt.
fn sign(list: &ServerList, signer: PublicKey) -> SignedServerList {
    let signature = [&signer.0[..], &list.signed_bytes()].concat();
    SignedServerList {
        list: list.clone(),
        signer,
        signature: Signature::from_bytes(signature),
    }
}

fn accept(known: &ServerList, received: SignedServerList) -> Result<ServerList, ListRejected> {
    known.accept(received, |key, bytes, signature| {
        signature.as_bytes() == [&key.0[..], bytes].concat()
    })
}

// Rollen und Bestätigungen

#[test]
fn only_the_first_server_confirms_finally() {
    let list = two_servers();
    for reachable in [true, false] {
        assert_eq!(list.handling(A, reachable), Some(Handling::ConfirmFinally));
        assert_eq!(list.handling(C, reachable), None);
    }
    assert_eq!(list.handling(B, true), Some(Handling::Forward));
    assert_eq!(
        list.handling(B, false),
        Some(Handling::ConfirmProvisionally)
    );
}

#[test]
fn planned_swap_exchanges_the_roles() {
    let old = two_servers();
    let new = old.swap(admin(), A, true).unwrap();
    assert_eq!(new.role_of(A), Some(Role::Second));
    assert_eq!(new.role_of(B), Some(Role::First));
    assert!(new.term() > old.term());

    assert_eq!(old.swap(admin(), A, false), Err(RoleChangeError::NotSynced));
    assert_eq!(
        old.swap(admin(), B, true),
        Err(RoleChangeError::WrongServer(Role::First))
    );
    assert_eq!(
        ServerList::new(server(A)).swap(admin(), A, true),
        Err(RoleChangeError::NoSecondServer)
    );
}

#[test]
fn promotion_works_only_on_the_second_server_without_the_first() {
    let list = two_servers();
    assert!(list.promote_second(admin(), B, false).is_ok());
    assert_eq!(
        list.promote_second(admin(), B, true),
        Err(RoleChangeError::FirstServerReachable)
    );
    for key in [A, C] {
        assert_eq!(
            list.promote_second(admin(), key, false),
            Err(RoleChangeError::WrongServer(Role::Second))
        );
    }
}

#[test]
fn old_first_server_steps_back_after_its_return() {
    let old = two_servers();
    let promoted = old.promote_second(admin(), B, false).unwrap();
    // Server A war nur abgeschnitten und hat seine Liste inzwischen geändert.
    let on_a = old
        .remove_second(admin(), A)
        .and_then(|list| list.connect_second(admin(), A, server(B)))
        .unwrap();

    let after_return = accept(&on_a, sign(&promoted, B)).unwrap();
    assert_eq!(after_return.handling(A, true), Some(Handling::Forward));
    assert_eq!(
        after_return.handling(A, false),
        Some(Handling::ConfirmProvisionally)
    );
    assert_eq!(
        accept(&promoted, sign(&on_a, A)),
        Err(ListRejected::NotNewer)
    );
}

#[test]
fn only_admins_change_servers() {
    let one = ServerList::new(server(A));
    let two = two_servers();
    for result in [
        one.connect_second(user(), A, server(B)),
        two.remove_second(user(), A),
        two.swap(user(), A, true),
        two.promote_second(user(), B, false),
    ] {
        assert_eq!(result, Err(RoleChangeError::NotAdmin));
    }
}

#[test]
fn there_are_at_most_two_different_servers() {
    let two = two_servers();
    assert_eq!(
        two.connect_second(admin(), A, server(C)),
        Err(RoleChangeError::SecondServerExists)
    );
    let one = two.remove_second(admin(), A).unwrap();
    assert_eq!(one.second(), None);
    assert_eq!(
        one.remove_second(admin(), A),
        Err(RoleChangeError::NoSecondServer)
    );
    let same_address = MainServer {
        address: server(A).address,
        ..server(C)
    };
    let same_key = MainServer {
        address: "neu.example.com".to_owned(),
        ..server(A)
    };
    for second in [same_address, same_key] {
        assert_eq!(
            one.connect_second(admin(), A, second),
            Err(RoleChangeError::SameServer)
        );
    }
}

#[test]
fn exhausted_terms_never_start_again() {
    let list = |promotions, revision| {
        let term = Term {
            promotions,
            revision,
        };
        ServerList::from_parts(term, server(A), Some(server(B))).unwrap()
    };
    assert_eq!(
        list(0, u32::MAX).swap(admin(), A, true),
        Err(RoleChangeError::TermsExhausted)
    );
    assert_eq!(
        list(u32::MAX, 0).promote_second(admin(), B, false),
        Err(RoleChangeError::TermsExhausted)
    );
}

#[test]
fn only_confirmations_of_the_current_first_server_count() {
    let old = two_servers();
    let new = old.promote_second(admin(), B, false).unwrap();
    let check = |list: &ServerList, term, key| list.check_confirmation(term, key);

    assert_eq!(check(&old, old.term(), A), ConfirmationCheck::Valid);
    assert_eq!(
        check(&old, old.term(), B),
        ConfirmationCheck::NotFromFirstServer
    );
    assert_eq!(check(&new, old.term(), A), ConfirmationCheck::Outdated);
    assert_eq!(
        check(&old, new.term(), B),
        ConfirmationCheck::NewerListNeeded
    );
    assert_eq!(check(&new, new.term(), B), ConfirmationCheck::Valid);
}

// Listen übernehmen

#[test]
fn newer_signed_list_replaces_the_old_one() {
    let old = two_servers();
    let new = old.swap(admin(), A, true).unwrap();
    assert_eq!(accept(&old, sign(&new, A)), Ok(new));
}

#[test]
fn older_or_equal_list_never_replaces() {
    let old = two_servers();
    let new = old.swap(admin(), A, true).unwrap();
    assert_eq!(accept(&new, sign(&old, A)), Err(ListRejected::NotNewer));
    assert_eq!(accept(&new, sign(&new, A)), Err(ListRejected::NotNewer));
}

#[test]
fn wrongly_signed_list_never_replaces() {
    let old = two_servers();
    let new = old.swap(admin(), A, true).unwrap();
    assert_eq!(
        accept(&old, sign(&new, C)),
        Err(ListRejected::UnknownSigner)
    );

    // Unterschrift von C, aber als Server A ausgegeben
    let forged = SignedServerList {
        signer: A,
        ..sign(&new, C)
    };
    assert_eq!(accept(&old, forged), Err(ListRejected::InvalidSignature));

    // Gültige Unterschrift, aber für eine andere Liste
    let promoted = old.promote_second(admin(), B, false).unwrap();
    let exchanged = SignedServerList {
        list: promoted,
        ..sign(&new, A)
    };
    assert_eq!(accept(&old, exchanged), Err(ListRejected::InvalidSignature));
}

#[test]
fn missed_lists_are_accepted_one_after_the_other() {
    let start = two_servers();
    let promoted = start.promote_second(admin(), B, false).unwrap();
    let replaced = promoted
        .remove_second(admin(), B)
        .and_then(|list| list.connect_second(admin(), B, server(C)))
        .unwrap();
    let swapped = replaced.swap(admin(), B, true).unwrap();
    let latest = swapped
        .remove_second(admin(), C)
        .and_then(|list| list.connect_second(admin(), C, server(A)))
        .unwrap();

    // Server C kennt das Gerät noch nicht.
    assert_eq!(
        accept(&start, sign(&latest, C)),
        Err(ListRejected::UnknownSigner)
    );
    let caught_up = accept(&start, sign(&swapped, B)).unwrap();
    assert_eq!(accept(&caught_up, sign(&latest, C)), Ok(latest));
}

#[test]
fn signed_bytes_cover_every_field() {
    let list = |term, first: MainServer, second| {
        ServerList::from_parts(term, first, second)
            .unwrap()
            .signed_bytes()
    };
    let at = |key, address: &str| MainServer {
        key,
        address: address.to_owned(),
    };
    let term = |promotions, revision| Term {
        promotions,
        revision,
    };
    let all = [
        list(term(0, 0), at(A, "a"), None),
        list(term(0, 1), at(A, "a"), None),
        list(term(1, 0), at(A, "a"), None),
        list(term(0, 0), at(B, "a"), None),
        list(term(0, 0), at(A, "ab"), None),
        list(term(0, 0), at(A, "a"), Some(at(B, "b"))),
        list(term(0, 0), at(A, "a"), Some(at(C, "b"))),
        list(term(0, 0), at(A, "a"), Some(at(B, "c"))),
        list(term(0, 0), at(B, "b"), Some(at(A, "a"))),
    ];
    for (i, bytes) in all.iter().enumerate() {
        assert!(!all[..i].contains(bytes), "Liste {i} ist nicht eindeutig");
    }
}

// Verbindung wählen

const fn up(seconds: u64) -> Contact {
    Contact::ReachableFor(Duration::from_secs(seconds))
}

const fn down(seconds: u64) -> Contact {
    Contact::UnreachableFor(Duration::from_secs(seconds))
}

fn choose(current: Connection, first: Contact, second: Contact) -> Connection {
    choose_connection(current, first, Some(second), false, SwitchTimes::default())
}

fn should_run(running: bool, first: Contact, second: Option<Contact>) -> bool {
    temporary_server_should_run(running, first, second, SwitchTimes::default())
}

/// Die Tabelle aus `docs/ARCHITEKTUR.md`, Abschnitt „Zwei Hauptserver“.
#[test]
fn every_situation_from_the_architecture() {
    use Connection::{First, Second, Temporary};
    let list = two_servers();

    // Server 1 ist aus: Server 2 bestätigt vorläufig.
    assert_eq!(choose(First, down(10), up(500)), Second);
    assert_eq!(
        list.handling(B, false),
        Some(Handling::ConfirmProvisionally)
    );

    // Gerät erreicht nur Server 2, die Server sehen sich: Server 2 leitet
    // weiter, Server 1 bestätigt endgültig.
    assert_eq!(choose(First, down(10), up(500)), Second);
    assert_eq!(list.handling(B, true), Some(Handling::Forward));
    assert_eq!(list.handling(A, true), Some(Handling::ConfirmFinally));

    // Beide laufen, sehen sich nicht, Geräte erreichen beide: Alle bleiben bei
    // Server 1.
    assert_eq!(choose(First, up(500), up(500)), First);
    assert_eq!(list.handling(A, false), Some(Handling::ConfirmFinally));

    // Wie eben, aber dieses Gerät erreicht nur Server 2: vorläufig weiter.
    assert_eq!(choose(Second, down(500), up(500)), Second);
    assert_eq!(
        list.handling(B, false),
        Some(Handling::ConfirmProvisionally)
    );

    // Beide sind weg: Der temporäre Server übernimmt.
    assert!(should_run(false, down(30), Some(down(30))));
    let with_temporary = choose_connection(
        First,
        down(30),
        Some(down(30)),
        true,
        SwitchTimes::default(),
    );
    assert_eq!(with_temporary, Temporary);
}

#[test]
fn devices_wait_before_switching() {
    use Connection::{First, Second};
    // Hin nach 10 Sekunden, zurück nach 60.
    assert_eq!(choose(First, down(9), up(500)), First);
    assert_eq!(choose(First, down(10), up(0)), Second);
    assert_eq!(choose(Second, up(59), up(500)), Second);
    assert_eq!(choose(Second, up(60), up(500)), First);
    // Fällt Server 2 aus, geht es früher zurück.
    assert_eq!(choose(Second, up(5), down(9)), Second);
    assert_eq!(choose(Second, up(5), down(10)), First);
    // Ist nichts erreichbar, ändert sich nichts.
    assert_eq!(choose(First, down(500), down(500)), First);
    assert_eq!(choose(Second, down(500), down(500)), Second);
}

#[test]
fn removed_second_server_is_left_at_once() {
    let choice = choose_connection(
        Connection::Second,
        down(500),
        None,
        false,
        SwitchTimes::default(),
    );
    assert_eq!(choice, Connection::First);
}

#[test]
fn everyone_uses_a_running_temporary_server() {
    for current in [Connection::First, Connection::Second, Connection::Temporary] {
        let choice = choose_connection(
            current,
            up(500),
            Some(up(500)),
            true,
            SwitchTimes::default(),
        );
        assert_eq!(choice, Connection::Temporary);
    }
}

#[test]
fn after_the_temporary_server_any_reachable_main_server_is_used() {
    use Connection::{First, Second, Temporary};
    assert_eq!(choose(Temporary, up(1), up(500)), First);
    assert_eq!(choose(Temporary, down(1), up(1)), Second);
    assert_eq!(choose(Temporary, down(1), down(1)), First);
}

#[test]
fn temporary_server_starts_late_and_stops_only_for_a_stable_server() {
    assert!(!should_run(false, down(29), Some(down(500))));
    assert!(!should_run(false, down(500), Some(down(29))));
    assert!(!should_run(false, down(500), Some(up(0))));
    assert!(should_run(false, down(30), None));

    assert!(should_run(true, up(59), Some(down(500))));
    assert!(!should_run(true, up(60), Some(down(500))));
    assert!(!should_run(true, down(500), Some(up(60))));
}

/// Verfolgt je Sekunde, wie lange ein Server schon da oder weg ist.
fn next_contact(contact: Contact, reachable: bool) -> Contact {
    let second = Duration::from_secs(1);
    match (contact, reachable) {
        (Contact::ReachableFor(time), true) => Contact::ReachableFor(time + second),
        (Contact::UnreachableFor(time), false) => Contact::UnreachableFor(time + second),
        (_, true) => up(0),
        (_, false) => down(0),
    }
}

#[test]
fn flapping_connection_causes_no_switching_back_and_forth() {
    // Server 1 ist immer 12 Sekunden weg und 30 Sekunden da.
    let (mut first, mut current, mut switches) = (up(100), Connection::First, 0);
    for second in 0..600 {
        first = next_contact(first, second % 42 >= 12);
        let next = choose(current, first, up(1000));
        switches += u32::from(next != current);
        current = next;
    }
    assert_eq!((current, switches), (Connection::Second, 1));
}

proptest! {
    /// Egal wie wackelig die Leitungen sind: Zwischen zwei Wechseln zurück zu
    /// Server 1 liegen mindestens 10 Sekunden, und wird ein Server dauerhaft
    /// erreichbar, landet das Gerät bei ihm.
    #[test]
    fn devices_settle_after_any_disturbance(
        states in prop::collection::vec(any::<(bool, bool)>(), 0..300),
        first_stays in any::<bool>(),
    ) {
        let (mut first, mut second, mut current) = (up(0), up(0), Connection::First);
        let mut last_switch = None;
        let quiet = std::iter::repeat_n((first_stays, true), 61);
        for (time, (first_up, second_up)) in states.into_iter().chain(quiet).enumerate() {
            first = next_contact(first, first_up);
            second = next_contact(second, second_up);
            let next = choose(current, first, second);
            if next != current {
                prop_assert!(last_switch.is_none_or(|last| time - last >= 10));
                last_switch = Some(time);
            }
            current = next;
        }
        let expected = if first_stays { Connection::First } else { Connection::Second };
        prop_assert_eq!(current, expected);
    }
}

// Vergleich der Listen zweier Server

#[test]
fn servers_notice_who_is_missing_lists() {
    let first = sign(&ServerList::new(server(A)), A);
    let second = sign(&two_servers(), A);
    let promoted = two_servers().promote_second(admin(), B, false).unwrap();
    let third = sign(&promoted, B);
    let all = [first, second, third];

    assert_eq!(compare_lists(&all, &all), ListComparison::Same);
    assert_eq!(compare_lists(&[], &[]), ListComparison::Same);
    assert_eq!(
        compare_lists(&all, &all[..1]),
        ListComparison::TheirsIsOlder(Some(all[0].list.term()))
    );
    assert_eq!(
        compare_lists(&all, &[]),
        ListComparison::TheirsIsOlder(None)
    );
    assert_eq!(
        compare_lists(&all[..2], &all),
        ListComparison::TheirsIsNewer
    );
}

/// Server A ist abgeschnitten. B wird befördert, während ein Admin auf A den
/// Server B durch C ersetzt und danach C befördert.
#[test]
fn different_lists_with_the_same_number_are_a_conflict() {
    let known = sign(&two_servers(), A);
    let promoted_b = two_servers().promote_second(admin(), B, false).unwrap();
    let with_c = two_servers()
        .remove_second(admin(), A)
        .unwrap()
        .connect_second(admin(), A, server(C))
        .unwrap();
    let promoted_c = with_c.promote_second(admin(), C, false).unwrap();
    assert_eq!(promoted_b.term(), promoted_c.term());

    let b = [known.clone(), sign(&promoted_b, B)];
    let c = [known, sign(&with_c, A), sign(&promoted_c, C)];
    let conflict = ListComparison::Conflict(promoted_b.term());
    assert_eq!(compare_lists(&b, &c), conflict);
    assert_eq!(compare_lists(&c, &b), conflict);

    // Eine neuere Liste verdeckt den Widerspruch nicht.
    let later = promoted_c.remove_second(admin(), C).unwrap();
    let c = [&c[..], &[sign(&later, C)]].concat();
    assert_eq!(compare_lists(&b, &c), conflict);
}

// Beobachten und danach wählen

const fn at(seconds: u64) -> Duration {
    Duration::from_secs(seconds)
}

fn watch(current: Connection) -> ServerWatch {
    ServerWatch::new(current, true, at(0), SwitchTimes::default())
}

#[test]
fn watch_switches_after_an_outage_and_later_returns() {
    use Connection::{First, Second};
    let mut watch = watch(First);
    watch.observe(First, true, at(0));
    watch.observe(First, false, at(100));
    // Dass er weg ist, wusste das Gerät schon. Die Zeit zählt weiter.
    watch.observe(First, false, at(105));
    watch.observe(Second, true, at(105));
    assert_eq!(watch.until_switch(at(106)), Some(at(4)));
    assert!(!watch.choose(at(109)));
    assert!(watch.choose(at(110)));
    assert_eq!(
        (watch.current(), watch.until_switch(at(110))),
        (Second, None)
    );

    watch.observe(First, true, at(200));
    watch.observe(First, false, at(259));
    watch.observe(First, true, at(261));
    assert!(!watch.choose(at(320)));
    assert!(watch.choose(at(321)));
    assert_eq!(watch.current(), First);
}

#[test]
fn watch_stays_while_nothing_else_is_reachable() {
    let mut watch = watch(Connection::First);
    assert_eq!(watch.until_switch(at(3)), Some(at(7)));
    assert!(!watch.choose(at(500)));
    assert_eq!(watch.until_switch(at(500)), None);
    assert_eq!(watch.first(at(500)), down(500));
    assert_eq!(watch.second(at(500)), Some(down(500)));

    let mut alone = ServerWatch::new(Connection::First, false, at(0), SwitchTimes::default());
    alone.observe(Connection::Second, true, at(1));
    assert_eq!(alone.second(at(2)), None);
    assert!(!alone.choose(at(500)));
    assert_eq!(alone.until_switch(at(5)), None);
}
