//! Speichert Änderungen und Entscheidungen dieses Geräts.
//!
//! Im Browser liegen sie in seiner Datenbank (IndexedDB), und alle Tabs
//! derselben Website teilen sie sich. In der Desktop-App speichert die App in
//! ihrer eigenen Datei. Gespeichert werden nur Einträge, der Stand ergibt sich
//! daraus mit [`ep_core::ConflictView`].

mod app;
mod database;
mod error;
mod local;
mod model;
mod snapshot;
mod store;
mod sync;

pub use app::is_desktop_app;
pub use error::StoreError;
pub use local::LocalStore;
pub use model::{Model, Start};
pub use snapshot::{Account, Snapshot};
pub use store::{WebStore, local_time, new_id, random_bytes};
pub use sync::{Identity, SyncError, TrustedServer};
