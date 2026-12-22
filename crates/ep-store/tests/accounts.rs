//! Prüft Konten, Einrichtung und Sitzungen mit einer echten Datei.

use std::sync::Arc;

use ep_core::{Account, AccountName, Id, Permission, PermissionSet, WallTime};
use ep_store::{LocalLogin, LoginSource, OidcLogin, Store, TokenHash};
use tempfile::TempDir;
use tokio::sync::Barrier;

const DAY: u64 = 24 * 60 * 60 * 1000;
const TOKEN: TokenHash = [1; 32];
const OTHER_TOKEN: TokenHash = [2; 32];

fn login(id: u128, name: &str) -> LocalLogin {
    LocalLogin {
        id: Id::from_u128(id),
        name: AccountName::new(name).unwrap(),
        password_hash: format!("hash {id}"),
    }
}

fn day(days: u64) -> WallTime {
    WallTime::from_unix_millis(days * DAY)
}

async fn open(directory: &TempDir) -> Store {
    Store::open(directory.path().join("test.db")).await.unwrap()
}

async fn is_signed_in(store: &Store, token: &TokenHash, now: WallTime) -> bool {
    // Verlängert nicht, weil das Ende schon erreicht ist.
    store.session(token, now, now).await.unwrap().is_some()
}

#[tokio::test]
async fn accounts_and_setup_survive_reopening() {
    let directory = TempDir::new().unwrap();
    let (kim, alex) = (login(1, "Kim"), login(2, "Alex"));
    let store = open(&directory).await;
    assert_eq!(store.initial_setup().await.unwrap().local_admin(), None);
    store.complete_setup(&kim).await.unwrap().unwrap();
    assert!(store.create_local_login(&alex).await.unwrap());
    store.close().await;

    let store = open(&directory).await;
    let setup = store.initial_setup().await.unwrap();
    assert_eq!(setup.local_admin(), Some(kim.id));
    for (name, expected) in [("KIM", Some(kim)), ("alex", Some(alex)), ("Eve", None)] {
        let name = AccountName::new(name).unwrap();
        assert!(store.local_login(&name).await.unwrap() == expected);
    }
}

#[tokio::test]
async fn taken_name_changes_nothing() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    assert!(store.create_local_login(&kim).await.unwrap());
    assert!(!store.create_local_login(&login(2, "KIM")).await.unwrap());
    assert!(store.local_login(&kim.name).await.unwrap() == Some(kim));
}

#[tokio::test(flavor = "multi_thread")]
async fn simultaneous_setups_create_exactly_one_admin() {
    const COUNT: u128 = 8;
    let directory = TempDir::new().unwrap();
    let start = Arc::new(Barrier::new(COUNT as usize));
    let mut tasks = Vec::new();
    for id in 1..=COUNT {
        // Eigene Verbindungen, wie bei mehreren gestarteten Servern.
        let (store, start) = (open(&directory).await, start.clone());
        tasks.push(tokio::spawn(async move {
            let admin = login(id, &format!("Admin {id}"));
            start.wait().await;
            let result = store.complete_setup(&admin).await.unwrap();
            result.is_ok().then_some(admin.id)
        }));
    }
    let mut winners = Vec::new();
    for task in tasks {
        winners.extend(task.await.unwrap());
    }
    assert_eq!(winners.len(), 1);

    let store = open(&directory).await;
    let setup = store.initial_setup().await.unwrap();
    assert_eq!(setup.local_admin(), Some(winners[0]));
    // Von den Verlierern bleibt auch kein normales Konto übrig.
    let mut accounts = 0;
    for id in 1..=COUNT {
        let name = AccountName::new(&format!("Admin {id}")).unwrap();
        accounts += usize::from(store.local_login(&name).await.unwrap().is_some());
    }
    assert_eq!(accounts, 1);
}

#[tokio::test]
async fn unused_session_expires_and_used_one_is_extended() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.create_local_login(&kim).await.unwrap();
    for token in [&TOKEN, &OTHER_TOKEN] {
        assert!(
            store
                .start_session(&kim, token, day(0), day(14))
                .await
                .unwrap()
        );
    }

    let owner = store.session(&TOKEN, day(13), day(27)).await.unwrap();
    let owner = owner.unwrap();
    assert_eq!((owner.account.id(), owner.name), (kim.id, kim.name));

    assert!(
        is_signed_in(
            &store,
            &OTHER_TOKEN,
            WallTime::from_unix_millis(14 * DAY - 1)
        )
        .await
    );
    assert!(!is_signed_in(&store, &OTHER_TOKEN, day(14)).await);
    assert!(is_signed_in(&store, &TOKEN, day(26)).await);
    assert!(!is_signed_in(&store, &TOKEN, day(27)).await);
}

#[tokio::test]
async fn ending_a_session_leaves_others_alone() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.create_local_login(&kim).await.unwrap();
    for token in [&TOKEN, &OTHER_TOKEN] {
        store
            .start_session(&kim, token, day(0), day(14))
            .await
            .unwrap();
    }
    store.end_session(&TOKEN).await.unwrap();
    assert!(!is_signed_in(&store, &TOKEN, day(1)).await);
    assert!(is_signed_in(&store, &OTHER_TOKEN, day(1)).await);
}

#[tokio::test]
async fn outdated_password_check_has_no_effect() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let (kim, alex) = (login(1, "Kim"), login(2, "Alex"));
    for login in [&kim, &alex] {
        store.create_local_login(login).await.unwrap();
    }
    store
        .start_session(&kim, &TOKEN, day(0), day(14))
        .await
        .unwrap();
    store
        .start_session(&alex, &OTHER_TOKEN, day(0), day(14))
        .await
        .unwrap();

    // `kim` wurde vor der Änderung geladen, wie bei gleichzeitigen Anfragen.
    assert!(store.change_password(&kim, "neu", &[3; 32]).await.unwrap());
    assert!(!is_signed_in(&store, &TOKEN, day(1)).await);
    assert!(is_signed_in(&store, &OTHER_TOKEN, day(1)).await);

    assert!(
        !store
            .start_session(&kim, &TOKEN, day(0), day(14))
            .await
            .unwrap()
    );
    assert!(!is_signed_in(&store, &TOKEN, day(1)).await);
    assert!(!store.change_password(&kim, "anders", &TOKEN).await.unwrap());
    let stored = store.local_login(&kim.name).await.unwrap().unwrap();
    assert_eq!(stored.password_hash, "neu");
}

#[tokio::test]
async fn reset_password_ends_every_session_of_only_this_account() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let (kim, alex) = (login(1, "Kim"), login(2, "Alex"));
    assert!(store.local_admin().await.unwrap().is_none());
    store.create_local_login(&alex).await.unwrap();
    // Ein normales Konto allein macht noch keinen Admin.
    assert!(store.local_admin().await.unwrap().is_none());
    store.complete_setup(&kim).await.unwrap().unwrap();
    for (login, token) in [(&alex, &TOKEN), (&alex, &OTHER_TOKEN), (&kim, &[3; 32])] {
        store
            .start_session(login, token, day(0), day(14))
            .await
            .unwrap();
    }

    assert!(store.reset_password(alex.id, "neu").await.unwrap());
    assert!(!is_signed_in(&store, &TOKEN, day(1)).await);
    assert!(!is_signed_in(&store, &OTHER_TOKEN, day(1)).await);
    assert!(is_signed_in(&store, &[3; 32], day(1)).await);
    let stored = store.local_login(&alex.name).await.unwrap().unwrap();
    assert_eq!(stored.password_hash, "neu");
    assert!(store.local_admin().await.unwrap() == Some(kim));

    // `alex` wurde vorher geladen, wie bei einer gleichzeitigen Anmeldung mit dem
    // alten Passwort.
    assert!(
        !store
            .start_session(&alex, &TOKEN, day(0), day(14))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn resetting_an_unknown_account_creates_nothing() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.create_local_login(&kim).await.unwrap();
    assert!(!store.reset_password(Id::from_u128(9), "neu").await.unwrap());
    assert!(store.local_login(&kim.name).await.unwrap() == Some(kim));
}

#[tokio::test]
async fn permissions_are_loaded_with_the_session() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.create_local_login(&kim).await.unwrap();
    store
        .start_session(&kim, &TOKEN, day(0), day(1))
        .await
        .unwrap();
    let all: Vec<_> = Permission::ALL.to_vec();
    for permissions in [&all[..], &all[1..2], &[]] {
        let permissions: PermissionSet = permissions.iter().copied().collect();
        let account = Account::new(kim.id, permissions);
        store.save_permissions(account).await.unwrap();
        let owner = store.session(&TOKEN, day(0), day(1)).await.unwrap();
        assert_eq!(owner.unwrap().account, account);
    }
}

fn oidc_login(id: u128, name: &str, admin_role: Option<&str>) -> OidcLogin {
    OidcLogin {
        id: Id::from_u128(id),
        name: AccountName::new(name).unwrap(),
        issuer: "https://login.example.com".to_owned(),
        subject: format!("person {id}"),
        admin_role: admin_role.map(str::to_owned),
    }
}

#[tokio::test]
async fn latest_oidc_login_sets_name_and_role_for_all_sessions() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let mut robin = oidc_login(1, "Robin", Some("admin"));
    store
        .start_oidc_session(&robin, &TOKEN, day(0), day(14))
        .await
        .unwrap();
    robin.name = AccountName::new("Robin Neu").unwrap();
    robin.admin_role = None;
    store
        .start_oidc_session(&robin, &OTHER_TOKEN, day(1), day(15))
        .await
        .unwrap();
    store.close().await;

    let store = open(&directory).await;
    for token in [&TOKEN, &OTHER_TOKEN] {
        let owner = store.session(token, day(2), day(2)).await.unwrap().unwrap();
        assert_eq!((owner.account.id(), &owner.name), (robin.id, &robin.name));
        let issuer = robin.issuer.clone();
        assert_eq!(
            owner.source,
            LoginSource::Oidc {
                issuer,
                admin_role: None
            }
        );
    }
}

#[tokio::test]
async fn oidc_session_is_not_extended() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let robin = oidc_login(1, "Robin", Some("admin"));
    store
        .start_oidc_session(&robin, &TOKEN, day(0), day(14))
        .await
        .unwrap();
    assert!(
        store
            .session(&TOKEN, day(13), day(27))
            .await
            .unwrap()
            .is_some()
    );
    assert!(!is_signed_in(&store, &TOKEN, day(14)).await);
}

#[tokio::test]
async fn oidc_account_does_not_touch_a_local_one_with_the_same_name() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.complete_setup(&kim).await.unwrap().unwrap();
    let other = oidc_login(2, "Kim", None);
    store
        .start_oidc_session(&other, &TOKEN, day(0), day(14))
        .await
        .unwrap();
    assert!(store.local_login(&kim.name).await.unwrap() == Some(kim.clone()));

    // Eine zweite Kennung für dieselbe Person beim Anbieter ist ein Fehler, und es
    // bleibt nichts Halbes zurück.
    let mut twin = other.clone();
    twin.id = Id::from_u128(3);
    let result = store
        .start_oidc_session(&twin, &OTHER_TOKEN, day(0), day(14))
        .await;
    assert!(result.is_err());
    assert!(!is_signed_in(&store, &OTHER_TOKEN, day(1)).await);
}
