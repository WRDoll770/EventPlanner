//! Ein nachgebauter Anmeldedienst und ein Browser, der sich dort anmeldet.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};

use axum::{
    Json, Router,
    extract::Query,
    response::Redirect,
    routing::{get, post},
};
use ep_server::OidcConfig;
use openidconnect::{
    AdditionalClaims, Audience, EndUserUsername, IdToken, IdTokenClaims, IssuerUrl, JsonWebKeyId,
    JsonWebKeySet, Nonce, PrivateSigningKey, RedirectUrl, StandardClaims, SubjectIdentifier,
    core::{
        CoreGenderClaim, CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm,
        CoreRsaPrivateSigningKey,
    },
};
use reqwest::{
    Client, ClientBuilder, Proxy, Url,
    header::{COOKIE, LOCATION, SET_COOKIE},
    redirect::Policy,
};
use rsa::{RsaPrivateKey, pkcs1::EncodeRsaPrivateKey, pkcs8::LineEnding, rand_core::OsRng};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const CLIENT_ID: &str = "event-planner";
const CODE: &str = "code-des-anbieters";
const ACCESS_ROLE: &str = "planner";

#[derive(Debug, Deserialize, Serialize)]
struct Roles {
    roles: Vec<String>,
}

impl AdditionalClaims for Roles {}

/// Startet den Anbieter und liefert seine Adresse. Er meldet jeden sofort als
/// `robin` an.
pub async fn start_provider() -> String {
    start_provider_behind(str::to_owned).await
}

/// `front` liefert zur Adresse des Anbieters die, unter der ihn alle erreichen.
pub async fn start_provider_behind(front: impl FnOnce(&str) -> String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let issuer = front(&format!("http://{}", listener.local_addr().unwrap()));
    let key = tokio::task::spawn_blocking(signing_key).await.unwrap();
    let key = Arc::new(key);
    let metadata = Json(json!({
        "issuer": issuer,
        "authorization_endpoint": format!("{issuer}/auth"),
        "token_endpoint": format!("{issuer}/token"),
        "jwks_uri": format!("{issuer}/keys"),
        "response_types_supported": ["code"],
        "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["RS256"],
    }));
    let keys = Json(JsonWebKeySet::new(vec![key.as_verification_key()]));
    let last_nonce = Arc::new(Mutex::new(String::new()));
    let nonce = last_nonce.clone();
    let sign_in = async move |Query(query): Query<HashMap<String, String>>| {
        nonce.lock().unwrap().clone_from(&query["nonce"]);
        let (back, state) = (&query["redirect_uri"], &query["state"]);
        Redirect::to(&format!("{back}?state={state}&code={CODE}"))
    };
    let address = issuer.clone();
    let token = move || async move {
        let nonce = last_nonce.lock().unwrap().clone();
        Json(token(&key, &address, &nonce))
    };
    let router = Router::new()
        .route("/.well-known/openid-configuration", get(async || metadata))
        .route("/keys", get(async || keys))
        .route("/auth", get(sign_in))
        .route("/token", post(token));
    tokio::spawn(async { axum::serve(listener, router).await.unwrap() });
    issuer
}

fn signing_key() -> CoreRsaPrivateSigningKey {
    let key = RsaPrivateKey::new(&mut OsRng, 2048).unwrap();
    let pem = key.to_pkcs1_pem(LineEnding::LF).unwrap();
    CoreRsaPrivateSigningKey::from_pem(&pem, Some(JsonWebKeyId::new("test".to_owned()))).unwrap()
}

fn token(key: &CoreRsaPrivateSigningKey, issuer: &str, nonce: &str) -> Value {
    let now = SystemTime::now();
    let person = StandardClaims::new(SubjectIdentifier::new("4711".to_owned()))
        .set_preferred_username(Some(EndUserUsername::new("robin".to_owned())));
    let claims = IdTokenClaims::<_, CoreGenderClaim>::new(
        IssuerUrl::new(issuer.to_owned()).unwrap(),
        vec![Audience::new(CLIENT_ID.to_owned())],
        (now + Duration::from_secs(3600)).into(),
        now.into(),
        person,
        Roles {
            roles: vec![ACCESS_ROLE.to_owned()],
        },
    )
    .set_nonce(Some(Nonce::new(nonce.to_owned())));
    let algorithm = CoreJwsSigningAlgorithm::RsaSsaPkcs1V15Sha256;
    let id_token = IdToken::<_, _, CoreJweContentEncryptionAlgorithm, _>::new(
        claims, key, algorithm, None, None,
    );
    json!({
        "access_token": "unbenutzt",
        "token_type": "Bearer",
        "id_token": id_token.unwrap().to_string(),
    })
}

pub fn login_config(issuer: String, server: &str) -> OidcConfig {
    OidcConfig {
        issuer: IssuerUrl::new(issuer).unwrap(),
        client_id: CLIENT_ID.to_owned(),
        client_secret: None,
        redirect_urls: vec![RedirectUrl::new(format!("{server}/api/oidc/callback")).unwrap()],
        access_role: Some(ACCESS_ROLE.to_owned()),
        admin_role: None,
        roles_claim: "roles".to_owned(),
    }
}

/// Folgt allen Weiterleitungen wie ein Browser. Liefert alle besuchten Adressen
/// und den Text der letzten Seite.
pub async fn browse(url: &str) -> (Vec<String>, String) {
    browse_with(Client::builder().no_proxy(), url).await
}

/// Wie [`browse`], über einen Proxy: Direkt erreicht dieser Browser nichts.
pub async fn browse_through(proxy: &str, url: &str) -> (Vec<String>, String) {
    let proxy = Proxy::all(proxy).unwrap();
    browse_with(Client::builder().proxy(proxy), url).await
}

async fn browse_with(client: ClientBuilder, url: &str) -> (Vec<String>, String) {
    let client = client.redirect(Policy::none()).build().unwrap();
    let mut cookies = HashMap::new();
    let mut visited = vec![url.to_owned()];
    loop {
        let url = Url::parse(visited.last().unwrap()).unwrap();
        // Wie im Browser gehört ein Cookie nur zu dem Server, der es gesetzt hat.
        let site = url.origin().ascii_serialization();
        let mut request = client.get(url.clone());
        if let Some(cookie) = cookies.get(&site) {
            request = request.header(COOKIE, cookie);
        }
        let response = request.send().await.unwrap();
        for cookie in response.headers().get_all(SET_COOKIE) {
            let pair = cookie.to_str().unwrap().split(';').next().unwrap();
            cookies.insert(site.clone(), pair.to_owned());
        }
        let Some(next) = response.headers().get(LOCATION) else {
            return (visited, response.text().await.unwrap());
        };
        visited.push(url.join(next.to_str().unwrap()).unwrap().into());
    }
}
