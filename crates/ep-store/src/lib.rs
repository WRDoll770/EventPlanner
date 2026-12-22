//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! Von Projekten werden nur Änderungen gespeichert. Den Stand berechnet
//! `ep-core` daraus. Konten und Sitzungen liegen in eigenen Tabellen, weil sie
//! den Server nicht verlassen.

mod accounts;
mod encoding;
mod error;
mod oidc_settings;
mod schema;
mod store;

pub use accounts::{
    LocalLogin, LoginSource, OidcCheck, OidcLogin, RefreshToken, SessionOwner, TokenHash,
};
pub use error::StoreError;
pub use oidc_settings::{OidcSettings, OidcTrial, SavedOidcSettings};
pub use store::{Delivery, Store};
