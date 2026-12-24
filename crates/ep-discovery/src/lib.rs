//! Suche im lokalen Netz: Geräte finden und am Schlüssel wiedererkennen.
//!
//! Die Meldung im Netz ist nur ein Hinweis, denn jeder kann sie fälschen. Erst
//! [`check_device`] beweist, dass unter einer Adresse wirklich das Gerät mit
//! der gesuchten Kennung antwortet. [`Follower`] übernimmt nur so geprüfte
//! Adressen.
//!
//! Über [`join`] verbindet sich ein Gerät dauerhaft mit dem temporären Server, den
//! auf dem PC ein [`Host`] vertritt. Wer herein darf, entscheidet der lokale Admin
//! am [`JoinDesk`].
//!
//! Ergebnisse und Grenzen der Suche stehen in `docs/versuche/netzsuche.md`, der
//! Ablauf des Beitritts in `docs/TEMPORAERER-SERVER.md`.

mod desk;
mod follow;
mod guest;
mod handshake;
mod host;
mod identity;
mod join;
mod link;
mod mdns;
mod share;

pub use desk::{Changes, JoinDesk, JoiningDevice};
pub use follow::{Change, Follower};
pub use guest::{Guest, GuestStream, Permit};
pub use handshake::{CheckError, KeyServer, check_device};
pub use host::Host;
pub use identity::{Identity, IdentityError};
pub use join::{
    Errand, JoinFailed, Joined, PcStream, join, join_for_files, join_neighbour, join_to_share,
};
pub use mdns::{Announcer, Browser, SearchError, Sighting};
pub use share::{accept_recipient, recipient_config};
