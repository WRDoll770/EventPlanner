//! Fachregeln des Event Planners.
//!
//! Dieses Paket greift nicht auf Netz, Uhr, Zufall oder Dateien zu. Was von
//! dort kommt, etwa die aktuelle Zeit, wird als Wert übergeben. Nur so lassen
//! sich die Regeln gründlich testen und beweisen.

mod change;
mod history;
mod id;
mod material;
mod period;
mod permission;
mod share;
mod timestamp;

pub use change::{Action, Change, ChangeContent, Field, ObjectRef, Signature, Value};
pub use history::{FieldState, History, ObjectState};
pub use id::{Id, ParseIdError};
pub use material::{
    Availability, Booking, Material, Overbooking, Unit, UnknownProjectError, availability,
    overbookings,
};
pub use period::{Day, Period, ReversedPeriodError};
pub use permission::{
    Account, Denied, InitialSetup, KeycloakAdminRole, Object, Permission, PermissionSet, Person,
    SetupAlreadyCompleted,
};
pub use share::{
    AccessDenied, Displaced, DisplacedReason, FileTree, LinkAccess, LinkProtection, MergedEntry,
    PasswordCheck, ShareLink, TreeError,
};
pub use timestamp::{ClockOffset, Timestamp, TimestampsExhausted, WallTime};
