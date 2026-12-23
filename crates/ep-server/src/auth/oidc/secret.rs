//! Verschlüsselt das Client-Secret für die Datenbank.

use std::{
    error::Error,
    fmt,
    fs::{self, File, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
};

use chacha20poly1305::{
    KeyInit, XChaCha20Poly1305,
    aead::{Aead, Payload},
};
use tracing::warn;

use crate::auth::token::random_bytes;

/// Liegt neben der Datenbank und ist damit auch in jedem Backup.
const FILE: &str = "oidc-secret.key";
const NONCE_BYTES: usize = 24;

pub type Key = [u8; 32];

/// Der Schlüssel in seiner eigenen Datei. Sie entsteht erst, wenn es etwas zu
/// verschlüsseln gibt.
///
/// Eine Kopie nur der Datenbank verrät das Client-Secret damit nicht.
#[derive(Clone)]
pub struct SecretKey {
    path: PathBuf,
}

impl SecretKey {
    pub fn new(data_dir: &Path) -> Self {
        Self {
            path: data_dir.join(FILE),
        }
    }

    /// `issuer` gehört untrennbar dazu: Wer in der Datenbank nur die Adresse des
    /// Anbieters austauscht, bekommt das Secret nicht geschickt.
    pub fn encrypt(&self, secret: &str, issuer: &str) -> io::Result<Vec<u8>> {
        let key = match self.read()? {
            Some(key) => key,
            None => self.create()?,
        };
        let nonce = random_bytes::<NONCE_BYTES>();
        let payload = Payload {
            msg: secret.as_bytes(),
            aad: issuer.as_bytes(),
        };
        let encrypted = XChaCha20Poly1305::new(&key.into())
            .encrypt(&nonce.into(), payload)
            .map_err(io::Error::other)?;
        Ok([nonce.as_slice(), &encrypted].concat())
    }

    pub fn decrypt(&self, encrypted: &[u8], issuer: &str) -> Result<String, SecretError> {
        let key = self
            .read()
            .map_err(SecretError::Io)?
            .ok_or(SecretError::NoKey)?;
        let (nonce, encrypted) = encrypted
            .split_first_chunk::<NONCE_BYTES>()
            .ok_or(SecretError::WrongKey)?;
        let payload = Payload {
            msg: encrypted,
            aad: issuer.as_bytes(),
        };
        let secret = XChaCha20Poly1305::new(&key.into())
            .decrypt(&(*nonce).into(), payload)
            .map_err(|_| SecretError::WrongKey)?;
        String::from_utf8(secret).map_err(|_| SecretError::WrongKey)
    }

    /// Übernimmt den Schlüssel von Server 1.
    pub fn replace(&self, key: &Key) -> io::Result<()> {
        if self.read()?.as_ref() == Some(key) {
            return Ok(());
        }
        self.write(key)
    }

    /// `None`, wenn es keinen brauchbaren Schlüssel gibt. Ein Lesefehler ist
    /// etwas anderes: Dann darf kein neuer den vorhandenen ersetzen.
    pub fn read(&self) -> io::Result<Option<Key>> {
        match fs::read(&self.path) {
            Ok(bytes) => {
                let key = Key::try_from(bytes.as_slice()).ok();
                if key.is_none() {
                    warn!("Die Datei {} ist beschädigt", self.path.display());
                }
                Ok(key)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn create(&self) -> io::Result<Key> {
        let key = random_bytes();
        self.write(&key)?;
        Ok(key)
    }

    /// Erst fertig schreiben, dann umbenennen. So gibt es nach einem Absturz nie
    /// einen halben Schlüssel.
    fn write(&self, key: &Key) -> io::Result<()> {
        let unfinished = self.path.with_extension("new");
        let mut options = OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&unfinished)?;
        file.write_all(key)?;
        file.sync_all()?;
        fs::rename(&unfinished, &self.path)?;
        // Sonst könnte nach einem Stromausfall nur der neue Name fehlen. Windows
        // kann Ordner nicht so öffnen und braucht das nicht.
        if cfg!(unix)
            && let Some(directory) = self.path.parent()
        {
            File::open(directory)?.sync_all()?;
        }
        Ok(())
    }
}

/// Das gespeicherte Client-Secret ist nicht lesbar.
#[derive(Debug)]
pub enum SecretError {
    NoKey,
    WrongKey,
    Io(io::Error),
}

impl fmt::Display for SecretError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NoKey => write!(f, "Im Datenverzeichnis fehlt der Schlüssel {FILE}"),
            Self::WrongKey => write!(f, "Der Schlüssel {FILE} passt nicht zur Datenbank"),
            Self::Io(_) => write!(f, "Der Schlüssel {FILE} ist nicht lesbar"),
        }
    }
}

impl Error for SecretError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::NoKey | Self::WrongKey => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const ISSUER: &str = "https://login.example.com";

    #[test]
    fn only_the_same_key_and_issuer_reveal_the_secret() {
        let directory = TempDir::new().unwrap();
        let key = SecretKey::new(directory.path());
        assert!(!directory.path().join(FILE).exists());
        let encrypted = key.encrypt("streng geheim", ISSUER).unwrap();
        assert!(!encrypted.windows(6).any(|part| part == b"geheim"));
        // Gleiches sieht jedes Mal anders aus.
        assert_ne!(key.encrypt("streng geheim", ISSUER).unwrap(), encrypted);

        let same = SecretKey::new(directory.path());
        assert_eq!(same.decrypt(&encrypted, ISSUER).unwrap(), "streng geheim");

        let wrong = |result| matches!(result, Err(SecretError::WrongKey));
        assert!(wrong(key.decrypt(&encrypted, "https://evil.example.com")));
        assert!(wrong(key.decrypt(&encrypted[1..], ISSUER)));
        assert!(wrong(key.decrypt(&[], ISSUER)));

        let other_directory = TempDir::new().unwrap();
        let other = SecretKey::new(other_directory.path());
        assert!(matches!(
            other.decrypt(&encrypted, ISSUER),
            Err(SecretError::NoKey)
        ));
        other.encrypt("anderes", ISSUER).unwrap();
        assert!(wrong(other.decrypt(&encrypted, ISSUER)));
    }

    #[test]
    fn damaged_key_is_replaced_but_an_unreadable_one_is_kept() {
        let directory = TempDir::new().unwrap();
        let key = SecretKey::new(directory.path());
        fs::write(directory.path().join(FILE), "zu kurz").unwrap();
        let encrypted = key.encrypt("geheim", ISSUER).unwrap();
        assert_eq!(key.decrypt(&encrypted, ISSUER).unwrap(), "geheim");

        // Ein Ordner statt der Datei steht für jeden anderen Lesefehler.
        fs::remove_file(directory.path().join(FILE)).unwrap();
        fs::create_dir(directory.path().join(FILE)).unwrap();
        assert!(key.encrypt("geheim", ISSUER).is_err());
        assert!(matches!(
            key.decrypt(&encrypted, ISSUER),
            Err(SecretError::Io(_))
        ));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_server_can_read_the_key() {
        use std::os::unix::fs::PermissionsExt;

        let directory = TempDir::new().unwrap();
        let key = SecretKey::new(directory.path());
        key.encrypt("geheim", ISSUER).unwrap();
        let file = fs::metadata(directory.path().join(FILE)).unwrap();
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
    }
}
