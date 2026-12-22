//! Speichert Änderungen und Entscheidungen dieses Browsers in seiner Datenbank (IndexedDB).
//!
//! Entspricht `ep-store` auf Server und Desktop: Gespeichert werden nur
//! Einträge, der Stand ergibt sich daraus mit [`ep_core::ConflictView`]. Alle Tabs
//! derselben Website teilen sich eine Datenbank.

mod database;
mod encoding;
mod error;
mod snapshot;
mod store;
mod sync;

pub use error::StoreError;
pub use snapshot::{Account, Snapshot};
pub use store::{WebStore, local_time, new_id, random_bytes};
pub use sync::{Identity, SyncError, TrustedServer};
