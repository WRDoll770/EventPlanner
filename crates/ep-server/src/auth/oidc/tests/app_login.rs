//! Prüft die Anmeldung der Desktop-App über den Browser.

use std::time::Instant;

use super::{
    super::{VerifiedLogin, app_login::AppLogins},
    *,
};
use crate::auth::token::hex;

const SECRET: &str = "Geheimnis der App, nur für Tests";
const PORT: &str = "50123";

fn challenge() -> String {
    hex(&Sha256::digest(SECRET))
}

fn app_state() -> String {
    "a7".repeat(32)
}

fn start_path() -> String {
    let (state, challenge) = (app_state(), challenge());
    format!("/api/oidc/app-login?port={PORT}&state={state}&challenge={challenge}")
}

/// Meldet sich im Browser an und liefert den Einmalcode, den die App bekommt.
async fn code_for_app(provider: &Provider, server: &Server, plan: &TokenPlan) -> String {
    let started = Started::new(&open(server, &start_path(), "").await);
    let answer = provider.answer_login(server, started, plan).await;
    assert_eq!(answer.status, 303, "{}", answer.text);
    // Der Browser selbst bekommt keine Sitzung, nur das Ende seines Versuchs.
    let cookies: Vec<_> = answer.headers.get_all(SET_COOKIE).iter().collect();
    assert_eq!(cookies.len(), 1);
    assert!(
        cookies[0]
            .to_str()
            .unwrap()
            .starts_with("__Host-ep_login=;")
    );

    let url = Url::parse(answer.headers[LOCATION].to_str().unwrap()).unwrap();
    assert_eq!(
        url.origin().ascii_serialization(),
        format!("http://127.0.0.1:{PORT}")
    );
    let query = query(&url);
    assert_eq!(query["state"], app_state());
    assert_eq!(query.len(), 2);
    query["code"].clone()
}

async fn redeem(server: &Server, code: &str, secret: &str) -> Answer {
    let body = json!({ "code": code, "secret": secret });
    server
        .call(Method::POST, "/api/oidc/app-session", "", body)
        .await
}

#[tokio::test]
async fn app_exchanges_the_code_for_its_own_session() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[ADMIN_ROLE]);
    let code = code_for_app(&provider, &server, &plan).await;
    let answer = redeem(&server, &code, SECRET).await;
    assert_eq!(answer.status, 204);
    let app = cookie_from(&answer.headers);
    assert!(app.starts_with("__Host-ep_session="));
    let session = server.session(&app).await.body;
    assert_eq!(session["name"], "robin");
    assert_eq!(session["is_admin"], true);
    assert_eq!(session["is_local"], false);

    // Auf der Website ist es dieselbe Person mit einer anderen Sitzung.
    let website = session_cookie(&provider.sign_in(&server, &plan).await);
    assert_ne!(website, app);
    assert_eq!(server.session(&website).await.body["id"], session["id"]);
}

#[tokio::test]
async fn stolen_code_is_worthless_and_no_code_works_twice() {
    let (provider, server) = start().await;
    let plan = TokenPlan::new(&[]);
    let code = code_for_app(&provider, &server, &plan).await;
    // Was unterwegs zu sehen ist, hilft nicht weiter.
    assert_no_session(&redeem(&server, &code, &challenge()).await, 400);
    // Danach ist der Code verbraucht, auch für die App.
    assert_no_session(&redeem(&server, &code, SECRET).await, 400);

    let code = code_for_app(&provider, &server, &plan).await;
    assert_no_session(&redeem(&server, &code[1..], SECRET).await, 400);
    assert_eq!(redeem(&server, &code, SECRET).await.status, 204);
    assert_no_session(&redeem(&server, &code, SECRET).await, 400);
}

#[tokio::test]
async fn app_gets_no_code_without_the_access_role() {
    let (provider, server) = start().await;
    let started = Started::new(&open(&server, &start_path(), "").await);
    let answer = provider
        .answer_login(&server, started, &TokenPlan::with_only(&["crew"]))
        .await;
    assert_no_session(&answer, 403);
    assert_eq!(answer.headers.get(LOCATION), None);
}

#[tokio::test]
async fn code_expires_after_a_minute() {
    let provider = Provider::start().await;
    let logins = AppLogins::default();
    let now = Instant::now();
    let add = || {
        let login = VerifiedLogin {
            oidc: Arc::new(Oidc::new(provider.config())),
            login: OidcLogin {
                id: Id::from_u128(1),
                name: AccountName::new("robin").unwrap(),
                issuer: provider.issuer.clone(),
                subject: "4711".to_owned(),
                access_role: Some(ACCESS_ROLE.to_owned()),
                admin_role: None,
            },
            refresh_token: None,
        };
        logins.add(Sha256::digest(SECRET).into(), login, now)
    };
    let (in_time, too_late) = (add(), add());
    let at = |seconds| now + Duration::from_secs(seconds);
    assert!(logins.take(&in_time, SECRET, at(59)).is_some());
    assert!(logins.take(&too_late, SECRET, at(60)).is_none());
}

#[tokio::test]
async fn code_is_void_once_the_settings_change() {
    let (provider, server) = start().await;
    let kim = server.sign_in("Kim").await;
    let code = code_for_app(&provider, &server, &TokenPlan::new(&[])).await;
    let path = "/api/oidc/settings/turn-off";
    let answer = server.call(Method::POST, path, &kim, Value::Null).await;
    assert_eq!(answer.status, 200);
    assert_no_session(&redeem(&server, &code, SECRET).await, 400);
}

#[tokio::test]
async fn login_returns_only_to_the_own_computer() {
    let (provider, server) = start().await;
    let (state, challenge) = (app_state(), challenge());
    for query in [
        String::new(),
        format!("?port=evil.example.com&state={state}&challenge={challenge}"),
        format!("?port=80@evil.example.com&state={state}&challenge={challenge}"),
        format!("?port=65536&state={state}&challenge={challenge}"),
        format!("?port={PORT}&state=x&challenge={challenge}"),
        format!("?port={PORT}&state={state}&challenge="),
        format!("?port={PORT}&state={state}"),
        format!("?port={PORT}&state={state}&challenge={challenge}&host=evil.example.com"),
    ] {
        let path = format!("/api/oidc/app-login{query}");
        assert_no_session(&open(&server, &path, "").await, 400);
    }

    // Auch wer das Cookie ändert, lenkt den Code nicht um.
    let mut started = Started::new(&open(&server, &start_path(), "").await);
    started.cookie = started.cookie.replace(&format!(".{PORT}."), ".50124.");
    let answer = provider
        .answer_login(&server, started, &TokenPlan::new(&[]))
        .await;
    assert_no_session(&answer, 400);
}

#[tokio::test]
async fn cancelled_login_yields_no_code() {
    let (_provider, server) = start().await;
    let started = Started::new(&open(&server, &start_path(), "").await);
    let state = &started.query["state"];
    let path = format!("{OIDC_CALLBACK_PATH}?state={state}&error=access_denied");
    let answer = open(&server, &path, &started.cookie).await;
    assert_no_session(&answer, 401);
    assert_eq!(answer.headers.get(LOCATION), None);
}

#[tokio::test]
async fn without_a_provider_the_browser_shows_the_reason() {
    let server = Server::with_accounts_and_oidc(None).await;
    assert_no_session(&open(&server, &start_path(), "").await, 404);
}
