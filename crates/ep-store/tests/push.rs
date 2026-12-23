//! Prüft die Browser für Benachrichtigungen bei geschlossener Website mit einer
//! echten Datenbank.

use ep_core::{AccountName, Id, WallTime};
use ep_store::{LocalLogin, Store, TokenHash};
use tempfile::TempDir;

const KIM: Id = Id::from_u128(1);
const PHONE: TokenHash = [1; 32];
const LAPTOP: TokenHash = [2; 32];
const NOW: WallTime = WallTime::from_unix_millis(1_000);
const LATER: WallTime = WallTime::from_unix_millis(9_000);
const ONE: &str = "https://web.push.apple.com/eins";
const TWO: &str = "https://web.push.apple.com/zwei";

async fn with_sessions(directory: &TempDir) -> Store {
    let store = Store::open(directory.path().join("test.db")).await.unwrap();
    let login = LocalLogin {
        id: KIM,
        name: AccountName::new("Kim").unwrap(),
        password_hash: "unbenutzt".to_owned(),
        is_temporary: false,
    };
    store.complete_setup(&login).await.unwrap().unwrap();
    for session in [PHONE, LAPTOP] {
        let started = store.start_session(&login, &session, NOW, LATER).await;
        assert!(started.unwrap());
    }
    store
}

async fn endpoints(store: &Store, now: WallTime) -> Vec<String> {
    let found = store.push_subscriptions(now).await.unwrap();
    let mut found: Vec<String> = found.into_iter().map(|(_, endpoint)| endpoint).collect();
    found.sort();
    found
}

#[tokio::test]
async fn a_subscription_ends_with_the_session() {
    let directory = TempDir::new().unwrap();
    let store = with_sessions(&directory).await;
    assert!(store.subscribe_to_push(&PHONE, ONE).await.unwrap());
    assert!(store.subscribe_to_push(&LAPTOP, TWO).await.unwrap());
    assert_eq!(endpoints(&store, NOW).await, [ONE, TWO]);
    assert_eq!(endpoints(&store, LATER).await, <[&str; 0]>::default());
    // Ohne Anmeldung geht es nicht.
    assert!(
        !store
            .subscribe_to_push(&[3; 32], "https://x")
            .await
            .unwrap()
    );

    store.end_session(&PHONE).await.unwrap();
    assert_eq!(endpoints(&store, NOW).await, [TWO]);
    assert!(
        store.delete_account(KIM, KIM, NOW).await.is_err(),
        "der lokale Admin bleibt"
    );
}

/// Meldet sich im selben Browser jemand anderes an, gilt die Adresse nur noch dort.
#[tokio::test]
async fn an_endpoint_belongs_to_one_session() {
    let directory = TempDir::new().unwrap();
    let store = with_sessions(&directory).await;
    for session in [PHONE, LAPTOP] {
        assert!(store.subscribe_to_push(&session, ONE).await.unwrap());
    }
    let subscriptions = store.push_subscriptions(NOW).await.unwrap();
    assert_eq!(subscriptions, [(LAPTOP, ONE.to_owned())]);
    // Eine neue Adresse ersetzt die alte.
    assert!(store.subscribe_to_push(&LAPTOP, TWO).await.unwrap());
    assert_eq!(endpoints(&store, NOW).await, [TWO]);
    store.forget_push_endpoint(TWO).await.unwrap();
    assert_eq!(store.push_state(&LAPTOP).await.unwrap().endpoint, None);
}

/// Server 2 schickt mit demselben Schlüssel an dieselben Browser weiter.
#[tokio::test]
async fn the_second_server_can_take_over() {
    let directory = TempDir::new().unwrap();
    let store = with_sessions(&directory).await;
    assert_eq!(store.push_secret().await.unwrap(), None);
    assert_eq!(store.own_push_secret(&[7; 9]).await.unwrap(), [7; 9]);
    assert_eq!(store.own_push_secret(&[8; 9]).await.unwrap(), [7; 9]);
    assert!(store.subscribe_to_push(&PHONE, ONE).await.unwrap());

    let second = Store::open(directory.path().join("second.db"))
        .await
        .unwrap();
    for _ in 0..2 {
        let copy = store.server_copy().await.unwrap();
        second.replace_with_copy(&copy.tables).await.unwrap();
    }
    assert_eq!(second.push_secret().await.unwrap(), Some(vec![7; 9]));
    assert_eq!(endpoints(&second, NOW).await, [ONE]);

    store.allow_push(false).await.unwrap();
    assert_eq!(endpoints(&store, NOW).await, <[&str; 0]>::default());
    assert!(!store.subscribe_to_push(&PHONE, ONE).await.unwrap());
    assert!(!store.push_state(&PHONE).await.unwrap().allowed);
}
