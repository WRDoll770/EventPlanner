//! Prüft die stündliche Nachfrage beim Anbieter.

use base64::{Engine, prelude::BASE64_STANDARD};
use ep_core::{MainServer, PublicKey, ServerList, Signature, SignedServerList, Term, WallTime};

use super::*;
use crate::auth::now;

const MINUTE: Duration = Duration::from_secs(60);

fn after(duration: Duration) -> WallTime {
    WallTime::from_unix_millis(now().as_unix_millis() + duration.as_millis() as u64)
}

/// So antwortet Keycloak, wenn das Konto gesperrt ist.
fn blocked() -> Reply {
    let body = json!({ "error": "invalid_grant", "error_description": "User disabled" });
    (400, body)
}

impl Provider {
    fn answer(&self, answer: impl FnMut(&str) -> Reply + Send + 'static) {
        self.refresh.lock().unwrap().answer = Box::new(answer);
    }

    /// Bestätigt ab jetzt jede Nachfrage mit diesem Token.
    fn confirm(&self, plan: &TokenPlan, extra: Value) {
        // Keycloak lässt `nonce` hier weg, andere schicken die alte mit.
        let Json(body) = token_response(&self.sign(plan, "alte nonce"), extra);
        self.answer(move |_| (200, body.clone()));
    }

    /// Eine Runde zu dieser Zeit. Liefert die Token, mit denen nachgefragt wurde.
    async fn check(&self, server: &Server, now: WallTime) -> Vec<String> {
        self.refresh.lock().unwrap().asked.clear();
        server.oidc.check_due_accounts(now).await.unwrap();
        self.refresh.lock().unwrap().asked.clone()
    }
}

async fn sign_in(provider: &Provider, server: &Server, plan: &TokenPlan) -> String {
    session_cookie(&provider.sign_in(server, plan).await)
}

async fn status(server: &Server, cookie: &str) -> u16 {
    server.session(cookie).await.status.as_u16()
}

/// Legt mit dieser Sitzung ein App-Passwort an. Liefert die Angaben, mit denen sich
/// die Kalender-App ausweist.
async fn add_calendar(server: &Server, cookie: &str) -> String {
    let body = json!({ "label": "Handy" });
    let answer = server.call(Method::POST, "/api/app-passwords", cookie, body);
    let answer = answer.await;
    assert_eq!(answer.status, 201);
    let text = |field: &str| answer.body[field].as_str().unwrap().to_owned();
    let login = format!("{}:{}", text("user"), text("password"));
    format!("Basic {}", BASE64_STANDARD.encode(login))
}

/// Womit der Server einer Kalender-App antwortet.
async fn calendar_status(server: &Server, login: &str) -> u16 {
    let request = Request::builder()
        .method("PROPFIND")
        .uri("/caldav/")
        .header("x-forwarded-proto", "https")
        .header("depth", "0")
        .header(AUTHORIZATION, login);
    // `Null` ergäbe keinen leeren Inhalt, sondern kaputtes XML.
    server.send_text(request, "").await.status.as_u16()
}

#[tokio::test]
async fn revoked_role_applies_to_all_devices_after_one_request() {
    let (provider, server) = start().await;
    let admin = TokenPlan::new(&[ADMIN_ROLE]);
    let mut devices = Vec::new();
    for _ in 0..5 {
        devices.push(sign_in(&provider, &server, &admin).await);
    }
    // Noch keine Stunde her: keine Nachfrage.
    assert!(provider.check(&server, after(59 * MINUTE)).await.is_empty());

    provider.confirm(&TokenPlan::new(&["user"]), json!({}));
    let asked = provider.check(&server, after(HOUR + MINUTE)).await;
    assert_eq!(asked.len(), 1);
    for device in &devices {
        let session = server.session(device).await;
        assert_eq!(session.status, 200);
        assert_eq!(session.body["is_admin"], false);
    }
    // Die Bestätigung gilt wieder eine Stunde.
    assert!(provider.check(&server, after(2 * HOUR)).await.is_empty());

    // Umgekehrt kommt auch eine neue Rolle an.
    provider.confirm(&admin, json!({}));
    let asked = provider.check(&server, after(3 * HOUR)).await;
    assert_eq!(asked.len(), 1);
    assert_eq!(server.session(&devices[0]).await.body["is_admin"], true);
}

#[tokio::test]
async fn blocked_account_is_signed_out_everywhere() {
    let (provider, server) = start().await;
    let robin = TokenPlan::new(&[ADMIN_ROLE]);
    let sam = TokenPlan {
        subject: "4712",
        username: "sam",
        ..TokenPlan::new(&[])
    };
    let devices = [
        sign_in(&provider, &server, &robin).await,
        sign_in(&provider, &server, &robin).await,
    ];
    let other = sign_in(&provider, &server, &sam).await;
    let local = server.sign_in("Kim").await;

    let Json(confirmed) = token_response(&provider.sign(&sam, ""), json!({}));
    provider.answer(move |token| match token {
        "geheim-dauer-3" => (200, confirmed.clone()),
        _ => blocked(),
    });
    provider.check(&server, after(2 * HOUR)).await;
    for device in &devices {
        assert_eq!(status(&server, device).await, 401);
    }
    assert_eq!(status(&server, &other).await, 200);
    assert_eq!(status(&server, &local).await, 200);
}

#[tokio::test]
async fn blocked_account_loses_the_calendar_until_the_next_login() {
    // Auch wer abgemeldet ist und nur noch den Kalender nutzt, wird geprüft.
    for is_signed_out in [false, true] {
        let (provider, server) = start().await;
        let plan = TokenPlan::new(&[]);
        let device = sign_in(&provider, &server, &plan).await;
        let calendar = add_calendar(&server, &device).await;
        let local = add_calendar(&server, &server.sign_in("Kim").await).await;
        if is_signed_out {
            server
                .call(Method::DELETE, "/api/session", &device, Value::Null)
                .await;
            assert_eq!(status(&server, &device).await, 401);
        }
        provider.confirm(&plan, json!({}));
        let asked = provider.check(&server, after(2 * HOUR)).await;
        assert_eq!(asked, ["geheim-dauer-1"]);
        assert_eq!(calendar_status(&server, &calendar).await, 207);

        provider.answer(|_| blocked());
        provider.check(&server, after(4 * HOUR)).await;
        assert_eq!(calendar_status(&server, &calendar).await, 401);
        assert_eq!(calendar_status(&server, &local).await, 207);

        sign_in(&provider, &server, &plan).await;
        assert_eq!(calendar_status(&server, &calendar).await, 207);
    }
}

async fn account_of(server: &Server, cookie: &str) -> Id {
    let id = server.session(cookie).await.body["id"].clone();
    id.as_str().unwrap().parse().unwrap()
}

#[tokio::test]
async fn opening_applies_granted_and_revoked_roles_at_once() {
    let (provider, server) = start().await;
    let device = sign_in(&provider, &server, &TokenPlan::new(&[])).await;
    let account = account_of(&server, &device).await;
    let open = async |plan: TokenPlan, minutes| {
        provider.confirm(&plan, json!({}));
        let has_ended = server.oidc.check_opened(account, after(minutes * MINUTE));
        has_ended.await.unwrap()
    };

    assert!(!open(TokenPlan::new(&[ADMIN_ROLE]), 1).await);
    assert_eq!(server.session(&device).await.body["is_admin"], true);
    assert!(!open(TokenPlan::new(&[]), 2).await);
    assert_eq!(server.session(&device).await.body["is_admin"], false);
    assert!(open(TokenPlan::with_only(&["crew"]), 3).await);
    assert_eq!(status(&server, &device).await, 401);
}

#[tokio::test]
async fn opening_changes_nothing_while_the_provider_is_down() {
    let (provider, server) = start().await;
    let device = sign_in(&provider, &server, &TokenPlan::new(&[ADMIN_ROLE])).await;
    let account = account_of(&server, &device).await;
    provider.answer(|_| (503, json!({ "error": "unavailable" })));
    assert!(!server.oidc.check_opened(account, now()).await.unwrap());
    provider.task.abort();
    let later = server.oidc.check_opened(account, after(MINUTE));
    assert!(!later.await.unwrap());
    assert_eq!(server.session(&device).await.body["is_admin"], true);
}

#[tokio::test]
async fn many_tabs_cause_one_request() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[]);
    let device = sign_in(&provider, &server, &plan).await;
    let account = account_of(&server, &device).await;
    provider.confirm(&plan, json!({}));
    let open = async |now| server.oidc.check_opened(account, now).await.unwrap();
    let start = now();
    let at = |seconds: u64| WallTime::from_unix_millis(start.as_unix_millis() + seconds * 1000);
    tokio::join!(open(at(0)), open(at(0)), open(at(1)), open(at(9)));
    let asked = || provider.refresh.lock().unwrap().asked.len();
    assert_eq!(asked(), 1);
    open(at(20)).await;
    assert_eq!(asked(), 2);

    let kim = account_of(&server, &server.sign_in("Kim").await).await;
    assert!(!server.oidc.check_opened(kim, at(0)).await.unwrap());
    assert_eq!(asked(), 2, "lokale Konten gehen den Anbieter nichts an");
}

/// Manche Anbieter tauschen das Token bei jeder Nachfrage aus und beenden die
/// Sitzung, wenn das alte noch einmal kommt.
#[tokio::test]
async fn opening_and_hourly_check_never_use_a_token_twice() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[]);
    let device = sign_in(&provider, &server, &plan).await;
    let account = account_of(&server, &device).await;
    let signed = provider.sign(&plan, "");
    let mut valid = "geheim-dauer-1".to_owned();
    provider.answer(move |token| {
        if token != valid {
            return blocked();
        }
        valid.push('+');
        let Json(body) = token_response(&signed, json!({ "refresh_token": valid }));
        (200, body)
    });
    let later = after(2 * HOUR);
    // Beide sollen sich möglichst überschneiden. War eine schneller, fragt die
    // andere vielleicht gar nicht mehr, auch das ist richtig.
    let turn = server.oidc.asking.turn.lock().await;
    let (opened, round, ()) = tokio::join!(
        server.oidc.check_opened(account, later),
        server.oidc.check_due_accounts(later),
        async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            drop(turn);
        }
    );
    assert!(!opened.unwrap());
    round.unwrap();
    assert_eq!(status(&server, &device).await, 200);
}

#[tokio::test]
async fn missing_access_role_ends_sessions_and_calendar_until_the_next_login() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[]);
    let devices = [
        sign_in(&provider, &server, &plan).await,
        sign_in(&provider, &server, &plan).await,
    ];
    let calendar = add_calendar(&server, &devices[0]).await;

    provider.confirm(&TokenPlan::with_only(&["crew"]), json!({}));
    let asked = provider.check(&server, after(2 * HOUR)).await;
    assert_eq!(asked.len(), 1);
    for device in &devices {
        assert_eq!(status(&server, device).await, 401);
    }
    assert_eq!(calendar_status(&server, &calendar).await, 401);
    assert!(provider.check(&server, after(4 * HOUR)).await.is_empty());

    sign_in(&provider, &server, &plan).await;
    assert_eq!(calendar_status(&server, &calendar).await, 207);
}

#[tokio::test]
async fn losing_only_the_admin_role_keeps_the_access() {
    let (provider, server) = start().await;
    let device = sign_in(&provider, &server, &TokenPlan::with_only(&[ADMIN_ROLE])).await;
    provider.confirm(&TokenPlan::new(&[]), json!({}));
    provider.check(&server, after(2 * HOUR)).await;
    let session = server.session(&device).await;
    assert_eq!(session.status, 200);
    assert_eq!(session.body["is_admin"], false);
}

#[tokio::test]
async fn calendar_needs_the_access_role_that_is_configured_now() {
    let (provider, server) = start().await;
    let device = sign_in(&provider, &server, &TokenPlan::new(&[])).await;
    let calendar = add_calendar(&server, &device).await;
    let mut config = provider.config();
    config.access_role = Some("other".to_owned());
    let server = server.restart(Some(config)).await;
    assert_eq!(calendar_status(&server, &calendar).await, 401);
    // Abgeschaltet gilt nur die Frist seit der letzten Bestätigung.
    let server = server.restart(None).await;
    assert_eq!(calendar_status(&server, &calendar).await, 207);
}

#[tokio::test]
async fn calendar_keeps_working_while_the_provider_is_down() {
    let (provider, server) = start().await;
    let device = sign_in(&provider, &server, &TokenPlan::new(&[])).await;
    let calendar = add_calendar(&server, &device).await;
    provider.answer(|_| (503, json!({ "error": "unavailable" })));
    let asked = provider.check(&server, after(2 * HOUR)).await;
    assert_eq!(asked, ["geheim-dauer-1"]);
    assert_eq!(calendar_status(&server, &calendar).await, 207);

    provider.task.abort();
    assert!(provider.check(&server, after(2 * HOUR)).await.is_empty());
    assert_eq!(calendar_status(&server, &calendar).await, 207);
}

#[tokio::test]
async fn one_ended_login_does_not_sign_out_other_devices() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[]);
    let older = sign_in(&provider, &server, &plan).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    let newer = sign_in(&provider, &server, &plan).await;

    let Json(confirmed) = token_response(&provider.sign(&plan, ""), json!({}));
    provider.answer(move |token| match token {
        "geheim-dauer-1" => (200, confirmed.clone()),
        _ => blocked(),
    });
    let asked = provider.check(&server, after(2 * HOUR)).await;
    assert_eq!(asked, ["geheim-dauer-2", "geheim-dauer-1"]);
    assert_eq!(status(&server, &newer).await, 401);
    assert_eq!(status(&server, &older).await, 200);
}

#[tokio::test]
async fn failures_are_never_taken_for_a_block() {
    let (provider, server) = start().await;
    let admin = TokenPlan::new(&[ADMIN_ROLE]);
    let device = sign_in(&provider, &server, &admin).await;
    let expect_unchanged = async |reason: &str| {
        let session = server.session(&device).await;
        assert_eq!(session.status, 200, "{reason}");
        assert_eq!(session.body["is_admin"], true, "{reason}");
    };
    let signed = |plan: TokenPlan| {
        let Json(body) = token_response(&provider.sign(&plan, ""), json!({}));
        (200, body)
    };
    // Alle ohne Adminrolle: Sie dürfen nichts ändern.
    let plan = || TokenPlan::new(&[]);
    let mut replies = vec![
        ("überlastet", (503, json!({ "error": "unavailable" }))),
        ("Fehlerseite eines Proxys", (502, json!("Bad Gateway"))),
        ("abgelehnt ohne Grund", (400, json!({}))),
        (
            "falsches Geheimnis",
            (401, json!({ "error": "invalid_client" })),
        ),
        (
            "Client gesperrt",
            (400, json!({ "error": "unauthorized_client" })),
        ),
        ("leere Antwort", (200, json!({}))),
        (
            "kein ID-Token",
            (200, json!({ "access_token": "x", "token_type": "Bearer" })),
        ),
    ];
    for (reason, plan) in [
        (
            "fremde Person",
            TokenPlan {
                subject: "4712",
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
        (
            "falsche Zielgruppe",
            TokenPlan {
                audience: vec!["other"],
                ..plan()
            },
        ),
        (
            "abgelaufen",
            TokenPlan {
                expires_at: SystemTime::now() - HOUR,
                ..plan()
            },
        ),
    ] {
        replies.push((reason, signed(plan)));
    }
    for (reason, reply) in replies {
        provider.answer(move |_| reply.clone());
        // Jede Runde fragt wieder nach, weil keine Bestätigung kam.
        let asked = provider.check(&server, after(2 * HOUR)).await;
        assert_eq!(asked, ["geheim-dauer-1"], "{reason}");
        expect_unchanged(reason).await;
    }

    provider.task.abort();
    let asked = provider.check(&server, after(2 * HOUR)).await;
    assert!(asked.is_empty());
    expect_unchanged("nicht erreichbar").await;
    // Auch ohne Anbieter endet die Sitzung nach 14 Tagen.
    provider.check(&server, after(14 * 24 * HOUR)).await;
    assert_eq!(status(&server, &device).await, 401);
}

#[tokio::test]
async fn replaced_token_is_used_next_time() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[]);
    sign_in(&provider, &server, &plan).await;
    provider.confirm(&plan, json!({ "refresh_token": "geheim-ersatz" }));
    let first = provider.check(&server, after(2 * HOUR)).await;
    provider.confirm(&plan, json!({}));
    let second = provider.check(&server, after(4 * HOUR)).await;
    let third = provider.check(&server, after(6 * HOUR)).await;
    assert_eq!(
        [first, second, third].concat(),
        ["geheim-dauer-1", "geheim-ersatz", "geheim-ersatz"]
    );
}

#[tokio::test]
async fn signed_out_device_is_not_asked_about() {
    let (provider, server) = start().await;
    let cookie = sign_in(&provider, &server, &TokenPlan::new(&[])).await;
    let answer = server
        .call(Method::DELETE, "/api/session", &cookie, Value::Null)
        .await;
    assert_eq!(answer.status, 204);
    assert!(provider.check(&server, after(2 * HOUR)).await.is_empty());
}

/// Ein Token, das bald abläuft, sähe bei der Nachfrage aus wie ein gesperrtes Konto.
#[tokio::test]
async fn only_lasting_tokens_are_kept() {
    let offered = Some(vec!["openid", "offline_access"]);
    for (scopes, login_extra, is_asked) in [
        (offered.clone(), json!({ "refresh_token": "a" }), true),
        (
            offered.clone(),
            json!({ "refresh_token": "a", "scope": "openid offline_access" }),
            true,
        ),
        (
            offered.clone(),
            json!({ "refresh_token": "a", "scope": "openid profile" }),
            false,
        ),
        (offered, json!({}), false),
        (Some(vec!["openid"]), json!({ "refresh_token": "a" }), false),
        (None, json!({ "refresh_token": "a" }), false),
    ] {
        let (provider, server) = start().await;
        let is_offered = scopes
            .as_ref()
            .is_some_and(|scopes| scopes.contains(&"offline_access"));
        let case = format!("{scopes:?} {login_extra}");
        {
            let mut refresh = provider.refresh.lock().unwrap();
            refresh.scopes = scopes;
            refresh.login_extra = login_extra;
        }
        let requested = begin(&server).await.query["scope"].clone();
        assert_eq!(requested.contains("offline_access"), is_offered, "{case}");

        let plan = TokenPlan::new(&[]);
        let device = sign_in(&provider, &server, &plan).await;
        provider.confirm(&plan, json!({}));
        let asked = provider.check(&server, after(2 * HOUR)).await;
        assert_eq!(!asked.is_empty(), is_asked, "{case}");
        assert_eq!(status(&server, &device).await, 200, "{case}");
    }
}

/// Ändert der lokale Admin die Einstellungen, während eine Antwort unterwegs ist,
/// zählt sie nicht mehr. Sonst gälte eine Rolle nach den alten Regeln weiter.
#[tokio::test]
async fn answer_to_outdated_settings_is_ignored() {
    let (provider, server) = start().await;
    let device = sign_in(&provider, &server, &TokenPlan::new(&[])).await;
    provider.confirm(&TokenPlan::new(&[ADMIN_ROLE]), json!({}));
    let gate = provider.pause();
    tokio::join!(provider.check(&server, after(2 * HOUR)), async {
        gate.wait().await;
        // Wechselt die Einstellungen, ohne dass die Sitzung endet.
        let secret = json!({ "client_secret": "neues-geheimnis" });
        provider.resume();
        settings::switch_to(&server, &provider, secret).await;
        gate.wait().await;
    });
    assert_eq!(server.session(&device).await.body["is_admin"], false);

    // Danach geht es mit den neuen weiter.
    provider.check(&server, after(2 * HOUR)).await;
    assert_eq!(server.session(&device).await.body["is_admin"], true);
}

#[tokio::test]
async fn second_server_leaves_asking_to_the_first() {
    let (provider, server) = start().await;
    sign_in(&provider, &server, &TokenPlan::new(&[])).await;
    let other = |key: u8| MainServer {
        key: PublicKey([key; 32]),
        address: format!("https://s{key}.example.com"),
    };
    let list = SignedServerList {
        list: ServerList::from_parts(Term::default(), other(1), None).unwrap(),
        signer: PublicKey([1; 32]),
        signature: Signature::from_bytes([1; 64]),
    };
    assert!(server.store.add_server_lists(None, &[list]).await.unwrap());
    assert!(provider.check(&server, after(2 * HOUR)).await.is_empty());
}
