//! Hauptserver des Event Planners.
//!
//! Der Server spricht unverschlüsseltes HTTP. Für HTTPS sorgt vorerst ein
//! vorgeschalteter Proxy, siehe `docs/server.md`.

mod config;
mod health;
mod server;

pub use config::{Config, ConfigError, listen_address};
pub use health::{HealthError, query_health};
pub use server::{router, serve};
