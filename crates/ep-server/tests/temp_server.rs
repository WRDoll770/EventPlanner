//! Prüft Ausweise und den festgelegten PC am echten Server.

mod common;

use common::{ALEX, Answer, Device, KIM, Server, eventually, http, now};
use ep_core::{DevicePass, Id, Permission, Project};
use ep_sync::{PassRequest, PublicKey, SecretKey, SignedPass, client::device_key};
use serde_json::{Value, json};

const GALA: Id = Id::from_u128(10);
const CHOICE: &str = "/api/temp-server";

fn device(number: u8) -> SecretKey {
    SecretKey::from_bytes(&[number; 32])
}

async fn key_of(server: &Server) -> PublicKey {
    device_key(&server.store).await.unwrap().public()
}

async fn send(server: &Server, method: &str, path: &str, cookie: &str, body: Value) -> Answer {
    http(server.socket_address(), method, path, cookie, &body).await
}

async fn request_pass(server: &Server, cookie: &str, request: &PassRequest) -> Answer {
    send(server, "POST", "/api/device-pass", cookie, json!(request)).await
}

/// Holt für `account` einen Ausweis und prüft ihn wie das Gerät.
async fn pass(server: &Server, cookie: &str, device: &SecretKey, account: Id) -> DevicePass {
    let key = key_of(server).await;
    let request = PassRequest::new(device, key, account);
    let answer = request_pass(server, cookie, &request).await;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let signed: SignedPass = serde_json::from_value(answer.body).unwrap();
    signed.open(key).unwrap()
}

async fn add_project(server: &Server) {
    let mut author = Device::new(server, KIM).await;
    author.connect(&server.address()).await;
    author.write(Project::object(GALA), "name", "Gala").await;
    eventually("das Projekt ist am Server", async || {
        author.waiting().await.is_empty().then_some(())
    })
    .await;
}

fn choice(device: &SecretKey, projects: &[Id]) -> Value {
    let projects: Vec<_> = projects.iter().map(Id::to_string).collect();
    json!({ "device": device.public().id().to_string(), "projects": projects })
}

#[tokio::test]
async fn pass_names_the_person_with_the_current_permissions() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let (kim, alex) = (server.cookie(KIM).await, server.cookie(ALEX).await);
    let first = pass(&server, &alex, &device(2), ALEX).await;
    assert_eq!((first.account, first.name.as_str()), (ALEX, "Alex"));
    assert_eq!(first.device, device(2).public().into());
    assert!(!first.is_admin);
    assert_eq!(first.temp_server, None);
    let permissions = first.permissions.iter().collect::<Vec<_>>();
    assert_eq!(
        permissions,
        [Permission::ReadProjects, Permission::EditProjects]
    );
    let lifetime = first.valid_until.as_unix_millis() - first.issued_at.as_unix_millis();
    assert_eq!(lifetime, 14 * 24 * 60 * 60 * 1000);
    assert!(first.issued_at <= now());

    server.allow(&[Permission::EditWiki]).await;
    let second = pass(&server, &alex, &device(2), ALEX).await;
    let permissions = second.permissions.iter().collect::<Vec<_>>();
    assert_eq!(permissions, [Permission::EditWiki]);
    assert!(first.is_outdated_by(&second));
    assert!(pass(&server, &kim, &device(1), KIM).await.is_admin);
}

#[tokio::test]
async fn nobody_gets_a_pass_for_a_foreign_key_or_account() {
    let server = Server::start(&[]).await;
    let (kim, alex) = (server.cookie(KIM).await, server.cookie(ALEX).await);
    let key = key_of(&server).await;
    pass(&server, &kim, &device(1), KIM).await;

    let own = PassRequest::new(&device(2), key, ALEX);
    assert_eq!(request_pass(&server, "", &own).await.status, 401);
    // Für einen anderen Server oder ein anderes Konto unterschrieben.
    for wrong in [
        PassRequest::new(&device(2), device(9).public(), ALEX),
        PassRequest::new(&device(2), key, KIM),
        // Dieser Schlüssel gehört schon zu Kim.
        PassRequest::new(&device(1), key, ALEX),
    ] {
        assert_eq!(request_pass(&server, &alex, &wrong).await.status, 403);
    }
    // Der öffentliche Schlüssel von Kims Gerät mit der eigenen Unterschrift.
    let mut stolen = json!(own);
    stolen["device"] = json!(PassRequest::new(&device(1), key, KIM))["device"].clone();
    let answer = send(&server, "POST", "/api/device-pass", &alex, stolen).await;
    assert_eq!(answer.status, 403);
}

#[tokio::test]
async fn only_admins_choose_a_known_pc_and_known_projects() {
    let server = Server::start(&Permission::ALL).await;
    let (kim, alex) = (server.cookie(KIM).await, server.cookie(ALEX).await);
    add_project(&server).await;
    let pc = device(2);
    let good = choice(&pc, &[GALA]);
    let answer = send(&server, "PUT", CHOICE, &kim, good.clone()).await;
    assert_eq!(answer.status, 404, "die App hat sich noch nie gemeldet");
    pass(&server, &alex, &pc, ALEX).await;

    for method in ["GET", "PUT", "DELETE"] {
        for (cookie, status) in [("", 401), (alex.as_str(), 403)] {
            let answer = send(&server, method, CHOICE, cookie, good.clone()).await;
            assert_eq!(answer.status, status, "{method}");
        }
    }
    for (wrong, status) in [
        (choice(&device(9), &[GALA]), 404),
        (choice(&pc, &[GALA, Id::from_u128(77)]), 404),
        (choice(&pc, &[]), 422),
    ] {
        let answer = send(&server, "PUT", CHOICE, &kim, wrong).await;
        assert_eq!(answer.status, status, "{}", answer.body);
        assert!(answer.body["error"].is_string());
    }
    let shown = send(&server, "GET", CHOICE, &kim, Value::Null).await.body;
    assert_eq!(shown["chosen"], Value::Null);
    assert_eq!(shown["devices"].as_array().unwrap().len(), 1);
    assert_eq!(shown["devices"][0]["name"], "Alex");

    let answer = send(&server, "PUT", CHOICE, &kim, good.clone()).await;
    assert_eq!(answer.status, 204);
    // Eine falsche Auswahl lässt die bisherige stehen.
    let wrong = choice(&pc, &[Id::from_u128(77)]);
    send(&server, "PUT", CHOICE, &kim, wrong).await;
    let shown = send(&server, "GET", CHOICE, &kim, Value::Null).await.body;
    let mut expected = good;
    expected["is_signed_in"] = json!(true);
    expected["files"] = Value::Null;
    assert_eq!(shown["chosen"], expected);
}

#[tokio::test]
async fn passes_name_the_chosen_pc_only_while_its_account_is_signed_in() {
    let server = Server::start(&[]).await;
    let (kim, alex) = (server.cookie(KIM).await, server.cookie(ALEX).await);
    add_project(&server).await;
    let pc = device(2);
    pass(&server, &alex, &pc, ALEX).await;
    let chosen = send(&server, "PUT", CHOICE, &kim, choice(&pc, &[GALA])).await;
    assert_eq!(chosen.status, 204);

    let of_kim = async || pass(&server, &kim, &device(1), KIM).await;
    let own = pass(&server, &alex, &pc, ALEX).await;
    for pass in [of_kim().await, own] {
        let named = pass.check_temp_server(pc.public().into(), now()).unwrap();
        assert_eq!(named.projects, [GALA].into());
    }

    let block = |blocked| json!({ "account": ALEX.to_string(), "blocked": blocked });
    let path = "/api/accounts/blocked";
    assert_eq!(
        send(&server, "PUT", path, &kim, block(true)).await.status,
        204
    );
    assert_eq!(of_kim().await.temp_server, None);
    assert_eq!(
        send(&server, "PUT", path, &kim, block(false)).await.status,
        204
    );
    assert_eq!(of_kim().await.temp_server, None);
    // Erst nach der nächsten Anmeldung gilt der PC wieder.
    server.cookie(ALEX).await;
    assert!(of_kim().await.temp_server.is_some());

    let answer = send(&server, "DELETE", CHOICE, &kim, Value::Null).await;
    assert_eq!(answer.status, 204);
    assert_eq!(of_kim().await.temp_server, None);

    let chosen = send(&server, "PUT", CHOICE, &kim, choice(&pc, &[GALA])).await;
    assert_eq!(chosen.status, 204);
    let account = format!("/api/accounts/{ALEX}");
    let deleted = send(&server, "DELETE", &account, &kim, Value::Null).await;
    assert_eq!(deleted.status, 204);
    assert_eq!(of_kim().await.temp_server, None);
    let shown = send(&server, "GET", CHOICE, &kim, Value::Null).await.body;
    let devices = shown["devices"].as_array().unwrap();
    assert!(devices.iter().all(|device| device["name"] != "Alex"));
}
