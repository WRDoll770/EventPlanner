//! Suche im lokalen Netz: Geräte finden und am Schlüssel wiedererkennen.
//!
//! Die Meldung im Netz ist nur ein Hinweis, denn jeder kann sie fälschen. Erst
//! [`check_device`] beweist, dass unter einer Adresse wirklich das Gerät mit
//! der gesuchten Kennung antwortet. [`Follower`] übernimmt nur so geprüfte
//! Adressen.
//!
//! Das ist ein Versuch. Ergebnisse und Grenzen stehen in
//! `docs/versuche/netzsuche.md`.

mod follow;
mod handshake;
mod identity;
mod mdns;

pub use follow::{Change, Follower};
pub use handshake::{CheckError, KeyServer, check_device};
pub use identity::{Identity, IdentityError};
pub use mdns::{Announcer, Browser, SearchError, Sighting};
