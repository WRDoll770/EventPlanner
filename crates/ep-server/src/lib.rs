//! Hauptserver des Event Planners.
//!
//! Der Server spricht unverschlüsseltes HTTP. Für HTTPS sorgt vorerst ein
//! vorgeschalteter Proxy, siehe `docs/server.md`.

mod auth;
mod config;
mod error;
mod health;
mod reset;
mod server;
mod website;

pub use auth::SetupCode;
pub use config::{Config, ConfigError, OidcConfig, listen_address};
pub use health::{HealthError, query_health};
pub use reset::reset_admin_password;
pub use server::{router, serve};
pub use website::Website;
