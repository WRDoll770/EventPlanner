use std::{error::Error, fmt, net::SocketAddr, path::PathBuf};

use tracing::level_filters::LevelFilter;

const LISTEN: &str = "EP_LISTEN";
const DATA_DIR: &str = "EP_DATA_DIR";
const LOG: &str = "EP_LOG";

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
            listen: listen_address(variable)?,
            data_dir: data_dir.into(),
            log,
        })
    }

    /// Hier liegen die Inhalte hochgeladener Dateien.
    pub fn files(&self) -> PathBuf {
        self.data_dir.join("files")
    }

    pub fn database(&self) -> PathBuf {
        self.data_dir.join("event-planner.db")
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
            log: LevelFilter::INFO,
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
}
