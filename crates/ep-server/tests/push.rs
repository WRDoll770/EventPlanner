//! Prüft mit echtem Server und einem nachgebauten Push-Dienst, wer bei neuen
//! Nachrichten geweckt wird und was der Dienst dabei erfährt.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

use common::{ALEX, Device, KIM, Server, eventually, http, now};
use ep_core::{ChatMessage, ChatTarget, Id, Permission};
use serde_json::{Value, json};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

const GALA: ChatTarget = ChatTarget::Project(Id::from_u128(10));
const RIGHTS: &[Permission] = &[Permission::ReadChat, Permission::ReadDirect];
const SECRET_TEXT: &str = "Der Bühnenplan ist geheim";
/// Länger, als der Server sammelt.
const LONG_ENOUGH: Duration = Duration::from_secs(5);

/// Merkt sich jede Anfrage genau so, wie sie ankommt. Adressen mit `weg` gibt es nicht
/// mehr, die mit `falsch` lehnt er ab, und bei `stumm` legt er ohne Antwort auf.
struct PushService {
    address: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl PushService {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::<Mutex<Vec<String>>>::default();
        let seen = Arc::clone(&requests);
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let seen = Arc::clone(&seen);
                tokio::spawn(async move {
                    // Liest bis zu einer kurzen Pause. So fiele auch ein Inhalt auf.
                    let (mut request, mut part) = (Vec::new(), [0; 4096]);
                    let pause = Duration::from_millis(200);
                    while let Ok(Ok(length @ 1..)) =
                        tokio::time::timeout(pause, stream.read(&mut part)).await
                    {
                        request.extend_from_slice(&part[..length]);
                    }
                    let request = String::from_utf8(request).unwrap();
                    let (status, body) = match request.split(' ').nth(1).unwrap() {
                        "/weg" => ("410 Gone", ""),
                        "/falsch" => ("403 Forbidden", r#"{"reason":"BadJwtToken"}"#),
                        _ => ("201 Created", ""),
                    };
                    let is_silent = request.starts_with("POST /stumm");
                    seen.lock().unwrap().push(request);
                    if is_silent {
                        return;
                    }
                    let length = body.len();
                    let answer = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n{body}"
                    );
                    stream.write_all(answer.as_bytes()).await.unwrap();
                });
            }
        });
        Self { address, requests }
    }

    fn endpoint(&self, name: &str) -> String {
        format!("{}/{name}", self.address)
    }

    /// Welche Adressen seit dem letzten Mal geweckt wurden, sortiert.
    fn woken(&self) -> Vec<String> {
        let requests = std::mem::take(&mut *self.requests.lock().unwrap());
        let mut names: Vec<String> = requests
            .iter()
            .map(|request| request.split(' ').nth(1).unwrap()[1..].to_owned())
            .collect();
        names.sort();
        names
    }
}

async fn ask(server: &Server, method: &str, path: &str, cookie: &str, body: Value) -> (u16, Value) {
    let answer = http(server.socket_address(), method, path, cookie, &body).await;
    (answer.status, answer.body)
}

/// Wie der Browser: erst nach dem Schlüssel fragen, dann die Adresse eintragen.
async fn subscribe(server: &Server, cookie: &str, endpoint: &str) -> u16 {
    ask(server, "GET", "/api/push", cookie, Value::Null).await;
    let body = json!({ "endpoint": endpoint });
    ask(server, "PUT", "/api/push", cookie, body).await.0
}

async fn say(device: &Device, target: ChatTarget) {
    let id = Id::from_u128(0x500 + now().as_unix_millis() as u128);
    let action = ChatMessage::create(target, SECRET_TEXT, &[]).unwrap();
    device.change(ChatMessage::object(id), action).await;
    eventually("die Nachricht ist auf dem Server", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
}

/// Kim schreibt mit der App. Alex und Kim haben je einen Browser, in dem alles bis
/// jetzt gelesen ist.
async fn start() -> (Server, PushService, Device, [String; 2]) {
    let service = PushService::start().await;
    let mut server = Server::start(RIGHTS).await;
    server.restart_with_push_service(&service.address).await;
    let cookies = [server.cookie(ALEX).await, server.cookie(KIM).await];
    for cookie in &cookies {
        let read = (now().as_unix_millis() - 1000).to_string();
        let state = json!({ "state": { "read": read, "muted": "" } });
        ask(&server, "PUT", "/api/chat/state", cookie, state).await;
    }
    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    (server, service, kim, cookies)
}

#[tokio::test]
async fn the_service_learns_only_that_there_is_news() {
    let (server, service, kim, [alex, own]) = start().await;
    let (status, shown) = ask(&server, "GET", "/api/push", &alex, Value::Null).await;
    assert_eq!((status, &shown["allowed"]), (200, &json!(true)));
    assert_eq!(shown["endpoint"], Value::Null);
    let key = shown["key"].as_str().unwrap().to_owned();
    assert_eq!(
        subscribe(&server, &alex, &service.endpoint("alex")).await,
        204
    );
    assert_eq!(
        subscribe(&server, &own, &service.endpoint("kim")).await,
        204
    );

    // Mehrere Nachrichten kurz nacheinander wecken nur einmal.
    say(&kim, GALA).await;
    say(&kim, ChatTarget::Person(ALEX)).await;
    let request = eventually("der Dienst ist gefragt", async || {
        service.requests.lock().unwrap().first().cloned()
    })
    .await;
    tokio::time::sleep(LONG_ENOUGH).await;
    // Kim hat selbst geschrieben und wird nicht geweckt.
    assert_eq!(service.woken(), ["alex"]);

    let (head, body) = request.split_once("\r\n\r\n").unwrap();
    assert_eq!(body, "");
    let mut names: Vec<String> = head
        .lines()
        .skip(1)
        .map(|line| line.split_once(':').unwrap().0.to_lowercase())
        .collect();
    names.sort();
    let expected = [
        "accept",
        "authorization",
        "content-length",
        "host",
        "topic",
        "ttl",
        "urgency",
    ];
    assert_eq!(names, expected);
    assert!(head.contains(&format!("k={key}")));
    // Auch im unterschriebenen Teil steht nur, für welchen Dienst er gilt.
    let token = head.split_once("vapid t=").unwrap().1;
    let claims = base64_url(token.split('.').nth(1).unwrap());
    let mut claims: Value = serde_json::from_slice(&claims).unwrap();
    assert!(claims["exp"].take().is_u64());
    let contact = "https://github.com/WRDoll770/EventPlanner";
    let expected = json!({ "aud": service.address, "exp": null, "sub": contact });
    assert_eq!(claims, expected);
}

fn base64_url(text: &str) -> Vec<u8> {
    let mut bits = 0_u32;
    let mut count = 0;
    let mut bytes = Vec::new();
    let letters = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    for letter in text.bytes() {
        let value = letters.iter().position(|one| *one == letter).unwrap();
        bits = bits << 6 | value as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
        }
    }
    bytes
}

#[tokio::test]
async fn muted_read_and_foreign_messages_wake_nobody() {
    let (server, service, kim, [alex, _]) = start().await;
    subscribe(&server, &alex, &service.endpoint("alex")).await;

    let mut mutes = ep_core::Mutes::default();
    mutes.set(GALA, true, now());
    let state = json!({ "state": { "read": "", "muted": mutes.to_string() } });
    ask(&server, "PUT", "/api/chat/state", &alex, state).await;
    say(&kim, GALA).await;
    // An jemand anderen.
    say(&kim, ChatTarget::Person(Id::from_u128(0x30))).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), <[&str; 0]>::default());

    // Auf einem anderen Gerät gleich gelesen.
    say(&kim, ChatTarget::Person(ALEX)).await;
    let read = now().as_unix_millis();
    let state = json!({ "state": { "read": read.to_string(), "muted": "" } });
    ask(&server, "PUT", "/api/chat/state", &alex, state).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), <[&str; 0]>::default());

    say(&kim, ChatTarget::Person(ALEX)).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), ["alex"]);
}

#[tokio::test]
async fn nobody_is_woken_after_leaving() {
    let (server, service, kim, [alex, admin]) = start().await;
    let second = server.cookie(ALEX).await;
    let third = server.cookie(ALEX).await;
    subscribe(&server, &alex, &service.endpoint("abgemeldet")).await;
    subscribe(&server, &second, &service.endpoint("ausgeschaltet")).await;
    subscribe(&server, &third, &service.endpoint("weg")).await;
    let (status, _) = ask(&server, "DELETE", "/api/session", &alex, Value::Null).await;
    assert_eq!(status, 204);
    let (status, _) = ask(&server, "DELETE", "/api/push", &second, Value::Null).await;
    assert_eq!(status, 204);

    let direct = ChatTarget::Person(ALEX);
    say(&kim, direct).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), ["weg"]);
    // Der Dienst kennt die Adresse nicht mehr, darum hat der Server sie gelöscht.
    let (_, shown) = ask(&server, "GET", "/api/push", &third, Value::Null).await;
    assert_eq!(shown["endpoint"], Value::Null);

    // Eine Sperre wirkt sofort.
    subscribe(&server, &third, &service.endpoint("gesperrt")).await;
    let block = json!({ "account": ALEX.to_string(), "blocked": true });
    let (status, _) = ask(&server, "PUT", "/api/accounts/blocked", &admin, block).await;
    assert_eq!(status, 204);
    say(&kim, direct).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), <[&str; 0]>::default());
}

#[tokio::test]
async fn an_admin_can_turn_it_off_for_everyone() {
    let (server, service, kim, [alex, admin]) = start().await;
    subscribe(&server, &alex, &service.endpoint("alex")).await;
    say(&kim, ChatTarget::Person(ALEX)).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), ["alex"]);
    let allow = async |cookie: &str, allowed: bool| {
        let body = json!({ "allowed": allowed });
        ask(&server, "PUT", "/api/push/allowed", cookie, body)
            .await
            .0
    };
    assert_eq!(allow(&alex, false).await, 403);
    assert_eq!(allow(&admin, false).await, 204);
    assert_eq!(
        subscribe(&server, &alex, &service.endpoint("alex")).await,
        409
    );
    say(&kim, ChatTarget::Person(ALEX)).await;
    tokio::time::sleep(LONG_ENOUGH).await;

    // Danach muss es jede Person selbst wieder einschalten.
    assert_eq!(allow(&admin, true).await, 204);
    say(&kim, ChatTarget::Person(ALEX)).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), <[&str; 0]>::default());
    let (_, shown) = ask(&server, "GET", "/api/push", &alex, Value::Null).await;
    assert_eq!(shown["endpoint"], Value::Null);
}

/// Schreiben schließt Lesen nicht ein, und jeder der beiden Bereiche zählt für sich.
#[tokio::test]
async fn only_who_may_read_is_woken() {
    let (server, service, kim, [alex, _]) = start().await;
    subscribe(&server, &alex, &service.endpoint("alex")).await;
    let read_chat = &[Permission::ReadChat][..];
    let read_direct = &[Permission::ReadDirect][..];
    let write = &[Permission::WriteChat, Permission::WriteDirect][..];
    let direct = ChatTarget::Person(ALEX);
    // Beim Einschalten durfte Alex noch alles lesen.
    for (rights, target, is_woken) in [
        (write, GALA, false),
        (write, direct, false),
        (read_chat, direct, false),
        (read_chat, GALA, true),
        (read_direct, GALA, false),
        (read_direct, direct, true),
    ] {
        server.allow(rights).await;
        say(&kim, target).await;
        tokio::time::sleep(LONG_ENOUGH).await;
        let expected: &[&str] = if is_woken { &["alex"] } else { &[] };
        assert_eq!(service.woken(), expected, "{rights:?} {target:?}");
    }
}

/// Das Gerät ist geschlossen, bevor es zum ersten Mal abgleichen konnte.
#[tokio::test]
async fn a_new_person_is_woken_too() {
    let service = PushService::start().await;
    let mut server = Server::start(RIGHTS).await;
    server.restart_with_push_service(&service.address).await;
    let mut kim = Device::new(&server, KIM).await;
    kim.connect(&server.address()).await;
    let cookie = server.cookie(ALEX).await;
    subscribe(&server, &cookie, &service.endpoint("neu")).await;
    say(&kim, GALA).await;
    tokio::time::sleep(LONG_ENOUGH).await;
    assert_eq!(service.woken(), ["neu"]);
}

/// Sonst könnte jemand den Server Anfragen im eigenen Netz schicken lassen.
#[tokio::test]
async fn addresses_in_the_own_network_are_refused() {
    let server = Server::start(RIGHTS).await;
    let alex = server.cookie(ALEX).await;
    for endpoint in [
        "http://127.0.0.1:8080/api",
        "https://192.168.1.20/",
        "https://drucker.local/",
        "https://fcm.googleapis.com@192.168.1.20/",
        "https://example.com/#.push.apple.com",
    ] {
        assert_eq!(subscribe(&server, &alex, endpoint).await, 422, "{endpoint}");
    }
    let endpoint = "https://web.push.apple.com/beispiel";
    assert_eq!(subscribe(&server, "", endpoint).await, 401);
    assert_eq!(subscribe(&server, &alex, endpoint).await, 204);
}

#[tokio::test]
async fn a_test_tells_what_the_service_answers() {
    let (server, service, _kim, [alex, _]) = start().await;
    let test =
        async |cookie: &str| ask(&server, "POST", "/api/push/test", cookie, Value::Null).await;
    assert_eq!(test("").await.0, 401);
    assert_eq!(test(&alex).await.0, 409);

    let answers = [
        ("alex", json!({ "answer": "accepted" })),
        (
            "falsch",
            json!({ "answer": "refused", "status": 403, "reason": "BadJwtToken" }),
        ),
        ("stumm", json!({ "answer": "unreachable" })),
        (
            "weg",
            json!({ "answer": "refused", "status": 410, "reason": null }),
        ),
    ];
    for (name, expected) in answers {
        // Jede Anmeldung muss zwischen zwei Tests warten.
        let cookie = server.cookie(ALEX).await;
        subscribe(&server, &cookie, &service.endpoint(name)).await;
        assert_eq!(test(&cookie).await, (200, expected), "{name}");
        let request = service.requests.lock().unwrap()[0].clone();
        assert_eq!(request.split_once("\r\n\r\n").unwrap().1, "", "{name}");
        assert_eq!(service.woken(), [name]);
        let (_, shown) = ask(&server, "GET", "/api/push", &cookie, Value::Null).await;
        assert_eq!(shown["endpoint"].is_null(), name == "weg", "{name}");
    }
}

#[tokio::test]
async fn a_test_wakes_only_the_own_device() {
    let (server, service, _kim, [alex, kim]) = start().await;
    let phone = server.cookie(ALEX).await;
    subscribe(&server, &alex, &service.endpoint("alex")).await;
    subscribe(&server, &phone, &service.endpoint("handy")).await;
    let test = async |cookie: &str, body: Value| {
        ask(&server, "POST", "/api/push/test", cookie, body).await.0
    };
    // Kim ist Admin, hat hier aber nichts eingeschaltet.
    let foreign = json!({ "endpoint": service.endpoint("alex") });
    assert_eq!(test(&kim, foreign.clone()).await, 409);
    assert_eq!(service.woken(), <[&str; 0]>::default());

    // Eine genannte Adresse zählt nicht.
    assert_eq!(test(&phone, foreign).await, 200);
    assert_eq!(service.woken(), ["handy"]);
    assert_eq!(test(&phone, Value::Null).await, 429);
    assert_eq!(service.woken(), <[&str; 0]>::default());
    assert_eq!(test(&alex, Value::Null).await, 200);
    assert_eq!(service.woken(), ["alex"]);
}
