//! Speichert die Änderungen dieses Geräts.
//!
//! Im Browser liegen sie in seiner Datenbank (IndexedDB), und alle Tabs
//! derselben Website teilen sie sich. In der Desktop-App speichert die App in
//! ihrer eigenen Datei. Gespeichert werden nur Änderungen, der Stand ergibt sich
//! daraus mit [`ep_core::History`].

mod app;
mod database;
mod error;
mod local;
mod store;

pub use app::is_desktop_app;
pub use error::StoreError;
pub use local::LocalStore;
pub use store::{Snapshot, WebStore, new_id};
