//! Speichert die Änderungen dieses Browsers in seiner Datenbank (IndexedDB).
//!
//! Entspricht `ep-store` auf Server und Desktop: Gespeichert werden nur
//! Änderungen, der Stand ergibt sich daraus mit [`ep_core::History`]. Alle Tabs
//! derselben Website teilen sich eine Datenbank.

mod database;
mod encoding;
mod error;
mod store;

pub use error::StoreError;
pub use store::{Snapshot, WebStore, new_id};
