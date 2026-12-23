//! Ersteinrichtung, Konten und Anmeldung.

mod accounts;
mod app_password;
mod calendar_link;
mod handover;
mod oidc;
mod password;
mod token;

use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, PoisonError},
    thread::available_parallelism,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use axum::{
    Json,
    extract::{FromRequest, FromRequestParts, Request, State, rejection::JsonRejection},
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header::SET_COOKIE, request::Parts,
    },
    response::IntoResponse,
};
use ep_core::{
    Account, AccountName, Denied, Id, LoginThrottle, Permission, PermissionSet, Person,
    SetupAlreadyCompleted, Throttle, WallTime,
};
use ep_store::{LocalLogin, LoginSource, Store, StoreError, TokenHash};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tokio::{sync::Semaphore, time::timeout};
use tracing::info;

use crate::{
    error::ApiError,
    server::{AppState, Endpoint},
};
use oidc::{app_login, settings};
use token::{SessionToken, hash_from_request, removal_cookie};

pub use accounts::{
    Admin, LOG_PAGE, LogQuery, owns_new_projects, people, read_id, read_permission,
};
pub use app_password::CalendarLogin;
pub use ep_share_relay::cookie_value;
pub use oidc::{CopyError, OidcSettings, watch_oidc_logins};
pub use password::Password;
pub use token::{LoginAttempt, SetupCode, hex, normalize_code, random_bytes, random_id};

/// So lange bleibt ein Gerät angemeldet, das sich nicht meldet (Entscheidung E3).
/// Mit lokalem Konto verlängert jede Nutzung die Sitzung wieder auf diese Dauer.
const SESSION_LIFETIME: Duration = Duration::from_secs(14 * 24 * 60 * 60);
/// So lange wartet eine Anfrage höchstens auf einen freien Platz zum Rechnen.
const HASH_QUEUE_TIMEOUT: Duration = Duration::from_secs(5);

/// Hierhin schickt der OIDC-Anbieter den Browser nach der Anmeldung zurück.
pub const OIDC_CALLBACK_PATH: &str = "/api/oidc/callback";

pub fn endpoints() -> Vec<Endpoint> {
    let mut endpoints = vec![
        Endpoint::new(Method::GET, "/api/server", describe_server),
        Endpoint::new(Method::POST, "/api/setup", complete_setup),
        Endpoint::new(Method::GET, "/api/session", show_session),
        Endpoint::new(Method::POST, "/api/session", sign_in).also_while_standing_in(),
        Endpoint::new(Method::DELETE, "/api/session", sign_out).also_while_standing_in(),
        Endpoint::new(Method::POST, "/api/session/handover", handover::offer),
        Endpoint::new(
            Method::POST,
            "/api/session/handover/accept",
            handover::accept,
        ),
        Endpoint::new(Method::PUT, "/api/password", change_password),
        Endpoint::new(Method::GET, "/api/people", accounts::list_names),
        Endpoint::new(Method::POST, "/api/accounts", create_account),
        Endpoint::new(Method::GET, "/api/accounts", accounts::list),
        Endpoint::new(Method::DELETE, "/api/accounts/{account}", accounts::delete),
        Endpoint::new(
            Method::PUT,
            "/api/accounts/permission",
            accounts::change_permission,
        ),
        // Nur sperren, das Entsperren lehnt die Funktion selbst ab (E9).
        Endpoint::new(Method::PUT, "/api/accounts/blocked", accounts::set_blocked)
            .also_while_standing_in(),
        Endpoint::new(
            Method::GET,
            "/api/accounts/permission-log",
            accounts::permission_log,
        ),
        Endpoint::new(Method::PUT, "/api/accounts/password", reset_password),
        Endpoint::new(Method::GET, "/api/oidc/login", oidc::start),
        Endpoint::new(Method::GET, OIDC_CALLBACK_PATH, oidc::finish),
        Endpoint::new(Method::GET, "/api/oidc/app-login", app_login::start),
        Endpoint::new(Method::POST, "/api/oidc/app-session", app_login::redeem)
            .also_while_standing_in(),
        Endpoint::new(Method::GET, "/api/oidc/settings", settings::show),
        Endpoint::new(Method::PUT, "/api/oidc/settings", settings::save),
        Endpoint::new(
            Method::POST,
            "/api/oidc/settings/test",
            settings::test_provider,
        ),
        Endpoint::new(
            Method::GET,
            "/api/oidc/settings/test-login",
            settings::start_trial,
        )
        .only_on_first(),
        Endpoint::new(
            Method::POST,
            "/api/oidc/settings/activate",
            settings::activate,
        ),
        Endpoint::new(
            Method::POST,
            "/api/oidc/settings/turn-off",
            settings::turn_off,
        ),
    ];
    endpoints.extend(app_password::endpoints());
    endpoints.extend(calendar_link::endpoints());
    endpoints
}

/// Was die Anmeldung außer der Datenbank braucht.
pub struct Auth {
    setup_code: SetupCode,
    throttle: Mutex<LoginThrottle>,
    /// Getrennt gezählt, damit eine falsch eingestellte Kalender-App niemanden
    /// von der normalen Anmeldung aussperrt.
    calendar_throttle: Mutex<LoginThrottle>,
    /// Je Link zu einer Datei, für alle Empfänger zusammen.
    link_throttle: Mutex<Throttle<Id>>,
    /// Eine Passwortprüfung braucht 19 MiB und einen ganzen Kern. Ohne Grenze
    /// könnten viele Anmeldungen den Server lahmlegen.
    hash_slots: Arc<Semaphore>,
    /// Wird geprüft, wenn es den Namen nicht gibt. Sonst verriete die schnellere
    /// Antwort, welche Konten es gibt.
    decoy_hash: String,
    pub oidc: Arc<OidcSettings>,
    app_logins: app_login::AppLogins,
    handovers: handover::Handovers,
}

impl Auth {
    pub fn new(setup_code: SetupCode, oidc: Arc<OidcSettings>) -> Self {
        let decoy: Password = serde_json::from_value("Attrappe".into()).expect("ist ein Text");
        Self {
            setup_code,
            throttle: Mutex::default(),
            calendar_throttle: Mutex::default(),
            link_throttle: Mutex::default(),
            hash_slots: Arc::new(Semaphore::new(
                available_parallelism().map_or(1, usize::from),
            )),
            decoy_hash: decoy
                .hash()
                .expect("die Einstellungen von Argon2 sind gültig"),
            oidc,
            app_logins: app_login::AppLogins::default(),
            handovers: handover::Handovers::default(),
        }
    }

    /// Fragt beim Anmeldedienst nach, ob Konto und Rollen noch gelten, weil jemand
    /// die App oder die Website geöffnet hat. Liefert, ob Sitzungen geendet haben.
    pub async fn check_opened(&self, account: Id) -> Result<bool, StoreError> {
        self.oidc.check_opened(account, now()).await
    }

    /// Damit weist sich auch Server 1 aus, der diesen Server verbinden will.
    pub fn setup_code(&self) -> &SetupCode {
        &self.setup_code
    }

    /// Prüft Name und Passwort. `None` heißt, dass eines davon falsch ist.
    async fn verify(
        &self,
        store: &Store,
        name: &AccountName,
        password: Password,
    ) -> Result<Option<LocalLogin>, ApiError> {
        self.throttle(|throttle| throttle.begin(name, now()))?;
        let login = store.local_login(name).await?;
        let hash = login
            .as_ref()
            .map_or(&self.decoy_hash, |login| &login.password_hash)
            .clone();
        let is_correct = self.matches(password, hash).await?;
        let login = login.filter(|_| is_correct);
        if login.is_some() {
            self.throttle(|throttle| throttle.succeeded(name));
        }
        Ok(login)
    }

    pub async fn hash(&self, password: Password) -> Result<String, ApiError> {
        self.compute(move || password.hash()).await
    }

    /// Vergleicht mit einem Ergebnis von [`Self::hash`]. Fehlversuche zählt der
    /// Aufrufer.
    pub async fn matches(&self, password: Password, hash: String) -> Result<bool, ApiError> {
        self.compute(move || password.matches(&hash)).await
    }

    /// Prüft das Passwort eines Links zu Dateien und bremst Fehlversuche.
    pub async fn matches_link(
        &self,
        link: Id,
        password: Password,
        hash: String,
    ) -> Result<bool, ApiError> {
        let throttle = || {
            let throttle = self.link_throttle.lock();
            throttle.unwrap_or_else(PoisonError::into_inner)
        };
        throttle().begin(link, now())?;
        let is_correct = self.matches(password, hash).await?;
        if is_correct {
            throttle().succeeded(&link);
        }
        Ok(is_correct)
    }

    fn throttle<T>(&self, action: impl FnOnce(&mut LoginThrottle) -> T) -> T {
        action(&mut self.throttle.lock().unwrap_or_else(PoisonError::into_inner))
    }

    async fn compute<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, argon2::password_hash::Error> + Send + 'static,
    ) -> Result<T, ApiError> {
        let slot = timeout(HASH_QUEUE_TIMEOUT, self.hash_slots.clone().acquire_owned())
            .await
            .map_err(|_| ApiError::Busy)?
            .map_err(|error| ApiError::internal(&error))?;
        tokio::task::spawn_blocking(move || {
            // Erst danach wieder frei, auch wenn die Anfrage inzwischen abbricht.
            let _slot = slot;
            work()
        })
        .await
        .map_err(|error| ApiError::internal(&error))?
        .map_err(|error| ApiError::internal(&error))
    }
}

/// Die angemeldete Person hinter einer Anfrage. Ohne gültige Sitzung antwortet
/// der Server mit 401, bevor er die Anfrage bearbeitet.
///
/// Konto und Adminstatus kommen bei jeder Anfrage frisch aus der Datenbank.
pub struct SignedIn {
    pub person: Person,
    pub name: AccountName,
    has_local_password: bool,
    session: TokenHash,
}

impl SignedIn {
    pub const fn session(&self) -> &TokenHash {
        &self.session
    }

    /// Wer noch ein temporäres Passwort hat, kommt damit nicht weiter.
    async fn load(state: &AppState, session: TokenHash) -> Result<Self, ApiError> {
        let session = AnySession::load(state, session).await?;
        if session.needs_new_password {
            return Err(ApiError::NewPasswordNeeded);
        }
        Ok(session.signed_in)
    }

    /// Prüft Sitzung und Rechte noch einmal, für lange offene Verbindungen.
    pub async fn reload(&self, state: &AppState) -> Result<Self, ApiError> {
        Self::load(state, self.session).await
    }
}

/// Die Person zu einer gespeicherten Sitzung, sofern sie den Server jetzt benutzen
/// darf. Anders als eine Anfrage verlängert das die Sitzung nicht.
pub async fn person_of_session(state: &AppState, session: &TokenHash) -> Result<Person, ApiError> {
    let now = now();
    let session = AnySession::load_until(state, *session, now, now).await?;
    if session.needs_new_password {
        return Err(ApiError::NewPasswordNeeded);
    }
    Ok(session.signed_in.person)
}

/// Gehört die Anfrage zu einem Konto, das den Server benutzen darf?
pub async fn is_signed_in(state: &AppState, headers: &HeaderMap) -> Result<bool, ApiError> {
    let Some(session) = hash_from_request(headers) else {
        return Ok(false);
    };
    match SignedIn::load(state, session).await {
        Ok(_) => Ok(true),
        Err(ApiError::NotSignedIn | ApiError::NewPasswordNeeded) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Auch eine Sitzung, für die noch das temporäre Passwort zu ersetzen ist.
///
/// Nur für das, was die Person dafür braucht. Alles andere nimmt [`SignedIn`].
struct AnySession {
    signed_in: SignedIn,
    needs_new_password: bool,
}

impl AnySession {
    async fn load(state: &AppState, session: TokenHash) -> Result<Self, ApiError> {
        let now = now();
        Self::load_until(state, session, now, session_end(now)).await
    }

    /// Die Sitzung gilt danach mindestens bis `extend_to`.
    async fn load_until(
        state: &AppState,
        session: TokenHash,
        now: WallTime,
        extend_to: WallTime,
    ) -> Result<Self, ApiError> {
        let owner = state
            .store
            .session(&session, now, extend_to)
            .await?
            .ok_or(ApiError::NotSignedIn)?;
        let person = match &owner.source {
            LoginSource::Local => {
                Person::from_local_login(owner.account, &state.store.initial_setup().await?)
            }
            LoginSource::Oidc {
                issuer,
                access_role,
                admin_role,
            } => {
                let oidc = state.auth.oidc.active().await;
                let oidc = oidc.ok_or(ApiError::NotSignedIn)?;
                oidc.person(
                    owner.account,
                    issuer,
                    access_role.as_deref(),
                    admin_role.as_deref(),
                )
                .ok_or(ApiError::NotSignedIn)?
            }
        };
        Ok(Self {
            signed_in: SignedIn {
                person,
                name: owner.name,
                has_local_password: owner.source == LoginSource::Local,
                session,
            },
            needs_new_password: owner.needs_new_password,
        })
    }
}

impl FromRequestParts<AppState> for SignedIn {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let session = hash_from_request(&parts.headers).ok_or(ApiError::NotSignedIn)?;
        Self::load(state, session).await
    }
}

impl FromRequestParts<AppState> for AnySession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let session = hash_from_request(&parts.headers).ok_or(ApiError::NotSignedIn)?;
        Self::load(state, session).await
    }
}

/// Der lokale Admin, angemeldet mit seinem Passwort. Alle anderen lehnt der Server
/// ab, auch Admins aus Keycloak.
pub struct LocalAdmin(pub SignedIn);

impl FromRequestParts<AppState> for LocalAdmin {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, ApiError> {
        let signed_in = SignedIn::from_request_parts(parts, state).await?;
        if !signed_in.has_local_password {
            return Err(Denied::NotLocalAdmin.into());
        }
        let setup = state.store.initial_setup().await?;
        signed_in.person.check_login_settings(&setup)?;
        Ok(Self(signed_in))
    }
}

/// JSON aus der Anfrage. Die Fehlermeldung wiederholt nichts vom Inhalt, weil
/// darin Passwörter stehen können.
pub struct Body<T>(pub T);

impl<T: DeserializeOwned> FromRequest<AppState> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &AppState) -> Result<Self, ApiError> {
        let result: Result<Json<T>, JsonRejection> = Json::from_request(request, state).await;
        match result {
            Ok(Json(value)) => Ok(Self(value)),
            Err(rejection) => Err(ApiError::BadBody(rejection.status())),
        }
    }
}

// Unbekannte Angaben sind überall ein Fehler. So merkt sofort, wer zum Beispiel
// `is_admin` mitschickt, dass es das nicht gibt.

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetupRequest {
    code: String,
    name: String,
    password: Password,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credentials {
    name: String,
    password: Password,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NewAccount {
    name: String,
    password: Password,
    /// Muss die Person bei der ersten Anmeldung ein eigenes setzen?
    #[serde(default)]
    is_temporary: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordChange {
    current_password: Password,
    new_password: Password,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PasswordReset {
    name: String,
    new_password: Password,
    #[serde(default)]
    is_temporary: bool,
}

#[derive(Serialize)]
struct AccountInfo {
    id: String,
    name: String,
    is_admin: bool,
    /// Die eingeschalteten Einzelrechte. Admins dürfen auch ohne sie alles.
    permissions: Vec<&'static str>,
}

impl AccountInfo {
    fn new(person: Person, name: &AccountName) -> Self {
        Self {
            id: person.account().id().to_string(),
            name: name.as_str().to_owned(),
            is_admin: person.is_admin(),
            permissions: person
                .account()
                .permissions()
                .iter()
                .map(Permission::code)
                .collect(),
        }
    }
}

#[derive(Serialize)]
struct SessionInfo {
    #[serde(flatten)]
    account: AccountInfo,
    /// Hat das Konto hier ein eigenes Passwort, oder kommt es aus Keycloak?
    is_local: bool,
    /// Geht noch nichts außer Abmelden und dem Setzen eines eigenen Passworts?
    needs_new_password: bool,
    /// Projekte, in denen für das Konto etwas anderes gilt als seine allgemeinen Rechte.
    projects: BTreeMap<String, ProjectRights>,
}

#[derive(Serialize)]
struct ProjectRights {
    is_owner: bool,
    /// Alles, was das Konto dort in einem Projekt darf.
    permissions: Vec<&'static str>,
}

/// Was die Website vor der Anmeldung wissen muss.
#[derive(Serialize)]
struct ServerInfo {
    is_set_up: bool,
    has_oidc: bool,
    /// Zum Beispiel `https://login.example.com`. Dorthin schickt der Server den Browser
    /// zum Anmelden, geheim ist das also nicht. Der festgelegte PC lässt die Adresse zu.
    #[serde(skip_serializing_if = "Option::is_none")]
    login_service: Option<String>,
}

async fn describe_server(State(state): State<AppState>) -> Result<Json<ServerInfo>, ApiError> {
    let oidc = state.auth.oidc.active().await;
    Ok(Json(ServerInfo {
        is_set_up: state.store.initial_setup().await?.local_admin().is_some(),
        has_oidc: oidc.is_some(),
        login_service: oidc.map(|oidc| oidc.address()),
    }))
}

async fn complete_setup(
    State(state): State<AppState>,
    Body(request): Body<SetupRequest>,
) -> Result<impl IntoResponse, ApiError> {
    // Vor dem Code prüfen: Nach der Einrichtung gibt es keinen gültigen mehr.
    // Verbindlich ist die zweite Prüfung beim Speichern.
    if state.store.initial_setup().await?.local_admin().is_some() {
        return Err(SetupAlreadyCompleted.into());
    }
    if !state.auth.setup_code.matches(&request.code) {
        return Err(ApiError::WrongSetupCode);
    }
    let account = Account::new(random_id(), PermissionSet::EMPTY);
    let is_temporary = false;
    let admin = new_login(
        &state,
        account,
        &request.name,
        request.password,
        is_temporary,
    )
    .await?;
    state.store.complete_setup(&admin).await??;
    info!("Der Server ist eingerichtet. Der Einmalcode gilt nicht mehr");

    let person = Person::from_local_login(account, &state.store.initial_setup().await?);
    let info = AccountInfo::new(person, &admin.name);
    Ok((StatusCode::CREATED, Json(info)))
}

async fn create_account(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<NewAccount>,
) -> Result<impl IntoResponse, ApiError> {
    // Vor dem Rechnen, damit nur Admins den Server damit beschäftigen können.
    let account = signed_in.person.create_account(random_id())?;
    let login = new_login(
        &state,
        account,
        &request.name,
        request.password,
        request.is_temporary,
    )
    .await?;
    if !state.store.create_local_login(&login).await? {
        return Err(ApiError::NameTaken);
    }
    let person = Person::from_local_login(account, &state.store.initial_setup().await?);
    let info = AccountInfo::new(person, &login.name);
    Ok((StatusCode::CREATED, Json(info)))
}

/// Setzt ein vergessenes Passwort neu. Danach sind alle Geräte dieses Kontos
/// abgemeldet.
async fn reset_password(
    State(state): State<AppState>,
    signed_in: SignedIn,
    Body(request): Body<PasswordReset>,
) -> Result<StatusCode, ApiError> {
    // Zuerst, damit nur Admins erfahren, welche Konten es gibt.
    if !signed_in.person.is_admin() {
        return Err(Denied::NotAdmin.into());
    }
    let name = AccountName::new(&request.name)?;
    let login = state.store.local_login(&name).await?;
    let login = login.ok_or(ApiError::NotLocalAccount)?;
    let setup = state.store.initial_setup().await?;
    signed_in.person.check_password_reset(login.id, &setup)?;
    if !request.new_password.has_valid_length() {
        return Err(ApiError::PasswordLength);
    }
    let new_hash = state.auth.hash(request.new_password).await?;
    let has_changed = state
        .store
        .reset_password(login.id, &new_hash, request.is_temporary)
        .await?;
    if has_changed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::NotLocalAccount)
    }
}

async fn new_login(
    state: &AppState,
    account: Account,
    name: &str,
    password: Password,
    is_temporary: bool,
) -> Result<LocalLogin, ApiError> {
    let name = AccountName::new(name)?;
    if !password.has_valid_length() {
        return Err(ApiError::PasswordLength);
    }
    Ok(LocalLogin {
        id: account.id(),
        name,
        password_hash: state.auth.hash(password).await?,
        is_temporary,
    })
}

async fn sign_in(
    State(state): State<AppState>,
    Body(request): Body<Credentials>,
) -> Result<impl IntoResponse, ApiError> {
    // Fehlversuche stehen nicht im Protokoll: Manche tippen ihr Passwort
    // versehentlich in das Feld für den Namen.
    let name = AccountName::new(&request.name).map_err(|_| ApiError::WrongLogin)?;
    let login = state
        .auth
        .verify(&state.store, &name, request.password)
        .await?
        .ok_or(ApiError::WrongLogin)?;

    let token = SessionToken::generate();
    let now = now();
    let has_started = state
        .store
        .start_session(&login, &token.hash(), now, session_end(now))
        .await?;
    if !has_started {
        // Das Passwort war richtig, deshalb darf die Person den Grund erfahren.
        return Err(if state.store.is_blocked(login.id).await? {
            ApiError::AccountBlocked
        } else {
            ApiError::WrongLogin
        });
    }
    Ok((StatusCode::NO_CONTENT, set_cookie(token.cookie())))
}

async fn show_session(
    State(state): State<AppState>,
    AnySession {
        signed_in,
        needs_new_password,
    }: AnySession,
) -> Result<Json<SessionInfo>, ApiError> {
    let account = signed_in.person.account();
    let accesses = state.store.project_accesses(account.id()).await?;
    let projects = accesses.iter().map(|(project, access)| {
        let permissions = access.permissions(account.permissions());
        let rights = ProjectRights {
            is_owner: access.is_owner,
            permissions: permissions.iter().map(Permission::code).collect(),
        };
        (project.to_string(), rights)
    });
    Ok(Json(SessionInfo {
        projects: projects.collect(),
        account: AccountInfo::new(signed_in.person, &signed_in.name),
        is_local: signed_in.has_local_password,
        needs_new_password,
    }))
}

/// Gelingt auch, wenn die Sitzung schon abgelaufen ist.
async fn sign_out(
    State(state): State<AppState>,
    request: Request,
) -> Result<impl IntoResponse, ApiError> {
    if let Some(session) = hash_from_request(request.headers()) {
        state.store.end_session(&session).await?;
    }
    Ok((StatusCode::NO_CONTENT, set_cookie(removal_cookie())))
}

/// Danach sind alle anderen Geräte dieses Kontos abgemeldet.
async fn change_password(
    State(state): State<AppState>,
    AnySession { signed_in, .. }: AnySession,
    Body(request): Body<PasswordChange>,
) -> Result<StatusCode, ApiError> {
    // Ein lokales Konto mit demselben Namen gehört jemand anderem.
    if !signed_in.has_local_password {
        return Err(ApiError::NoLocalPassword);
    }
    if !request.new_password.has_valid_length() {
        return Err(ApiError::PasswordLength);
    }
    let is_same = request.new_password == request.current_password;
    let login = state
        .auth
        .verify(&state.store, &signed_in.name, request.current_password)
        .await?
        .ok_or(ApiError::WrongCurrentPassword)?;
    // Sonst kennt der Admin es weiterhin.
    if login.is_temporary && is_same {
        return Err(ApiError::SamePassword);
    }
    let new_hash = state.auth.hash(request.new_password).await?;
    let has_changed = state
        .store
        .change_password(&login, &new_hash, &signed_in.session)
        .await?;
    if has_changed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err(ApiError::WrongCurrentPassword)
    }
}

fn set_cookie(cookie: HeaderValue) -> [(HeaderName, HeaderValue); 1] {
    [(SET_COOKIE, cookie)]
}

fn session_end(now: WallTime) -> WallTime {
    WallTime::from_unix_millis(now.as_unix_millis() + SESSION_LIFETIME.as_millis() as u64)
}

pub fn now() -> WallTime {
    // Eine Uhr vor 1970 ist verstellt. Dann gilt 1970.
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    WallTime::from_unix_millis(since_epoch.as_millis() as u64)
}

#[cfg(test)]
mod tests;
