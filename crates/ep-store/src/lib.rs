//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! [`Store`] speichert nur Änderungen. Den Stand berechnet `ep-core` daraus.
//! [`FileStore`] speichert die Inhalte von Dateien, jeden nur einmal.

mod content_hash;
mod encoding;
mod error;
mod file_error;
mod files;
mod schema;
mod snapshot;
mod store;

pub use content_hash::{ContentHash, HashingReader, ParseContentHashError};
pub use error::StoreError;
pub use file_error::FileStoreError;
pub use files::{Cleanup, FileLimits, FileStore, KeepAll, StoredFile, Upload};
pub use snapshot::{needs_migration, snapshot};
pub use store::{Delivery, Store};
