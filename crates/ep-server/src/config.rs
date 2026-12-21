use std::{error::Error, fmt, net::SocketAddr, path::PathBuf};

use crate::backup::{BackupKey, TimeOfDay};
use tracing::level_filters::LevelFilter;

const LISTEN: &str = "EP_LISTEN";
const DATA_DIR: &str = "EP_DATA_DIR";
const LOG: &str = "EP_LOG";
pub const BACKUP_DIR: &str = "EP_BACKUP_DIR";
pub const BACKUP_KEY: &str = "EP_BACKUP_KEY";
const BACKUP_TIME: &str = "EP_BACKUP_TIME";
const BACKUP_KEEP_DAYS: &str = "EP_BACKUP_KEEP_DAYS";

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
    /// Wie ausführlich das Protokoll ist.
    pub log: LevelFilter,
    /// Fehlt, solange kein Schlüssel für Backups eingetragen ist.
    pub backup: Option<BackupConfig>,
}

/// Einstellungen für automatische Backups.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BackupConfig {
    /// Hier landen die fertigen Backups.
    pub dir: PathBuf,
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
            backup: BackupConfig::read(&variable)?,
            listen: listen_address(variable)?,
            data_dir: data_dir.into(),
            log,
        })
    }
}

impl BackupConfig {
    /// Der Schlüssel schaltet Backups ein.
    fn read(variable: impl Fn(&str) -> Option<String>) -> Result<Option<Self>, ConfigError> {
        let Some(key) = value(&variable, BACKUP_KEY) else {
            return Ok(None);
        };
        // Der Wert ist geheim und darf in keiner Meldung stehen.
        let key = key.parse().map_err(|_| ConfigError::InvalidBackupKey)?;
        let dir = value(&variable, BACKUP_DIR).ok_or(ConfigError::Missing(BACKUP_DIR))?;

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
            dir: dir.into(),
            key,
            time,
            keep_days,
        }))
    }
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
            log: LevelFilter::INFO,
            backup: None,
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
        let config = read(&[(DATA_DIR, "daten"), (LISTEN, "[::]:80"), (LOG, "debug")]).unwrap();
        assert_eq!(config.listen, "[::]:80".parse().unwrap());
        assert_eq!(config.log, LevelFilter::DEBUG);
        assert_eq!(config.data_dir, PathBuf::from("daten"));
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
            dir: "/backups".into(),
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

        assert_eq!(
            read(&[(DATA_DIR, "/data"), (BACKUP_KEY, &text)]),
            Err(ConfigError::Missing(BACKUP_DIR))
        );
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
        ] {
            let error = read(&[(DATA_DIR, "/data"), (name, value)]).unwrap_err();
            let text = error.to_string();
            assert!(text.contains(name) && text.contains(value), "{text}");
        }
    }
}
