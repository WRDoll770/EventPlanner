//! Welcher Stand des Servers läuft, für Fehlerberichte.

use axum::{Json, http::Method};
use ep_version::Version;
use serde::Serialize;

use crate::{auth::SignedIn, server::Endpoint};

pub const PATH: &str = "/api/version";

pub fn endpoint() -> Endpoint {
    Endpoint::new(Method::GET, PATH, show)
}

#[derive(Serialize)]
struct Answer {
    version: String,
    /// Fehlt der Commit, war er beim Bauen nicht bekannt.
    commit: Option<String>,
}

/// Nur für Angemeldete. Sonst erführe jeder von außen, welche Fehler in diesem
/// Stand noch stecken.
async fn show(_: SignedIn) -> Json<Answer> {
    let Version { number, commit } = Version::of_this_build();
    Json(Answer {
        version: number,
        commit,
    })
}
