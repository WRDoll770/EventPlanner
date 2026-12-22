//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! [`Store`] speichert von Projekten nur Änderungen. Den Stand berechnet `ep-core`
//! daraus. Konten und Sitzungen liegen in eigenen Tabellen. Sie verlassen den
//! Server nur als [`ServerCopy`] für den zweiten Hauptserver. [`FileStore`] speichert die Inhalte von Dateien, jeden nur
//! einmal.

mod accounts;
mod content_hash;
mod encoding;
mod error;
mod file_error;
mod files;
mod schema;
mod server_copy;
mod server_list;
mod store;
mod sync;
mod write;

pub use accounts::{LocalLogin, SessionOwner, TokenHash};
pub use content_hash::{ContentHash, ParseContentHashError};
pub use error::StoreError;
pub use file_error::FileStoreError;
pub use files::{Cleanup, FileLimits, FileStore, StoredFile, Upload};
pub use server_copy::{Cell, ServerCopy, TableCopy};
pub use store::{Delivery, Store};
pub use sync::{MainServer, Snapshot};
