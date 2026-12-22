//! Desktop-App des Event Planners.
//!
//! Die Oberfläche ist dieselbe wie auf der Website. Diese App zeigt sie in einem
//! Fenster, speichert mit `ep-store`, was dort eingegeben wird, und gleicht es auf
//! Wunsch mit einem Hauptserver ab.

mod backend;
#[cfg(feature = "window")]
mod background;
mod error;
mod identity;
mod saved;
mod server;
#[cfg(feature = "window")]
mod window;
mod workspace;

pub use backend::Backend;
pub use error::AppError;
#[cfg(feature = "window")]
pub use window::{ChooseFiles, app, app_with_files, context};
