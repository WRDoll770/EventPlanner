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
mod store;

pub use content_hash::{ContentHash, ParseContentHashError};
pub use error::StoreError;
pub use file_error::FileStoreError;
pub use files::{Cleanup, FileLimits, FileStore, StoredFile, Upload};
pub use store::{Delivery, Store};
