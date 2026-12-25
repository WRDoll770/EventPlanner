//! Dauerhafter Speicher für Server und Desktop-Apps.
//!
//! [`Store`] speichert von Projekten nur Änderungen. Den Stand berechnet `ep-core`
//! daraus. Konten und Sitzungen liegen in eigenen Tabellen. Sie verlassen den
//! Server nur als [`ServerCopy`] für den zweiten Hauptserver. [`FileStore`] speichert die Inhalte von Dateien, jeden nur
//! einmal.

mod accounts;
mod app_passwords;
mod calendar_links;
mod chat_state;
mod check;
mod content_hash;
mod encoding;
mod error;
mod file_access;
mod file_error;
mod file_links;
mod file_shares;
mod files;
mod hidden_bookings;
mod interim;
mod lan_files;
mod local_address;
mod message_keys;
mod new_contents;
mod oidc_settings;
mod pool;
mod project_access;
mod project_access_log;
mod push;
mod refusals;
mod schema;
mod sealed_contents;
mod server_copy;
mod server_list;
mod snapshot;
mod store;
mod sync;
mod temp_server;
mod uploaded_contents;
mod user_management;
mod write;

pub use accounts::{
    LocalLogin, LoginSource, OidcCheck, OidcLogin, RefreshToken, SessionOwner, TokenHash,
};
pub use app_passwords::{AppPassword, AppPasswordOwner};
pub use content_hash::{ContentHash, HashingReader, ParseContentHashError};
pub use error::StoreError;
pub use file_access::FileAccess;
pub use file_error::FileStoreError;
pub use file_links::{FileLink, LinkLock, RevokeError};
pub use file_shares::{FileVersions, ShareError};
pub use files::{Cleanup, FileLimits, FileStore, KeepAll, StoredFile, Upload};
pub use interim::{InterimAccounts, StartedSession};
pub use lan_files::{LanFilesReport, LanSecret};
pub use message_keys::{Envelope, MessageKey, SealedFiles, SealedMessage};
pub use oidc_settings::{OidcSettings, OidcTrial, SavedOidcSettings};
pub use project_access::{ProjectAccessError, ProjectAccessOverview, ProjectMember, ProjectRole};
pub use project_access_log::{
    AccessChange, ChangedAccess, LoggedEntry, LoggedMember, LoggedPerson, LoggedRole,
};
pub use push::PushState;
pub use sealed_contents::SealedContent;
pub use server_copy::{Cell, ServerCopy, TableCopy};
pub use snapshot::{needs_migration, snapshot};
pub use store::{Delivery, Store};
pub use sync::{Foreign, MainServer, SignedPlace, Snapshot, WithheldPlace};
pub use temp_server::{AppDevice, ChosenPc, NotChosen};
pub use user_management::{AccountOverview, NamedAccount, PermissionChange};
