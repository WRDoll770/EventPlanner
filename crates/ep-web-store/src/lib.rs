//! Speichert Änderungen und Entscheidungen dieses Geräts.
//!
//! Im Browser liegen sie in seiner Datenbank (IndexedDB), und alle Tabs
//! derselben Website teilen sie sich. In der Desktop-App speichert die App in
//! ihrer eigenen Datei. Gespeichert werden nur Einträge, der Stand ergibt sich
//! daraus mit [`ep_core::ConflictView`].

pub mod app;
mod database;
mod error;
mod local;
mod model;
mod outgoing;
mod saving;
mod store;
mod sync;
mod uploads;

pub use app::is_desktop_app;

/// Was ein Browser am temporären Server bekommt.
pub mod lan {
    pub use ep_json::{
        LAN_API, LAN_MARKER, LanAnswer, LanFixture, LanPacking, LanProject, LanProjects, LanState,
        LanTask,
    };
}

pub use ep_json::{Absence, Account, RightsByProject, Snapshot, read_codes};
pub use error::StoreError;
pub use local::LocalStore;
pub use model::{Model, ModelStore, Placement, Sending, Start};
pub use outgoing::{OutgoingFile, OutgoingMessage, OutgoingStore};
pub use store::{WebStore, local_time, new_id, random_bytes};
pub use sync::{Identity, SyncError};
pub use uploads::{FileGoal, WaitingFile, WaitingFileStore, WaitingState};
