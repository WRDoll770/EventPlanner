//! Fachregeln des Event Planners.
//!
//! Dieses Paket greift nicht auf Netz, Uhr, Zufall oder Dateien zu. Was von
//! dort kommt, etwa die aktuelle Zeit, wird als Wert übergeben. Nur so lassen
//! sich die Regeln gründlich testen und beweisen.

mod id;

pub use id::{Id, ParseIdError};
