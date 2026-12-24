//! Änderungen und Entscheidungen als JSON, und der Stand, der sich daraus ergibt.
//!
//! So speichert sie die Website im Browser, und so tauschen Oberfläche und
//! Desktop-App sie aus.

mod connection;
mod entry;
mod handed;
mod lan_website;
mod offline;
mod received;
mod rights;
mod snapshot;
mod temp_server;
mod write;

pub use connection::{AvailableUpdate, Link, Overview, Place, ServerAnswer, ServerRequest};
pub use entry::{
    DecisionEntry, Entry, ServerReceipt, SyncState, decode, decode_decision, encode,
    encode_decision,
};
pub use handed::{HandedFile, HandedFiles, HandedState};
pub use lan_website::{
    LAN_API, LAN_MARKER, LanAnswer, LanFixture, LanPacking, LanProject, LanProjects, LanState,
    LanTask,
};
pub use offline::{OfflineFile, OfflineFiles, OfflineState};
pub use received::{
    ReceiveAnswer, ReceiveRequest, Received, ReceivedAction, ReceivedFile, ReceivedState,
};
pub use rights::{RightsByProject, read_codes};
pub use snapshot::{Absence, Account, Snapshot};
pub use temp_server::{
    BridgeState, BrowserWay, CarriedShare, CarriedShares, DeviceDecision, LanWebsite, LocalBrowser,
    LocalDevice, LocalDeviceState, TempServer, TempServerState,
};
pub use write::{Answer, DecideRequest, WriteRequest};
