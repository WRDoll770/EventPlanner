//! Einstellungen der Anmeldung über Keycloak, änderbar im laufenden Betrieb.
//!
//! Gespeichertes ist zuerst ein Entwurf. Er gilt erst, wenn eine Probeanmeldung
//! geklappt und der lokale Admin ihn aktiviert hat. Bis dahin bleibt alles, wie
//! es ist.

use std::{error::Error, io, path::Path, sync::Arc};

use axum::{
    Json,
    extract::State,
    http::{HeaderMap, StatusCode, header::SET_COOKIE},
    response::{AppendHeaders, Html, IntoResponse},
};
use ep_store::{
    OidcSettings as StoredSettings, OidcTrial, SavedOidcSettings, Store, StoreError, TableCopy,
};
use openidconnect::{DiscoveryError, core::CoreProviderMetadata};
use rustls::CertificateError;
use serde::{Deserialize, Serialize};
use tokio::sync::{RwLock, RwLockReadGuard};
use tracing::{error, info, warn};

use super::{
    Callback, Oidc,
    recheck::Asking,
    secret::{Key, SecretKey},
    trial_state,
};
use crate::{
    auth::{Body, LocalAdmin, SignedIn, token::LoginAttempt},
    config::{DEFAULT_ROLES_CLAIM, OidcConfig, parse_issuer, parse_redirect_url},
    error::{ApiError, PageError, escape_html},
    server::AppState,
};

/// Die geltenden Einstellungen und der Entwurf. Gemeinsam genutzt von Anmeldung,
/// Nachfrage und Schnittstelle, damit eine Änderung überall sofort wirkt.
pub struct OidcSettings {
    pub(super) store: Store,
    key: SecretKey,
    /// Gilt, solange noch nie etwas gespeichert wurde.
    initial: Option<OidcConfig>,
    current: RwLock<Current>,
    pub(super) asking: Asking,
}

#[derive(Default)]
pub(super) struct Current {
    active: Option<Arc<Oidc>>,
    draft: Option<Draft>,
    /// Die zuletzt begonnene Probeanmeldung. Es gibt nur einen lokalen Admin,
    /// deshalb genügt eine.
    trial: Option<StartedTrial>,
}

#[derive(Clone)]
struct Draft {
    oidc: Arc<Oidc>,
    trial: Option<OidcTrial>,
}

struct StartedTrial {
    state: String,
    oidc: Arc<Oidc>,
}

impl OidcSettings {
    /// Lädt die gespeicherten Einstellungen. `initial` gilt, solange noch nie
    /// etwas gespeichert wurde.
    ///
    /// Unbrauchbares verhindert den Start nicht. Sonst käme auch niemand mehr mit
    /// einem lokalen Konto hinein, um es zu reparieren.
    pub async fn open(
        store: Store,
        data_dir: &Path,
        initial: Option<OidcConfig>,
    ) -> Result<Arc<Self>, StoreError> {
        let key = SecretKey::new(data_dir);
        let saved = store.oidc_settings().await?;
        if initial.is_some() && saved != SavedOidcSettings::default() {
            info!("EP_OIDC_… hat keine Wirkung mehr, es gelten die gespeicherten Einstellungen");
        }
        let settings = Self {
            store,
            key,
            initial,
            current: RwLock::default(),
            asking: Asking::default(),
        };
        let current = settings.load(saved, &Current::default());
        if let Some(oidc) = &current.active
            && oidc.config.access_role.is_none()
        {
            warn!(
                "Für die Anmeldung über Keycloak ist keine Zugangsrolle eingestellt. \
                 Deshalb kommen darüber nur Admins hinein"
            );
        }
        *settings.current.write().await = current;
        Ok(Arc::new(settings))
    }

    /// Dieselben Einstellungen für den Zwischenstand, solange Server 2 einspringt.
    /// Ändern lassen sie sich dort nicht.
    pub async fn for_interim(&self, store: Store) -> Result<Arc<Self>, StoreError> {
        let settings = Self {
            store,
            key: self.key.clone(),
            initial: self.initial.clone(),
            current: RwLock::default(),
            asking: Asking::default(),
        };
        let current = settings.load(settings.store.oidc_settings().await?, &Current::default());
        *settings.current.write().await = current;
        Ok(Arc::new(settings))
    }

    /// Macht aus dem Gespeicherten, was gilt. Was sich gegenüber `previous` nicht
    /// geändert hat, bleibt dasselbe.
    fn load(&self, saved: SavedOidcSettings, previous: &Current) -> Current {
        let prepare = |config: OidcConfig| {
            let draft = previous.draft.as_ref().map(|draft| &draft.oidc);
            let mut known = previous.active.iter().chain(draft);
            known
                .find(|oidc| oidc.config == config)
                .cloned()
                .unwrap_or_else(|| Arc::new(Oidc::new(config)))
        };
        if saved == SavedOidcSettings::default() {
            return Current {
                active: self.initial.clone().map(prepare),
                ..Current::default()
            };
        }
        let load = |stored| load(&self.key, stored).map(prepare);
        Current {
            active: saved.active.and_then(load),
            draft: saved
                .draft
                .and_then(|(stored, trial)| load(stored).map(|oidc| Draft { oidc, trial })),
            trial: None,
        }
    }

    /// Der Schlüssel zum Client-Secret, für Server 2. Darf nur verschlüsselt über
    /// die Leitung und in kein Protokoll. `None`, wenn es keinen gibt.
    pub fn key_for_copy(&self) -> io::Result<Option<Key>> {
        self.key.read()
    }

    /// Übernimmt auf Server 2 die Tabellen von Server 1 und den Schlüssel dazu.
    /// Die Einstellungen gelten sofort.
    ///
    /// Der Absender muss vorher geprüft sein.
    pub async fn replace_with_copy(
        &self,
        tables: &[TableCopy],
        key: Option<&Key>,
    ) -> Result<(), CopyError> {
        let mut current = self.current.write().await;
        // Zuerst der Schlüssel. Bricht es danach ab, kommt beides noch einmal.
        if let Some(key) = key {
            self.key.replace(key).map_err(CopyError::Key)?;
        }
        self.store.replace_with_copy(tables).await?;
        *current = self.load(self.store.oidc_settings().await?, &current);
        Ok(())
    }

    /// Wonach sich der Server gerade richtet. `None`, wenn es nur lokale Konten gibt.
    pub async fn active(&self) -> Option<Arc<Oidc>> {
        self.current.read().await.active.clone()
    }

    /// Hält die Einstellungen fest, falls `oidc` noch gilt.
    ///
    /// Zwischen einer Frage an den Anbieter und dem Speichern der Antwort können
    /// sie sich ändern. Ohne das hier käme eine Sitzung nach den alten Regeln
    /// zustande, nachdem alle alten beendet sind.
    pub(super) async fn hold(&self, oidc: &Arc<Oidc>) -> Option<RwLockReadGuard<'_, Current>> {
        let current = self.current.read().await;
        let is_active = current
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(active, oidc));
        is_active.then_some(current)
    }

    async fn view(&self) -> Json<SettingsView> {
        Json(SettingsView::new(&*self.current.read().await))
    }

    async fn save(&self, request: SettingsRequest, admin: &SignedIn) -> Result<(), ApiError> {
        let mut current = self.current.write().await;
        let config = request.into_config(&current)?;
        let draft = Draft {
            oidc: Arc::new(Oidc::new(config)),
            trial: None,
        };
        let active = current.active.clone();
        self.replace(&mut current, active, Some(draft.clone()))
            .await?;
        log_change("gespeichert", &draft.oidc.config, admin);
        Ok(())
    }

    async fn activate(&self, admin: &SignedIn) -> Result<(), ApiError> {
        let mut current = self.current.write().await;
        let draft = current.draft.clone().ok_or(ApiError::OidcNoDraft)?;
        // Kann bei Entwürfen fehlen, die es schon vor der Zugangsrolle gab.
        if draft.oidc.config.access_role.is_none() {
            return Err(NO_ACCESS_ROLE);
        }
        if draft.trial.is_none() {
            return Err(ApiError::OidcNotTested);
        }
        let active = Some(draft.oidc.clone());
        self.replace(&mut current, active, None).await?;
        log_change("aktiviert", &draft.oidc.config, admin);
        Ok(())
    }

    /// Die abgeschalteten Einstellungen bleiben als Entwurf erhalten, außer es
    /// gibt schon einen neueren.
    async fn turn_off(&self, admin: &SignedIn) -> Result<(), ApiError> {
        let mut current = self.current.write().await;
        let Some(oidc) = current.active.clone() else {
            return Ok(());
        };
        let draft = current.draft.clone().unwrap_or_else(|| Draft {
            oidc: oidc.clone(),
            trial: None,
        });
        self.replace(&mut current, None, Some(draft)).await?;
        log_change("abgeschaltet", &oidc.config, admin);
        Ok(())
    }

    /// Speichert und übernimmt erst danach. Beendet bei Bedarf alle Sitzungen, die
    /// nach den bisherigen Einstellungen entstanden sind.
    async fn replace(
        &self,
        current: &mut Current,
        active: Option<Arc<Oidc>>,
        draft: Option<Draft>,
    ) -> Result<(), ApiError> {
        let store = |oidc: &Oidc| self.to_stored(&oidc.config);
        let saved = SavedOidcSettings {
            active: active.as_deref().map(store).transpose()?,
            draft: draft
                .as_ref()
                .map(|draft| Ok::<_, ApiError>((store(&draft.oidc)?, draft.trial.clone())))
                .transpose()?,
        };
        let end_sessions =
            session_basis(current.active.as_deref()) != session_basis(active.as_deref());
        self.store.save_oidc_settings(&saved, end_sessions).await?;
        current.active = active;
        current.draft = draft;
        Ok(())
    }

    fn to_stored(&self, config: &OidcConfig) -> Result<StoredSettings, ApiError> {
        let issuer = config.issuer.as_str();
        let encrypt = |secret: &String| self.key.encrypt(secret, issuer);
        Ok(StoredSettings {
            issuer: issuer.to_owned(),
            client_id: config.client_id.clone(),
            encrypted_client_secret: config
                .client_secret
                .as_ref()
                .map(encrypt)
                .transpose()
                .map_err(|error| ApiError::internal(&error))?,
            redirect_urls: config
                .redirect_urls
                .iter()
                .map(|url| url.url().to_string())
                .collect(),
            access_role: config.access_role.clone(),
            admin_role: config.admin_role.clone(),
            roles_claim: config.roles_claim.clone(),
        })
    }

    async fn draft(&self) -> Result<Arc<Oidc>, ApiError> {
        let current = self.current.read().await;
        let draft = current.draft.as_ref().ok_or(ApiError::OidcNoDraft)?;
        Ok(draft.oidc.clone())
    }

    async fn begin_trial(&self, state: String, oidc: Arc<Oidc>) {
        self.current.write().await.trial = Some(StartedTrial { state, oidc });
    }

    /// Die begonnene Probeanmeldung, falls sie zu `state` gehört. Geht nur einmal.
    async fn take_trial(&self, state: &str) -> Option<Arc<Oidc>> {
        let mut current = self.current.write().await;
        let trial = current.trial.take_if(|trial| trial.state == state)?;
        Some(trial.oidc)
    }

    /// Merkt sich das Ergebnis, falls der geprüfte Entwurf noch derselbe ist.
    async fn finish_trial(&self, oidc: &Arc<Oidc>, trial: OidcTrial) -> Result<(), ApiError> {
        let mut current = self.current.write().await;
        let is_same = |draft: &&Draft| Arc::ptr_eq(&draft.oidc, oidc);
        if current.draft.as_ref().filter(is_same).is_none() {
            return Err(ApiError::OidcTrialOutdated);
        }
        let draft = Draft {
            oidc: oidc.clone(),
            trial: Some(trial),
        };
        let active = current.active.clone();
        self.replace(&mut current, active, Some(draft)).await?;
        info!("Die Probeanmeldung beim Anmeldedienst hat geklappt");
        Ok(())
    }
}

/// Server 2 konnte die Kopie nicht speichern.
#[derive(Debug)]
pub enum CopyError {
    Key(io::Error),
    Store(StoreError),
}

impl From<StoreError> for CopyError {
    fn from(error: StoreError) -> Self {
        Self::Store(error)
    }
}

/// Ändert sich etwas davon, enden alle Sitzungen des Anbieters. Entweder gelten
/// ihre Token nicht mehr oder es steht nicht mehr fest, wer hineindarf und wer Admin
/// ist.
fn session_basis(oidc: Option<&Oidc>) -> Option<(&str, &str, [Option<&str>; 2], &str)> {
    oidc.map(|Oidc { config, .. }| {
        (
            config.issuer.as_str(),
            config.client_id.as_str(),
            [config.access_role.as_deref(), config.admin_role.as_deref()],
            config.roles_claim.as_str(),
        )
    })
}

fn load(key: &SecretKey, stored: StoredSettings) -> Option<OidcConfig> {
    let issuer = parse_issuer(&stored.issuer);
    let redirect_urls: Option<Vec<_>> = stored
        .redirect_urls
        .iter()
        .map(|url| parse_redirect_url(url))
        .collect();
    let (Some(issuer), Some(redirect_urls)) = (issuer, redirect_urls) else {
        error!("Die gespeicherten Einstellungen des Anmeldedienstes sind unbrauchbar");
        return None;
    };
    let client_secret = stored.encrypted_client_secret.and_then(|encrypted| {
        key.decrypt(&encrypted, &stored.issuer)
            .inspect_err(|error| {
                error!(
                    error = error as &dyn std::error::Error,
                    "Das Client-Secret ist nicht lesbar. Bitte gib es in den Einstellungen \
                     neu ein. Bis dahin klappt die Anmeldung über Keycloak nicht"
                );
            })
            .ok()
    });
    Some(OidcConfig {
        issuer,
        client_id: stored.client_id,
        client_secret,
        redirect_urls,
        access_role: stored.access_role,
        admin_role: stored.admin_role,
        roles_claim: stored.roles_claim,
    })
}

/// Hält fest, wer was geändert hat. Die Zeit ergänzt das Protokoll selbst.
fn log_change(action: &str, config: &OidcConfig, admin: &SignedIn) {
    info!(
        account = %admin.person.account().id(),
        name = ?admin.name.as_str(),
        settings = ?config,
        "Anmeldung über Keycloak: Einstellungen {action}"
    );
}

/// Hat bewusst kein `Debug`, damit das Secret in keinem Protokoll landet.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsRequest {
    issuer: String,
    client_id: String,
    /// Leer heißt: Das bisherige bleibt.
    #[serde(default)]
    client_secret: Option<String>,
    /// Für einen öffentlichen Client, der keines hat.
    #[serde(default)]
    remove_client_secret: bool,
    redirect_urls: Vec<String>,
    /// Pflicht. Fehlt sie, soll die Antwort das verständlich sagen.
    #[serde(default)]
    access_role: Option<String>,
    #[serde(default)]
    admin_role: Option<String>,
    #[serde(default)]
    roles_claim: Option<String>,
}

const NO_ACCESS_ROLE: ApiError = ApiError::InvalidOidcSetting(
    "Die Zugangsrolle fehlt. Nur wer sie in Keycloak hat, darf sich hier anmelden",
);

impl SettingsRequest {
    fn into_config(self, current: &Current) -> Result<OidcConfig, ApiError> {
        let invalid = ApiError::InvalidOidcSetting;
        let filled = |text: Option<String>| {
            let text = text?.trim().to_owned();
            (!text.is_empty()).then_some(text)
        };
        let issuer = parse_issuer(self.issuer.trim()).ok_or(invalid(
            "Die Adresse des Anbieters muss mit https:// beginnen, zum Beispiel \
             https://login.example.com/realms/team",
        ))?;
        let client_id =
            filled(Some(self.client_id)).ok_or(invalid("Der Name des Clients fehlt"))?;
        let redirect_urls = self
            .redirect_urls
            .iter()
            .map(|url| parse_redirect_url(url.trim()))
            .collect::<Option<Vec<_>>>()
            .filter(|urls| !urls.is_empty())
            .ok_or(invalid(
                "Es braucht mindestens eine Rücksprungadresse. Jede beginnt mit https:// \
                 und endet mit /api/oidc/callback",
            ))?;
        let access_role = filled(self.access_role).ok_or(NO_ACCESS_ROLE)?;

        let new_secret = self.client_secret.filter(|secret| !secret.is_empty());
        let client_secret = match (new_secret, self.remove_client_secret) {
            (Some(_), true) => {
                return Err(invalid(
                    "Das Client-Secret lässt sich nicht zugleich setzen und entfernen",
                ));
            }
            (Some(secret), false) => Some(secret),
            (None, true) => None,
            (None, false) => {
                let draft = current.draft.as_ref().map(|draft| &draft.oidc);
                let mut known = draft
                    .into_iter()
                    .chain(&current.active)
                    .map(|oidc| &oidc.config);
                // Ein Secret geht nur an den Anbieter, für den es eingegeben wurde.
                match known.clone().find(|config| config.issuer == issuer) {
                    Some(config) => config.client_secret.clone(),
                    None if known.any(|config| config.client_secret.is_some()) => {
                        return Err(invalid(
                            "Die Adresse des Anbieters ist neu. Bitte gib auch das \
                             Client-Secret neu ein",
                        ));
                    }
                    None => None,
                }
            }
        };
        Ok(OidcConfig {
            issuer,
            client_id,
            client_secret,
            redirect_urls,
            access_role: Some(access_role),
            admin_role: filled(self.admin_role),
            roles_claim: filled(self.roles_claim).unwrap_or_else(|| DEFAULT_ROLES_CLAIM.to_owned()),
        })
    }
}

#[derive(Serialize)]
pub struct SettingsView {
    active: Option<ConfigView>,
    draft: Option<DraftView>,
}

#[derive(Serialize)]
struct ConfigView {
    issuer: String,
    client_id: String,
    /// Mehr erfährt niemand über das Secret.
    client_secret_is_set: bool,
    redirect_urls: Vec<String>,
    /// Fehlt nur bei Einstellungen, die es schon vor der Zugangsrolle gab, und bei
    /// Startwerten ohne sie.
    access_role: Option<String>,
    admin_role: Option<String>,
    roles_claim: String,
}

#[derive(Serialize)]
struct DraftView {
    #[serde(flatten)]
    config: ConfigView,
    /// Fehlt, solange keine Probeanmeldung geklappt hat.
    trial: Option<TrialView>,
}

#[derive(Serialize)]
struct TrialView {
    name: String,
    has_admin_role: bool,
}

impl SettingsView {
    fn new(current: &Current) -> Self {
        Self {
            active: current
                .active
                .as_ref()
                .map(|oidc| ConfigView::new(&oidc.config)),
            draft: current.draft.as_ref().map(|draft| DraftView {
                config: ConfigView::new(&draft.oidc.config),
                trial: draft.trial.as_ref().map(|trial| TrialView {
                    name: trial.name.clone(),
                    has_admin_role: trial.has_admin_role,
                }),
            }),
        }
    }
}

impl ConfigView {
    fn new(config: &OidcConfig) -> Self {
        Self {
            issuer: config.issuer.to_string(),
            client_id: config.client_id.clone(),
            client_secret_is_set: config.client_secret.is_some(),
            redirect_urls: config
                .redirect_urls
                .iter()
                .map(|url| url.url().to_string())
                .collect(),
            access_role: config.access_role.clone(),
            admin_role: config.admin_role.clone(),
            roles_claim: config.roles_claim.clone(),
        }
    }
}

/// Führt eine Änderung auch dann zu Ende, wenn der Browser die Verbindung trennt.
/// Sonst könnte sie gespeichert sein, ohne zu gelten.
async fn complete<T: Send + 'static>(
    change: impl Future<Output = Result<T, ApiError>> + Send + 'static,
) -> Result<T, ApiError> {
    tokio::spawn(change)
        .await
        .map_err(|error| ApiError::internal(&error))?
}

pub async fn show(State(state): State<AppState>, _admin: LocalAdmin) -> Json<SettingsView> {
    state.auth.oidc.view().await
}

pub async fn save(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
    Body(request): Body<SettingsRequest>,
) -> Result<Json<SettingsView>, ApiError> {
    let settings = state.auth.oidc.clone();
    complete(async move {
        settings.save(request, &admin).await?;
        Ok(settings.view().await)
    })
    .await
}

pub async fn activate(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
) -> Result<Json<SettingsView>, ApiError> {
    let settings = state.auth.oidc.clone();
    complete(async move {
        settings.activate(&admin).await?;
        Ok(settings.view().await)
    })
    .await
}

pub async fn turn_off(
    State(state): State<AppState>,
    LocalAdmin(admin): LocalAdmin,
) -> Result<Json<SettingsView>, ApiError> {
    let settings = state.auth.oidc.clone();
    complete(async move {
        settings.turn_off(&admin).await?;
        Ok(settings.view().await)
    })
    .await
}

/// Erster Schritt des Tests: Ist unter der Adresse ein Anbieter erreichbar?
pub async fn test_provider(
    State(state): State<AppState>,
    _admin: LocalAdmin,
) -> Result<StatusCode, ApiError> {
    let draft = state.auth.oidc.draft().await?;
    CoreProviderMetadata::discover_async(draft.config.issuer.clone(), &draft.http)
        .await
        .map_err(|error| {
            warn!(
                error = &error as &dyn std::error::Error,
                "Der Test des Anmeldedienstes ist gescheitert"
            );
            ApiError::OidcProviderUnusable(match error {
                DiscoveryError::Request(error) => {
                    rejected_certificate(&error).map_or(UNREACHABLE, certificate_problem)
                }
                DiscoveryError::Validation(_) => {
                    "Der Anbieter nennt sich selbst anders. Bitte trag seine Adresse genau so \
                     ein, wie sie dort als „issuer“ steht"
                }
                _ => {
                    "Unter dieser Adresse antwortet kein Anmeldedienst. Bei Keycloak endet sie \
                     mit /realms/ und dem Namen des Realms"
                }
            })
        })?;
    Ok(StatusCode::NO_CONTENT)
}

const UNREACHABLE: &str = "Die Adresse des Anbieters ist nicht erreichbar. Bitte prüf sie und ob \
                           der Anbieter läuft";

/// Warum TLS das Zertifikat des Anbieters abgelehnt hat. `None`, wenn die
/// Verbindung an etwas anderem gescheitert ist.
pub(super) fn rejected_certificate<'a>(
    error: &'a (dyn Error + 'static),
) -> Option<&'a CertificateError> {
    let mut next = Some(error);
    while let Some(error) = next {
        if let Some(rustls::Error::InvalidCertificate(reason)) = error.downcast_ref() {
            return Some(reason);
        }
        // `source` überspringt bei `io::Error` den Fehler, der darin steckt.
        let wrapped = error.downcast_ref().and_then(io::Error::get_ref);
        next = match wrapped {
            Some(wrapped) => Some(wrapped),
            None => error.source(),
        };
    }
    None
}

pub(super) fn certificate_problem(reason: &CertificateError) -> &'static str {
    match reason {
        CertificateError::Expired | CertificateError::ExpiredContext { .. } => {
            "Das Zertifikat des Anbieters ist abgelaufen. Bitte erneuere es dort"
        }
        CertificateError::NotValidForName | CertificateError::NotValidForNameContext { .. } => {
            "Das Zertifikat des Anbieters gilt nicht für diese Adresse. Bitte prüf die \
             Adresse und das Zertifikat"
        }
        _ => {
            "Der Server vertraut dem Zertifikat des Anbieters nicht. Stammt es von einer \
             eigenen Zertifizierungsstelle, braucht der Server ihr Stammzertifikat, siehe \
             docs/server.md"
        }
    }
}

/// Zweiter Schritt des Tests: schickt den Browser zur Probeanmeldung.
pub async fn start_trial(
    State(state): State<AppState>,
    admin: Result<LocalAdmin, ApiError>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, PageError> {
    admin?;
    let settings = &state.auth.oidc;
    let draft = settings.draft().await?;
    let attempt = LoginAttempt::generate();
    let redirect = draft
        .redirect_to_provider(&headers, &attempt, trial_state(&attempt))
        .await?;
    settings.begin_trial(trial_state(&attempt), draft).await;
    Ok(redirect)
}

/// Nimmt den Browser nach der Probeanmeldung in Empfang. Es entsteht weder ein
/// Konto noch eine Sitzung.
///
/// Das Cookie der Sitzung fehlt hier, weil der Browser von einer fremden Website
/// kommt. Dass der lokale Admin begonnen hat, zeigt `state`.
pub async fn finish_trial(
    settings: &Arc<OidcSettings>,
    headers: &HeaderMap,
    attempt: &LoginAttempt,
    callback: Callback,
) -> Result<impl IntoResponse + use<>, ApiError> {
    let oidc = settings
        .take_trial(&callback.state)
        .await
        .ok_or(ApiError::OidcTrialOutdated)?;
    let (login, _) = oidc.verified_login(headers, attempt, callback).await?;
    // Sonst ließen sich Einstellungen aktivieren, mit denen niemand hineinkommt, zum
    // Beispiel weil Keycloak die Rollen nicht ins Token schreibt.
    if !oidc.allows(&login) {
        return Err(ApiError::OidcTrialRefused {
            name: login.name,
            access_role: oidc.config.access_role.clone(),
        });
    }
    let trial = OidcTrial {
        name: login.name.as_str().to_owned(),
        has_admin_role: login.admin_role.is_some(),
    };
    let role = match (&oidc.config.admin_role, trial.has_admin_role) {
        (None, _) => "Es ist keine Adminrolle eingestellt",
        (Some(_), true) => "Die Adminrolle ist vorhanden",
        (Some(_), false) => "Die Adminrolle hat dieses Konto nicht",
    };
    let page = format!(
        "<!doctype html>\n<html lang=\"de\">\n<meta charset=\"utf-8\">\n\
         <meta name=\"viewport\" content=\"width=device-width\">\n\
         <title>Probeanmeldung</title>\n<p>Die Probeanmeldung hat geklappt.</p>\n\
         <p>Erkannter Name: {}</p>\n<p>{role}.</p>\n\
         <p>Die Einstellungen gelten erst, wenn du sie aktivierst.</p>\n\
         <p><a href=\"/#/keycloak\">Zurück zu den Einstellungen</a></p>\n",
        escape_html(&trial.name)
    );
    let settings = settings.clone();
    complete(async move { settings.finish_trial(&oidc, trial).await }).await?;
    Ok((
        AppendHeaders([(SET_COOKIE, LoginAttempt::removal_cookie())]),
        Html(page),
    ))
}
