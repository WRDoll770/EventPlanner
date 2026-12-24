//! Desktop-App des Event Planners.
//!
//! Die Oberfläche ist dieselbe wie auf der Website. Diese App zeigt sie in einem
//! Fenster, speichert mit `ep-store`, was dort eingegeben wird, und gleicht es auf
//! Wunsch mit einem Hauptserver ab.

mod app_update;
mod backend;
#[cfg(feature = "window")]
mod background;
mod bridge;
mod browser_login;
mod detour;
mod direct_share;
mod download;
mod entrance;
mod error;
mod guest_shares;
mod handed_files;
mod identity;
mod lan_files;
mod lan_projects;
mod lan_stock;
mod lan_website;
mod local_files;
mod local_network;
mod media;
mod new_files;
#[cfg(feature = "window")]
mod notification;
mod offline_files;
mod pass;
mod receive;
mod saved;
mod server;
mod temp_server;
mod traffic;
mod viewer;
#[cfg(feature = "window")]
mod window;
mod workspace;

pub use backend::Backend;
pub use error::AppError;
pub use lan_stock::DISK_RESERVE;
pub use lan_website::{WebFile, WebFiles};
pub use local_network::{LocalNetwork, Mdns, OwnNetwork};
pub use media::{MediaServer, media_piece};
pub use temp_server::TempServerOverview;
#[cfg(feature = "window")]
pub use window::{System, Updates, app, app_with, context, website};
