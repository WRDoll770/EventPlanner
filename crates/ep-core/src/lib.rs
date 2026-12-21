//! Fachregeln des Event Planners.
//!
//! Dieses Paket greift nicht auf Netz, Uhr, Zufall oder Dateien zu. Was von
//! dort kommt, etwa die aktuelle Zeit, wird als Wert übergeben. Nur so lassen
//! sich die Regeln gründlich testen und beweisen.

mod id;
mod join;
mod timestamp;

pub use id::{Id, ParseIdError};
pub use join::{JoinError, JoinRegistry, JoinState, SessionToken};
pub use timestamp::{ClockOffset, Timestamp, TimestampsExhausted, WallTime};
