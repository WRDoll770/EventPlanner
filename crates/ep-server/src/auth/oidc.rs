//! Anmeldung über Keycloak oder einen anderen OIDC-Anbieter.
//!
//! Ablauf „Authorization Code“ mit PKCE. Der Browser bekommt nie ein Token des
//! Anbieters zu sehen. Der Server prüft es, merkt sich Kennung, Name und Adminrolle
//! und wirft es weg.

use std::{borrow::Cow, error::Error, time::Duration};

use axum::{
    extract::{Query, State},
    http::{
        HeaderMap,
        header::{HOST, SET_COOKIE},
    },
    response::{AppendHeaders, IntoResponse, Redirect},
};
use ep_core::{Account, AccountName, Id, KeycloakAdminRole, Person};
use ep_store::OidcLogin;
use openidconnect::{
    AdditionalClaims, AuthenticationFlow, AuthorizationCode, Client, ClientId, ClientSecret,
    CsrfToken, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet, IdTokenClaims,
    IdTokenFields, Nonce, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl, RequestTokenError,
    Scope, StandardErrorResponse, StandardTokenResponse, TokenResponse,
    core::{
        CoreAuthDisplay, CoreAuthPrompt, CoreErrorResponseType, CoreGenderClaim, CoreJsonWebKey,
        CoreJweContentEncryptionAlgorithm, CoreJwsSigningAlgorithm, CoreProviderMetadata,
        CoreResponseType, CoreRevocableToken, CoreRevocationErrorResponse,
        CoreTokenIntrospectionResponse, CoreTokenType,
    },
};
use reqwest::{Url, redirect::Policy};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use super::{
    now, session_end,
    token::{LoginAttempt, SessionToken},
};
use crate::{
    config::OidcConfig,
    error::{ApiError, PageError},
    server::AppState,
};

/// So lange darf eine Antwort des Anbieters dauern.
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Alle Angaben im Token, die der Standard nicht kennt. Darunter sind die Rollen.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExtraClaims(pub Map<String, Value>);

impl AdditionalClaims for ExtraClaims {}

pub type Claims = IdTokenClaims<ExtraClaims, CoreGenderClaim>;

type OidcClient = Client<
    ExtraClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    StandardTokenResponse<
        IdTokenFields<
            ExtraClaims,
            EmptyExtraTokenFields,
            CoreGenderClaim,
            CoreJweContentEncryptionAlgorithm,
            CoreJwsSigningAlgorithm,
        >,
        CoreTokenType,
    >,
    CoreTokenIntrospectionResponse,
    CoreRevocableToken,
    CoreRevocationErrorResponse,
    EndpointSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointNotSet,
    EndpointMaybeSet,
    EndpointMaybeSet,
>;

pub struct Oidc {
    config: OidcConfig,
    http: reqwest::Client,
}

impl Oidc {
    pub fn new(config: OidcConfig) -> Self {
        let http = reqwest::Client::builder()
            // Sonst könnte der Anbieter den Server Adressen im eigenen Netz abrufen lassen.
            .redirect(Policy::none())
            .timeout(PROVIDER_TIMEOUT)
            .build()
            .expect("das Betriebssystem hat keine nutzbaren Zertifikate");
        Self { config, http }
    }

    /// Die Person zu einer gespeicherten Anmeldung. `None`, wenn inzwischen ein
    /// anderer Anbieter eingestellt ist.
    pub fn person(
        &self,
        account: Account,
        issuer: &str,
        saved_role: Option<&str>,
    ) -> Option<Person> {
        // Auch die Adminrolle kann inzwischen anders heißen.
        let role = saved_role.and_then(|role| self.admin_role(&[role]));
        (issuer == self.config.issuer.as_str()).then(|| Person::from_keycloak_login(account, role))
    }

    fn admin_role(&self, roles: &[&str]) -> Option<KeycloakAdminRole> {
        KeycloakAdminRole::from_verified_token(roles, self.config.admin_role.as_deref()?)
    }

    /// Die Rücksprungadresse zu der Adresse, unter der der Browser den Server kennt.
    /// Nur dort liegt danach das Cookie des Anmeldeversuchs.
    ///
    /// Es kommen nur eingestellte Adressen infrage, egal was in `Host` steht.
    fn redirect_url(&self, headers: &HeaderMap) -> Option<&RedirectUrl> {
        // Dann ist klar, welche gemeint ist, auch wenn der Proxy `Host` ändert.
        if let [only] = self.config.redirect_urls.as_slice() {
            return Some(only);
        }
        let host = headers.get(HOST)?.to_str().ok()?;
        self.config.redirect_urls.iter().find(|allowed| {
            let allowed = allowed.url();
            Url::parse(&format!("{}://{host}", allowed.scheme())).is_ok_and(|called| {
                called.host() == allowed.host()
                    && called.port_or_known_default() == allowed.port_or_known_default()
            })
        })
    }

    /// Fragt den Anbieter jedes Mal nach Adressen und Schlüsseln. So startet der
    /// Server auch ohne ihn, und neue Schlüssel gelten sofort.
    async fn client(&self) -> Result<OidcClient, ApiError> {
        let metadata = CoreProviderMetadata::discover_async(self.config.issuer.clone(), &self.http)
            .await
            .map_err(|error| unavailable(&error))?;
        let secret = self.config.client_secret.clone().map(ClientSecret::new);
        let client_id = ClientId::new(self.config.client_id.clone());
        Ok(Client::from_provider_metadata(metadata, client_id, secret))
    }

    /// Was der Server sich aus den geprüften Angaben eines Tokens merkt.
    fn login(&self, claims: &Claims) -> Option<OidcLogin> {
        let subject = claims.subject().as_str();
        let username = claims.preferred_username().map(|name| name.as_str());
        let full_name = claims.name().and_then(|name| name.get(None));
        let name = [username, full_name.map(|name| name.as_str()), Some(subject)]
            .into_iter()
            .flatten()
            .find_map(account_name)?;

        let roles = self.roles(claims);
        let admin_role = self.config.admin_role.clone();
        Some(OidcLogin {
            id: account_id(&self.config.issuer, subject),
            name,
            issuer: self.config.issuer.to_string(),
            subject: subject.to_owned(),
            admin_role: admin_role.filter(|_| self.admin_role(&roles).is_some()),
        })
    }

    fn roles<'a>(&self, claims: &'a Claims) -> Vec<&'a str> {
        let mut levels = self.config.roles_claim.split('.');
        let first = levels
            .next()
            .and_then(|key| claims.additional_claims().0.get(key));
        let roles = levels.try_fold(first, |value, key| value.map(|value| value.get(key)));
        let Some(Value::Array(roles)) = roles.flatten() else {
            if self.config.admin_role.is_some() {
                // Auch normal, wenn jemand gar keine Rolle hat.
                info!(
                    "Das Token enthält keine Rollen unter „{}“. Sollte die Person Admin \
                     sein, fehlt beim Anmeldedienst eine Einstellung, siehe docs/server.md",
                    self.config.roles_claim
                );
            }
            return Vec::new();
        };
        roles.iter().filter_map(Value::as_str).collect()
    }
}

/// Aus derselben Person beim Anbieter wird auf jedem Server dieselbe Kennung. So
/// passen die Konten zusammen, wenn sich jemand zuerst am zweiten Hauptserver
/// anmeldet.
fn account_id(issuer: &str, subject: &str) -> Id {
    // Eine Adresse enthält kein Nullzeichen, darum ist die Grenze eindeutig.
    let digest: [u8; 32] = Sha256::digest(format!("{issuer}\0{subject}")).into();
    let (id, _) = digest.split_first_chunk().expect("32 Bytes sind genug");
    Id::from_u128(u128::from_be_bytes(*id))
}

/// Kürzt, statt abzulehnen: Den Namen beim Anbieter kann die Person oft nicht ändern.
fn account_name(text: &str) -> Option<AccountName> {
    let text: String = text
        .trim()
        .chars()
        .filter(|character| !character.is_control())
        .take(AccountName::MAX_CHARS)
        .collect();
    AccountName::new(&text).ok()
}

fn unavailable(cause: &(dyn Error + 'static)) -> ApiError {
    warn!(error = cause, "Der Anmeldedienst antwortet nicht richtig");
    ApiError::OidcUnavailable
}

fn rejected(cause: &(dyn Error + 'static)) -> ApiError {
    warn!(
        error = cause,
        "Eine Anmeldung über den Anmeldedienst ist gescheitert"
    );
    ApiError::OidcFailed
}

/// Schickt den Browser zum Anbieter.
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, PageError> {
    let oidc = state
        .auth
        .oidc
        .as_ref()
        .ok_or(ApiError::OidcNotConfigured)?;
    let redirect_url = oidc
        .redirect_url(&headers)
        .ok_or(ApiError::OidcUnknownAddress)?;
    let client = oidc.client().await?;

    let attempt = LoginAttempt::generate();
    let state = CsrfToken::new(attempt.derive("state"));
    let nonce = Nonce::new(attempt.derive("nonce"));
    let (url, _, _) = client
        .authorize_url(
            AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
            move || state,
            move || nonce,
        )
        // Enthält bei Keycloak den Benutzernamen.
        .add_scope(Scope::new("profile".to_owned()))
        .set_pkce_challenge(PkceCodeChallenge::from_code_verifier_sha256(&verifier(
            &attempt,
        )))
        .set_redirect_uri(Cow::Borrowed(redirect_url))
        .url();
    Ok((
        AppendHeaders([(SET_COOKIE, attempt.cookie())]),
        Redirect::to(url.as_str()),
    ))
}

fn verifier(attempt: &LoginAttempt) -> PkceCodeVerifier {
    PkceCodeVerifier::new(attempt.derive("pkce"))
}

/// Was der Anbieter an die Rücksprungadresse anhängt. Weitere Angaben sind erlaubt.
#[derive(Deserialize)]
pub struct Callback {
    #[serde(default)]
    state: String,
    code: Option<String>,
    error: Option<String>,
}

/// Nimmt den Browser wieder in Empfang und meldet die Person an.
pub async fn finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(callback): Query<Callback>,
) -> Result<impl IntoResponse, PageError> {
    let oidc = state
        .auth
        .oidc
        .as_ref()
        .ok_or(ApiError::OidcNotConfigured)?;
    let redirect_url = oidc
        .redirect_url(&headers)
        .ok_or(ApiError::OidcUnknownAddress)?;
    // Sonst könnte eine fremde Website jemanden in ein anderes Konto einloggen.
    let attempt = LoginAttempt::from_request(&headers)
        .filter(|attempt| attempt.derive("state") == callback.state)
        .ok_or(ApiError::OidcAttemptMissing)?;
    let Some(code) = callback.code else {
        let reason = callback.error.unwrap_or_default();
        warn!(?reason, "Der Anmeldedienst hat eine Anmeldung abgelehnt");
        return Err(ApiError::OidcFailed.into());
    };

    let client = oidc.client().await?;
    let response = client
        .exchange_code(AuthorizationCode::new(code))
        .map_err(|error| unavailable(&error))?
        .set_pkce_verifier(verifier(&attempt))
        .set_redirect_uri(Cow::Borrowed(redirect_url))
        .request_async(&oidc.http)
        .await
        .map_err(|error| match error {
            RequestTokenError::ServerResponse(_) => rejected(&error),
            _ => unavailable(&error),
        })?;
    let id_token = response.id_token().ok_or_else(|| {
        warn!("Die Antwort des Anmeldedienstes enthält kein ID-Token");
        ApiError::OidcFailed
    })?;
    // Prüft Unterschrift, Aussteller, Zielgruppe, Ablauf und ob das Token zu
    // diesem Anmeldeversuch gehört.
    let claims = id_token
        .claims(
            &client.id_token_verifier(),
            &Nonce::new(attempt.derive("nonce")),
        )
        .map_err(|error| rejected(&error))?;
    let login = oidc.login(claims).ok_or_else(|| {
        warn!("Das Token enthält keinen brauchbaren Namen");
        ApiError::OidcFailed
    })?;

    let token = SessionToken::generate();
    let now = now();
    state
        .store
        .start_oidc_session(&login, &token.hash(), now, session_end(now))
        .await?;
    Ok((
        AppendHeaders([
            (SET_COOKIE, token.cookie()),
            (SET_COOKIE, LoginAttempt::removal_cookie()),
        ]),
        Redirect::to("/"),
    ))
}

#[cfg(test)]
mod tests;
