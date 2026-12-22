//! Hauptserver des Event Planners.
//!
//! Der Server spricht unverschlüsseltes HTTP. Für HTTPS sorgt vorerst ein
//! vorgeschalteter Proxy, siehe `docs/server.md`.

mod auth;
mod config;
mod error;
mod health;
mod main_servers;
mod server;
mod sync;

pub use auth::SetupCode;
pub use config::{Config, ConfigError, listen_address};
pub use health::{HealthError, query_health};
pub use main_servers::Copier;
pub use server::{router, serve};
