//! Desktop-App des Event Planners.
//!
//! Die Oberfläche ist dieselbe wie auf der Website. Diese App zeigt sie in einem
//! Fenster und speichert, was dort eingegeben wird, mit `ep-store` in einer Datei.

mod backend;
mod error;
mod identity;
#[cfg(feature = "window")]
mod window;

pub use backend::Backend;
pub use error::AppError;
#[cfg(feature = "window")]
pub use window::{app, context};
