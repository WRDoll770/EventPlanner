use std::{error::Error, fmt, net::SocketAddr, path::PathBuf};

use openidconnect::{IssuerUrl, RedirectUrl};
use reqwest::Url;
use tracing::level_filters::LevelFilter;

use crate::auth::OIDC_CALLBACK_PATH;

const LISTEN: &str = "EP_LISTEN";
const DATA_DIR: &str = "EP_DATA_DIR";
const LOG: &str = "EP_LOG";
const WEB_DIR: &str = "EP_WEB_DIR";
const OIDC_ISSUER: &str = "EP_OIDC_ISSUER";
const OIDC_CLIENT_ID: &str = "EP_OIDC_CLIENT_ID";
const OIDC_CLIENT_SECRET: &str = "EP_OIDC_CLIENT_SECRET";
const OIDC_REDIRECT_URLS: &str = "EP_OIDC_REDIRECT_URLS";
const OIDC_ADMIN_ROLE: &str = "EP_OIDC_ADMIN_ROLE";
const OIDC_ROLES_CLAIM: &str = "EP_OIDC_ROLES_CLAIM";

/// Hier stehen bei Keycloak die Rollen des Realms.
const DEFAULT_ROLES_CLAIM: &str = "realm_access.roles";

/// Ohne Angabe ist der Server nur vom eigenen Rechner aus erreichbar, weil er
/// nicht verschlüsselt.
const DEFAULT_LISTEN: &str = "127.0.0.1:8080";

/// Einstellungen des Servers aus den Umgebungsvariablen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// Adresse und Port, auf denen der Server Anfragen annimmt.
    pub listen: SocketAddr,
    /// Hier liegt alles, was einen Neustart überstehen muss.
    pub data_dir: PathBuf,
    /// Ordner mit der fertig gebauten Website. Fehlt, wenn der Server nur die
    /// Schnittstelle anbietet.
    pub web_dir: Option<PathBuf>,
    /// Wie ausführlich das Protokoll ist.
    pub log: LevelFilter,
    /// Fehlt, wenn es nur lokale Konten gibt.
    pub oidc: Option<OidcConfig>,
}

impl Config {
    /// Liest die Einstellungen. `variable` liefert den Wert zu einem Namen.
    ///
    /// Eine leere Variable zählt wie eine fehlende, weil Compose nicht gesetzte
    /// Werte leer weitergibt.
    pub fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Self, ConfigError> {
        let data_dir = value(&variable, DATA_DIR).ok_or(ConfigError::Missing(DATA_DIR))?;
        let log = match value(&variable, LOG).as_deref() {
            None | Some("info") => LevelFilter::INFO,
            Some("error") => LevelFilter::ERROR,
            Some("warn") => LevelFilter::WARN,
            Some("debug") => LevelFilter::DEBUG,
            Some(other) => {
                return Err(ConfigError::Invalid {
                    name: LOG,
                    value: other.to_owned(),
                    expected: "error, warn, info oder debug",
                });
            }
        };
        Ok(Self {
            oidc: OidcConfig::read(&variable)?,
            web_dir: value(&variable, WEB_DIR).map(PathBuf::from),
            listen: listen_address(variable)?,
            data_dir: data_dir.into(),
            log,
        })
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join("event-planner.db")
    }
}

/// Anmeldung über Keycloak oder einen anderen OIDC-Anbieter.
#[derive(Clone, PartialEq, Eq)]
pub struct OidcConfig {
    pub issuer: IssuerUrl,
    pub client_id: String,
    /// Fehlt bei einem öffentlichen Client.
    pub client_secret: Option<String>,
    /// Mindestens eine. Welche gilt, richtet sich nach der Adresse, unter der der
    /// Browser den Server aufruft.
    pub redirect_urls: Vec<RedirectUrl>,
    /// Wer diese Rolle hat, ist Admin. Ohne Angabe macht der Anbieter niemanden
    /// zum Admin.
    pub admin_role: Option<String>,
    /// Wo im Token die Rollen stehen, Ebenen durch Punkte getrennt.
    pub roles_claim: String,
}

impl OidcConfig {
    fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, ConfigError> {
        let names = [
            OIDC_ISSUER,
            OIDC_CLIENT_ID,
            OIDC_CLIENT_SECRET,
            OIDC_REDIRECT_URLS,
            OIDC_ADMIN_ROLE,
            OIDC_ROLES_CLAIM,
        ];
        if names.iter().all(|name| value(&variable, name).is_none()) {
            return Ok(None);
        }
        let required = |name| value(&variable, name).ok_or(ConfigError::Missing(name));

        let issuer = required(OIDC_ISSUER)?;
        let issuer = secure_url(&issuer)
            .and_then(|_| IssuerUrl::new(issuer.clone()).ok())
            .ok_or(ConfigError::Invalid {
                name: OIDC_ISSUER,
                value: issuer,
                expected: "eine Adresse mit https://, zum Beispiel \
                           https://login.example.com/realms/team",
            })?;
        let redirect_urls = required(OIDC_REDIRECT_URLS)?
            .split_whitespace()
            .map(|text| {
                secure_url(text)
                    .filter(|url| url.path() == OIDC_CALLBACK_PATH && url.query().is_none())
                    .map(RedirectUrl::from_url)
                    .ok_or_else(|| ConfigError::Invalid {
                        name: OIDC_REDIRECT_URLS,
                        value: text.to_owned(),
                        expected: "eine Adresse mit https:// und /api/oidc/callback am Ende, \
                                   mehrere durch Leerzeichen getrennt",
                    })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if redirect_urls.is_empty() {
            return Err(ConfigError::Missing(OIDC_REDIRECT_URLS));
        }
        Ok(Some(Self {
            issuer,
            client_id: required(OIDC_CLIENT_ID)?,
            client_secret: value(&variable, OIDC_CLIENT_SECRET),
            redirect_urls,
            admin_role: value(&variable, OIDC_ADMIN_ROLE),
            roles_claim: value(&variable, OIDC_ROLES_CLAIM)
                .unwrap_or_else(|| DEFAULT_ROLES_CLAIM.to_owned()),
        }))
    }
}

/// Zeigt das Geheimnis nicht, damit es in keinem Protokoll landet.
impl fmt::Debug for OidcConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OidcConfig")
            .field("issuer", &self.issuer)
            .field("client_id", &self.client_id)
            .field("redirect_urls", &self.redirect_urls)
            .field("admin_role", &self.admin_role)
            .field("roles_claim", &self.roles_claim)
            .finish_non_exhaustive()
    }
}

/// Verlangt HTTPS, außer auf dem eigenen Rechner. Wer unterwegs mitlesen und
/// Antworten ändern kann, könnte sich sonst selbst zum Admin machen.
fn secure_url(text: &str) -> Option<Url> {
    let url = Url::parse(text).ok()?;
    let host = url.host_str()?;
    let is_local = matches!(host, "localhost" | "127.0.0.1" | "[::1]");
    (url.scheme() == "https" || (url.scheme() == "http" && is_local)).then_some(url)
}

/// Liest nur die Adresse. Mehr braucht die Statusabfrage nicht.
pub fn listen_address(
    variable: impl Fn(&str) -> Option<String>,
) -> Result<SocketAddr, ConfigError> {
    let text = value(&variable, LISTEN).unwrap_or_else(|| DEFAULT_LISTEN.to_owned());
    text.parse().map_err(|_| ConfigError::Invalid {
        name: LISTEN,
        value: text,
        expected: "eine IP-Adresse mit Port, zum Beispiel 0.0.0.0:8080",
    })
}

fn value(variable: impl Fn(&str) -> Option<String>, name: &str) -> Option<String> {
    variable(name).filter(|value| !value.is_empty())
}

/// Eine Umgebungsvariable fehlt oder ist unbrauchbar.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    Missing(&'static str),
    Invalid {
        name: &'static str,
        value: String,
        expected: &'static str,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing(name) => write!(f, "Die Umgebungsvariable {name} fehlt"),
            Self::Invalid {
                name,
                value,
                expected,
            } => write!(f, "{name} ist „{value}“, erwartet wird {expected}"),
        }
    }
}

impl Error for ConfigError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(variables: &[(&str, &str)]) -> Result<Config, ConfigError> {
        Config::read(|name| {
            let found = variables.iter().find(|(key, _)| *key == name);
            found.map(|(_, value)| (*value).to_owned())
        })
    }

    #[test]
    fn only_the_data_directory_is_required() {
        let expected = Config {
            listen: "127.0.0.1:8080".parse().unwrap(),
            data_dir: "/data".into(),
            web_dir: None,
            log: LevelFilter::INFO,
            oidc: None,
        };
        assert_eq!(read(&[(DATA_DIR, "/data")]), Ok(expected.clone()));
        assert_eq!(
            read(&[(DATA_DIR, "/data"), (LISTEN, ""), (LOG, "")]),
            Ok(expected)
        );
        for variables in [&[][..], &[(DATA_DIR, "")]] {
            assert_eq!(read(variables), Err(ConfigError::Missing(DATA_DIR)));
        }
    }

    #[test]
    fn all_settings_are_used() {
        let config = read(&[
            (DATA_DIR, "daten"),
            (LISTEN, "[::]:80"),
            (LOG, "debug"),
            (WEB_DIR, "dist"),
        ])
        .unwrap();
        assert_eq!(config.web_dir, Some("dist".into()));
        assert_eq!(config.listen, "[::]:80".parse().unwrap());
        assert_eq!(config.log, LevelFilter::DEBUG);
        assert_eq!(
            config.database(),
            PathBuf::from("daten").join("event-planner.db")
        );
    }

    #[test]
    fn unusable_values_name_the_variable() {
        for (name, value) in [
            (LISTEN, "8080"),
            (LISTEN, "localhost:8080"),
            (LISTEN, "0.0.0.0:99999"),
            (LOG, "laut"),
        ] {
            let error = read(&[(DATA_DIR, "/data"), (name, value)]).unwrap_err();
            let text = error.to_string();
            assert!(text.contains(name) && text.contains(value), "{text}");
        }
    }

    const OIDC: [(&str, &str); 4] = [
        (DATA_DIR, "/data"),
        (OIDC_ISSUER, "https://login.example.com/realms/team"),
        (OIDC_CLIENT_ID, "event-planner"),
        (
            OIDC_REDIRECT_URLS,
            "https://plan.example.com/api/oidc/callback",
        ),
    ];

    fn read_oidc(changes: &[(&str, &str)]) -> Result<OidcConfig, ConfigError> {
        // Die erste Angabe gilt.
        read(&[changes, &OIDC].concat()).map(|config| config.oidc.unwrap())
    }

    #[test]
    fn oidc_needs_only_three_settings() {
        let config = read_oidc(&[]).unwrap();
        assert_eq!(config.client_secret, None);
        assert_eq!(config.admin_role, None);
        assert_eq!(config.roles_claim, "realm_access.roles");

        let config = read_oidc(&[
            (OIDC_CLIENT_SECRET, "streng geheim"),
            (OIDC_ADMIN_ROLE, "planner-admin"),
            (OIDC_ROLES_CLAIM, "groups"),
            (
                OIDC_REDIRECT_URLS,
                "https://s1.example.com/api/oidc/callback\n http://localhost:8080/api/oidc/callback",
            ),
        ])
        .unwrap();
        assert_eq!(config.redirect_urls.len(), 2);
        assert_eq!(config.admin_role.as_deref(), Some("planner-admin"));
        assert_eq!(config.roles_claim, "groups");
        assert!(!format!("{config:?}").contains("streng geheim"));
    }

    #[test]
    fn incomplete_oidc_settings_are_not_ignored() {
        for name in [OIDC_ISSUER, OIDC_CLIENT_ID, OIDC_REDIRECT_URLS] {
            assert_eq!(read_oidc(&[(name, "")]), Err(ConfigError::Missing(name)));
        }
        assert_eq!(
            read(&[(DATA_DIR, "/data"), (OIDC_ADMIN_ROLE, "planner-admin")]),
            Err(ConfigError::Missing(OIDC_ISSUER))
        );
        assert_eq!(
            read_oidc(&[(OIDC_REDIRECT_URLS, " ")]),
            Err(ConfigError::Missing(OIDC_REDIRECT_URLS))
        );
    }

    #[test]
    fn oidc_addresses_must_be_encrypted_and_complete() {
        for (name, value) in [
            (OIDC_ISSUER, "login.example.com"),
            (OIDC_ISSUER, "http://login.example.com/realms/team"),
            (OIDC_ISSUER, "http://localhost.example.com/realms/team"),
            (
                OIDC_REDIRECT_URLS,
                "http://plan.example.com/api/oidc/callback",
            ),
            (OIDC_REDIRECT_URLS, "https://plan.example.com/"),
            (
                OIDC_REDIRECT_URLS,
                "https://plan.example.com/api/oidc/callback?x=1",
            ),
        ] {
            let error = read_oidc(&[(name, value)]).unwrap_err().to_string();
            assert!(error.contains(name) && error.contains(value), "{error}");
        }
        for issuer in [
            "http://localhost:8180/realms/a",
            "http://[::1]:8180/realms/a",
        ] {
            read_oidc(&[(OIDC_ISSUER, issuer)]).unwrap();
        }
    }
}
