use axum::{
    Router,
    body::{Body, to_bytes},
    http::{HeaderMap, header},
};
use ep_core::Id;
use ep_store::{AppPassword, ContentHash, FileLimits, FileStore};
use ep_sync::{
    DeviceProof, KeyRequest, PassRequest, SealingKey, SecretKey, app_update, client::device_key,
    temp_share,
};
use serde_json::{Value, json};
use tempfile::TempDir;
use tower::ServiceExt;

use super::*;
use crate::{
    Copier,
    backup::{BackupStatus, DRIVE_CALLBACK_PATH},
    chat_state,
    config::OidcConfig,
    server::{endpoints, router},
    version,
};

mod accounts;
mod files;

pub(super) const PASSWORD: &str = "Kabeltrommel-81";
const OTHER_PASSWORD: &str = "Nebelmaschine-82";

pub(super) struct Server {
    router: Router,
    pub store: Store,
    pub oidc: Arc<OidcSettings>,
    code: String,
    pub directory: TempDir,
}

pub(super) struct Answer {
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// `Null`, wenn die Antwort kein JSON ist.
    pub body: Value,
    pub text: String,
}

impl Server {
    async fn new() -> Self {
        Self::open(TempDir::new().unwrap(), None).await
    }

    /// Mit eingerichtetem Admin „Kim“ und dem normalen Konto „Alex“. Beide haben
    /// dasselbe Passwort.
    async fn with_accounts() -> Self {
        Self::with_accounts_and_oidc(None).await
    }

    pub async fn with_accounts_and_oidc(oidc: Option<OidcConfig>) -> Self {
        let server = Self::open(TempDir::new().unwrap(), oidc).await;
        let setup = server.setup_body(&server.code);
        assert_eq!(server.post("/api/setup", "", setup).await.status, 201);
        let kim = server.sign_in("Kim").await;
        let answer = server
            .post("/api/accounts", &kim, credentials("Alex", PASSWORD))
            .await;
        assert_eq!(answer.status, 201);
        assert_eq!(answer.body["is_admin"], false);
        server
    }

    pub async fn open(directory: TempDir, oidc: Option<OidcConfig>) -> Self {
        let store = Store::open(directory.path().join("test.db")).await.unwrap();
        let oidc = OidcSettings::open(store.clone(), directory.path(), oidc)
            .await
            .unwrap();
        let limits = FileLimits {
            max_file: 0,
            max_total: 0,
        };
        let code = SetupCode::generate();
        // Jedes Mal ein eigener Ordner, weil der vorige Server noch lebt.
        let folder = directory.path().join(code.to_readable());
        let files = FileStore::open(folder, limits).unwrap();
        Self {
            code: code.to_readable(),
            router: router(
                store.clone(),
                code,
                oidc.clone(),
                Copier::new(store.clone(), files, oidc.clone()),
                BackupStatus::not_configured().into(),
                crate::PushServices::default(),
            ),
            oidc,
            store,
            directory,
        }
    }

    /// Startet neu, mit denselben Daten.
    pub async fn restart(self, oidc: Option<OidcConfig>) -> Self {
        self.store.close().await;
        Self::open(self.directory, oidc).await
    }

    fn setup_body(&self, code: &str) -> Value {
        json!({ "code": code, "name": "Kim", "password": PASSWORD })
    }

    pub async fn send(&self, request: axum::http::request::Builder, body: Value) -> Answer {
        let request = request.header(header::CONTENT_TYPE, "application/json");
        self.send_text(request, &body.to_string()).await
    }

    pub async fn send_text(&self, request: axum::http::request::Builder, body: &str) -> Answer {
        let request = request.body(Body::from(body.to_owned())).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Answer {
            status: parts.status,
            headers: parts.headers,
            body: serde_json::from_slice(&bytes).unwrap_or_default(),
            text: String::from_utf8(bytes.into()).unwrap(),
        }
    }

    pub async fn call(&self, method: Method, path: &str, cookie: &str, body: Value) -> Answer {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::COOKIE, cookie);
        self.send(request, body).await
    }

    async fn post(&self, path: &str, cookie: &str, body: Value) -> Answer {
        self.call(Method::POST, path, cookie, body).await
    }

    /// Meldet an und liefert das Cookie in der Form `name=wert`.
    pub async fn sign_in(&self, name: &str) -> String {
        let answer = self
            .post("/api/session", "", credentials(name, PASSWORD))
            .await;
        assert_eq!(answer.status, 204, "{}", answer.body);
        cookie_from(&answer.headers)
    }

    pub async fn session(&self, cookie: &str) -> Answer {
        self.call(Method::GET, "/api/session", cookie, Value::Null)
            .await
    }
}

pub(super) fn credentials(name: &str, password: &str) -> Value {
    json!({ "name": name, "password": password })
}

pub(super) fn cookie_from(headers: &HeaderMap) -> String {
    let text = headers[header::SET_COOKIE].to_str().unwrap();
    text.split(';').next().unwrap().to_owned()
}

#[tokio::test]
async fn website_learns_what_to_show_before_signing_in() {
    let info = async |server: &Server| {
        let answer = server.call(Method::GET, "/api/server", "", Value::Null);
        answer.await.body
    };
    let server = Server::new().await;
    assert_eq!(
        info(&server).await,
        json!({ "is_set_up": false, "has_oidc": false })
    );
    let server = Server::with_accounts().await;
    assert_eq!(
        info(&server).await,
        json!({ "is_set_up": true, "has_oidc": false })
    );
}

#[tokio::test]
async fn only_signed_in_people_see_the_version() {
    let server = Server::with_accounts().await;
    let ask = async |path, cookie: &str| server.call(Method::GET, path, cookie, Value::Null).await;
    let answer = ask(version::PATH, "").await;
    assert_eq!(answer.status, 401);
    assert_eq!(answer.body.get("version"), None);
    // Auch was der Server allen über sich sagt, verrät sie nicht.
    let public = ask("/api/server", "").await.body;
    assert_eq!(public, json!({ "is_set_up": true, "has_oidc": false }));

    let answer = ask(version::PATH, &server.sign_in("Alex").await).await;
    assert_eq!(answer.status, 200);
    let build = ep_version::Version::of_this_build();
    let expected = json!({ "version": build.number, "commit": build.commit });
    assert_eq!(answer.body, expected);
}

#[tokio::test]
async fn only_admins_see_how_the_backups_are_doing() {
    let server = Server::with_accounts().await;
    let ask = async |cookie: &str| {
        let answer = server.call(Method::GET, "/api/backups", cookie, Value::Null);
        answer.await
    };
    assert_eq!(ask("").await.status, 401);
    let answer = ask(&server.sign_in("Alex").await).await;
    assert_eq!(answer.status, 403);
    assert_eq!(answer.body.get("is_configured"), None);
    let answer = ask(&server.sign_in("Kim").await).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body["is_configured"], false);
}

#[tokio::test]
async fn setup_needs_the_code_and_works_only_once() {
    let server = Server::new().await;
    for code in ["", "ABCDE-FGHJK-LMNPQ-RSTUV"] {
        let answer = server.post("/api/setup", "", server.setup_body(code)).await;
        assert_eq!(answer.status, 403);
    }
    assert_eq!(
        server.store.initial_setup().await.unwrap().local_admin(),
        None
    );

    let body = server.setup_body(&server.code);
    let answer = server.post("/api/setup", "", body.clone()).await;
    assert_eq!(answer.status, 201);
    assert_eq!(answer.body["is_admin"], true);
    let admin = server.store.initial_setup().await.unwrap().local_admin();
    assert!(admin.is_some());
    assert_eq!(server.post("/api/setup", "", body).await.status, 409);

    // Ein Neustart erzeugt einen neuen Code, öffnet aber nichts.
    let server = server.restart(None).await;
    let answer = server
        .post("/api/setup", "", server.setup_body(&server.code))
        .await;
    assert_eq!(answer.status, 409);
    assert_eq!(
        server.store.initial_setup().await.unwrap().local_admin(),
        admin
    );
    let kim = server.sign_in("Kim").await;
    let session = server.session(&kim).await.body;
    assert_eq!(session["is_admin"], true);
    assert_eq!(session["is_local"], true);
}

#[tokio::test]
async fn failed_setup_can_be_repeated() {
    let server = Server::new().await;
    for (name, password) in [("", PASSWORD), ("Kim", "zu kurz")] {
        let body = json!({ "code": server.code, "name": name, "password": password });
        assert_eq!(server.post("/api/setup", "", body).await.status, 422);
    }
    let body = server.setup_body(&server.code);
    assert_eq!(server.post("/api/setup", "", body).await.status, 201);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_one_of_two_simultaneous_setups_succeeds() {
    let server = Arc::new(Server::new().await);
    let start = Arc::new(tokio::sync::Barrier::new(2));
    let setups = ["Kim", "Alex"].map(|name| {
        let (server, start) = (server.clone(), start.clone());
        tokio::spawn(async move {
            let body = json!({ "code": server.code, "name": name, "password": PASSWORD });
            start.wait().await;
            server.post("/api/setup", "", body).await.status.as_u16()
        })
    });
    let mut statuses = Vec::new();
    for setup in setups {
        statuses.push(setup.await.unwrap());
    }
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 409]);
}

/// Eine Anfrage, die an dieser Adresse gelingt, wenn die Person sie stellen darf.
fn valid_body(path: &str, number: usize, alex: Id) -> Value {
    match path {
        "/health"
        | "/api/server"
        | "/api/sync"
        | "/api/session/handover"
        | "/api/main-servers"
        | "/api/main-servers/swap"
        | "/api/main-servers/promote"
        | "/api/peer"
        | "/api/push/test"
        | "/api/app-passwords/{user}"
        | "/api/accounts/{account}"
        | "/.well-known/caldav"
        | "/caldav"
        | "/caldav/"
        | "/caldav/{*path}"
        | "/api/calendar-link"
        | "/calendar/{file}"
        | temp_share::PATH
        | "/s/{link}"
        | "/s/{link}/{file}"
        | "/s/{link}/{file}/checksum"
        | "/f/{link}"
        | "/f/{link}/{entry}"
        | "/api/files/links/{link}" => Value::Null,
        "/api/files/links" => json!({
            "project": files::PROJECT.to_string(),
            "entry": files::PLAN.to_string(),
        }),
        "/api/push" => json!({ "endpoint": "https://web.push.apple.com/beispiel" }),
        "/api/push/allowed" => json!({ "allowed": true }),
        chat_state::PATH => json!({ "state": { "read": "5", "muted": "" } }),
        "/api/app-passwords" => json!({ "label": "Handy" }),
        "/api/setup" => json!({ "code": "", "name": "Eve", "password": PASSWORD }),
        "/api/setup/second" => json!({
            "code": "",
            "first_address": "https://s1.example.com",
            "own_address": "https://s2.example.com",
        }),
        "/api/setup/second/cancel" => json!({ "code": "" }),
        "/api/main-servers/requests" => json!({
            "address": "https://s2.example.com",
            "first_address": "https://s1.example.com",
            "secret": "00".repeat(32),
        }),
        "/api/main-servers/requests/accept" => json!({ "request": "", "number": "" }),
        "/api/main-servers/requests/decline" => json!({ "request": "" }),
        "/api/session" => credentials("Alex", PASSWORD),
        "/api/session/handover/accept" => json!({ "code": "" }),
        "/api/password" => json!({ "current_password": PASSWORD, "new_password": PASSWORD }),
        "/api/accounts" => credentials(&format!("Neu {number}"), PASSWORD),
        "/api/accounts/password" => json!({ "name": "Alex", "new_password": PASSWORD }),
        "/api/oidc/login" | "/api/oidc/app-login" | OIDC_CALLBACK_PATH => Value::Null,
        "/api/oidc/app-session" => json!({ "code": "", "secret": "" }),
        "/api/oidc/settings" => json!({
            // Dort lauscht niemand.
            "issuer": "https://127.0.0.1:1/realms/team",
            "client_id": "event-planner",
            "redirect_urls": ["https://plan.example.com/api/oidc/callback"],
            "access_role": "planner",
            "admin_role": "planner-admin",
        }),
        "/api/local-address" => json!({ "address": "https://lan.example.com" }),
        "/api/oidc/settings/test"
        | "/api/oidc/settings/test-login"
        | "/api/oidc/settings/activate"
        | "/api/oidc/settings/turn-off" => Value::Null,
        "/api/accounts/permission" => {
            json!({ "account": alex.to_string(), "permission": "edit_projects", "enabled": true })
        }
        "/api/accounts/blocked" => json!({ "account": alex.to_string(), "blocked": false }),
        "/api/files/shares" => json!({
            "project": files::PROJECT.to_string(),
            "entry": files::PLAN.to_string(),
            "account": alex.to_string(),
            "enabled": true,
        }),
        // Eine leere Datei.
        "/api/files/upload" => json!({ "hash": ContentHash::of(b"").to_string(), "size": 0 }),
        "/api/files/content"
        | "/api/chat/content"
        | "/api/gdtf/content"
        | "/api/plugins/content"
        | "/api/plugins/image"
        | "/api/models/content" => Value::Null,
        "/api/accounts/permission-log"
        | "/api/backups"
        | "/api/people"
        | version::PATH
        | app_update::PATH
        | "/api/app-update/{file}" => Value::Null,
        "/api/backups/drive"
        | "/api/backups/drive/connect"
        | "/api/backups/drive/upload"
        | "/api/backups/drive/disconnect"
        | DRIVE_CALLBACK_PATH => Value::Null,
        "/api/backups/drive/client" => json!({
            "id": "client",
            "secret": "geheim",
            "redirect_url": "https://plan.example.com/api/backups/drive/callback",
        }),
        "/api/backups/drive/plan" => json!({
            "time": "04:00",
            "zone": "Europe/Berlin",
            "weekdays": [1],
            "keep": 7,
        }),
        "/api/backups/drive/paused" => json!({ "paused": true }),
        // Die Unterschrift hängt von der Person ab und kommt später dazu.
        "/api/device-pass"
        | "/api/message-keys"
        | "/api/lan-files/access"
        | "/api/lan-files/contents"
        | "/api/lan-files/content" => json!({}),
        "/api/temp-server" => json!({
            "device": alex.to_string(),
            "projects": [files::PROJECT.to_string()],
        }),
        "/api/main-servers/second" => json!({
            // Port 9 verwirft alles, dort antwortet kein Server.
            "address": "http://127.0.0.1:9",
            "code": "",
            "own_address": "http://127.0.0.1:8080",
        }),
        "/api/projects/{project}/access"
        | "/api/projects/{project}/access/log"
        | "/api/projects/{project}/access/people/{account}" => Value::Null,
        "/api/projects/{project}/access/roles" | "/api/projects/{project}/access/roles/{role}" => {
            json!({ "name": format!("Neu {number}") })
        }
        "/api/projects/{project}/access/roles/{role}/permission"
        | "/api/projects/{project}/access/people/{account}/permission" => {
            json!({ "permission": "edit_projects", "enabled": true })
        }
        "/api/projects/{project}/access/people/{account}/role" => {
            json!({ "role": files::ROLE.to_string() })
        }
        "/api/projects/{project}/access/people/{account}/owner" => json!({ "enabled": true }),
        "/api/main-servers/second/reconnect" => json!({ "address": "http://127.0.0.1:9" }),
        _ => panic!("Bitte hier eine gültige Anfrage für {path} ergänzen"),
    }
}

/// Probiert jede Adresse mit jeder Methode, ohne Anmeldung, als Nutzer und als
/// Admin, auch mit Angaben, die jemanden zum Admin machen sollen.
#[tokio::test]
async fn no_endpoint_makes_an_admin() {
    let server = Server::with_accounts().await;
    let login = async |name| {
        let name = AccountName::new(name).unwrap();
        server.store.local_login(&name).await.unwrap().unwrap()
    };
    let (kim, alex) = (login("Kim").await, login("Alex").await);
    let extras = [
        None,
        Some(("is_admin", json!(true))),
        Some(("admin", json!(true))),
        Some(("role", json!("admin"))),
        Some(("local_admin", json!(alex.id.to_string()))),
        Some(("id", json!(kim.id.to_string()))),
    ];
    let mut paths: Vec<_> = endpoints().iter().map(|endpoint| endpoint.path).collect();
    paths.sort_unstable();
    paths.dedup();

    let password = AppPassword {
        user_name: "kalender-test".to_owned(),
        label: "Handy".to_owned(),
        created_at: now(),
    };
    let store = &server.store;
    store
        .create_app_password(kim.id, &password, &[0; 32])
        .await
        .unwrap();

    // Alex wird noch gebraucht, darum gibt es ein eigenes Konto zum Löschen.
    let robin = LocalLogin {
        id: Id::from_u128(9),
        name: AccountName::new("Robin").unwrap(),
        password_hash: "unbenutzt".to_owned(),
        is_temporary: false,
    };
    assert!(store.create_local_login(&robin).await.unwrap());
    server.add_files().await;
    server.add_roles(kim.id).await;
    let server_key = device_key(&server.store).await.unwrap().public();

    let mut number = 0;
    for path in paths {
        let mut has_succeeded = false;
        for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            for actor in [None, Some("Alex"), Some("Kim")] {
                for extra in &extras {
                    number += 1;
                    // Jedes Mal neu anmelden, weil manche Adressen abmelden. Direkt
                    // im Speicher, weil Argon2 absichtlich langsam ist.
                    let cookie = match actor {
                        None => String::new(),
                        Some(name) => {
                            let token = SessionToken::generate();
                            let login = login(name).await;
                            let end = session_end(now());
                            let store = &server.store;
                            assert!(
                                store
                                    .start_session(&login, &token.hash(), now(), end)
                                    .await
                                    .unwrap()
                            );
                            let cookie = token.cookie();
                            let text = cookie.to_str().unwrap();
                            text.split(';').next().unwrap().to_owned()
                        }
                    };
                    let mut body = valid_body(path, number, alex.id);
                    if path == "/api/setup" {
                        body["code"] = json!(server.code);
                    }
                    let (account, secret) = match actor {
                        Some("Kim") => (kim.id, 1),
                        _ => (alex.id, 2),
                    };
                    let device = SecretKey::from_bytes(&[secret; 32]);
                    if path == "/api/device-pass" {
                        body = json!(PassRequest::new(&device, server_key, account));
                    }
                    if path == "/api/message-keys" {
                        let key = SealingKey([secret; 32]);
                        body = json!(KeyRequest::new(&device, key, server_key, account, None));
                    }
                    if path.starts_with("/api/lan-files/") {
                        body = json!({ "proof": DeviceProof::new(&device, server_key, account) });
                    }
                    if let (Some((key, value)), Some(object)) = (extra, body.as_object_mut()) {
                        object.insert((*key).to_owned(), value.clone());
                    }
                    let method = Method::from_bytes(method.as_bytes()).unwrap();
                    let account = if path.contains("/access/") {
                        alex.id
                    } else {
                        robin.id
                    };
                    // Eine der beiden Rollen wird dabei gelöscht.
                    let role = if path.ends_with("{role}") {
                        files::DELETED_ROLE
                    } else {
                        files::ROLE
                    };
                    let address = path
                        .replace("{project}", &files::PROJECT.to_string())
                        .replace("{role}", &role.to_string())
                        .replace("{user}", "kalender-test")
                        .replace("{account}", &account.to_string())
                        .replace("{*path}", &format!("{}/", kim.id));
                    let answer = server.call(method, &address, &cookie, body).await;
                    has_succeeded |= answer.status.is_success();

                    let setup = server.store.initial_setup().await.unwrap();
                    assert_eq!(setup.local_admin(), Some(kim.id), "{path}");
                }
            }
        }
        // Die Einrichtung ist schon abgeschlossen. Die Anmeldung über OIDC braucht
        // einen Anbieter, ihre Tests stehen in `oidc/tests.rs`. Der Abgleich
        // braucht eine echte Verbindung, siehe `tests/sync.rs`,
        // genauso der zweite Hauptserver, siehe `tests/two_servers.rs` und
        // `tests/failover.rs`. Den Kalender öffnet nur ein App-Passwort, siehe
        // `tests/caldav.rs`.
        let cannot_succeed = [
            "/api/setup",
            "/api/sync",
            // Ohne verbundenes Originalgerät gibt es nichts zu laden, siehe
            // `tests/temp_share.rs`.
            temp_share::PATH,
            "/s/{link}",
            "/s/{link}/{file}",
            "/s/{link}/{file}/checksum",
            // Der Code dafür gilt nur einmal, siehe `tests/failover.rs`.
            "/api/session/handover/accept",
            // Diesen Link gibt es nicht, siehe `auth/calendar_link.rs`.
            "/calendar/{file}",
            // Diesen Link gibt es nicht, siehe `tests/file_links.rs`.
            "/f/{link}",
            "/f/{link}/{entry}",
            "/api/files/links/{link}",
            "/api/peer",
            // Kein Gerät ist eingetragen, siehe `tests/push.rs`.
            "/api/push/test",
            // Braucht Angaben in der Adresse, siehe `tests/file_transfer.rs`.
            "/api/files/content",
            // Dieses Gerät ist nicht festgelegt, siehe `tests/lan_files.rs`.
            "/api/lan-files/contents",
            "/api/lan-files/content",
            "/api/chat/content",
            "/api/gdtf/content",
            "/api/plugins/content",
            "/api/plugins/image",
            "/api/models/content",
            "/api/main-servers/second",
            "/api/main-servers/second/reconnect",
            "/api/main-servers/requests/accept",
            "/api/main-servers/requests/decline",
            "/api/setup/second",
            "/api/setup/second/cancel",
            "/api/main-servers/swap",
            "/api/main-servers/promote",
            "/api/oidc/login",
            "/api/oidc/app-login",
            "/api/oidc/app-session",
            OIDC_CALLBACK_PATH,
            "/api/oidc/settings/test",
            "/api/oidc/settings/test-login",
            "/api/oidc/settings/activate",
            // Dieser Server hat keine Pakete, siehe `tests/app_updates.rs`.
            "/api/app-update/{file}",
            // Dieser Server hat keine Backups, siehe `backup/drive/tests.rs`.
            "/api/backups/drive/client",
            "/api/backups/drive/connect",
            DRIVE_CALLBACK_PATH,
            "/api/backups/drive/plan",
            "/api/backups/drive/paused",
            "/api/backups/drive/upload",
            "/api/backups/drive/disconnect",
        ];
        let can_succeed = !cannot_succeed.contains(&path) && !path.contains("caldav");
        assert_eq!(has_succeeded, can_succeed, "{path}");
    }

    let user = server.sign_in("Alex").await;
    assert_eq!(server.session(&user).await.body["is_admin"], false);
    // Auch keines der dabei angelegten Konten ist Admin.
    let mut created = 0;
    for number in 0..=number {
        let name = AccountName::new(&format!("Neu {number}")).unwrap();
        if server.store.local_login(&name).await.unwrap().is_some() {
            created += 1;
            let cookie = server.sign_in(name.as_str()).await;
            assert_eq!(server.session(&cookie).await.body["is_admin"], false);
        }
    }
    assert_eq!(created, 1);
}

#[tokio::test]
async fn only_admins_create_accounts() {
    let server = Server::with_accounts().await;
    let body = credentials("Neu", PASSWORD);
    let answer = server.post("/api/accounts", "", body.clone()).await;
    assert_eq!(answer.status, 401);
    let alex = server.sign_in("Alex").await;
    let answer = server.post("/api/accounts", &alex, body.clone()).await;
    assert_eq!(answer.status, 403);

    let kim = server.sign_in("Kim").await;
    for (name, password, status) in [
        ("ALEX", PASSWORD, 409),
        ("kim", PASSWORD, 409),
        ("", PASSWORD, 422),
        ("Neu", "elf Zeichen", 422),
        ("Neu", PASSWORD, 201),
    ] {
        let body = credentials(name, password);
        let answer = server.post("/api/accounts", &kim, body).await;
        assert_eq!(answer.status, status, "{name}: {}", answer.body);
    }
}

#[tokio::test]
async fn session_ends_with_signing_out() {
    let server = Server::with_accounts().await;
    assert_eq!(server.session("").await.status, 401);
    assert_eq!(server.session("__Host-ep_session=falsch").await.status, 401);

    let (first, second) = (server.sign_in("alex").await, server.sign_in("Alex").await);
    let answer = server.session(&first).await;
    assert_eq!(answer.status, 200);
    assert_eq!(answer.body["name"], "Alex");
    assert_eq!(answer.headers[header::CACHE_CONTROL], "no-store");

    for _ in 0..2 {
        let answer = server
            .call(Method::DELETE, "/api/session", &first, Value::Null)
            .await;
        assert_eq!(answer.status, 204);
        assert_eq!(cookie_from(&answer.headers), "__Host-ep_session=");
        assert_eq!(server.session(&first).await.status, 401);
    }
    assert_eq!(server.session(&second).await.status, 200);
}

#[tokio::test]
async fn changing_the_password_signs_out_other_devices() {
    let server = Server::with_accounts().await;
    let (own, other) = (server.sign_in("Alex").await, server.sign_in("Alex").await);
    let kim = server.sign_in("Kim").await;
    let change = async |cookie, current, new| {
        let body = json!({ "current_password": current, "new_password": new });
        let answer = server.call(Method::PUT, "/api/password", cookie, body);
        answer.await.status.as_u16()
    };
    assert_eq!(change("", PASSWORD, OTHER_PASSWORD).await, 401);
    assert_eq!(change(&own, OTHER_PASSWORD, OTHER_PASSWORD).await, 403);
    assert_eq!(change(&own, PASSWORD, "zu kurz").await, 422);
    assert_eq!(server.session(&other).await.status, 200);

    assert_eq!(change(&own, PASSWORD, OTHER_PASSWORD).await, 204);
    assert_eq!(server.session(&own).await.status, 200);
    assert_eq!(server.session(&other).await.status, 401);
    assert_eq!(server.session(&kim).await.status, 200);
    for (password, status) in [(PASSWORD, 401), (OTHER_PASSWORD, 204)] {
        let body = credentials("Alex", password);
        assert_eq!(server.post("/api/session", "", body).await.status, status);
    }
}

#[tokio::test]
async fn admins_reset_passwords_of_other_local_accounts() {
    let server = Server::with_accounts().await;
    let devices = [server.sign_in("Alex").await, server.sign_in("Alex").await];
    let kim = server.sign_in("Kim").await;
    let reset = async |cookie, name, password| {
        let body = json!({ "name": name, "new_password": password });
        let path = "/api/accounts/password";
        let answer = server.call(Method::PUT, path, cookie, body).await;
        answer.status.as_u16()
    };

    assert_eq!(reset("", "Alex", OTHER_PASSWORD).await, 401);
    // Ohne Adminstatus geht es bei keinem Konto. Die Antwort verrät auch nicht,
    // welche es gibt.
    for name in ["Alex", "Kim", "Unbekannt", ""] {
        assert_eq!(reset(&devices[0], name, OTHER_PASSWORD).await, 403);
    }
    // Der lokale Admin kommt nur über den Befehl auf dem Server wieder hinein.
    assert_eq!(reset(&kim, "KIM", OTHER_PASSWORD).await, 403);
    assert_eq!(reset(&kim, "Unbekannt", OTHER_PASSWORD).await, 404);
    assert_eq!(reset(&kim, "", OTHER_PASSWORD).await, 422);
    assert_eq!(reset(&kim, "Alex", "zu kurz").await, 422);
    for cookie in devices.iter().chain([&kim]) {
        assert_eq!(server.session(cookie).await.status, 200);
    }

    assert_eq!(reset(&kim, "alex", OTHER_PASSWORD).await, 204);
    for device in &devices {
        assert_eq!(server.session(device).await.status, 401);
    }
    assert_eq!(server.session(&kim).await.status, 200);
    for (name, password, status) in [
        ("Alex", PASSWORD, 401),
        ("Alex", OTHER_PASSWORD, 204),
        ("Kim", PASSWORD, 204),
    ] {
        let body = credentials(name, password);
        assert_eq!(server.post("/api/session", "", body).await.status, status);
    }
}

#[tokio::test]
async fn temporary_password_must_be_replaced_before_anything_else() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    let new = json!({ "name": "Zoe", "password": PASSWORD, "is_temporary": true });
    assert_eq!(server.post("/api/accounts", &kim, new).await.status, 201);
    let devices = [server.sign_in("Zoe").await, server.sign_in("Zoe").await];
    let zoe = &devices[0];
    assert_eq!(server.session(zoe).await.body["needs_new_password"], true);
    assert_eq!(server.session(&kim).await.body["needs_new_password"], false);

    // Der Server hält alles andere zurück, nicht nur die Oberfläche.
    for (method, path) in [
        (Method::GET, "/api/people"),
        (Method::GET, "/api/accounts"),
        (Method::GET, "/api/app-passwords"),
        (Method::GET, "/api/sync"),
        (Method::GET, "/api/main-servers"),
        (Method::GET, "/api/backups"),
        (Method::GET, version::PATH),
    ] {
        let answer = server.call(method, path, zoe, Value::Null).await;
        assert_eq!(answer.status, 403, "{path}");
        assert_eq!(
            answer.body["error"], "Bitte setz zuerst ein eigenes Passwort",
            "{path}"
        );
    }

    let change = async |current, new| {
        let body = json!({ "current_password": current, "new_password": new });
        let answer = server.call(Method::PUT, "/api/password", zoe, body).await;
        answer.status.as_u16()
    };
    assert_eq!(change(PASSWORD, PASSWORD).await, 422);
    assert_eq!(change(PASSWORD, "zu kurz").await, 422);
    assert_eq!(change(OTHER_PASSWORD, OTHER_PASSWORD).await, 403);
    assert_eq!(server.session(zoe).await.body["needs_new_password"], true);

    assert_eq!(change(PASSWORD, OTHER_PASSWORD).await, 204);
    assert_eq!(server.session(zoe).await.body["needs_new_password"], false);
    let names = server
        .call(Method::GET, "/api/people", zoe, Value::Null)
        .await;
    assert_eq!(names.status, 200);
    assert_eq!(server.session(&devices[1]).await.status, 401);
    // Ein selbst gesetztes Passwort darf wie bisher dasselbe bleiben.
    assert_eq!(change(OTHER_PASSWORD, OTHER_PASSWORD).await, 204);
}

#[tokio::test]
async fn reset_password_can_be_temporary() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    for is_temporary in [true, false] {
        let body = json!({
            "name": "Alex", "new_password": PASSWORD, "is_temporary": is_temporary,
        });
        let path = "/api/accounts/password";
        let answer = server.call(Method::PUT, path, &kim, body).await;
        assert_eq!(answer.status, 204);
        let alex = server.sign_in("Alex").await;
        let session = server.session(&alex).await.body;
        assert_eq!(session["needs_new_password"], is_temporary);
    }
}

#[tokio::test]
async fn person_with_temporary_password_can_sign_out() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    let new = json!({ "name": "Zoe", "password": PASSWORD, "is_temporary": true });
    assert_eq!(server.post("/api/accounts", &kim, new).await.status, 201);
    let zoe = server.sign_in("Zoe").await;
    let answer = server
        .call(Method::DELETE, "/api/session", &zoe, Value::Null)
        .await;
    assert_eq!(answer.status, 204);
    assert_eq!(server.session(&zoe).await.status, 401);
}

#[tokio::test]
async fn guessing_is_slowed_down_without_revealing_accounts() {
    let server = Server::with_accounts().await;
    let mut answers = Vec::new();
    for name in ["Alex", "Unbekannt"] {
        for _ in 0..5 {
            let body = credentials(name, OTHER_PASSWORD);
            let answer = server.post("/api/session", "", body).await;
            assert_eq!(answer.status, 401);
            answers.push(answer.body);
        }
        // Auch das richtige Passwort muss jetzt warten.
        let body = credentials(name, PASSWORD);
        let answer = server.post("/api/session", "", body).await;
        assert_eq!(answer.status, 429);
        let seconds = answer.headers[header::RETRY_AFTER].to_str().unwrap();
        assert!((1..=5).contains(&seconds.parse::<u32>().unwrap()));
    }
    answers.dedup();
    assert_eq!(answers.len(), 1);
    // Andere Konten sind nicht betroffen.
    server.sign_in("Kim").await;
}

#[tokio::test]
async fn guessing_with_a_stolen_session_is_slowed_down_too() {
    let server = Server::with_accounts().await;
    let alex = server.sign_in("Alex").await;
    let mut statuses = Vec::new();
    for _ in 0..6 {
        let body = json!({ "current_password": "falsch", "new_password": OTHER_PASSWORD });
        let answer = server.call(Method::PUT, "/api/password", &alex, body).await;
        statuses.push(answer.status.as_u16());
    }
    assert_eq!(statuses, [403, 403, 403, 403, 403, 429]);
}

#[tokio::test]
async fn other_websites_cannot_change_anything() {
    let server = Server::with_accounts().await;
    let kim = server.sign_in("Kim").await;
    for (site, status) in [
        ("cross-site", 403),
        ("same-site", 403),
        ("same-origin", 201),
    ] {
        let request = Request::post("/api/accounts")
            .header(header::COOKIE, &kim)
            .header("sec-fetch-site", site);
        let answer = server.send(request, credentials("Neu", PASSWORD)).await;
        assert_eq!(answer.status, status, "{site}");
    }
    // Ein Formular einer fremden Seite kann kein JSON schicken.
    let request = Request::post("/api/session")
        .header(header::CONTENT_TYPE, "text/plain")
        .body(Body::from(credentials("Kim", PASSWORD).to_string()))
        .unwrap();
    let response = server.router.clone().oneshot(request).await.unwrap();
    assert_eq!(response.status(), 415);
}

#[tokio::test]
async fn everyone_manages_only_their_own_app_passwords() {
    let server = Server::with_accounts().await;
    let (kim, alex) = (server.sign_in("Kim").await, server.sign_in("Alex").await);
    let path = "/api/app-passwords";
    let body = json!({ "label": " Handy " });
    assert_eq!(server.post(path, "", body.clone()).await.status, 401);
    for label in ["", "  ", &"x".repeat(65)] {
        let answer = server.post(path, &alex, json!({ "label": label })).await;
        assert_eq!(answer.status, 422);
    }

    let created = server.post(path, &alex, body.clone()).await;
    assert_eq!(created.status, 201);
    let other = server.post(path, &alex, body).await;
    assert_ne!(created.body["user"], other.body["user"]);
    assert_ne!(created.body["password"], other.body["password"]);

    let list = async |cookie| {
        let answer = server.call(Method::GET, path, cookie, Value::Null).await;
        assert_eq!(answer.status, 200);
        answer.body.as_array().unwrap().clone()
    };
    let own = list(&alex).await;
    assert_eq!(own.len(), 2);
    for entry in &own {
        assert_eq!(entry["label"], "Handy");
        assert!(entry.get("password").is_none());
    }
    assert!(list(&kim).await.is_empty());

    let one = format!("{path}/{}", created.body["user"].as_str().unwrap());
    for (cookie, status) in [("", 401), (&kim, 404), (&alex, 204), (&alex, 404)] {
        let answer = server.call(Method::DELETE, &one, cookie, Value::Null).await;
        assert_eq!(answer.status, status);
    }
    let left = list(&alex).await;
    assert_eq!(left.len(), 1);
    assert_eq!(left[0]["user"], other.body["user"]);
}
