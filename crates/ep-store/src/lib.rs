//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! Von Projekten werden nur Änderungen gespeichert. Den Stand berechnet
//! `ep-core` daraus. Konten und Sitzungen liegen in eigenen Tabellen, weil sie
//! den Server nicht verlassen.

mod accounts;
mod app_passwords;
mod encoding;
mod error;
mod schema;
mod store;
mod sync;

pub use accounts::{LocalLogin, SessionOwner, TokenHash};
pub use app_passwords::{AppPassword, AppPasswordOwner};
pub use error::StoreError;
pub use store::{Delivery, Store};
pub use sync::{MainServer, Snapshot};
