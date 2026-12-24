//! Prüft am echten Server, wer Schlüssel für Direktnachrichten bekommt und in der Liste
//! steht.

mod common;

use common::{ALEX, Answer, KIM, Server, http};
use ep_core::{Id, Permission, WallTime};
use ep_store::Store;
use ep_sync::{
    KeyList, KeyRequest, KnownList, PublicKey, SealingKey, SecretKey, SignedKeyList,
    client::device_key,
};
use serde_json::{Value, json};

const PATH: &str = "/api/message-keys";

fn device(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

fn sealing(number: u8) -> SealingKey {
    SealingKey([number; 32])
}

async fn key_of(server: &Server) -> PublicKey {
    device_key(&server.store).await.unwrap().public()
}

async fn send(server: &Server, cookie: &str, request: &KeyRequest) -> Answer {
    http(
        server.socket_address(),
        "POST",
        PATH,
        cookie,
        &json!(request),
    )
    .await
}

/// Meldet sich mit dem Gerät `number` und liefert die Liste, wenn es eine neue gibt.
async fn exchange(
    server: &Server,
    cookie: &str,
    number: u8,
    account: Id,
    known: Option<KnownList>,
) -> Option<KeyList> {
    let key = key_of(server).await;
    let request = KeyRequest::new(&device(number), sealing(number), key, account, known);
    let answer = send(server, cookie, &request).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let signed: Option<SignedKeyList> = serde_json::from_value(answer.body).unwrap();
    signed.map(|signed| signed.open_from(&[key]).unwrap())
}

/// Welche Geräte in der Liste stehen, und ob sich für sie etwas verschließen lässt.
fn shown(list: &KeyList) -> Vec<(u8, Id, bool)> {
    let mut devices: Vec<_> = (1..=9)
        .filter_map(|number| {
            let found = list.device(device(number).public().id())?;
            if let Some(key) = found.sealing {
                assert_eq!(key, sealing(number));
            }
            Some((number, found.account, found.sealing.is_some()))
        })
        .collect();
    devices.sort_unstable();
    assert_eq!(devices.len(), list.devices.len());
    devices
}

#[tokio::test]
async fn list_follows_permissions_sign_outs_and_blocks() {
    let server = Server::start(&[Permission::ReadDirect, Permission::WriteDirect]).await;
    let kim = server.cookie(KIM).await;
    let (alex, tablet) = (server.cookie(ALEX).await, server.cookie(ALEX).await);
    exchange(&server, &alex, 2, ALEX, None).await.unwrap();
    exchange(&server, &tablet, 3, ALEX, None).await.unwrap();
    let list = async || exchange(&server, &kim, 1, KIM, None).await.unwrap();
    let all = list().await;
    let complete = [(1, KIM, true), (2, ALEX, true), (3, ALEX, true)];
    assert_eq!(shown(&all), complete);
    // Wer sie schon hat, bekommt sie nicht noch einmal.
    let again = exchange(&server, &kim, 1, KIM, Some(all.known())).await;
    assert_eq!(again, None);

    // Wer nur schreiben darf, steht drin, damit andere den Absender erkennen.
    server.allow(&[Permission::WriteDirect]).await;
    let reduced = exchange(&server, &kim, 1, KIM, Some(all.known())).await;
    let expected = [(1, KIM, true), (2, ALEX, false), (3, ALEX, false)];
    assert_eq!(shown(&reduced.unwrap()), expected);
    server.allow(&[Permission::ReadDirect]).await;
    assert_eq!(shown(&list().await), complete);
    server.allow(&[Permission::ReadWiki]).await;
    assert_eq!(shown(&list().await), [(1, KIM, true)]);
    assert_eq!(exchange(&server, &alex, 2, ALEX, None).await, None);
    server.allow(&[Permission::ReadDirect]).await;

    let address = server.socket_address();
    let out = http(address, "DELETE", "/api/session", &tablet, &Value::Null).await;
    assert_eq!(out.status, 204, "{}", out.body);
    let expected = [(1, KIM, true), (2, ALEX, true)];
    assert_eq!(shown(&list().await), expected);

    let block = json!({ "account": ALEX.to_string(), "blocked": true });
    let blocked = http(address, "PUT", "/api/accounts/blocked", &kim, &block).await;
    assert_eq!(blocked.status, 204);
    assert_eq!(shown(&list().await), [(1, KIM, true)]);
}

#[tokio::test]
async fn nobody_registers_a_key_for_a_foreign_device_or_account() {
    let server = Server::start(&[Permission::ReadDirect]).await;
    let (kim, alex) = (server.cookie(KIM).await, server.cookie(ALEX).await);
    let key = key_of(&server).await;
    exchange(&server, &kim, 1, KIM, None).await.unwrap();

    let own = KeyRequest::new(&device(2), sealing(2), key, ALEX, None);
    assert_eq!(send(&server, "", &own).await.status, 401);
    for wrong in [
        KeyRequest::new(&device(2), sealing(2), device(9).public(), ALEX, None),
        KeyRequest::new(&device(2), sealing(2), key, KIM, None),
        // Dieses Gerät gehört schon zu Kim.
        KeyRequest::new(&device(1), sealing(2), key, ALEX, None),
    ] {
        assert_eq!(send(&server, &alex, &wrong).await.status, 403);
    }
    let list = exchange(&server, &kim, 1, KIM, None).await.unwrap();
    assert_eq!(shown(&list), [(1, KIM, true)]);
}

/// Der Server merkt sich erst das Gerät und wählt danach aus, wer in der Liste bleibt.
#[tokio::test]
async fn one_account_cannot_make_the_list_longer_and_longer() {
    let server = Server::start(&[Permission::ReadDirect]).await;
    let (kim, alex) = (server.cookie(KIM).await, server.cookie(ALEX).await);
    exchange(&server, &kim, 100, KIM, None).await.unwrap();
    let most = u8::try_from(Store::MAX_MESSAGE_KEYS).unwrap();
    // Vor weniger als einer Stunde gesehen, damit die Nachfrage daran nichts ändert.
    let start = std::time::UNIX_EPOCH.elapsed().unwrap().as_millis() as u64 - 30 * 60 * 1_000;
    for number in 1..=most {
        let key = device(number).public();
        let seen = WallTime::from_unix_millis(start + u64::from(number));
        let remembered = server.store.remember_app(key.id(), key.into(), ALEX, seen);
        assert!(remembered.await.unwrap());
        exchange(&server, &alex, number, ALEX, None).await.unwrap();
    }
    let is_listed = |list: &KeyList, number| list.device(device(number).public().id()).is_some();
    let list = exchange(&server, &alex, most + 1, ALEX, None)
        .await
        .unwrap();
    assert_eq!(list.devices.len(), usize::from(most) + 1);
    assert!(!is_listed(&list, 1));
    assert!((2..=most + 1).all(|number| is_listed(&list, number)));
    assert!(is_listed(&list, 100));
    // Das verdrängte bekommt die Liste trotzdem und verdrängt nicht gleich das nächste.
    let again = exchange(&server, &alex, 1, ALEX, Some(list.known())).await;
    assert_eq!(again, None);
}
