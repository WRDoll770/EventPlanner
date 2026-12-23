//! Prüft Konten, Einrichtung und Sitzungen mit einer echten Datei.

use std::sync::Arc;

use ep_core::{Account, AccountName, Id, Permission, PermissionSet, Person, WallTime};
use ep_store::{
    AppPassword, LocalLogin, LoginSource, OidcLogin, OidcSettings, OidcTrial, RefreshToken,
    SavedOidcSettings, Store, TokenHash,
};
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
        is_temporary: false,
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

    assert!(store.reset_password(alex.id, "neu", false).await.unwrap());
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
async fn only_an_own_password_ends_the_temporary_one() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let alex = LocalLogin {
        is_temporary: true,
        ..login(2, "Alex")
    };
    assert!(store.create_local_login(&alex).await.unwrap());
    let started = store.start_session(&alex, &TOKEN, day(0), day(14)).await;
    assert!(started.unwrap());
    let needs_new = async || {
        let owner = store.session(&TOKEN, day(1), day(1)).await.unwrap();
        owner.unwrap().needs_new_password
    };
    assert!(needs_new().await);

    // Der Hash passt nicht mehr, also ändert sich nichts.
    let outdated = login(2, "Alex");
    let outdated = LocalLogin {
        password_hash: "alt".to_owned(),
        ..outdated
    };
    let changed = store.change_password(&outdated, "neu", &TOKEN).await;
    assert!(!changed.unwrap());
    assert!(needs_new().await);

    let changed = store.change_password(&alex, "neu", &TOKEN).await;
    assert!(changed.unwrap());
    assert!(!needs_new().await);
}

#[tokio::test]
async fn resetting_an_unknown_account_creates_nothing() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.create_local_login(&kim).await.unwrap();
    assert!(
        !store
            .reset_password(Id::from_u128(9), "neu", false)
            .await
            .unwrap()
    );
    assert!(store.local_login(&kim.name).await.unwrap() == Some(kim));
}

fn oidc_login(id: u128, name: &str, admin_role: Option<&str>) -> OidcLogin {
    OidcLogin {
        id: Id::from_u128(id),
        name: AccountName::new(name).unwrap(),
        issuer: "https://login.example.com".to_owned(),
        subject: format!("person {id}"),
        access_role: Some("planner".to_owned()),
        admin_role: admin_role.map(str::to_owned),
    }
}

#[tokio::test]
async fn deleted_person_returns_from_the_provider_without_permissions() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    store.complete_setup(&kim).await.unwrap().unwrap();
    let setup = store.initial_setup().await.unwrap();
    let admin = Person::from_local_login(Account::new(kim.id, PermissionSet::EMPTY), &setup);
    let robin = oidc_login(2, "Robin", None);
    let sign_in = async |token| {
        let started = store.start_oidc_session(&robin, token, None, day(0), day(14));
        started.await.unwrap();
    };
    sign_in(&TOKEN).await;
    let edit = Permission::EditProjects;
    let changed = store.change_permission(admin, robin.id, edit, true, day(0));
    assert_eq!(changed.await.unwrap(), Ok(true));

    assert!(
        store
            .delete_account(admin.account().id(), robin.id, day(0))
            .await
            .unwrap()
    );
    assert!(!is_signed_in(&store, &TOKEN, day(1)).await);
    assert_eq!(store.accounts().await.unwrap().len(), 1);

    sign_in(&OTHER_TOKEN).await;
    assert!(is_signed_in(&store, &OTHER_TOKEN, day(1)).await);
    let accounts = store.accounts().await.unwrap();
    assert_eq!(accounts.len(), 2);
    assert_eq!(accounts[1].account.permissions(), PermissionSet::EMPTY);
}

#[tokio::test]
async fn latest_oidc_login_sets_name_and_role_for_all_sessions() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let mut robin = oidc_login(1, "Robin", Some("admin"));
    store
        .start_oidc_session(&robin, &TOKEN, None, day(0), day(14))
        .await
        .unwrap();
    robin.name = AccountName::new("Robin Neu").unwrap();
    robin.admin_role = None;
    store
        .start_oidc_session(&robin, &OTHER_TOKEN, None, day(1), day(15))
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
                access_role: Some("planner".to_owned()),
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
        .start_oidc_session(&robin, &TOKEN, None, day(0), day(14))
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
        .start_oidc_session(&other, &TOKEN, None, day(0), day(14))
        .await
        .unwrap();
    assert!(store.local_login(&kim.name).await.unwrap() == Some(kim.clone()));

    // Eine zweite Kennung für dieselbe Person beim Anbieter ist ein Fehler, und es
    // bleibt nichts Halbes zurück.
    let mut twin = other.clone();
    twin.id = Id::from_u128(3);
    let result = store
        .start_oidc_session(&twin, &OTHER_TOKEN, None, day(0), day(14))
        .await;
    assert!(result.is_err());
    assert!(!is_signed_in(&store, &OTHER_TOKEN, day(1)).await);
}

fn refresh_token(text: &str) -> RefreshToken {
    RefreshToken(text.to_owned())
}

/// Meldet dieses Konto mit einem Token zum Nachfragen an.
async fn start_with_token(store: &Store, login: &OidcLogin, session: u8, token: &str, now: u64) {
    let token = refresh_token(token);
    store
        .start_oidc_session(login, &[session; 32], Some(&token), day(now), day(now + 14))
        .await
        .unwrap();
}

/// Kennungen der fälligen Konten, wenn alles bis zum Vortag geprüft sein muss.
async fn due(store: &Store, issuer: &str, now: u64) -> Vec<Id> {
    store
        .due_oidc_accounts(issuer, day(now - 1), day(now))
        .await
        .unwrap()
}

#[tokio::test]
async fn each_account_is_due_once_and_only_with_a_usable_session() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let [robin, sam, without, expired] =
        [1, 2, 3, 4].map(|id| oidc_login(id, &format!("Person {id}"), None));
    start_with_token(&store, &sam, 1, "sam", 21).await;
    start_with_token(&store, &robin, 2, "robin 1", 20).await;
    start_with_token(&store, &robin, 3, "robin 2", 20).await;
    store
        .start_oidc_session(&without, &[4; 32], None, day(20), day(34))
        .await
        .unwrap();
    start_with_token(&store, &expired, 5, "alt", 1).await;

    let issuer = robin.issuer.as_str();
    assert_eq!(due(&store, issuer, 20).await, [sam.id], "Uhr verstellt");
    assert_eq!(due(&store, issuer, 21).await, [robin.id]);
    assert_eq!(due(&store, issuer, 22).await, [robin.id, sam.id]);
    // Ein anderer Anbieter darf diese Token nie bekommen.
    assert!(
        due(&store, "https://other.example.com", 22)
            .await
            .is_empty()
    );
    assert!(store.oidc_check(expired.id).await.unwrap().is_none());
    assert!(store.oidc_check(without.id).await.unwrap().is_none());
}

#[tokio::test]
async fn confirmation_applies_to_all_sessions_but_not_over_a_newer_login() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let admin = oidc_login(1, "Robin", Some("admin"));
    start_with_token(&store, &admin, 1, "alt", 0).await;
    let role = async || {
        let owner = store.session(&[1; 32], day(3), day(3)).await.unwrap();
        match owner.unwrap().source {
            LoginSource::Oidc { admin_role, .. } => admin_role,
            LoginSource::Local => panic!("kein lokales Konto"),
        }
    };

    let check = store.oidc_check(admin.id).await.unwrap().unwrap();
    assert!(check.refresh_token == refresh_token("alt"));
    let mut revoked = admin.clone();
    revoked.admin_role = None;
    store
        .confirm_oidc_login(&check, &revoked, Some(&refresh_token("neu")), day(1))
        .await
        .unwrap();
    assert_eq!(role().await, None);
    assert!(due(&store, &admin.issuer, 1).await.is_empty());

    // Während dieser Nachfrage meldet sich die Person neu an, ohne die Rolle.
    let check = store.oidc_check(admin.id).await.unwrap().unwrap();
    assert!(check.refresh_token == refresh_token("neu"));
    start_with_token(&store, &revoked, 2, "zweites", 2).await;
    store
        .confirm_oidc_login(&check, &admin, Some(&refresh_token("neuer")), day(3))
        .await
        .unwrap();
    assert_eq!(role().await, None);
    // Das ersetzte Token gilt trotzdem weiter.
    store.end_session(&[2; 32]).await.unwrap();
    let check = store.oidc_check(admin.id).await.unwrap().unwrap();
    assert!(check.refresh_token == refresh_token("neuer"));
}

#[tokio::test]
async fn sessions_end_one_by_one_until_no_token_is_left() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let (robin, sam) = (oidc_login(1, "Robin", None), oidc_login(2, "Sam", None));
    start_with_token(&store, &robin, 1, "eins", 0).await;
    start_with_token(&store, &robin, 2, "zwei", 1).await;
    start_with_token(&store, &sam, 3, "sam", 0).await;
    store
        .start_oidc_session(&robin, &[4; 32], None, day(1), day(15))
        .await
        .unwrap();
    let signed_in = async || {
        let mut found = Vec::new();
        for session in 1..=4 {
            if is_signed_in(&store, &[session; 32], day(2)).await {
                found.push(session);
            }
        }
        found
    };

    for remaining in [vec![1, 3, 4], vec![3]] {
        let check = store.oidc_check(robin.id).await.unwrap().unwrap();
        store.reject_oidc_session(&check).await.unwrap();
        assert_eq!(signed_in().await, remaining);
    }
    assert!(store.oidc_check(robin.id).await.unwrap().is_none());
}

#[tokio::test]
async fn signing_out_removes_the_token_from_the_file() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let robin = oidc_login(1, "Robin", None);
    let secret = "geheim-dauer-token";
    start_with_token(&store, &robin, 1, secret, 0).await;
    let is_on_disk = || {
        std::fs::read_dir(directory.path()).unwrap().any(|file| {
            let bytes = std::fs::read(file.unwrap().path()).unwrap();
            bytes
                .windows(secret.len())
                .any(|part| part == secret.as_bytes())
        })
    };
    store.close().await;
    // Sonst prüfte der Test nichts.
    assert!(is_on_disk());

    let store = open(&directory).await;
    let check = store.oidc_check(robin.id).await.unwrap().unwrap();
    store.end_session(&[1; 32]).await.unwrap();
    // Eine Nachfrage, die gerade lief, bringt es nicht zurück.
    store
        .confirm_oidc_login(&check, &robin, Some(&refresh_token(secret)), day(1))
        .await
        .unwrap();
    store.close().await;
    assert!(!is_on_disk());
}

fn settings(issuer: &str) -> OidcSettings {
    OidcSettings {
        issuer: issuer.to_owned(),
        client_id: "event-planner".to_owned(),
        encrypted_client_secret: Some(vec![0, 1, 255]),
        redirect_urls: vec![
            "https://a.example.com".into(),
            "https://b.example.com".into(),
        ],
        access_role: Some("planner".to_owned()),
        admin_role: None,
        roles_claim: "groups".to_owned(),
    }
}

#[tokio::test]
async fn oidc_settings_are_replaced_and_survive_reopening() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    assert_eq!(
        store.oidc_settings().await.unwrap(),
        SavedOidcSettings::default()
    );
    let trial = OidcTrial {
        name: "robin".to_owned(),
        has_admin_role: true,
    };
    let both = SavedOidcSettings {
        active: Some(settings("https://a.example.com")),
        draft: Some((settings("https://b.example.com"), Some(trial))),
    };
    let only_draft = SavedOidcSettings {
        active: None,
        draft: Some((settings("https://c.example.com"), None)),
    };
    let mut store = store;
    for saved in [both, only_draft] {
        store.save_oidc_settings(&saved, false).await.unwrap();
        store.close().await;
        store = open(&directory).await;
        assert_eq!(store.oidc_settings().await.unwrap(), saved);
    }
}

#[tokio::test]
async fn only_oidc_sessions_end_with_the_settings() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    assert!(store.create_local_login(&kim).await.unwrap());
    let end = day(14);
    assert!(
        store
            .start_session(&kim, &TOKEN, day(0), end)
            .await
            .unwrap()
    );
    let robin = oidc_login(2, "robin", None);
    store
        .start_oidc_session(&robin, &OTHER_TOKEN, None, day(0), end)
        .await
        .unwrap();
    for (end_sessions, is_robin_signed_in) in [(false, true), (true, false)] {
        store
            .save_oidc_settings(&SavedOidcSettings::default(), end_sessions)
            .await
            .unwrap();
        assert!(is_signed_in(&store, &TOKEN, day(1)).await);
        assert_eq!(
            is_signed_in(&store, &OTHER_TOKEN, day(1)).await,
            is_robin_signed_in
        );
    }
}

#[tokio::test]
async fn ending_oidc_access_touches_only_this_account() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let kim = login(1, "Kim");
    assert!(store.create_local_login(&kim).await.unwrap());
    let started = store.start_session(&kim, &TOKEN, day(0), day(14));
    assert!(started.await.unwrap());
    let (robin, sam) = (oidc_login(2, "robin", None), oidc_login(3, "sam", None));
    start_with_token(&store, &robin, 11, "robin 1", 1).await;
    start_with_token(&store, &robin, 12, "robin 2", 1).await;
    start_with_token(&store, &sam, 13, "sam", 1).await;

    // Lokale und unbekannte Konten betrifft das nie.
    for account in [robin.id, kim.id, Id::from_u128(9)] {
        store.end_oidc_access(account).await.unwrap();
    }
    for (token, expected) in [
        (&TOKEN, true),
        (&[11; 32], false),
        (&[12; 32], false),
        (&[13; 32], true),
    ] {
        assert_eq!(is_signed_in(&store, token, day(2)).await, expected);
    }
    // Das Konto bleibt, nur ohne gemerkte Rollen.
    let accounts = store.accounts().await.unwrap();
    let left = accounts.iter().find(|one| one.account.id() == robin.id);
    assert_eq!(
        left.unwrap().source,
        LoginSource::Oidc {
            issuer: robin.issuer,
            access_role: None,
            admin_role: None,
        }
    );
}

#[tokio::test]
async fn app_passwords_belong_to_one_account_and_are_revoked_one_by_one() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let (kim, alex) = (login(1, "Kim"), login(2, "Alex"));
    for login in [&kim, &alex] {
        assert!(store.create_local_login(login).await.unwrap());
    }
    let password = |user: &str, created_at| AppPassword {
        user_name: user.to_owned(),
        label: "Handy".to_owned(),
        created_at,
    };
    let (old, new) = (password("b", day(1)), password("a", day(2)));
    for (password, hash) in [(&new, &OTHER_TOKEN), (&old, &TOKEN)] {
        store
            .create_app_password(kim.id, password, hash)
            .await
            .unwrap();
    }
    // Ein Name gehört nie zwei Zugängen.
    let taken = store.create_app_password(alex.id, &old, &OTHER_TOKEN).await;
    assert!(taken.is_err());
    store.close().await;

    let store = open(&directory).await;
    assert_eq!(
        store.app_passwords(kim.id).await.unwrap(),
        [old.clone(), new]
    );
    assert_eq!(store.app_passwords(alex.id).await.unwrap(), []);
    let owner = store
        .app_password_owner("b", day(0))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (owner.account, owner.name, owner.password_hash),
        (kim.id, kim.name, TOKEN)
    );

    assert!(!store.revoke_app_password(alex.id, "b").await.unwrap());
    assert!(store.revoke_app_password(kim.id, "b").await.unwrap());
    assert!(!store.revoke_app_password(kim.id, "b").await.unwrap());
    assert!(
        store
            .app_password_owner("b", day(0))
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        store
            .app_password_owner("a", day(0))
            .await
            .unwrap()
            .is_some()
    );

    // Eine Sperre schließt auch den Kalender, und das Entsperren öffnet ihn wieder.
    for blocked in [true, false] {
        assert!(store.set_blocked(kim.id, blocked).await.unwrap());
        let owner = store.app_password_owner("a", day(0)).await.unwrap();
        assert_eq!(owner.is_none(), blocked);
    }
}

#[tokio::test]
async fn calendar_link_is_replaced_removed_and_blocked_with_its_account() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let (kim, alex) = (login(1, "Kim"), login(2, "Alex"));
    for login in [&kim, &alex] {
        assert!(store.create_local_login(login).await.unwrap());
    }
    let owner = async |token: &TokenHash| {
        let owner = store.calendar_link_owner(token, day(0)).await.unwrap();
        owner.map(|owner| owner.account)
    };
    let (first, second, other) = ([1; 32], [2; 32], [3; 32]);
    store
        .set_calendar_link(kim.id, &first, day(1))
        .await
        .unwrap();
    store
        .set_calendar_link(alex.id, &other, day(1))
        .await
        .unwrap();
    // Ein Geheimnis gehört nie zwei Konten.
    let taken = store.set_calendar_link(alex.id, &first, day(1)).await;
    assert!(taken.is_err());
    assert_eq!(owner(&first).await, Some(kim.id));

    store
        .set_calendar_link(kim.id, &second, day(2))
        .await
        .unwrap();
    assert_eq!(owner(&first).await, None);
    assert_eq!(owner(&second).await, Some(kim.id));
    assert_eq!(store.calendar_link(kim.id).await.unwrap(), Some(day(2)));

    for blocked in [true, false] {
        assert!(store.set_blocked(kim.id, blocked).await.unwrap());
        assert_eq!(owner(&second).await.is_none(), blocked);
    }
    // Auch noch einmal, wenn es schon keinen mehr gibt.
    for _ in 0..2 {
        store.remove_calendar_link(kim.id).await.unwrap();
        assert_eq!(owner(&second).await, None);
    }
    assert_eq!(store.calendar_link(kim.id).await.unwrap(), None);
    assert_eq!(owner(&other).await, Some(alex.id));
}

#[tokio::test]
async fn calendar_link_needs_a_recent_confirmation_and_keeps_the_token() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let robin = oidc_login(1, "Robin", None);
    start_with_token(&store, &robin, 1, "erstes", 0).await;
    store
        .set_calendar_link(robin.id, &[9; 32], day(0))
        .await
        .unwrap();
    let owner = store.calendar_link_owner(&[9; 32], day(0)).await;
    assert!(owner.unwrap().is_none(), "zuletzt an Tag 0 bestätigt");
    // Eine Bestätigung zählt wie eine Anmeldung, und die abgelaufene Sitzung bleibt
    // zum Nachfragen stehen.
    let issuer = robin.issuer.as_str();
    assert_eq!(due(&store, issuer, 20).await, [robin.id]);
    let check = store.oidc_check(robin.id).await.unwrap().unwrap();
    store
        .confirm_oidc_login(&check, &robin, None, day(20))
        .await
        .unwrap();
    for (confirmed_after, is_open) in [(19, true), (20, false)] {
        let owner = store.calendar_link_owner(&[9; 32], day(confirmed_after));
        assert_eq!(owner.await.unwrap().is_some(), is_open);
    }

    store.remove_calendar_link(robin.id).await.unwrap();
    assert!(due(&store, issuer, 40).await.is_empty());
}

async fn add_app_password(store: &Store, account: Id) {
    let password = AppPassword {
        user_name: "kalender".to_owned(),
        label: "Handy".to_owned(),
        created_at: day(0),
    };
    store
        .create_app_password(account, &password, &[9; 32])
        .await
        .unwrap();
}

/// Ob das App-Passwort gilt, wenn eine Bestätigung 14 Tage reicht.
async fn has_calendar(store: &Store, now: u64) -> bool {
    let confirmed_after = day(now.saturating_sub(14));
    let owner = store.app_password_owner("kalender", confirmed_after).await;
    owner.unwrap().is_some()
}

#[tokio::test]
async fn token_outlives_its_session_only_for_app_passwords() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let robin = oidc_login(1, "Robin", None);
    let issuer = robin.issuer.as_str();
    start_with_token(&store, &robin, 1, "erstes", 0).await;
    add_app_password(&store, robin.id).await;
    start_with_token(&store, &robin, 2, "zweites", 1).await;
    let token = async || {
        let check = store.oidc_check(robin.id).await.unwrap();
        check.map(|check| check.refresh_token.0)
    };

    // Beide Sitzungen sind abgelaufen, das neueste Token bleibt.
    assert_eq!(due(&store, issuer, 20).await, [robin.id]);
    assert_eq!(token().await.as_deref(), Some("zweites"));
    for session in [1, 2] {
        assert!(!is_signed_in(&store, &[session; 32], day(20)).await);
    }
    let check = store.oidc_check(robin.id).await.unwrap().unwrap();
    store
        .confirm_oidc_login(&check, &robin, Some(&refresh_token("ersatz")), day(20))
        .await
        .unwrap();
    assert_eq!(token().await.as_deref(), Some("ersatz"));

    // Eine neue Anmeldung löst es ab, auch wenn sie gleich wieder endet.
    start_with_token(&store, &robin, 3, "drittes", 21).await;
    assert_eq!(due(&store, issuer, 22).await, [robin.id]);
    store.end_session(&[3; 32]).await.unwrap();
    assert!(!is_signed_in(&store, &[3; 32], day(0)).await);
    assert_eq!(token().await.as_deref(), Some("drittes"));

    assert!(
        store
            .revoke_app_password(robin.id, "kalender")
            .await
            .unwrap()
    );
    assert!(due(&store, issuer, 23).await.is_empty());
    assert_eq!(token().await, None);
}

#[tokio::test]
async fn app_password_needs_a_recent_confirmation() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let robin = oidc_login(1, "Robin", None);
    // Ohne Token kann der Server nie nachfragen.
    store
        .start_oidc_session(&robin, &TOKEN, None, day(1), day(15))
        .await
        .unwrap();
    add_app_password(&store, robin.id).await;
    assert!(has_calendar(&store, 14).await);
    assert!(!has_calendar(&store, 15).await);

    // Eine Bestätigung zählt wie eine Anmeldung.
    start_with_token(&store, &robin, 2, "a", 15).await;
    assert!(has_calendar(&store, 28).await);
    let check = store.oidc_check(robin.id).await.unwrap().unwrap();
    store
        .confirm_oidc_login(&check, &robin, None, day(20))
        .await
        .unwrap();
    assert!(has_calendar(&store, 33).await);
    assert!(!has_calendar(&store, 34).await);
}

#[tokio::test]
async fn app_password_stops_when_the_last_token_is_rejected() {
    let directory = TempDir::new().unwrap();
    let store = open(&directory).await;
    let robin = oidc_login(1, "Robin", None);
    start_with_token(&store, &robin, 1, "a", 1).await;
    start_with_token(&store, &robin, 2, "b", 2).await;
    add_app_password(&store, robin.id).await;
    for is_valid in [true, false] {
        let check = store.oidc_check(robin.id).await.unwrap().unwrap();
        store.reject_oidc_session(&check).await.unwrap();
        assert_eq!(has_calendar(&store, 2).await, is_valid);
    }
    // Das App-Passwort selbst bleibt erhalten.
    start_with_token(&store, &robin, 3, "c", 3).await;
    assert!(has_calendar(&store, 3).await);
}
