use std::{error::Error, fmt, net::SocketAddr, path::PathBuf};

use ep_store::FileLimits;
use openidconnect::{IssuerUrl, RedirectUrl};
use reqwest::Url;
use tracing::level_filters::LevelFilter;

use crate::{
    auth::OIDC_CALLBACK_PATH,
    backup::{BackupKey, DRIVE_CALLBACK_PATH, TimeOfDay},
};

const LISTEN: &str = "EP_LISTEN";
pub const DATA_DIR: &str = "EP_DATA_DIR";
const LOG: &str = "EP_LOG";
const WEB_DIR: &str = "EP_WEB_DIR";
const APP_DIR: &str = "EP_APP_DIR";
const OIDC_ISSUER: &str = "EP_OIDC_ISSUER";
const OIDC_CLIENT_ID: &str = "EP_OIDC_CLIENT_ID";
const OIDC_CLIENT_SECRET: &str = "EP_OIDC_CLIENT_SECRET";
const OIDC_REDIRECT_URLS: &str = "EP_OIDC_REDIRECT_URLS";
const OIDC_ACCESS_ROLE: &str = "EP_OIDC_ACCESS_ROLE";
const OIDC_ADMIN_ROLE: &str = "EP_OIDC_ADMIN_ROLE";
const OIDC_ROLES_CLAIM: &str = "EP_OIDC_ROLES_CLAIM";

/// Hier stehen bei Keycloak die Rollen des Realms.
pub const DEFAULT_ROLES_CLAIM: &str = "realm_access.roles";
pub const BACKUP_DIR: &str = "EP_BACKUP_DIR";
pub const BACKUP_KEY: &str = "EP_BACKUP_KEY";
const BACKUP_TIME: &str = "EP_BACKUP_TIME";
const BACKUP_KEEP_DAYS: &str = "EP_BACKUP_KEEP_DAYS";

const FILE_SIZE_LIMIT: &str = "EP_FILE_SIZE_LIMIT_GB";
const STORAGE_LIMIT: &str = "EP_STORAGE_LIMIT_GB";

const DEFAULT_FILE_SIZE_LIMIT: &str = "10";
const DEFAULT_STORAGE_LIMIT: &str = "100";
const DEFAULT_BACKUP_TIME: &str = "02:00";
const DEFAULT_BACKUP_KEEP_DAYS: &str = "14";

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
    /// Ordner mit den Paketen der Desktop-App. Fehlt oder ist er leer, bietet der
    /// Server keine Updates an.
    pub app_dir: Option<PathBuf>,
    /// Wie ausführlich das Protokoll ist.
    pub log: LevelFilter,
    /// Startwerte für die Anmeldung über Keycloak. Sie gelten nur, solange in der
    /// Datenbank noch keine Einstellungen gespeichert sind.
    pub oidc: Option<OidcConfig>,
    /// Fehlt, solange kein Schlüssel für Backups eingetragen ist.
    pub backup: Option<BackupConfig>,
    /// Wie viel die Dateiablage aufnimmt.
    pub files: FileLimits,
}

/// Einstellungen für automatische Backups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupConfig {
    /// Hier landen die fertigen Backups. Ohne Ordner bleiben sie nur in Google Drive.
    pub dir: Option<PathBuf>,
    pub key: BackupKey,
    /// Uhrzeit des täglichen Backups in UTC.
    pub time: TimeOfDay,
    /// So viele Tage bleibt ein Backup mindestens liegen.
    pub keep_days: u32,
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
            app_dir: value(&variable, APP_DIR).map(PathBuf::from),
            backup: BackupConfig::read(&variable)?,
            files: FileLimits {
                max_file: read_gigabytes(&variable, FILE_SIZE_LIMIT, DEFAULT_FILE_SIZE_LIMIT)?,
                max_total: read_gigabytes(&variable, STORAGE_LIMIT, DEFAULT_STORAGE_LIMIT)?,
            },
            listen: listen_address(variable)?,
            data_dir: data_dir.into(),
            log,
        })
    }
}

/// Liefert die Größe in Bytes.
fn read_gigabytes(
    variable: impl Fn(&str) -> Option<String>,
    name: &'static str,
    default: &str,
) -> Result<u64, ConfigError> {
    let text = value(variable, name).unwrap_or_else(|| default.to_owned());
    text.parse::<u64>()
        .ok()
        .filter(|gigabytes| *gigabytes > 0)
        .and_then(|gigabytes| gigabytes.checked_mul(1_000_000_000))
        .ok_or(ConfigError::Invalid {
            name,
            value: text,
            expected: "eine ganze Zahl von Gigabyte ab 1",
        })
}

impl BackupConfig {
    /// Ohne eigenen Ordner bleiben Backups nur in Google Drive.
    pub fn is_drive_only(&self) -> bool {
        self.dir.is_none()
    }

    /// Der Schlüssel schaltet Backups ein.
    fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, ConfigError> {
        let Some(key) = value(&variable, BACKUP_KEY) else {
            return Ok(None);
        };
        // Der Wert ist geheim und darf in keiner Meldung stehen.
        let key = key.parse().map_err(|_| ConfigError::InvalidBackupKey)?;
        let dir = value(&variable, BACKUP_DIR).map(PathBuf::from);

        let time = value(&variable, BACKUP_TIME).unwrap_or_else(|| DEFAULT_BACKUP_TIME.into());
        let time = time.parse().map_err(|_| ConfigError::Invalid {
            name: BACKUP_TIME,
            value: time,
            expected: "eine Uhrzeit in UTC, zum Beispiel 02:00",
        })?;
        let keep_days =
            value(&variable, BACKUP_KEEP_DAYS).unwrap_or_else(|| DEFAULT_BACKUP_KEEP_DAYS.into());
        let keep_days = match keep_days.parse() {
            Ok(days) if days > 0 => days,
            _ => {
                return Err(ConfigError::Invalid {
                    name: BACKUP_KEEP_DAYS,
                    value: keep_days,
                    expected: "eine Anzahl von Tagen ab 1",
                });
            }
        };
        Ok(Some(Self {
            dir,
            key,
            time,
            keep_days,
        }))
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
    /// Nur wer diese oder die Adminrolle hat, darf sich anmelden. Ohne Angabe
    /// kommen nur Admins hinein.
    pub access_role: Option<String>,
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
            OIDC_ACCESS_ROLE,
            OIDC_ADMIN_ROLE,
            OIDC_ROLES_CLAIM,
        ];
        if names.iter().all(|name| value(&variable, name).is_none()) {
            return Ok(None);
        }
        let required = |name| value(&variable, name).ok_or(ConfigError::Missing(name));

        let issuer = required(OIDC_ISSUER)?;
        let issuer = parse_issuer(&issuer).ok_or(ConfigError::Invalid {
            name: OIDC_ISSUER,
            value: issuer,
            expected: "eine Adresse mit https://, zum Beispiel \
                       https://login.example.com/realms/team",
        })?;
        let redirect_urls = required(OIDC_REDIRECT_URLS)?
            .split_whitespace()
            .map(|text| {
                parse_redirect_url(text).ok_or_else(|| ConfigError::Invalid {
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
            access_role: value(&variable, OIDC_ACCESS_ROLE),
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
            .field("client_secret_is_set", &self.client_secret.is_some())
            .field("redirect_urls", &self.redirect_urls)
            .field("access_role", &self.access_role)
            .field("admin_role", &self.admin_role)
            .field("roles_claim", &self.roles_claim)
            .finish()
    }
}

/// Die Adresse eines OIDC-Anbieters, falls sie brauchbar ist.
pub fn parse_issuer(text: &str) -> Option<IssuerUrl> {
    secure_url(text)?;
    IssuerUrl::new(text.to_owned()).ok()
}

/// Eine Adresse, an die der Anbieter den Browser zurückschickt, falls sie
/// brauchbar ist.
pub fn parse_redirect_url(text: &str) -> Option<RedirectUrl> {
    secure_url(text)
        .filter(|url| url.path() == OIDC_CALLBACK_PATH && url.query().is_none())
        .map(RedirectUrl::from_url)
}

/// Ist das eine Adresse dieses Servers, an die Google den Browser zurückschicken
/// kann?
pub fn is_drive_redirect_url(text: &str) -> bool {
    secure_url(text).is_some_and(|url| {
        url.path() == DRIVE_CALLBACK_PATH && url.query().is_none() && url.fragment().is_none()
    })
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
    /// Ohne den Wert, weil er geheim ist.
    InvalidBackupKey,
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
            Self::InvalidBackupKey => write!(
                f,
                "{BACKUP_KEY} ist kein gültiger Schlüssel. Einen neuen erzeugt „ep-server backup-key“"
            ),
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
            app_dir: None,
            log: LevelFilter::INFO,
            oidc: None,
            backup: None,
            files: FileLimits {
                max_file: 10_000_000_000,
                max_total: 100_000_000_000,
            },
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
            (APP_DIR, "apps"),
            (FILE_SIZE_LIMIT, "2"),
            (STORAGE_LIMIT, "500"),
        ])
        .unwrap();
        assert_eq!(config.web_dir, Some("dist".into()));
        assert_eq!(config.app_dir, Some("apps".into()));
        assert_eq!(config.listen, "[::]:80".parse().unwrap());
        assert_eq!(config.log, LevelFilter::DEBUG);
        assert_eq!(config.data_dir, PathBuf::from("daten"));
        assert_eq!(config.files.max_file, 2_000_000_000);
        assert_eq!(config.files.max_total, 500_000_000_000);
    }

    #[test]
    fn a_key_switches_backups_on() {
        let key = BackupKey::generate();
        let text = key.expose();
        let base = [(DATA_DIR, "/data"), (BACKUP_DIR, "/backups")];
        assert_eq!(read(&base).unwrap().backup, None);

        let mut variables = base.to_vec();
        variables.push((BACKUP_KEY, &text));
        let expected = BackupConfig {
            dir: Some("/backups".into()),
            key,
            time: "02:00".parse().unwrap(),
            keep_days: 14,
        };
        assert_eq!(read(&variables).unwrap().backup, Some(expected.clone()));

        variables.extend([(BACKUP_TIME, "23:59"), (BACKUP_KEEP_DAYS, "1")]);
        let expected = BackupConfig {
            time: "23:59".parse().unwrap(),
            keep_days: 1,
            ..expected
        };
        assert_eq!(read(&variables).unwrap().backup, Some(expected));

        // So reicht Compose eine leere Angabe weiter.
        for empty in [None, Some((BACKUP_DIR, ""))] {
            let mut variables = vec![(DATA_DIR, "/data"), (BACKUP_KEY, text.as_str())];
            variables.extend(empty);
            assert_eq!(read(&variables).unwrap().backup.unwrap().dir, None);
        }
        for (name, value) in [
            (BACKUP_TIME, "24:00"),
            (BACKUP_KEEP_DAYS, "0"),
            (BACKUP_KEEP_DAYS, "-1"),
            (BACKUP_KEEP_DAYS, "viele"),
        ] {
            let mut variables = base.to_vec();
            variables.extend([(BACKUP_KEY, text.as_str()), (name, value)]);
            let message = read(&variables).unwrap_err().to_string();
            assert!(message.contains(name) && message.contains(value));
        }
    }

    #[test]
    fn the_backup_key_never_appears_in_messages() {
        let key = BackupKey::generate();
        let text = key.expose();
        let base = [(DATA_DIR, "/data"), (BACKUP_DIR, "/backups")];

        let mut variables = base.to_vec();
        variables.push((BACKUP_KEY, &text));
        let shown = format!("{:?}", read(&variables).unwrap());
        assert!(!shown.contains(text.as_str()), "{shown}");

        // Ein Zeichen fehlt, zum Beispiel beim Kopieren.
        let mut variables = base.to_vec();
        variables.push((BACKUP_KEY, &text[..text.len() - 1]));
        let error = read(&variables).unwrap_err();
        assert_eq!(error, ConfigError::InvalidBackupKey);
        assert!(!format!("{error} {error:?}").contains(&text[20..40]));
    }

    #[test]
    fn unusable_values_name_the_variable() {
        for (name, value) in [
            (LISTEN, "8080"),
            (LISTEN, "localhost:8080"),
            (LISTEN, "0.0.0.0:99999"),
            (LOG, "laut"),
            (FILE_SIZE_LIMIT, "0"),
            (FILE_SIZE_LIMIT, "1,5"),
            (STORAGE_LIMIT, "-1"),
            (STORAGE_LIMIT, "99999999999999999"),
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
        assert_eq!(config.access_role, None);
        assert_eq!(config.admin_role, None);
        assert_eq!(config.roles_claim, "realm_access.roles");

        let config = read_oidc(&[
            (OIDC_CLIENT_SECRET, "streng geheim"),
            (OIDC_ACCESS_ROLE, "planner"),
            (OIDC_ADMIN_ROLE, "planner-admin"),
            (OIDC_ROLES_CLAIM, "groups"),
            (
                OIDC_REDIRECT_URLS,
                "https://s1.example.com/api/oidc/callback\n http://localhost:8080/api/oidc/callback",
            ),
        ])
        .unwrap();
        assert_eq!(config.redirect_urls.len(), 2);
        assert_eq!(config.access_role.as_deref(), Some("planner"));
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
