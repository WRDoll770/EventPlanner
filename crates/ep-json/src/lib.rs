//! Änderungen und Entscheidungen als JSON.
//!
//! So speichert sie die Website im Browser, und so tauschen Oberfläche und
//! Desktop-App sie aus.

mod entry;
mod write;

pub use entry::{
    DecisionEntry, Entry, ServerReceipt, SyncState, decode, decode_decision, encode,
    encode_decision,
};
pub use write::{Answer, WriteRequest};
