//! Abgleich zwischen Geräten und Hauptserver.
//!
//! Ohne die Funktion `client` enthält das Paket nur das Protokoll: Schlüssel,
//! Unterschriften und Nachrichten. Damit arbeitet auch der Server. Mit `client`
//! kommt die Seite des Geräts dazu, siehe [`SyncClient`](client::SyncClient). `peer`
//! ist das Protokoll zwischen den beiden Hauptservern, [`temp_share`] das für den
//! Tempshare, [`join`] das für den Beitritt zum temporären Server und
//! [`lan`] das für den Abgleich mit ihm.
//!
//! Den Ablauf beschreibt `docs/ABGLEICH.md`.

pub mod app_update;
#[cfg(feature = "client")]
pub mod client;
mod device_pass;
mod encoding;
#[cfg(feature = "frames")]
pub mod frame;
mod hex;
pub mod join;
mod key;
pub mod lan;
#[cfg(feature = "client")]
pub mod lan_cipher;
mod lan_files;
#[cfg(feature = "client")]
pub mod lan_transfer;
mod message;
mod message_keys;
#[cfg(feature = "peer")]
pub mod peer;
mod receipt;
mod retry;
mod server_list;
mod servers;
pub mod temp_share;

pub use device_pass::{DeviceCard, PassError, PassRequest, SignedPass};
pub use key::{BadSignature, PublicKey, SecretKey};
pub use lan_files::{
    ContentKey, DeviceProof, FileListRequest, KnownFileList, LanAccessError, NewFileList,
    ProjectFileList, Revision, SignedLanAccess, Stock, StockReport, StockRequest, StockedContent,
};
pub use message::{
    ClientMessage, DataState, Fault, Hello, LastKnown, Proof, SUPPORTED_VERSIONS, ServerMessage,
    Unreadable, Welcome, choose_version, hidden_bookings_from_json, hidden_bookings_to_json,
    limits,
};
pub use message_keys::{
    KeyList, KeyListError, KeyRequest, KnownList, ListedDevice, SealingKey, SignedKeyList,
};
pub use receipt::{
    EntryDigest, Handshake, Receipt, RefusalReceipt, SignedEntry, Standing, Withheld,
};
pub use retry::Retry;
pub use server_list::{accept_lists, forgotten_lists};
pub use servers::{
    Distrust, KnownServers, ServerChoice, is_same_address, lists_from_json, lists_to_json,
};
