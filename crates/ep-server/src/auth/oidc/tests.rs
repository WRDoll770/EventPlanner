//! Prüft die Anmeldung mit einem nachgebauten Anbieter. Er liefert jedes
//! gewünschte Token, auch falsche. Mit einem echten Keycloak prüft
//! `scripts/test-keycloak.sh`.

use std::{
    collections::HashMap,
    sync::{Arc, LazyLock, Mutex},
    time::SystemTime,
};

use axum::{
    Json, Router,
    http::{
        HeaderValue, Method, Request, StatusCode,
        header::{AUTHORIZATION, LOCATION},
    },
    routing::{get, post},
};
use ep_core::{MainServer, ServerList, Term};
use ep_store::LoginSource;
use ep_sync::{SecretKey, client::device_key};
use openidconnect::{
    Audience, EndUserEmail, EndUserUsername, IdToken, IssuerUrl, JsonWebKeyId, JsonWebKeySet,
    PrivateSigningKey, StandardClaims, SubjectIdentifier,
    core::{CoreJwsSigningAlgorithm, CoreRsaPrivateSigningKey},
};
use rsa::{RsaPrivateKey, pkcs1::EncodeRsaPrivateKey, pkcs8::LineEnding, rand_core::OsRng};
use serde_json::json;
use tokio::{net::TcpListener, sync::Barrier, task::JoinHandle};

use super::*;
use crate::auth::{
    OIDC_CALLBACK_PATH,
    tests::{Answer, PASSWORD, Server, cookie_from, credentials},
};

const CLIENT_ID: &str = "event-planner";
const ACCESS_ROLE: &str = "planner";
const ADMIN_ROLE: &str = "planner-admin";
const HOUR: Duration = Duration::from_secs(60 * 60);

static KEY: LazyLock<CoreRsaPrivateSigningKey> = LazyLock::new(generate_key);

fn generate_key() -> CoreRsaPrivateSigningKey {
    let key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
    let pem = key.to_pkcs1_pem(LineEnding::LF).unwrap();
    CoreRsaPrivateSigningKey::from_pem(&pem, Some(JsonWebKeyId::new("test".to_owned()))).unwrap()
}

mod app_login;
mod recheck;
mod settings;

/// Was im Token steht. Ohne Änderung ist es gültig.
struct TokenPlan {
    subject: &'static str,
    username: &'static str,
    roles: Value,
    issuer: Option<&'static str>,
    audience: Vec<&'static str>,
    expires_at: SystemTime,
    nonce: Option<&'static str>,
    key: Option<CoreRsaPrivateSigningKey>,
}

impl TokenPlan {
    /// Mit der Zugangsrolle und diesen Rollen.
    fn new(roles: &[&str]) -> Self {
        Self::with_only(&[&[ACCESS_ROLE], roles].concat())
    }

    fn with_only(roles: &[&str]) -> Self {
        Self {
            subject: "4711",
            username: "robin",
            roles: json!({ "realm_access": { "roles": roles } }),
            issuer: None,
            audience: vec![CLIENT_ID],
            expires_at: SystemTime::now() + HOUR,
            nonce: None,
            key: None,
        }
    }
}

/// Ein Anbieter, der sich auf einem eigenen Port wie Keycloak verhält.
struct Provider {
    issuer: String,
    /// Antwort des Anbieters auf den nächsten Code, dazu die erwartete Prüfsumme
    /// des PKCE-Geheimnisses.
    next: Arc<Mutex<Option<(String, String)>>>,
    refresh: Arc<Mutex<Refresh>>,
    task: JoinHandle<()>,
}

/// Status und Inhalt.
type Reply = (u16, Value);

/// Wie der Anbieter auf Nachfragen antwortet.
struct Refresh {
    /// Was er anbietet, `None` ohne Angabe.
    scopes: Option<Vec<&'static str>>,
    /// Was die Antwort auf eine Anmeldung zusätzlich enthält. `NUMMER` steht
    /// für eine laufende Nummer.
    login_extra: Value,
    logins: usize,
    /// Antwort auf ein Token, mit Status.
    answer: Box<dyn FnMut(&str) -> Reply + Send>,
    /// Alle Token, mit denen der Server nachgefragt hat.
    asked: Vec<String>,
    /// Wie sich der Server zuletzt als Client ausgewiesen hat.
    client: String,
    /// Hält jede Antwort auf, siehe [`Provider::pause`].
    gate: Option<Arc<Barrier>>,
}

impl Default for Refresh {
    fn default() -> Self {
        Self {
            scopes: Some(vec!["openid", "profile", "offline_access"]),
            login_extra: json!({ "refresh_token": "geheim-dauer-NUMMER" }),
            logins: 0,
            answer: Box::new(|_| panic!("unerwartete Nachfrage")),
            asked: Vec::new(),
            client: String::new(),
            gate: None,
        }
    }
}

impl Provider {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let issuer = format!("http://{}", listener.local_addr().unwrap());
        let refresh = Arc::new(Mutex::new(Refresh::default()));
        let (offered, refreshes) = (refresh.clone(), refresh.clone());
        let metadata = json!({
            "issuer": issuer,
            "authorization_endpoint": format!("{issuer}/auth"),
            "token_endpoint": format!("{issuer}/token"),
            "jwks_uri": format!("{issuer}/keys"),
            "response_types_supported": ["code"],
            "subject_types_supported": ["public"],
            "id_token_signing_alg_values_supported": ["RS256"],
        });
        let metadata = async move || {
            let mut metadata = metadata.clone();
            if let Some(scopes) = &offered.lock().unwrap().scopes {
                metadata["scopes_supported"] = json!(scopes);
            }
            Json(metadata)
        };
        let keys = Json(JsonWebKeySet::new(vec![KEY.as_verification_key()]));
        let next = Arc::new(Mutex::new(None::<(String, String)>));
        let answers = next.clone();
        let token = move |headers: HeaderMap, body: String| async move {
            let gate = refreshes.lock().unwrap().gate.clone();
            if let Some(gate) = gate {
                gate.wait().await;
                gate.wait().await;
            }
            let form = query(&Url::parse(&format!("http://localhost/?{body}")).unwrap());
            let mut refresh = refreshes.lock().unwrap();
            let client = headers.get(AUTHORIZATION);
            refresh.client = client.map_or("", |text| text.to_str().unwrap()).to_owned();
            if form["grant_type"] == "refresh_token" {
                let token = &form["refresh_token"];
                refresh.asked.push(token.clone());
                let (status, body) = (refresh.answer)(token);
                return (StatusCode::from_u16(status).unwrap(), Json(body)).into_response();
            }
            let (answer, challenge) = answers.lock().unwrap().take().expect("unerwarteter Code");
            let verifier = PkceCodeVerifier::new(form["code_verifier"].clone());
            let actual = PkceCodeChallenge::from_code_verifier_sha256(&verifier);
            assert_eq!(actual.as_str(), challenge);
            assert_eq!(form["code"], "ein-code");
            refresh.logins += 1;
            let extra = refresh.login_extra.to_string();
            let extra = extra.replace("NUMMER", &refresh.logins.to_string());
            token_response(&answer, serde_json::from_str(&extra).unwrap()).into_response()
        };
        let router = Router::new()
            .route("/.well-known/openid-configuration", get(metadata))
            .route("/keys", get(async || keys))
            .route("/token", post(token));
        let task = tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
        Self {
            issuer,
            next,
            refresh,
            task,
        }
    }

    /// Hält ab jetzt jede Antwort auf. Nach dem ersten `wait` ist die Anfrage
    /// angekommen, nach dem zweiten geht die Antwort heraus.
    fn pause(&self) -> Arc<Barrier> {
        let gate = Arc::new(Barrier::new(2));
        self.refresh.lock().unwrap().gate = Some(gate.clone());
        gate
    }

    /// Neue Anfragen beantwortet der Anbieter wieder sofort.
    fn resume(&self) {
        self.refresh.lock().unwrap().gate = None;
    }

    fn config(&self) -> OidcConfig {
        OidcConfig {
            issuer: IssuerUrl::new(self.issuer.clone()).unwrap(),
            client_id: CLIENT_ID.to_owned(),
            client_secret: Some("client-geheimnis".to_owned()),
            redirect_urls: vec![callback_url("https://plan.example.com")],
            access_role: Some(ACCESS_ROLE.to_owned()),
            admin_role: Some(ADMIN_ROLE.to_owned()),
            roles_claim: "realm_access.roles".to_owned(),
        }
    }

    fn sign(&self, plan: &TokenPlan, nonce: &str) -> String {
        let Value::Object(extra) = plan.roles.clone() else {
            panic!("Rollen müssen ein Objekt sein");
        };
        let audiences = plan
            .audience
            .iter()
            .map(|name| Audience::new((*name).to_owned()));
        let claims = Claims::new(
            IssuerUrl::new(plan.issuer.unwrap_or(&self.issuer).to_owned()).unwrap(),
            audiences.collect(),
            plan.expires_at.into(),
            SystemTime::now().into(),
            StandardClaims::new(SubjectIdentifier::new(plan.subject.to_owned()))
                .set_preferred_username(Some(EndUserUsername::new(plan.username.to_owned())))
                .set_email(Some(EndUserEmail::new("alex@example.com".to_owned()))),
            ExtraClaims(extra),
        )
        .set_nonce(Some(Nonce::new(plan.nonce.unwrap_or(nonce).to_owned())));
        let key = plan.key.as_ref().unwrap_or(&KEY);
        let token: IdToken<_, _, CoreJweContentEncryptionAlgorithm, _> = IdToken::new(
            claims,
            key,
            CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256,
            None,
            None,
        )
        .unwrap();
        token.to_string()
    }

    /// Meldet sich mit diesem Token an. Liefert die Antwort auf den Rücksprung.
    async fn sign_in(&self, server: &Server, plan: &TokenPlan) -> Answer {
        self.answer_login(server, begin(server).await, plan).await
    }

    async fn answer_login(&self, server: &Server, started: Started, plan: &TokenPlan) -> Answer {
        let token = self.sign(plan, &started.query["nonce"]);
        let challenge = started.query["code_challenge"].clone();
        *self.next.lock().unwrap() = Some((token, challenge));
        started.come_back(server, "ein-code").await
    }
}

/// Eine gelungene Antwort mit Token, ergänzt um `extra`.
fn token_response(id_token: &str, extra: Value) -> Json<Value> {
    let mut body = json!({
        "access_token": "geheim-zugriff",
        "token_type": "Bearer",
        "id_token": id_token,
    });
    let Value::Object(extra) = extra else {
        panic!("Zusätze müssen ein Objekt sein");
    };
    body.as_object_mut().unwrap().extend(extra);
    Json(body)
}

fn callback_url(address: &str) -> RedirectUrl {
    RedirectUrl::new(format!("{address}{OIDC_CALLBACK_PATH}")).unwrap()
}

fn query(url: &Url) -> HashMap<String, String> {
    url.query_pairs().into_owned().collect()
}

/// Ein Browser, der gerade beim Anbieter ist.
struct Started {
    /// Was der Server dem Anbieter über den Browser mitgibt.
    query: HashMap<String, String>,
    cookie: String,
}

async fn begin(server: &Server) -> Started {
    Started::new(&open(server, "/api/oidc/login", "").await)
}

impl Started {
    /// Liest die Weiterleitung zum Anbieter.
    fn new(answer: &Answer) -> Self {
        assert_eq!(answer.status, 303, "{}", answer.text);
        let url = Url::parse(answer.headers[LOCATION].to_str().unwrap()).unwrap();
        assert_eq!(url.path(), "/auth");
        Self {
            query: query(&url),
            cookie: cookie_from(&answer.headers),
        }
    }

    async fn come_back(&self, server: &Server, code: &str) -> Answer {
        let path = format!(
            "{OIDC_CALLBACK_PATH}?state={}&code={code}",
            self.query["state"]
        );
        open(server, &path, &self.cookie).await
    }
}

/// Öffnet eine Adresse so, wie der Browser es nach dem Anbieter tut.
async fn open(server: &Server, path: &str, cookie: &str) -> Answer {
    let request = Request::get(path)
        .header("cookie", cookie)
        .header("sec-fetch-site", "cross-site");
    server.send(request, Value::Null).await
}

/// Prüft, dass die Anmeldung gelungen ist, und liefert das Cookie der Sitzung.
fn session_cookie(answer: &Answer) -> String {
    assert_eq!(answer.status, 303);
    assert_eq!(answer.headers[LOCATION], "/");
    let cookie = cookie_from(&answer.headers);
    assert!(cookie.starts_with("__Host-ep_session="));
    cookie
}

fn assert_no_session(answer: &Answer, status: u16) {
    assert_eq!(answer.status, status);
    assert_eq!(answer.headers.get(SET_COOKIE), None);
}

async fn start() -> (Provider, Server) {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(Some(provider.config())).await;
    (provider, server)
}

#[tokio::test]
async fn first_login_creates_an_account_and_later_ones_find_it() {
    let (provider, server) = start().await;
    let mut plan = TokenPlan::new(&["user"]);
    let cookie = session_cookie(&provider.sign_in(&server, &plan).await);
    let first = server.session(&cookie).await.body;
    assert_eq!(first["name"], "robin");
    assert_eq!(first["is_admin"], false);
    assert_eq!(first["is_local"], false);

    // Beim Anbieter umbenannt, aber dieselbe Person.
    plan.username = "robin.neu";
    let cookie = session_cookie(&provider.sign_in(&server, &plan).await);
    let second = server.session(&cookie).await.body;
    assert_eq!(second["name"], "robin.neu");
    assert_eq!(second["id"], first["id"]);

    // Umgekehrt ist derselbe Name noch nicht dieselbe Person.
    plan.subject = "4712";
    let cookie = session_cookie(&provider.sign_in(&server, &plan).await);
    assert_ne!(server.session(&cookie).await.body["id"], first["id"]);
}

#[tokio::test]
async fn browser_receives_no_token_of_the_provider() {
    let (provider, server) = start().await;
    let started = begin(&server).await;
    assert_eq!(started.query["code_challenge_method"], "S256");
    assert_eq!(started.query["response_type"], "code");
    assert_eq!(
        started.query["redirect_uri"],
        "https://plan.example.com/api/oidc/callback"
    );

    let answer = provider.sign_in(&server, &TokenPlan::new(&[])).await;
    let cookies: Vec<_> = answer
        .headers
        .get_all(SET_COOKIE)
        .iter()
        .map(|cookie| {
            cookie
                .to_str()
                .unwrap()
                .split(['=', ';'])
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(cookies.len(), 2);
    // Ein eigener Zufallswert, und der Anmeldeversuch wird gelöscht.
    assert_eq!(
        (cookies[0][0], cookies[0][1].len()),
        ("__Host-ep_session", 64)
    );
    assert_eq!((cookies[1][0], cookies[1][1]), ("__Host-ep_login", ""));
    assert_eq!(answer.body, Value::Null);
}

#[tokio::test]
async fn admin_status_follows_the_role_of_the_latest_login() {
    let (provider, server) = start().await;
    let admin = TokenPlan::new(&["user", ADMIN_ROLE]);
    let first = session_cookie(&provider.sign_in(&server, &admin).await);
    assert_eq!(server.session(&first).await.body["is_admin"], true);
    let create = async |cookie: &str, name| {
        let answer = server.call(
            Method::POST,
            "/api/accounts",
            cookie,
            credentials(name, PASSWORD),
        );
        answer.await.status.as_u16()
    };
    assert_eq!(create(&first, "Neu 1").await, 201);
    let kim = server.sign_in("Kim").await;
    // Ob die Nutzerverwaltung die Person als Admin zeigt.
    let is_listed_as_admin = async || {
        let list = server.call(Method::GET, "/api/accounts", &kim, Value::Null);
        let list = list.await.body;
        let mut others = list.as_array().unwrap().iter();
        others.find(|account| account["is_local"] == false).unwrap()["is_admin"].clone()
    };
    assert_eq!(is_listed_as_admin().await, true);

    // Rolle entzogen: Nach der nächsten Anmeldung gilt das auch am ersten Gerät.
    let revoked = TokenPlan::new(&["user"]);
    let second = session_cookie(&provider.sign_in(&server, &revoked).await);
    for cookie in [&first, &second] {
        assert_eq!(server.session(cookie).await.body["is_admin"], false);
        assert_eq!(create(cookie, "Neu 2").await, 403);
    }
    assert_eq!(is_listed_as_admin().await, false);
}

#[tokio::test]
async fn admin_from_the_provider_resets_every_local_password_except_the_local_admins() {
    let (provider, server) = start().await;
    let admin = TokenPlan::new(&["user", ADMIN_ROLE]);
    let robin = session_cookie(&provider.sign_in(&server, &admin).await);
    let kim = server.sign_in("Kim").await;
    let reset = async |name| {
        let body = json!({ "name": name, "new_password": "Nebelmaschine-82" });
        let path = "/api/accounts/password";
        let answer = server.call(Method::PUT, path, &robin, body).await;
        answer.status.as_u16()
    };

    assert_eq!(reset("Kim").await, 403);
    // Das eigene Konto hat kein Passwort im Event Planner und bekommt auch keins.
    assert_eq!(reset("robin").await, 404);
    assert_eq!(server.session(&robin).await.status, 200);
    assert_eq!(server.session(&kim).await.status, 200);
    server.sign_in("Kim").await;

    assert_eq!(reset("Alex").await, 204);
    let body = credentials("Alex", "Nebelmaschine-82");
    let answer = server.call(Method::POST, "/api/session", "", body).await;
    assert_eq!(answer.status, 204);
}

#[tokio::test]
async fn only_configured_roles_at_the_configured_place_count() {
    let (provider, server) = start().await;
    for roles in [
        json!({}),
        json!({ "roles": [ACCESS_ROLE, ADMIN_ROLE], "is_admin": true }),
        json!({ "realm_access": ADMIN_ROLE }),
        json!({ "realm_access": { "roles": ACCESS_ROLE } }),
        json!({ "realm_access": { "roles": [{ "name": ADMIN_ROLE }] } }),
        json!({ "realm_access": { "roles": ["PLANNER-ADMIN", "Planner", "crew", ""] } }),
        json!({ "resource_access": { "other": { "roles": [ACCESS_ROLE, ADMIN_ROLE] } } }),
    ] {
        let mut plan = TokenPlan::new(&[]);
        plan.roles = roles.clone();
        let answer = provider.sign_in(&server, &plan).await;
        assert_no_session(&answer, 403);
        assert!(
            answer.text.contains("nicht freigeschaltet"),
            "{}",
            answer.text
        );
    }
    // Es entsteht auch kein Konto.
    let accounts = server.store.accounts().await.unwrap();
    assert!(
        accounts
            .iter()
            .all(|account| account.source == LoginSource::Local)
    );

    // Andere Anbieter schreiben Rollen woandershin.
    let mut config = provider.config();
    config.roles_claim = "groups".to_owned();
    let server = server.restart(Some(config)).await;
    let mut plan = TokenPlan::new(&[]);
    plan.roles = json!({ "groups": [ADMIN_ROLE] });
    let cookie = session_cookie(&provider.sign_in(&server, &plan).await);
    assert_eq!(server.session(&cookie).await.body["is_admin"], true);
}

#[tokio::test]
async fn admin_role_alone_is_enough_to_sign_in() {
    let (provider, server) = start().await;
    let plan = TokenPlan::with_only(&[ADMIN_ROLE]);
    let cookie = session_cookie(&provider.sign_in(&server, &plan).await);
    assert_eq!(server.session(&cookie).await.body["is_admin"], true);
}

#[tokio::test]
async fn refused_login_also_ends_older_sessions() {
    let (provider, server) = start().await;
    let device = session_cookie(&provider.sign_in(&server, &TokenPlan::new(&[])).await);
    let mut sam = TokenPlan::new(&[]);
    sam.subject = "4712";
    let other = session_cookie(&provider.sign_in(&server, &sam).await);

    let revoked = TokenPlan::with_only(&["crew"]);
    assert_no_session(&provider.sign_in(&server, &revoked).await, 403);
    assert_eq!(server.session(&device).await.status, 401);
    assert_eq!(server.session(&other).await.status, 200);

    // Mit der Rolle geht es wieder, und die alte Sitzung bleibt beendet.
    session_cookie(&provider.sign_in(&server, &TokenPlan::new(&[])).await);
    assert_eq!(server.session(&device).await.status, 401);
}

#[tokio::test]
async fn existing_sessions_need_the_access_role_that_is_configured_now() {
    let (provider, mut server) = start().await;
    let user = session_cookie(&provider.sign_in(&server, &TokenPlan::new(&[])).await);
    let admin = TokenPlan {
        subject: "4712",
        ..TokenPlan::with_only(&[ADMIN_ROLE])
    };
    let admin = session_cookie(&provider.sign_in(&server, &admin).await);
    for (access_role, status) in [
        (Some("other"), 401),
        // So startet ein Server, bei dem sie noch nie eingestellt war.
        (None, 401),
        (Some(ACCESS_ROLE), 200),
    ] {
        let mut config = provider.config();
        config.access_role = access_role.map(str::to_owned);
        server = server.restart(Some(config)).await;
        assert_eq!(server.session(&user).await.status, status);
        assert_eq!(server.session(&admin).await.status, 200);
    }
}

#[tokio::test]
async fn changed_settings_apply_to_existing_sessions() {
    let (provider, server) = start().await;
    let admin = TokenPlan::new(&[ADMIN_ROLE]);
    let cookie = session_cookie(&provider.sign_in(&server, &admin).await);

    let mut other_role = provider.config();
    other_role.admin_role = Some("other".to_owned());
    let mut no_role = provider.config();
    no_role.admin_role = None;
    let mut other_issuer = provider.config();
    other_issuer.issuer = IssuerUrl::new("https://other.example.com".to_owned()).unwrap();
    let mut server = server;
    for (config, status, is_admin) in [
        (Some(other_role), 200, json!(false)),
        (Some(no_role), 200, json!(false)),
        (Some(other_issuer), 401, Value::Null),
        (None, 401, Value::Null),
        (Some(provider.config()), 200, json!(true)),
    ] {
        server = server.restart(config).await;
        let answer = server.session(&cookie).await;
        assert_eq!(answer.status, status);
        assert_eq!(answer.body["is_admin"], is_admin);
    }
}

#[tokio::test]
async fn invalid_tokens_are_rejected() {
    let (provider, server) = start().await;
    let plan = || TokenPlan::new(&[ADMIN_ROLE]);
    let invalid = [
        (
            "abgelaufen",
            TokenPlan {
                expires_at: SystemTime::now() - HOUR,
                ..plan()
            },
        ),
        (
            "gerade abgelaufen",
            TokenPlan {
                expires_at: SystemTime::now() - Duration::from_secs(1),
                ..plan()
            },
        ),
        (
            "falscher Aussteller",
            TokenPlan {
                issuer: Some("https://evil.example.com"),
                ..plan()
            },
        ),
        (
            "falsche Zielgruppe",
            TokenPlan {
                audience: vec!["other"],
                ..plan()
            },
        ),
        (
            "keine Zielgruppe",
            TokenPlan {
                audience: vec![],
                ..plan()
            },
        ),
        (
            "weitere Zielgruppe",
            TokenPlan {
                audience: vec![CLIENT_ID, "other"],
                ..plan()
            },
        ),
        (
            "fremder Anmeldeversuch",
            TokenPlan {
                nonce: Some("other"),
                ..plan()
            },
        ),
        (
            "fremder Schlüssel",
            TokenPlan {
                key: Some(generate_key()),
                ..plan()
            },
        ),
    ];
    for (reason, plan) in invalid {
        let answer = provider.sign_in(&server, &plan).await;
        assert_eq!(answer.status, 401, "{reason}");
        assert_no_session(&answer, 401);
    }
    // Ohne die Fehler gelingt es. Sonst prüfte der Test nichts.
    session_cookie(&provider.sign_in(&server, &plan()).await);
}

#[tokio::test]
async fn unsigned_token_is_rejected() {
    let (provider, server) = start().await;
    let started = begin(&server).await;
    let signed = provider.sign(&TokenPlan::new(&[ADMIN_ROLE]), &started.query["nonce"]);
    let payload = signed.split('.').nth(1).unwrap();
    // Der Anfang heißt {"alg":"none"}.
    let unsigned = format!("eyJhbGciOiJub25lIn0.{payload}.");
    *provider.next.lock().unwrap() = Some((unsigned, started.query["code_challenge"].clone()));
    assert_no_session(&started.come_back(&server, "ein-code").await, 401);
}

#[tokio::test]
async fn return_works_only_in_the_browser_that_started() {
    let (provider, server) = start().await;
    let (own, other) = (begin(&server).await, begin(&server).await);
    let state = &own.query["state"];
    for (path, cookie) in [
        (
            format!("{OIDC_CALLBACK_PATH}?state={state}&code=ein-code"),
            "",
        ),
        (
            format!("{OIDC_CALLBACK_PATH}?state={state}&code=ein-code"),
            other.cookie.as_str(),
        ),
        (
            format!("{OIDC_CALLBACK_PATH}?code=ein-code"),
            own.cookie.as_str(),
        ),
        (OIDC_CALLBACK_PATH.to_owned(), ""),
    ] {
        assert_no_session(&open(&server, &path, cookie).await, 400);
    }
    // Abgebrochen beim Anbieter.
    let path = format!("{OIDC_CALLBACK_PATH}?state={state}&error=access_denied");
    assert_no_session(&open(&server, &path, &own.cookie).await, 401);
    // Der Anbieter wurde nie nach einem Token gefragt.
    assert!(provider.next.lock().unwrap().is_none());
}

#[tokio::test]
async fn same_name_and_email_do_not_take_over_a_local_account() {
    let (provider, server) = start().await;
    let mut plan = TokenPlan::new(&[]);
    // Beide gibt es schon als lokales Konto, „Kim“ ist der lokale Admin. Eine
    // E-Mail haben lokale Konten nicht, das Token enthält aber immer eine.
    for name in ["Alex", "Kim"] {
        plan.username = name;
        let cookie = session_cookie(&provider.sign_in(&server, &plan).await);
        let session = server.session(&cookie).await.body;
        let local = server.session(&server.sign_in(name).await).await.body;
        assert_eq!(
            (&session["name"], &local["name"]),
            (&json!(name), &json!(name))
        );
        assert_ne!(session["id"], local["id"]);
        assert_eq!(session["is_admin"], false);
        assert_eq!(local["is_admin"], name == "Kim");

        // Auch das Passwort des lokalen Kontos ist tabu, selbst wenn es stimmt.
        let body = json!({ "current_password": PASSWORD, "new_password": "Nebelmaschine-82" });
        let answer = server
            .call(Method::PUT, "/api/password", &cookie, body)
            .await;
        assert_eq!(answer.status, 409);
        server.sign_in(name).await;
    }
}

#[tokio::test]
async fn local_login_works_without_the_provider() {
    let (provider, server) = start().await;
    let started = begin(&server).await;
    let cookie = session_cookie(&provider.sign_in(&server, &TokenPlan::new(&[])).await);
    provider.task.abort();
    assert!(provider.task.await.unwrap_err().is_cancelled());

    // Auch ein Neustart gelingt ohne ihn.
    let config = OidcConfig {
        issuer: IssuerUrl::new(provider.issuer.clone()).unwrap(),
        ..Provider::start().await.config()
    };
    let server = server.restart(Some(config)).await;
    assert_no_session(&open(&server, "/api/oidc/login", "").await, 503);
    assert_no_session(&started.come_back(&server, "ein-code").await, 503);
    server.sign_in("Kim").await;
    // Wer schon angemeldet ist, bleibt es.
    assert_eq!(server.session(&cookie).await.status, 200);
}

#[tokio::test]
async fn return_address_matches_the_called_one() {
    let provider = Provider::start().await;
    let mut config = provider.config();
    config.redirect_urls = [
        "https://s1.example.com",
        "https://s2.example.com:8443",
        "http://localhost:8080",
    ]
    .map(callback_url)
    .to_vec();
    let several = Oidc::new(config);
    let single = Oidc::new(provider.config());
    for (host, expected) in [
        ("s1.example.com", Some("https://s1.example.com")),
        ("S1.example.com:443", Some("https://s1.example.com")),
        ("s2.example.com:8443", Some("https://s2.example.com:8443")),
        ("localhost:8080", Some("http://localhost:8080")),
        ("s2.example.com", None),
        ("localhost", None),
        ("evil.example.com", None),
        ("", None),
    ] {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, HeaderValue::from_static(host));
        let expected = expected.map(callback_url);
        assert_eq!(several.redirect_url(&headers), expected.as_ref(), "{host}");
        assert!(single.redirect_url(&headers).is_some());
    }
    assert_eq!(several.redirect_url(&HeaderMap::new()), None);

    // Von Server 2 weitergeleitet: Dorthin muss der Browser auch zurück.
    let mut headers = HeaderMap::new();
    headers.insert(HOST, HeaderValue::from_static("s1.example.com"));
    headers.insert(
        FORWARDED_HOST,
        HeaderValue::from_static("s2.example.com:8443"),
    );
    let expected = callback_url("https://s2.example.com:8443");
    assert_eq!(several.redirect_url(&headers), Some(&expected));
}

/// Server 1 ist nicht erreichbar, und dieser hier ist Server 2.
#[tokio::test]
async fn only_known_accounts_sign_in_while_the_first_server_is_gone() {
    let (provider, server) = start().await;
    let known = TokenPlan::new(&["user"]);
    session_cookie(&provider.sign_in(&server, &known).await);
    let own = device_key(&server.store).await.unwrap().public();
    let first = SecretKey::from_bytes(&[7; 32]);
    let main_server = |key: ep_sync::PublicKey, port: u16| MainServer {
        key: key.into(),
        address: format!("http://127.0.0.1:{port}"),
    };
    // Dort lauscht niemand.
    let one = main_server(first.public(), 9);
    let list = ServerList::from_parts(Term::default(), one, Some(main_server(own, 10)));
    let lists = [first.sign_list(list.unwrap())];
    assert!(server.store.add_server_lists(None, &lists).await.unwrap());
    let accounts = server.store.accounts().await.unwrap().len();
    let server = server.restart(Some(provider.config())).await;

    let cookie = loop {
        let answer = open(&server, "/api/oidc/login", "").await;
        if answer.status == 303 {
            break session_cookie(&provider.sign_in(&server, &known).await);
        }
        assert_eq!(answer.status, 503, "{}", answer.text);
        tokio::time::sleep(Duration::from_millis(200)).await;
    };
    assert_eq!(server.session(&cookie).await.body["name"], "robin");

    let mut unknown = TokenPlan::new(&["user"]);
    unknown.subject = "4712";
    let answer = provider.sign_in(&server, &unknown).await;
    assert_no_session(&answer, 503);
    assert!(answer.text.contains("Server 1"), "{}", answer.text);
    assert_eq!(server.store.accounts().await.unwrap().len(), accounts);
}

#[tokio::test]
async fn unused_provider_is_explained() {
    let server = Server::with_accounts_and_oidc(None).await;
    for path in ["/api/oidc/login", OIDC_CALLBACK_PATH] {
        assert_no_session(&open(&server, path, "").await, 404);
    }
}

#[test]
fn account_id_depends_on_provider_and_person_only() {
    let id = |issuer, subject| account_id(&IssuerUrl::new(issuer).unwrap(), subject);
    let a = || "https://a.example.com".to_owned();
    // Fester Wert: Er steht in Datenbanken und darf sich nie ändern.
    assert_eq!(id(a(), "1").to_string(), "a4d6bfd7694e2336fb987d712bf9b729");
    assert_ne!(id(a(), "1"), id(a(), "2"));
    assert_ne!(id(a(), "1"), id("https://b.example.com".to_owned(), "1"));
}

#[test]
fn unusual_names_are_shortened_instead_of_rejected() {
    let name = |text: &str| account_name(text).map(|name| name.as_str().to_owned());
    assert_eq!(name(" robin\n").as_deref(), Some("robin"));
    assert_eq!(name("ro\0bin").as_deref(), Some("robin"));
    assert_eq!(
        name(&"ä".repeat(200)),
        Some("ä".repeat(AccountName::MAX_CHARS))
    );
    assert_eq!(name(" \n"), None);
}
