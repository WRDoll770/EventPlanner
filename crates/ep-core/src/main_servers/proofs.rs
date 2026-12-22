//! Beweise für `cargo kani -p ep-core`. `kani::any()` steht für jeden möglichen Wert.
//!
//! Die Listen sind beliebig, darum gelten die Beweise auch nach jeder Folge von
//! Änderungen. Adressen sind hier leer oder ein Zeichen lang, sie beeinflussen
//! die Rollen nicht.

use super::*;
use crate::{Account, Id, InitialSetup, KeycloakAdminRole, PermissionSet, Person, Signature};

const LIST: &str = "Schlüssel sind verschieden";

fn server(key: PublicKey, address: &str) -> MainServer {
    MainServer {
        key,
        address: address.to_owned(),
    }
}

/// Jede Liste mit zwei Hauptservern.
fn any_list() -> ServerList {
    let (first, second): (PublicKey, PublicKey) = (kani::any(), kani::any());
    kani::assume(first != second);
    ServerList::from_parts(kani::any(), server(first, ""), Some(server(second, "b"))).expect(LIST)
}

fn person(admin: bool) -> Person {
    let account = Account::new(Id::from_u128(1), PermissionSet::EMPTY);
    let role = KeycloakAdminRole::from_verified_token(&["admin"], "admin");
    if admin {
        Person::from_keycloak_login(account, role)
    } else {
        Person::from_local_login(account, &InitialSetup::open())
    }
}

/// Server 2 bestätigt nie endgültig, und zwei Server tun es nie zugleich.
#[kani::proof]
#[kani::unwind(33)]
fn only_the_first_server_confirms_finally() {
    let list = any_list();
    let server: PublicKey = kani::any();
    let handling = list.handling(server, kani::any());
    kani::cover!(
        handling == Some(Handling::Forward),
        "Server 2 leitet weiter"
    );
    kani::cover!(
        handling == Some(Handling::ConfirmProvisionally),
        "Server 2 springt ein"
    );

    assert!((handling == Some(Handling::ConfirmFinally)) == (server == list.first().key));
    assert!(
        list.role_of(server) != Some(Role::Second) || handling != Some(Handling::ConfirmFinally)
    );
}

/// Ohne Beförderung kommt Server 2 auf seinem eigenen Server an keine Liste,
/// die ihn zu Server 1 macht. Auch ein Admin kann das dort nicht anders.
#[kani::proof]
#[kani::unwind(33)]
fn second_server_changes_roles_only_by_promotion() {
    let list = any_list();
    let own = list.second().expect(LIST).key;
    let actor = person(kani::any());
    let result = match kani::any::<u8>() % 3 {
        0 => list.swap(actor, own, kani::any()),
        1 => list.remove_second(actor, own),
        _ => list.connect_second(actor, own, server(kani::any(), "c")),
    };
    assert!(result.is_err());
}

/// Eine Beförderung schlägt jede Liste, die der alte Server 1 allein erzeugt.
#[kani::proof]
#[kani::unwind(33)]
fn promotion_outranks_every_change_without_promotion() {
    let list = any_list();
    let own = list.second().expect(LIST).key;
    let promoted = list.promote_second(person(true), own, false);
    kani::cover!(promoted.is_ok(), "die Beförderung gelingt");
    if let Ok(promoted) = promoted {
        let other = Term {
            promotions: list.term().promotions,
            revision: kani::any(),
        };
        assert!(promoted.term() > other);
        assert!(promoted.first().key == own);
    }
}

/// Übernommen wird nur eine neuere Liste mit gültiger Unterschrift eines
/// bekannten Servers.
#[kani::proof]
#[kani::unwind(36)]
fn only_newer_lists_from_known_servers_are_accepted() {
    let known = any_list();
    let list = any_list();
    let term = list.term();
    let signer: PublicKey = kani::any();
    let valid: bool = kani::any();
    let received = SignedServerList {
        list,
        signer,
        signature: Signature::from_bytes(Vec::new()),
    };
    let result = known.accept(received, |_, _, _| valid);
    kani::cover!(result.is_ok(), "eine Liste wird übernommen");
    if result.is_ok() {
        assert!(term > known.term());
        assert!(known.role_of(signer).is_some());
        assert!(valid);
    }
}

/// Wer kein Admin ist, ändert keine Rollen.
#[kani::proof]
#[kani::unwind(33)]
fn only_admins_change_roles() {
    let list = any_list();
    let on: PublicKey = kani::any();
    let actor = person(false);
    let result = match kani::any::<u8>() % 4 {
        0 => list.swap(actor, on, kani::any()),
        1 => list.remove_second(actor, on),
        2 => list.promote_second(actor, on, kani::any()),
        _ => list.connect_second(actor, on, server(kani::any(), "c")),
    };
    assert!(result == Err(RoleChangeError::NotAdmin));
}
