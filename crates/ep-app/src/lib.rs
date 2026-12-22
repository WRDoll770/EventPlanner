//! Desktop-App des Event Planners.
//!
//! Die Oberfläche ist dieselbe wie auf der Website. Diese App zeigt sie in einem
//! Fenster, speichert mit `ep-store`, was dort eingegeben wird, und gleicht es auf
//! Wunsch mit einem Hauptserver ab.

mod backend;
#[cfg(feature = "window")]
mod background;
mod browser_login;
mod error;
mod identity;
mod pass;
mod saved;
mod server;
#[cfg(feature = "window")]
mod window;
mod workspace;

pub use backend::Backend;
pub use error::AppError;
#[cfg(feature = "window")]
pub use window::{ChooseFiles, OpenBrowser, app, app_with, context};
