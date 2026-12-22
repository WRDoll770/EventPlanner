//! Abgleich zwischen Geräten und Hauptserver.
//!
//! Ohne die Funktion `client` enthält das Paket nur das Protokoll: Schlüssel,
//! Unterschriften und Nachrichten. Damit arbeitet auch der Server. Mit `client`
//! kommt die Seite des Geräts dazu, siehe [`SyncClient`](client::SyncClient).
//!
//! Den Ablauf beschreibt `docs/ABGLEICH.md`.

#[cfg(feature = "client")]
pub mod client;
mod encoding;
mod hex;
mod key;
mod message;
mod receipt;
mod retry;

pub use key::{BadSignature, PublicKey, SecretKey};
pub use message::{
    ClientMessage, Fault, Hello, LastKnown, Proof, SUPPORTED_VERSIONS, ServerMessage, Welcome,
    choose_version, limits,
};
pub use receipt::{EntryDigest, Handshake, Receipt, RefusalReceipt, SignedEntry, Standing};
pub use retry::Retry;
