//! Anmeldung über Keycloak oder einen anderen OIDC-Anbieter.
//!
//! Ablauf „Authorization Code“ mit PKCE. Der Browser bekommt nie ein Token des
//! Anbieters zu sehen. Der Server prüft es und merkt sich Kennung, Name,
//! Zugangsrolle und Adminrolle. Aufgehoben wird nur das Token zum Nachfragen, siehe [`recheck`].

pub mod app_login;
mod recheck;
mod secret;
pub mod settings;

use std::{borrow::Cow, error::Error, sync::Arc, time::Duration};

use axum::{
    extract::{Query, State},
    http::{
        HeaderMap,
        header::{HOST, SET_COOKIE},
    },
    response::{AppendHeaders, IntoResponse, Redirect, Response},
};
use ep_core::{Account, AccountName, Id, KeycloakAdminRole, Person, keycloak_allows_login};
use ep_store::{OidcLogin, RefreshToken};
use openidconnect::{
    AdditionalClaims, AuthenticationFlow, AuthorizationCode, Client, ClientId, ClientSecret,
    CsrfToken, EmptyExtraTokenFields, EndpointMaybeSet, EndpointNotSet, EndpointSet, IdTokenClaims,
    IdTokenFields, Nonce, OAuth2TokenResponse, PkceCodeChallenge, PkceCodeVerifier, RedirectUrl,
    RequestTokenError, Scope, StandardErrorResponse, StandardTokenResponse, TokenResponse,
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
    main_servers::FORWARDED_HOST,
    server::AppState,
};

use app_login::return_to_app;
pub use recheck::watch_oidc_logins;
pub use settings::{CopyError, OidcSettings};

/// So lange darf eine Antwort des Anbieters dauern.
const PROVIDER_TIMEOUT: Duration = Duration::from_secs(10);

/// Damit gilt das Token zum Nachfragen, bis der Anbieter es widerruft. Ohne diese
/// Angabe endet es bei Keycloak schon nach 30 Minuten Pause.
const OFFLINE_SCOPE: &str = "offline_access";

/// Eine geprüfte Anmeldung, zu der es noch keine Sitzung gibt.
struct VerifiedLogin {
    /// Nach diesen Einstellungen ist sie geprüft.
    oidc: Arc<Oidc>,
    login: OidcLogin,
    refresh_token: Option<RefreshToken>,
}

/// Alle Angaben im Token, die der Standard nicht kennt. Darunter sind die Rollen.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ExtraClaims(pub Map<String, Value>);

impl AdditionalClaims for ExtraClaims {}

pub type Claims = IdTokenClaims<ExtraClaims, CoreGenderClaim>;

type OidcTokenResponse = StandardTokenResponse<
    IdTokenFields<
        ExtraClaims,
        EmptyExtraTokenFields,
        CoreGenderClaim,
        CoreJweContentEncryptionAlgorithm,
        CoreJwsSigningAlgorithm,
    >,
    CoreTokenType,
>;

type OidcClient = Client<
    ExtraClaims,
    CoreAuthDisplay,
    CoreGenderClaim,
    CoreJweContentEncryptionAlgorithm,
    CoreJsonWebKey,
    CoreAuthPrompt,
    StandardErrorResponse<CoreErrorResponseType>,
    OidcTokenResponse,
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
    /// anderer Anbieter eingestellt ist oder für den Zugang eine andere Rolle nötig ist.
    pub fn person(
        &self,
        account: Account,
        issuer: &str,
        access_role: Option<&str>,
        admin_role: Option<&str>,
    ) -> Option<Person> {
        // Auch die Adminrolle kann inzwischen anders heißen.
        let role = admin_role.and_then(|role| self.admin_role(&[role]));
        (self.is_issuer(issuer) && self.allows_login(access_role, admin_role))
            .then(|| Person::from_keycloak_login(account, role))
    }

    /// Wo sich die Person anmeldet, ohne den Pfad des Realms.
    pub fn address(&self) -> String {
        self.config.issuer.url().origin().ascii_serialization()
    }

    pub fn is_issuer(&self, issuer: &str) -> bool {
        issuer == self.config.issuer.as_str()
    }

    /// Genügen diese gemerkten Rollen nach den Einstellungen für den Zugang?
    pub fn allows_login(&self, access_role: Option<&str>, admin_role: Option<&str>) -> bool {
        let roles: Vec<_> = access_role.into_iter().chain(admin_role).collect();
        keycloak_allows_login(
            &roles,
            self.config.access_role.as_deref(),
            self.config.admin_role.as_deref(),
        )
    }

    fn allows(&self, login: &OidcLogin) -> bool {
        self.allows_login(login.access_role.as_deref(), login.admin_role.as_deref())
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
        // Hat Server 2 die Anfrage weitergeleitet, nennt er die Adresse, unter der sie
        // bei ihm ankam.
        let host = headers.get(FORWARDED_HOST).or(headers.get(HOST))?;
        let host = host.to_str().ok()?;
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
    async fn metadata(&self) -> Result<CoreProviderMetadata, ApiError> {
        CoreProviderMetadata::discover_async(self.config.issuer.clone(), &self.http)
            .await
            .map_err(|error| unavailable(&error))
    }

    fn client(&self, metadata: CoreProviderMetadata) -> OidcClient {
        let secret = self.config.client_secret.clone().map(ClientSecret::new);
        let client_id = ClientId::new(self.config.client_id.clone());
        Client::from_provider_metadata(metadata, client_id, secret)
    }

    /// Was der Server sich aus den geprüften Angaben eines Tokens merkt. Ob das für
    /// den Zugang genügt, sagt erst [`Self::allows`].
    fn login(&self, claims: &Claims) -> Option<OidcLogin> {
        let subject = claims.subject().as_str();
        let username = claims.preferred_username().map(|name| name.as_str());
        let full_name = claims.name().and_then(|name| name.get(None));
        let name = [username, full_name.map(|name| name.as_str()), Some(subject)]
            .into_iter()
            .flatten()
            .find_map(account_name)?;

        let roles = self.roles(claims);
        let access_role = self.config.access_role.clone();
        let admin_role = self.config.admin_role.clone();
        Some(OidcLogin {
            id: account_id(&self.config.issuer, subject),
            name,
            issuer: self.config.issuer.to_string(),
            subject: subject.to_owned(),
            access_role: access_role.filter(|role| roles.contains(&role.as_str())),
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
            // Auch normal, wenn jemand gar keine Rolle hat.
            info!(
                "Das Token enthält keine Rollen unter „{}“. Sollte die Person eine haben, \
                 fehlt beim Anmeldedienst eine Einstellung, siehe docs/server.md",
                self.config.roles_claim
            );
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

fn offers_offline_tokens(metadata: &CoreProviderMetadata) -> bool {
    metadata
        .scopes_supported()
        .is_some_and(|scopes| scopes.iter().any(|scope| scope.as_str() == OFFLINE_SCOPE))
}

/// Das Token zum Nachfragen, falls es lange genug gilt.
///
/// Ein kurzlebiges wäre schlimmer als keines: Sein Ablauf sähe später aus wie ein
/// gesperrtes Konto.
fn lasting_token(response: &OidcTokenResponse, was_requested: bool) -> Option<RefreshToken> {
    // Fehlt die Angabe, hat der Anbieter alles Verlangte gewährt.
    let is_lasting = response.scopes().map_or(was_requested, |scopes| {
        scopes.iter().any(|scope| scope.as_str() == OFFLINE_SCOPE)
    });
    let token = response.refresh_token().filter(|_| is_lasting);
    if token.is_none() {
        warn!(
            "Der Anmeldedienst erlaubt keine spätere Nachfrage. Eine entzogene Rolle \
             oder Sperre wirkt bei dieser Sitzung erst bei der nächsten Anmeldung"
        );
    }
    token.map(|token| RefreshToken(token.secret().clone()))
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

/// `state` einer Probeanmeldung. Unterscheidet sich von dem einer echten, damit aus
/// einer Probe nie eine Sitzung wird.
fn trial_state(attempt: &LoginAttempt) -> String {
    attempt.derive("trial")
}

impl Oidc {
    /// `state` einer echten Anmeldung. Gilt nur für diesen Anbieter. Wechselt er
    /// inzwischen, bekommt der neue den Code des alten nicht zu sehen.
    fn login_state(&self, attempt: &LoginAttempt) -> String {
        attempt.derive(&format!("state {}", self.config.issuer.as_str()))
    }

    async fn redirect_to_provider(
        &self,
        headers: &HeaderMap,
        attempt: &LoginAttempt,
        state: String,
    ) -> Result<impl IntoResponse + use<>, ApiError> {
        let redirect_url = self
            .redirect_url(headers)
            .ok_or(ApiError::OidcUnknownAddress)?;
        let metadata = self.metadata().await?;
        let mut scopes = vec![
            // Enthält bei Keycloak den Benutzernamen.
            Scope::new("profile".to_owned()),
        ];
        // Manche Anbieter lehnen unbekannte Angaben ab.
        if offers_offline_tokens(&metadata) {
            scopes.push(Scope::new(OFFLINE_SCOPE.to_owned()));
        }
        let state = CsrfToken::new(state);
        let nonce = Nonce::new(attempt.derive("nonce"));
        let (url, _, _) = self
            .client(metadata)
            .authorize_url(
                AuthenticationFlow::<CoreResponseType>::AuthorizationCode,
                move || state,
                move || nonce,
            )
            .add_scopes(scopes)
            .set_pkce_challenge(PkceCodeChallenge::from_code_verifier_sha256(&verifier(
                attempt,
            )))
            .set_redirect_uri(Cow::Borrowed(redirect_url))
            .url();
        Ok((
            AppendHeaders([(SET_COOKIE, attempt.cookie())]),
            Redirect::to(url.as_str()),
        ))
    }

    /// Löst den Code aus dem Rücksprung ein und prüft das Token. Der Aufrufer muss
    /// `state` schon geprüft haben.
    async fn verified_login(
        &self,
        headers: &HeaderMap,
        attempt: &LoginAttempt,
        callback: Callback,
    ) -> Result<(OidcLogin, Option<RefreshToken>), ApiError> {
        let redirect_url = self
            .redirect_url(headers)
            .ok_or(ApiError::OidcUnknownAddress)?;
        let Some(code) = callback.code else {
            let reason = callback.error.unwrap_or_default();
            warn!(?reason, "Der Anmeldedienst hat eine Anmeldung abgelehnt");
            return Err(ApiError::OidcFailed);
        };

        let metadata = self.metadata().await?;
        let asked_for_lasting = offers_offline_tokens(&metadata);
        let client = self.client(metadata);
        let response = client
            .exchange_code(AuthorizationCode::new(code))
            .map_err(|error| unavailable(&error))?
            .set_pkce_verifier(verifier(attempt))
            .set_redirect_uri(Cow::Borrowed(redirect_url))
            .request_async(&self.http)
            .await
            .map_err(|error| match &error {
                RequestTokenError::ServerResponse(answer) => match answer.error() {
                    CoreErrorResponseType::InvalidClient
                    | CoreErrorResponseType::UnauthorizedClient => {
                        rejected(&error);
                        ApiError::OidcClientRejected
                    }
                    _ => rejected(&error),
                },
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
        let login = self.login(claims).ok_or_else(|| {
            warn!("Das Token enthält keinen brauchbaren Namen");
            ApiError::OidcFailed
        })?;
        Ok((login, lasting_token(&response, asked_for_lasting)))
    }
}

/// Schickt den Browser zum Anbieter.
pub async fn start(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, PageError> {
    Ok(begin(&state, &headers, LoginAttempt::generate()).await?)
}

async fn begin(
    state: &AppState,
    headers: &HeaderMap,
    attempt: LoginAttempt,
) -> Result<impl IntoResponse + use<>, ApiError> {
    let oidc = state.auth.oidc.active().await;
    let oidc = oidc.ok_or(ApiError::OidcNotConfigured)?;
    oidc.redirect_to_provider(headers, &attempt, oidc.login_state(&attempt))
        .await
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

/// Nimmt den Browser wieder in Empfang. Die Probeanmeldung nutzt dieselbe Adresse,
/// damit beim Anbieter keine zweite eingetragen werden muss.
pub async fn finish(
    State(state): State<AppState>,
    headers: HeaderMap,
    Query(callback): Query<Callback>,
) -> Result<Response, PageError> {
    let settings = &state.auth.oidc;
    let attempt = LoginAttempt::from_request(&headers);
    if let Some(attempt) = &attempt
        && trial_state(attempt) == callback.state
    {
        let page = settings::finish_trial(settings, &headers, attempt, callback).await?;
        return Ok(page.into_response());
    }
    let oidc = settings.active().await;
    let oidc = oidc.ok_or(ApiError::OidcNotConfigured)?;
    // Sonst könnte eine fremde Website jemanden in ein anderes Konto einloggen.
    let attempt = attempt
        .filter(|attempt| oidc.login_state(attempt) == callback.state)
        .ok_or(ApiError::OidcAttemptMissing)?;
    let (login, refresh_token) = oidc.verified_login(&headers, &attempt, callback).await?;
    if !oidc.allows(&login) {
        refuse(&state, &oidc, &login).await?;
        return Err(ApiError::OidcRoleMissing.into());
    }
    let login = VerifiedLogin {
        oidc,
        login,
        refresh_token,
    };
    if let Some(app) = attempt.app() {
        // Eine Anmeldung auf der Website bleibt in diesem Browser, wie sie ist.
        let removal = AppendHeaders([(SET_COOKIE, LoginAttempt::removal_cookie())]);
        let redirect = return_to_app(&state.auth.app_logins, &app, login);
        return Ok((removal, redirect).into_response());
    }
    let token = start_session(&state, &login).await?;
    Ok((
        AppendHeaders([
            (SET_COOKIE, token.cookie()),
            (SET_COOKIE, LoginAttempt::removal_cookie()),
        ]),
        Redirect::to("/"),
    )
        .into_response())
}

/// Hält fest, dass jemandem die Rolle für den Zugang fehlt. Ist die Person noch
/// irgendwo angemeldet, endet das jetzt und nicht erst bei der nächsten Nachfrage.
async fn refuse(state: &AppState, oidc: &Arc<Oidc>, login: &OidcLogin) -> Result<(), ApiError> {
    info!(
        account = %login.id,
        "Eine Anmeldung ist abgelehnt, weil die Rolle für den Zugang fehlt"
    );
    let still_active = state.auth.oidc.hold(oidc).await;
    if still_active.is_some() {
        state.store.end_oidc_access(login.id).await?;
    }
    Ok(())
}

/// Beginnt die Sitzung, falls die Einstellungen noch gelten, nach denen die
/// Anmeldung geprüft ist.
async fn start_session(
    state: &AppState,
    verified: &VerifiedLogin,
) -> Result<SessionToken, ApiError> {
    let still_active = state.auth.oidc.hold(&verified.oidc).await;
    if still_active.is_none() {
        return Err(ApiError::OidcAttemptMissing);
    }
    // Ein neues Konto darf nur Server 1 anlegen (E9), und ein gelöschtes ist erst mit
    // ihm wieder da.
    if state.provisional_after.is_some() {
        let accounts = state.store.accounts().await?;
        let mut known = accounts.iter().map(|overview| overview.account.id());
        if !known.any(|id| id == verified.login.id) {
            return Err(ApiError::NeedsFirstServer);
        }
    }
    let token = SessionToken::generate();
    let now = now();
    state
        .store
        .start_oidc_session(
            &verified.login,
            &token.hash(),
            verified.refresh_token.as_ref(),
            now,
            session_end(now),
        )
        .await?;
    Ok(token)
}

#[cfg(test)]
mod tests;
