//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! Von Projekten werden nur Änderungen gespeichert. Den Stand berechnet
//! `ep-core` daraus. Konten und Sitzungen liegen in eigenen Tabellen, weil sie
//! den Server nicht verlassen.

mod accounts;
mod encoding;
mod error;
mod schema;
mod store;
mod sync;
mod user_management;

pub use accounts::{LocalLogin, SessionOwner, TokenHash};
pub use error::StoreError;
pub use store::{Delivery, Store};
pub use sync::{MainServer, Snapshot};
pub use user_management::{AccountOverview, PermissionChange};
