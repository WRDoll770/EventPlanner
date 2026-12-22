//! Hauptserver des Event Planners.
//!
//! Der Server spricht unverschlüsseltes HTTP. Für HTTPS sorgt vorerst ein
//! vorgeschalteter Proxy, siehe `docs/server.md`.

mod auth;
mod caldav;
mod config;
mod error;
mod health;
mod server;
mod sync;

pub use auth::SetupCode;
pub use config::{Config, ConfigError, listen_address};
pub use health::{HealthError, query_health};
pub use server::{router, serve};
