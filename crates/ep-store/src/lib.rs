//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! [`Store`] speichert von Projekten nur Änderungen. Den Stand berechnet `ep-core`
//! daraus. Konten und Sitzungen liegen in eigenen Tabellen, weil sie den Server
//! nicht verlassen. [`FileStore`] speichert die Inhalte von Dateien, jeden nur
//! einmal.

mod accounts;
mod content_hash;
mod encoding;
mod error;
mod file_error;
mod files;
mod oidc_settings;
mod schema;
mod store;

pub use accounts::{
    LocalLogin, LoginSource, OidcCheck, OidcLogin, RefreshToken, SessionOwner, TokenHash,
};
pub use content_hash::{ContentHash, ParseContentHashError};
pub use error::StoreError;
pub use file_error::FileStoreError;
pub use files::{Cleanup, FileLimits, FileStore, StoredFile, Upload};
pub use oidc_settings::{OidcSettings, OidcTrial, SavedOidcSettings};
pub use store::{Delivery, Store};
