//! Einstellungen der Anmeldung über Keycloak, nur für den lokalen Admin.

use js_sys::Array;
use wasm_bindgen::{JsCast, JsValue};

use super::{ApiError, field, send, text};

/// Öffnet der Browser selbst. Die Adresse leitet zu Keycloak weiter.
pub const TEST_LOGIN: &str = "api/oidc/settings/test-login";

/// Die Adresse, zu der Keycloak nach der Anmeldung zurückschickt.
pub const CALLBACK_PATH: &str = "/api/oidc/callback";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    pub issuer: String,
    pub client_id: String,
    /// Mehr verrät der Server nicht über das Secret.
    pub has_client_secret: bool,
    pub redirect_urls: Vec<String>,
    /// Leer nur bei Angaben, die es schon vor der Zugangsrolle gab.
    pub access_role: String,
    pub admin_role: String,
    pub roles_claim: String,
}

/// Ergebnis einer gelungenen Probeanmeldung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trial {
    pub name: String,
    pub has_admin_role: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Draft {
    pub settings: Settings,
    pub trial: Option<Trial>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LoginService {
    /// Was gerade gilt.
    pub active: Option<Settings>,
    /// Was gespeichert ist, aber noch nicht gilt.
    pub draft: Option<Draft>,
}

/// Hat bewusst kein `Debug`, damit das Secret in keinem Protokoll landet.
pub struct NewSettings {
    pub issuer: String,
    pub client_id: String,
    pub client_secret: NewSecret,
    pub redirect_urls: Vec<String>,
    pub access_role: String,
    pub admin_role: String,
    pub roles_claim: String,
}

pub enum NewSecret {
    Set(String),
    Keep,
    /// Für einen Client, der keines hat.
    Remove,
}

pub async fn load() -> Result<LoginService, ApiError> {
    read(&send("GET", "api/oidc/settings", &[]).await?)
}

pub async fn save(settings: &NewSettings) -> Result<LoginService, ApiError> {
    let urls: Array = settings.redirect_urls.iter().map(JsValue::from).collect();
    let mut body = vec![
        ("issuer", settings.issuer.as_str().into()),
        ("client_id", settings.client_id.as_str().into()),
        ("redirect_urls", urls.into()),
        ("access_role", settings.access_role.as_str().into()),
        ("admin_role", settings.admin_role.as_str().into()),
        ("roles_claim", settings.roles_claim.as_str().into()),
    ];
    match &settings.client_secret {
        NewSecret::Set(secret) => body.push(("client_secret", secret.as_str().into())),
        NewSecret::Keep => {}
        NewSecret::Remove => body.push(("remove_client_secret", true.into())),
    }
    read(&send("PUT", "api/oidc/settings", &body).await?)
}

/// Antwortet unter der gespeicherten Adresse ein Anmeldedienst?
pub async fn test_address() -> Result<(), ApiError> {
    send("POST", "api/oidc/settings/test", &[]).await.map(drop)
}

pub async fn activate() -> Result<LoginService, ApiError> {
    read(&send("POST", "api/oidc/settings/activate", &[]).await?)
}

pub async fn turn_off() -> Result<LoginService, ApiError> {
    read(&send("POST", "api/oidc/settings/turn-off", &[]).await?)
}

fn read(answer: &JsValue) -> Result<LoginService, ApiError> {
    let optional = |object: &JsValue, name| field(object, name).filter(|value| value.is_object());
    let service = || {
        Some(LoginService {
            active: match optional(answer, "active") {
                Some(settings) => Some(read_settings(&settings)?),
                None => None,
            },
            draft: match optional(answer, "draft") {
                Some(draft) => Some(Draft {
                    settings: read_settings(&draft)?,
                    trial: match optional(&draft, "trial") {
                        Some(trial) => Some(Trial {
                            name: text(&trial, "name")?,
                            has_admin_role: field(&trial, "has_admin_role")?.as_bool()?,
                        }),
                        None => None,
                    },
                }),
                None => None,
            },
        })
    };
    service().ok_or(ApiError::Unreachable)
}

fn read_settings(settings: &JsValue) -> Option<Settings> {
    let urls: Array = field(settings, "redirect_urls")?.dyn_into().ok()?;
    Some(Settings {
        issuer: text(settings, "issuer")?,
        client_id: text(settings, "client_id")?,
        has_client_secret: field(settings, "client_secret_is_set")?.as_bool()?,
        redirect_urls: urls
            .iter()
            .map(|url| url.as_string())
            .collect::<Option<_>>()?,
        access_role: text(settings, "access_role").unwrap_or_default(),
        admin_role: text(settings, "admin_role").unwrap_or_default(),
        roles_claim: text(settings, "roles_claim")?,
    })
}
