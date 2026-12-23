//! Welcher Hauptserver ist wofür zuständig?
//!
//! Server, Apps und Website rufen dieselben Funktionen auf und kommen dadurch
//! immer zum selben Ergebnis. Der Ablauf steht in `docs/ARCHITEKTUR.md`,
//! Abschnitt „Zwei Hauptserver“, die geprüften Regeln in
//! `docs/ABGLEICH-MODELL.md`.
//!
//! Unterschriften prüft der Aufrufer, dieses Paket legt nur fest, wessen
//! Unterschrift zählt.

mod connection;
mod list;
mod requests;
mod watch;

pub use connection::{
    Connection, Contact, SwitchTimes, choose_connection, temporary_server_should_run,
};
pub use list::{
    ConfirmationCheck, Handling, ListComparison, ListRejected, MainServer, PublicKey, Role,
    RoleChangeError, ServerList, SignedServerList, Term, compare_lists,
};
pub use requests::{
    CheckNumber, RequestRejected, RequestState, SecondServerRequest, SecondServerRequests,
};
pub use watch::ServerWatch;

#[cfg(test)]
mod tests;

#[cfg(kani)]
mod proofs;
