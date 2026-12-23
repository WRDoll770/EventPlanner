//! Prüft den Zwischenstand von Server 2 und den Wechsel der Rollen.

use ep_core::{
    Accepted, AccountName, Action, ChangeContent, Entry, Field, Id, Known, MainServer, NotAccepted,
    ObjectRef, Place, PublicKey, ServerList, Signature, SignedServerList, Term, Timestamp, Value,
    WallTime,
};
use ep_store::{InterimAccounts, LocalLogin, Store, StoreError, TokenHash};
use tempfile::TempDir;

const KIM: Id = Id::from_u128(1);
const ALEX: Id = Id::from_u128(2);
const NOW: WallTime = WallTime::from_unix_millis(1_000_000);
const END: WallTime = WallTime::from_unix_millis(2_000_000);
const DEVICE: Id = Id::from_u128(7);

fn token(number: u8) -> TokenHash {
    [number; 32]
}

fn login(id: Id, name: &str, password: &str) -> LocalLogin {
    LocalLogin {
        id,
        name: AccountName::new(name).unwrap(),
        password_hash: password.to_owned(),
        is_temporary: false,
    }
}

/// Zwei gleiche Server mit dem Admin Kim und dem Konto Alex.
async fn servers(directory: &TempDir) -> (Store, Store) {
    let one = Store::open(directory.path().join("one.db")).await.unwrap();
    let kim = login(KIM, "Kim", "K");
    one.complete_setup(&kim).await.unwrap().unwrap();
    let alex = login(ALEX, "Alex", "A");
    assert!(one.create_local_login(&alex).await.unwrap());
    for (number, login) in [(1, &kim), (2, &alex), (3, &alex)] {
        assert!(
            one.start_session(login, &token(number), NOW, END)
                .await
                .unwrap()
        );
    }
    let folder = directory.path().join("two");
    std::fs::create_dir(&folder).unwrap();
    let two = Store::open(folder.join("two.db")).await.unwrap();
    let copy = one.server_copy().await.unwrap();
    two.replace_with_copy(&copy.tables).await.unwrap();
    (one, two)
}

async fn is_signed_in(store: &Store, number: u8) -> bool {
    let owner = store.session(&token(number), NOW, NOW).await.unwrap();
    owner.is_some()
}

fn entry(number: u128) -> Entry {
    Entry::Change(ChangeContent {
        id: Id::from_u128(number),
        timestamp: Timestamp::from_parts(NOW, number as u32, DEVICE),
        author: ALEX,
        object: ObjectRef {
            project: Id::from_u128(10),
            object: Id::from_u128(11),
        },
        action: Action::Set {
            field: Field::new("title"),
            value: Value::Integer(number as i64),
        },
        seen: Default::default(),
        seen_decisions: Default::default(),
    })
}

async fn accept(store: &Store, number: u128, term: Term) -> Result<u64, StoreError> {
    let judge = |entry: Entry, _: Known<'_>| {
        Ok::<_, NotAccepted>(Accepted {
            written_at: entry.timestamp(),
            entry,
            may_resolve: false,
        })
    };
    let sign = |_: &Accepted, _: &Signature, place: Place| {
        Signature::from_bytes(place.number.to_be_bytes())
    };
    let signed = [(entry(number), Signature::from_bytes([1]))];
    let outcome = store
        .accept(&signed, term, &judge, &|_| false, &sign)
        .await?;
    Ok(outcome[0].as_ref().unwrap().place.number)
}

#[tokio::test]
async fn interim_data_stays_apart_and_survives_a_restart() {
    let directory = TempDir::new().unwrap();
    let (_, two) = servers(&directory).await;
    two.remember_device(DEVICE, &[7; 32]).await.unwrap();
    accept(&two, 1, Term::default()).await.unwrap();
    assert_eq!(two.interim_start().await.unwrap(), None);
    assert!(two.open_interim().await.unwrap().is_none());
    // Der Rest eines Versuchs, bei dem der Strom ausfiel.
    let partial = two.interim_path().with_extension("partial");
    std::fs::write(&partial, "kaputt").unwrap();

    let interim = two.begin_interim().await.unwrap();
    assert!(!partial.exists());
    assert_eq!(accept(&interim, 2, Term::default()).await.unwrap(), 2);
    assert_eq!(accept(&interim, 3, Term::default()).await.unwrap(), 3);
    assert_eq!(two.last_number().await.unwrap(), 1);

    interim.close().await;
    let interim = two.open_interim().await.unwrap().unwrap();
    assert_eq!(interim.interim_start().await.unwrap(), Some(1));
    let entries = interim.interim_entries(1, 10).await.unwrap();
    let found: Vec<_> = entries
        .iter()
        .map(|(confirmation, key)| (confirmation.accepted.original(), *key))
        .collect();
    assert_eq!(found, [(entry(2), [7; 32]), (entry(3), [7; 32])]);
    assert_eq!(interim.interim_entries(1, 1).await.unwrap().len(), 1);

    interim.close().await;
    two.delete_interim().unwrap();
    assert!(two.open_interim().await.unwrap().is_none());
}

#[tokio::test]
async fn sessions_and_blocks_reach_the_first_server() {
    let directory = TempDir::new().unwrap();
    let (one, two) = servers(&directory).await;
    let interim = two.begin_interim().await.unwrap();
    let nothing = InterimAccounts::default();
    assert_eq!(interim.interim_accounts(NOW).await.unwrap(), nothing);

    // Kim meldet sich neu an und das alte Gerät ab.
    let kim = login(KIM, "Kim", "K");
    let later = WallTime::from_unix_millis(9_000_000);
    let started = interim.start_session(&kim, &token(4), NOW, later).await;
    assert!(started.unwrap());
    interim.end_session(&token(1)).await.unwrap();
    // Eine Sitzung verlängert sich höchstens einmal am Tag.
    let far = WallTime::from_unix_millis(500_000_000);
    interim.session(&token(2), NOW, far).await.unwrap();
    let accounts = interim.interim_accounts(NOW).await.unwrap();
    assert_eq!(accounts.extended, [(token(2), far)]);
    assert_eq!(accounts.ended, [token(1)]);

    // Zweimal, weil die Verbindung dazwischen abbrechen kann.
    for _ in 0..2 {
        one.take_interim_accounts(&accounts, Term::default(), NOW)
            .await
            .unwrap();
        let mut signed_in = Vec::new();
        for number in 1..=4 {
            signed_in.push(is_signed_in(&one, number).await);
        }
        assert_eq!(signed_in, [false, true, true, true]);
    }

    interim.set_blocked(ALEX, true).await.unwrap();
    let accounts = interim.interim_accounts(NOW).await.unwrap();
    assert_eq!(accounts.blocked, [ALEX]);
    one.take_interim_accounts(&accounts, Term::default(), NOW)
        .await
        .unwrap();
    assert!(one.is_blocked(ALEX).await.unwrap());
    assert!(!is_signed_in(&one, 2).await && !is_signed_in(&one, 3).await);
    assert!(is_signed_in(&one, 4).await);
}

/// Server 1 kann inzwischen anderes beschlossen haben.
#[tokio::test]
async fn first_server_starts_no_session_against_its_own_rules() {
    let directory = TempDir::new().unwrap();
    let (one, two) = servers(&directory).await;
    let interim = two.begin_interim().await.unwrap();
    let alex = login(ALEX, "Alex", "A");
    let kim = login(KIM, "Kim", "K");
    for (login, number) in [(&alex, 4), (&kim, 5)] {
        let started = interim.start_session(login, &token(number), NOW, END).await;
        assert!(started.unwrap());
    }
    let mut accounts = interim.interim_accounts(NOW).await.unwrap();
    assert_eq!(accounts.started.len(), 2);

    // Neues Passwort: Wer das alte kennt, kommt nicht mehr hinein.
    assert!(one.change_password(&alex, "neu", &token(2)).await.unwrap());
    // Eine Sperre des lokalen Admins gibt es nicht, egal wer sie schickt.
    accounts.blocked = vec![KIM];
    one.take_interim_accounts(&accounts, Term::default(), NOW)
        .await
        .unwrap();
    assert!(!is_signed_in(&one, 4).await);
    assert!(!one.is_blocked(KIM).await.unwrap());
    assert!(is_signed_in(&one, 1).await && is_signed_in(&one, 5).await);

    let blocked = login(ALEX, "Alex", "neu");
    one.set_blocked(ALEX, true).await.unwrap();
    assert!(two.set_blocked(ALEX, false).await.unwrap());
    let mut again = accounts.clone();
    again.blocked.clear();
    again.started.retain(|session| session.account == ALEX);
    again.started[0].password = ep_store::ContentHash::of(blocked.password_hash.as_bytes());
    one.take_interim_accounts(&again, Term::default(), NOW)
        .await
        .unwrap();
    assert!(!is_signed_in(&one, 4).await);
}

fn list(revision: u32, first: u8, second: u8) -> SignedServerList {
    let server = |number: u8| MainServer {
        key: PublicKey([number; 32]),
        address: format!("https://s{number}.example.com"),
    };
    let term = Term {
        promotions: 0,
        revision,
    };
    SignedServerList {
        list: ServerList::from_parts(term, server(first), Some(server(second))).unwrap(),
        signer: PublicKey([first; 32]),
        signature: Signature::from_bytes([revision as u8]),
    }
}

#[tokio::test]
async fn roles_change_only_while_the_copy_is_complete() {
    let directory = TempDir::new().unwrap();
    let (one, _) = servers(&directory).await;
    let (old, new) = (list(1, 1, 2), list(2, 2, 1));
    let known = old.list.term();
    assert!(one.add_server_lists(None, &[old]).await.unwrap());
    accept(&one, 1, known).await.unwrap();
    let (stored, rows) = one.copy_position().await.unwrap();
    assert_eq!(stored, 1);

    let mut other = known;
    other.revision += 5;
    for (known, stored, rows) in [
        (known, stored - 1, rows),
        (known, stored, rows - 1),
        (other, stored, rows),
    ] {
        assert!(!one.hand_over(known, stored, rows, &new).await.unwrap());
    }
    assert!(one.hand_over(known, stored, rows, &new).await.unwrap());

    // Die Anfrage kam noch vor dem Wechsel an.
    let late = accept(&one, 2, known).await;
    assert!(matches!(late, Err(StoreError::RolesChanged)));
    let sign = |_: &Accepted, _: &Signature, _: Place| Signature::from_bytes([1]);
    let late = one.readmit(&[], known, &|_| false, &sign).await;
    assert!(matches!(late, Err(StoreError::RolesChanged)));
    assert_eq!(one.last_number().await.unwrap(), 1);
}
