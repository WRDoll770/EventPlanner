//! Prüft das Einrichten im laufenden Betrieb.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use ep_core::WallTime;
use rustls::{CertificateError, ServerConfig, pki_types::PrivateKeyDer};
use tempfile::TempDir;
use tokio_rustls::TlsAcceptor;

use super::*;
use crate::auth::oidc::settings::{certificate_problem, rejected_certificate};

const SETTINGS: &str = "/api/oidc/settings";
const TEST: &str = "/api/oidc/settings/test";
const TEST_LOGIN: &str = "/api/oidc/settings/test-login";
const ACTIVATE: &str = "/api/oidc/settings/activate";
const TURN_OFF: &str = "/api/oidc/settings/turn-off";

const SECRET: &str = "client-geheimnis";
/// `event-planner:client-geheimnis` in der Form von HTTP Basic.
const CLIENT_WITH_SECRET: &str = "Basic ZXZlbnQtcGxhbm5lcjpjbGllbnQtZ2VoZWltbmlz";

/// Gültige Einstellungen für diesen Anbieter, ergänzt oder geändert um `changes`.
fn request(provider: &Provider, changes: Value) -> Value {
    let mut body = json!({
        "issuer": provider.issuer,
        "client_id": CLIENT_ID,
        "redirect_urls": ["https://plan.example.com/api/oidc/callback"],
        "access_role": ACCESS_ROLE,
        "admin_role": ADMIN_ROLE,
    });
    let Value::Object(changes) = changes else {
        panic!("Änderungen müssen ein Objekt sein");
    };
    body.as_object_mut().unwrap().extend(changes);
    body
}

async fn call(server: &Server, method: Method, path: &str, body: Value) -> Answer {
    let kim = server.sign_in("Kim").await;
    server.call(method, path, &kim, body).await
}

async fn show(server: &Server) -> Value {
    let answer = call(server, Method::GET, SETTINGS, Value::Null).await;
    assert_eq!(answer.status, 200);
    assert!(!answer.text.contains("geheim"), "{}", answer.text);
    answer.body
}

async fn save(server: &Server, body: Value) -> Answer {
    let answer = call(server, Method::PUT, SETTINGS, body).await;
    assert!(!answer.text.contains("geheim"), "{}", answer.text);
    answer
}

async fn post(server: &Server, path: &str) -> Answer {
    call(server, Method::POST, path, Value::Null).await
}

async fn begin_trial(server: &Server) -> Started {
    Started::new(&call(server, Method::GET, TEST_LOGIN, Value::Null).await)
}

async fn try_out(server: &Server, provider: &Provider, plan: &TokenPlan) -> Answer {
    let started = begin_trial(server).await;
    provider.answer_login(server, started, plan).await
}

/// Speichert, testet und aktiviert.
pub async fn switch_to(server: &Server, provider: &Provider, changes: Value) {
    let answer = save(server, request(provider, changes)).await;
    assert_eq!(answer.status, 200, "{}", answer.text);
    // Hat beide Rollen, auch wenn `changes` sie umbenennt.
    let mut plan = TokenPlan::new(&["other"]);
    plan.roles["groups"] = json!([ACCESS_ROLE]);
    let answer = try_out(server, provider, &plan).await;
    assert_eq!(answer.status, 200, "{}", answer.text);
    let answer = post(server, ACTIVATE).await;
    assert_eq!(answer.status, 200, "{}", answer.text);
}

async fn sign_in(server: &Server, provider: &Provider, plan: &TokenPlan) -> String {
    session_cookie(&provider.sign_in(server, plan).await)
}

async fn status(server: &Server, cookie: &str) -> u16 {
    server.session(cookie).await.status.as_u16()
}

#[tokio::test]
async fn only_the_local_admin_reads_and_changes_settings() {
    let (provider, server) = start().await;
    let robin = sign_in(&server, &provider, &TokenPlan::new(&[ADMIN_ROLE])).await;
    assert_eq!(server.session(&robin).await.body["is_admin"], true);
    let alex = server.sign_in("Alex").await;
    let before = show(&server).await;

    for (method, path) in [
        (Method::GET, SETTINGS),
        (Method::PUT, SETTINGS),
        (Method::POST, TEST),
        (Method::GET, TEST_LOGIN),
        (Method::POST, ACTIVATE),
        (Method::POST, TURN_OFF),
    ] {
        for (cookie, status) in [("", 401), (alex.as_str(), 403), (robin.as_str(), 403)] {
            let body = request(&provider, json!({ "admin_role": "user" }));
            let answer = server.call(method.clone(), path, cookie, body).await;
            assert_eq!(answer.status, status, "{method} {path}");
            assert!(!answer.text.contains(&provider.issuer), "{}", answer.text);
            assert_eq!(answer.headers.get(SET_COOKIE), None);
        }
    }
    assert_eq!(show(&server).await, before);
}

#[tokio::test]
async fn set_up_without_restart() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    assert_eq!(
        show(&server).await,
        json!({ "active": null, "draft": null })
    );
    for path in [TEST, ACTIVATE] {
        assert_eq!(post(&server, path).await.status, 409, "{path}");
    }

    let body = request(&provider, json!({ "client_secret": SECRET }));
    assert_eq!(save(&server, body).await.status, 200);
    let saved = json!({
        "issuer": provider.issuer,
        "client_id": CLIENT_ID,
        "client_secret_is_set": true,
        "redirect_urls": ["https://plan.example.com/api/oidc/callback"],
        "access_role": ACCESS_ROLE,
        "admin_role": ADMIN_ROLE,
        "roles_claim": "realm_access.roles",
    });
    let mut draft = saved.clone();
    draft["trial"] = Value::Null;
    assert_eq!(
        show(&server).await,
        json!({ "active": null, "draft": draft })
    );
    // Gespeichert allein bewirkt noch nichts.
    assert_eq!(open(&server, "/api/oidc/login", "").await.status, 404);
    assert_eq!(post(&server, ACTIVATE).await.status, 409);
    assert_eq!(post(&server, TEST).await.status, 204);
    assert_eq!(post(&server, ACTIVATE).await.status, 409);

    let plan = TokenPlan {
        username: "<b>robin & co",
        ..TokenPlan::new(&[ADMIN_ROLE])
    };
    let answer = try_out(&server, &provider, &plan).await;
    assert_eq!(answer.status, 200);
    assert_eq!(provider.refresh.lock().unwrap().client, CLIENT_WITH_SECRET);
    let page = &answer.text;
    assert!(page.contains("&lt;b&gt;robin &amp; co"), "{page}");
    assert!(page.contains("Die Adminrolle ist vorhanden"), "{page}");
    draft["trial"] = json!({ "name": "<b>robin & co", "has_admin_role": true });
    assert_eq!(show(&server).await["draft"], draft);
    // Eine Probe ist keine Anmeldung: nur das Löschen des Versuchs, kein Konto.
    let cookies: Vec<_> = answer.headers.get_all(SET_COOKIE).iter().collect();
    assert_eq!(cookies.len(), 1);
    assert_eq!(cookie_from(&answer.headers), "__Host-ep_login=");
    let everyone = WallTime::from_unix_millis(u64::MAX);
    let due = server
        .store
        .due_oidc_accounts(&provider.issuer, everyone, now());
    assert_eq!(due.await.unwrap(), []);

    // Der bestandene Test übersteht einen Neustart, die Einstellung danach auch.
    let server = server.restart(None).await;
    let answer = post(&server, ACTIVATE).await;
    assert_eq!(answer.body, json!({ "active": saved, "draft": null }));
    let server = server.restart(None).await;
    let cookie = sign_in(&server, &provider, &TokenPlan::new(&[ADMIN_ROLE])).await;
    assert_eq!(server.session(&cookie).await.body["is_admin"], true);
    assert_eq!(provider.refresh.lock().unwrap().client, CLIENT_WITH_SECRET);
}

/// Ohne den Ordner für hochgeladene Dateien, der hier leer ist.
fn files_in(folder: &Path) -> Vec<PathBuf> {
    fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_file())
        .collect()
}

fn copy(from: &Path, to: &Path, except: &str) {
    for path in files_in(from) {
        let name = path.file_name().unwrap();
        if name != except {
            fs::copy(&path, to.join(name)).unwrap();
        }
    }
}

/// Ein Backup enthält das ganze Datenverzeichnis.
#[tokio::test]
async fn copy_of_all_data_works_but_the_database_alone_hides_the_secret() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    switch_to(&server, &provider, json!({ "client_secret": SECRET })).await;
    server.store.close().await;
    let source = server.directory.path();
    for path in files_in(source) {
        let bytes = fs::read(path).unwrap();
        let is_visible = |text: &str| {
            bytes
                .windows(text.len())
                .any(|part| part == text.as_bytes())
        };
        assert!(!is_visible(SECRET));
    }

    let restored = TempDir::new().unwrap();
    copy(source, restored.path(), "");
    let server = Server::open(restored, None).await;
    sign_in(&server, &provider, &TokenPlan::new(&[])).await;
    assert_eq!(provider.refresh.lock().unwrap().client, CLIENT_WITH_SECRET);

    // Ohne den Schlüssel startet der Server trotzdem, und der lokale Admin kann
    // das Secret neu eingeben.
    let incomplete = TempDir::new().unwrap();
    copy(source, incomplete.path(), "oidc-secret.key");
    let server = Server::open(incomplete, None).await;
    let shown = show(&server).await;
    assert_eq!(shown["active"]["client_secret_is_set"], false);
    switch_to(&server, &provider, json!({ "client_secret": SECRET })).await;
    assert_eq!(provider.refresh.lock().unwrap().client, CLIENT_WITH_SECRET);
}

#[tokio::test]
async fn previous_settings_apply_until_activation() {
    // Die ersten kommen aus den Umgebungsvariablen.
    let (old, server) = start().await;
    let new = Provider::start().await;
    let first = sign_in(&server, &old, &TokenPlan::new(&[])).await;
    let kim = server.sign_in("Kim").await;

    let body = request(&new, json!({ "client_secret": "geheim-neu" }));
    assert_eq!(save(&server, body).await.status, 200);
    let answer = try_out(&server, &new, &TokenPlan::new(&[])).await;
    assert!(answer.text.contains("hat dieses Konto nicht"));
    let second = sign_in(&server, &old, &TokenPlan::new(&[])).await;
    // Ab dem ersten Speichern zählt nur noch die Datenbank.
    let server = server.restart(None).await;
    assert_eq!(show(&server).await["active"]["issuer"], old.issuer);
    for cookie in [&first, &second] {
        assert_eq!(status(&server, cookie).await, 200);
    }

    // Eine Anmeldung beim alten Anbieter ist noch unterwegs.
    let started = begin(&server).await;
    assert_eq!(post(&server, ACTIVATE).await.status, 200);
    for cookie in [&first, &second] {
        assert_eq!(status(&server, cookie).await, 401);
    }
    assert_eq!(status(&server, &kim).await, 200);
    // Den Code des alten bekommt der neue nicht zu sehen, sonst fiele er hier auf.
    assert_no_session(&started.come_back(&server, "ein-code").await, 400);
    sign_in(&server, &new, &TokenPlan::new(&[])).await;

    let server = server.restart(Some(old.config())).await;
    assert_eq!(show(&server).await["active"]["issuer"], new.issuer);
}

#[tokio::test]
async fn login_finished_during_a_change_creates_no_session() {
    let (provider, server) = start().await;
    let gate = provider.pause();
    let (answer, ()) = tokio::join!(
        async {
            provider
                .sign_in(&server, &TokenPlan::new(&[ADMIN_ROLE]))
                .await
        },
        async {
            gate.wait().await;
            assert_eq!(post(&server, TURN_OFF).await.status, 200);
            gate.wait().await;
        }
    );
    assert_no_session(&answer, 400);
}

#[tokio::test]
async fn secret_stays_with_its_provider() {
    let (provider, server) = start().await;
    let other = Provider::start().await;
    let is_set = async || show(&server).await["draft"]["client_secret_is_set"].clone();

    // Leer oder weggelassen: Das bisherige bleibt.
    for secret in [json!({}), json!({ "client_secret": "" })] {
        let answer = save(&server, request(&provider, secret)).await;
        assert_eq!(answer.status, 200);
        assert_eq!(is_set().await, true);
        try_out(&server, &provider, &TokenPlan::new(&[])).await;
        assert_eq!(provider.refresh.lock().unwrap().client, CLIENT_WITH_SECRET);
    }

    // Neue Adresse: nur mit neuem Secret oder ausdrücklich ohne.
    let before = show(&server).await;
    let answer = save(&server, request(&other, json!({}))).await;
    assert_eq!(answer.status, 422);
    assert_eq!(show(&server).await, before);
    let both = json!({ "client_secret": "geheim-neu", "remove_client_secret": true });
    assert_eq!(save(&server, request(&other, both)).await.status, 422);
    let without = json!({ "remove_client_secret": true });
    assert_eq!(save(&server, request(&other, without)).await.status, 200);
    assert_eq!(is_set().await, false);
    try_out(&server, &other, &TokenPlan::new(&[])).await;
    assert_eq!(other.refresh.lock().unwrap().client, "");

    // Zurück zur geltenden Adresse: Für sie ist das Secret schon bekannt.
    let answer = save(&server, request(&provider, json!({}))).await;
    assert_eq!(answer.status, 200);
    assert_eq!(is_set().await, true);
}

#[tokio::test]
async fn sessions_end_when_provider_or_role_change() {
    for (changes, status_after) in [
        (json!({}), 200),
        (json!({ "client_secret": "geheim-neu" }), 200),
        (
            json!({ "redirect_urls": ["https://neu.example.com/api/oidc/callback"] }),
            200,
        ),
        (json!({ "access_role": "other" }), 401),
        (json!({ "admin_role": "other" }), 401),
        (json!({ "admin_role": null }), 401),
        (json!({ "roles_claim": "groups" }), 401),
    ] {
        let (provider, server) = start().await;
        let robin = sign_in(&server, &provider, &TokenPlan::new(&[ADMIN_ROLE])).await;
        let alex = server.sign_in("Alex").await;
        switch_to(&server, &provider, changes.clone()).await;
        assert_eq!(status(&server, &robin).await, status_after, "{changes}");
        assert_eq!(status(&server, &alex).await, 200);
    }
}

#[tokio::test]
async fn access_role_is_required() {
    let (provider, server) = start().await;
    let before = show(&server).await;
    for role in [Value::Null, json!(""), json!("  ")] {
        let body = request(&provider, json!({ "access_role": role }));
        let answer = save(&server, body).await;
        assert_eq!(answer.status, 422);
        assert!(answer.text.contains("Die Zugangsrolle fehlt"));
    }
    assert_eq!(show(&server).await, before);
}

/// Einen Entwurf von vor der Zugangsrolle gibt es nur noch in alten Datenbanken.
#[tokio::test]
async fn older_draft_without_access_role_cannot_be_activated() {
    let (provider, server) = start().await;
    assert_eq!(
        save(&server, request(&provider, json!({}))).await.status,
        200
    );
    try_out(&server, &provider, &TokenPlan::new(&[])).await;
    let mut saved = server.store.oidc_settings().await.unwrap();
    saved.draft.as_mut().unwrap().0.access_role = None;
    server
        .store
        .save_oidc_settings(&saved, false)
        .await
        .unwrap();
    let server = server.restart(None).await;
    let answer = post(&server, ACTIVATE).await;
    assert_eq!(answer.status, 422);
    assert!(answer.text.contains("Die Zugangsrolle fehlt"));
}

#[tokio::test]
async fn trial_fails_when_the_account_would_be_refused() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    let body = request(&provider, json!({ "access_role": "team & crew" }));
    assert_eq!(save(&server, body).await.status, 200);
    let plan = TokenPlan {
        username: "<b>robin",
        ..TokenPlan::with_only(&["crew"])
    };
    let answer = try_out(&server, &provider, &plan).await;
    assert_no_session(&answer, 403);
    assert!(answer.text.contains("&lt;b&gt;robin"), "{}", answer.text);
    assert!(answer.text.contains("„team &amp; crew“"), "{}", answer.text);
    assert_eq!(show(&server).await["draft"]["trial"], Value::Null);
    assert_eq!(post(&server, ACTIVATE).await.status, 409);
}

#[tokio::test]
async fn turning_off_ends_sessions_and_keeps_the_settings() {
    let (provider, server) = start().await;
    let robin = sign_in(&server, &provider, &TokenPlan::new(&[ADMIN_ROLE])).await;
    let kim = server.sign_in("Kim").await;
    for _ in 0..2 {
        assert_eq!(post(&server, TURN_OFF).await.status, 200);
    }
    // Auch die Umgebungsvariablen schalten nicht wieder ein.
    let server = server.restart(Some(provider.config())).await;
    assert_eq!(status(&server, &robin).await, 401);
    assert_eq!(status(&server, &kim).await, 200);
    assert_eq!(open(&server, "/api/oidc/login", "").await.status, 404);
    let shown = show(&server).await;
    assert_eq!(shown["active"], Value::Null);
    assert_eq!(shown["draft"]["issuer"], provider.issuer);
    assert_eq!(shown["draft"]["client_secret_is_set"], true);

    switch_to(&server, &provider, json!({})).await;
    // Alte Sitzungen leben dabei nicht wieder auf.
    assert_eq!(status(&server, &robin).await, 401);
    sign_in(&server, &provider, &TokenPlan::new(&[])).await;
}

#[tokio::test]
async fn failed_or_outdated_trial_confirms_nothing() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    let body = || request(&provider, json!({}));
    assert_eq!(save(&server, body()).await.status, 200);
    let wrong = TokenPlan {
        audience: vec!["other"],
        ..TokenPlan::new(&[])
    };
    assert_no_session(&try_out(&server, &provider, &wrong).await, 401);

    // Inzwischen neu gespeichert, auch mit gleichem Inhalt.
    let started = begin_trial(&server).await;
    assert_eq!(save(&server, body()).await.status, 200);
    let plan = TokenPlan::new(&[]);
    let answer = provider.answer_login(&server, started, &plan).await;
    assert_no_session(&answer, 409);
    // Eine neuere Probeanmeldung ersetzt die ältere.
    let (older, newer) = (begin_trial(&server).await, begin_trial(&server).await);
    assert_no_session(&older.come_back(&server, "ein-code").await, 409);
    // Ein fremder Browser kennt das Cookie nicht.
    let stolen = Started {
        query: newer.query.clone(),
        cookie: String::new(),
    };
    assert!(
        stolen
            .come_back(&server, "ein-code")
            .await
            .status
            .is_client_error()
    );
    assert_eq!(show(&server).await["draft"]["trial"], Value::Null);
    assert_eq!(post(&server, ACTIVATE).await.status, 409);

    // Auch bei gleichen aktiven Einstellungen wird aus einer Probe nie eine Sitzung.
    let server = server.restart(None).await;
    switch_to(&server, &provider, json!({})).await;
    assert_no_session(&newer.come_back(&server, "ein-code").await, 409);
}

#[tokio::test]
async fn test_explains_what_is_wrong() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    // Der Port ist wieder frei, dort antwortet niemand.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let nobody = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    let renamed = provider.issuer.replace("127.0.0.1", "localhost");
    for (issuer, expected) in [
        (nobody, "nicht erreichbar"),
        (
            format!("{}/realms/x", provider.issuer),
            "kein Anmeldedienst",
        ),
        (renamed, "nennt sich selbst anders"),
    ] {
        let body = request(&provider, json!({ "issuer": issuer }));
        assert_eq!(save(&server, body).await.status, 200);
        let answer = post(&server, TEST).await;
        assert_eq!(answer.status, 422);
        assert!(answer.text.contains(expected), "{}", answer.text);
        server.sign_in("Alex").await;
    }
}

/// Antwortet mit einem Zertifikat, das niemand kennt.
async fn untrusted_provider() -> (String, JoinHandle<()>) {
    let certified = rcgen::generate_simple_self_signed(["127.0.0.1".to_owned()]).unwrap();
    let key = PrivateKeyDer::try_from(certified.signing_key.serialize_der()).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![certified.cert.der().clone()], key)
        .unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = format!("https://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            // Der Server bricht hier ab, weil er dem Zertifikat nicht traut.
            assert!(acceptor.accept(stream).await.is_err());
        }
    });
    (issuer, task)
}

#[tokio::test]
async fn test_names_an_untrusted_certificate() {
    let (issuer, task) = untrusted_provider().await;
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    let body = request(&provider, json!({ "issuer": issuer }));
    assert_eq!(save(&server, body).await.status, 200);
    let answer = post(&server, TEST).await;
    assert_eq!(answer.status, 422);
    assert!(
        answer.text.contains("vertraut dem Zertifikat"),
        "{}",
        answer.text
    );
    assert!(!answer.text.contains("nicht erreichbar"));
    assert!(!task.is_finished());
    task.abort();
}

#[test]
fn every_rejected_certificate_has_a_fitting_explanation() {
    for (reason, expected) in [
        (CertificateError::UnknownIssuer, "Stammzertifikat"),
        (CertificateError::BadSignature, "Stammzertifikat"),
        (CertificateError::Expired, "abgelaufen"),
        (CertificateError::NotValidForName, "nicht für diese Adresse"),
    ] {
        let error = rustls::Error::InvalidCertificate(reason.clone());
        let error = io::Error::other(io::Error::other(error));
        assert_eq!(rejected_certificate(&error), Some(&reason));
        assert!(certificate_problem(&reason).contains(expected));
    }
    let other = io::Error::other(rustls::Error::DecryptError);
    assert_eq!(rejected_certificate(&other), None);
}

#[tokio::test]
async fn unusable_settings_are_refused() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    for changes in [
        json!({ "issuer": "http://login.example.com" }),
        json!({ "issuer": "" }),
        json!({ "client_id": " " }),
        json!({ "redirect_urls": [] }),
        json!({ "redirect_urls": ["https://plan.example.com/"] }),
        // Die lokale Anmeldung lässt sich nicht abschalten.
        json!({ "local_login": false }),
    ] {
        let answer = save(&server, request(&provider, changes.clone())).await;
        assert_eq!(answer.status, 422, "{changes}");
    }
    assert_eq!(show(&server).await["draft"], Value::Null);
}

/// So übernimmt Server 2 die Einstellungen von Server 1.
#[tokio::test]
async fn copied_settings_apply_without_restart() {
    let provider = Provider::start().await;
    let one = Server::with_accounts_and_oidc(None).await;
    let two = Server::with_accounts_and_oidc(None).await;
    let copy = async || {
        let tables = one.store.server_copy().await.unwrap().tables;
        let key = one.oidc.key_for_copy().unwrap();
        let copied = two.oidc.replace_with_copy(&tables, key.as_ref()).await;
        copied.unwrap();
    };
    copy().await;
    assert!(two.oidc.active().await.is_none());

    switch_to(&one, &provider, json!({ "client_secret": SECRET })).await;
    copy().await;
    assert_eq!(show(&two).await, show(&one).await);
    provider.refresh.lock().unwrap().client.clear();
    sign_in(&two, &provider, &TokenPlan::new(&[])).await;
    assert_eq!(provider.refresh.lock().unwrap().client, CLIENT_WITH_SECRET);

    // Dieselben Einstellungen noch einmal brechen keine laufende Anmeldung ab.
    let before = two.oidc.active().await.unwrap();
    copy().await;
    assert!(Arc::ptr_eq(&before, &two.oidc.active().await.unwrap()));

    assert_eq!(post(&one, TURN_OFF).await.status, 200);
    copy().await;
    assert!(two.oidc.active().await.is_none());
}

/// Danach richtet sich der festgelegte PC, der Browser zum Anmelden durchlässt.
#[tokio::test]
async fn server_names_only_the_active_login_service() {
    let provider = Provider::start().await;
    let server = Server::with_accounts_and_oidc(None).await;
    let service = async || open(&server, "/api/server", "").await.body["login_service"].clone();
    // Ein Entwurf gilt noch nicht.
    assert_eq!(
        save(&server, request(&provider, json!({}))).await.status,
        200
    );
    assert_eq!(service().await, Value::Null);

    switch_to(&server, &provider, json!({})).await;
    // Vom Realm gehört nur die Adresse des Dienstes dazu.
    let address = Url::parse(&provider.issuer).unwrap().origin();
    assert_eq!(service().await, json!(address.ascii_serialization()));

    assert_eq!(post(&server, TURN_OFF).await.status, 200);
    assert_eq!(service().await, Value::Null);
}

/// Startwerte gelten auf Server 2 nur, bis Server 1 etwas gespeichert hat.
#[tokio::test]
async fn copied_settings_replace_the_initial_ones() {
    let provider = Provider::start().await;
    let one = Server::with_accounts_and_oidc(None).await;
    let two = Server::with_accounts_and_oidc(Some(provider.config())).await;
    let copy = async || {
        let tables = one.store.server_copy().await.unwrap().tables;
        two.oidc.replace_with_copy(&tables, None).await.unwrap();
    };
    copy().await;
    assert!(two.oidc.active().await.is_some());
    assert_eq!(save(&one, request(&provider, json!({}))).await.status, 200);
    copy().await;
    assert!(two.oidc.active().await.is_none());
}
