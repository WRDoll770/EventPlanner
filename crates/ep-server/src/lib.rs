//! Hauptserver des Event Planners.
//!
//! Der Server spricht unverschlüsseltes HTTP. Für HTTPS sorgt vorerst ein
//! vorgeschalteter Proxy, siehe `docs/server.md`.

mod auth;
mod config;
mod error;
mod health;
mod server;

pub use auth::{OidcSettings, SetupCode, watch_oidc_logins};
pub use config::{Config, ConfigError, OidcConfig, listen_address};
pub use health::{HealthError, query_health};
pub use server::{router, serve};
