//! Fachregeln des Event Planners.
//!
//! Dieses Paket greift nicht auf Netz, Uhr, Zufall oder Dateien zu. Was von
//! dort kommt, etwa die aktuelle Zeit, wird als Wert übergeben. Nur so lassen
//! sich die Regeln gründlich testen und beweisen.

mod account_name;
mod change;
mod conflict;
mod entry;
mod history;
mod id;
mod login_throttle;
mod permission;
mod share;
mod timestamp;

pub use account_name::{AccountName, InvalidAccountName};
pub use change::{Action, Change, ChangeContent, Field, ObjectRef, Signature, Value};
pub use conflict::{
    Answer, Choice, Conflict, ConflictView, Contender, Decision, Decisions, NotInConflict,
    Rejected, ResolvedField, ResolvedObject, Scope,
};
pub use entry::{Accepted, Confirmation, Entry, Known, NotAccepted, Place, Refusal, judge};
pub use history::{FieldState, History, ObjectState};
pub use id::{Id, ParseIdError};
pub use login_throttle::{LoginThrottle, MustWait};
pub use permission::{
    Account, Denied, InitialSetup, KeycloakAdminRole, Object, Permission, PermissionSet, Person,
    SetupAlreadyCompleted,
};
pub use share::{
    AccessDenied, FileTree, LinkAccess, LinkProtection, PasswordCheck, ShareLink, TreeError,
};
pub use timestamp::{ClockOffset, Timestamp, TimestampsExhausted, WallTime};
