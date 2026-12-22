//! Änderungen als JSON.
//!
//! So speichert sie die Website im Browser, und so tauschen Oberfläche und
//! Desktop-App sie aus.

mod entry;
mod write;

pub use entry::{Entry, decode, encode};
pub use write::{Answer, WriteRequest};
