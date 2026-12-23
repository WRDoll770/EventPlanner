//! Änderungen und Entscheidungen als JSON, und der Stand, der sich daraus ergibt.
//!
//! So speichert sie die Website im Browser, und so tauschen Oberfläche und
//! Desktop-App sie aus.

mod connection;
mod entry;
mod snapshot;
mod write;

pub use connection::{AvailableUpdate, Link, Overview, Place, ServerAnswer, ServerRequest};
pub use entry::{
    DecisionEntry, Entry, ServerReceipt, SyncState, decode, decode_decision, encode,
    encode_decision,
};
pub use snapshot::{Absence, Account, Snapshot};
pub use write::{Answer, DecideRequest, WriteRequest};
