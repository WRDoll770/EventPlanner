//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! Gespeichert werden nur Änderungen. Den Stand berechnet `ep-core` daraus.

mod encoding;
mod error;
mod schema;
mod store;

pub use error::StoreError;
pub use store::{Delivery, Store};
