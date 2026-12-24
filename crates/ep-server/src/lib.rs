//! Hauptserver des Event Planners.
//!
//! Der Server spricht unverschlüsseltes HTTP. Für HTTPS sorgt vorerst ein
//! vorgeschalteter Proxy, siehe `docs/server.md`.

mod app_updates;
mod auth;
pub mod backup;
mod caldav;
mod chat_state;
mod config;
mod data_dir;
mod error;
mod files;
mod health;
mod link_page;
mod main_servers;
mod message_keys;
mod project_access;
mod push;
mod reset;
mod server;
mod sync;
mod temp_server;
mod temp_share;
mod update;
mod version;
mod website;

pub use app_updates::{AppUpdates, AppUpdatesError};
pub use auth::{OidcSettings, SetupCode, watch_oidc_logins};
pub use config::{
    BACKUP_DIR, BACKUP_KEY, BackupConfig, Config, ConfigError, DATA_DIR, OidcConfig, listen_address,
};
pub use data_dir::{DataDir, DataDirError};
pub use error::with_causes;
pub use files::{Removed, clean_files, clean_files_regularly};
pub use health::{HealthError, query_health};
pub use main_servers::Copier;
pub use push::PushServices;
pub use reset::reset_admin_password;
pub use server::{router, serve};
pub use update::{backup_is_needed, open_database};
pub use website::Website;
