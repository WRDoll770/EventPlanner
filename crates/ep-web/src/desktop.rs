//! Verbindet die Seite mit dem Abgleich der Desktop-App.
//!
//! Dort gleicht nicht die Seite ab, sondern die App. Sie meldet nur, was sich
//! getan hat.

use std::time::Duration;

use ep_core::Project;
use ep_web_store::{
    app::{self, Link, Overview, Place},
    read_codes,
};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::sleep,
    session::{Connection, Session},
    state::AppState,
};

/// So lange wartet die Seite, wenn die App einen Fehler meldet.
const RETRY: Duration = Duration::from_secs(5);

/// Hält Verbindung und Daten aktuell, solange dieses Konto angemeldet ist.
pub fn watch(state: AppState, session: Session) {
    spawn_local(async move {
        let (mut seen, mut known_data) = (0, None);
        loop {
            match app::overview(seen).await {
                Ok(Overview {
                    version,
                    data,
                    place,
                }) => {
                    if !show(&place, session) {
                        return;
                    }
                    if known_data.replace(data) != Some(data) {
                        state.reload().await;
                    }
                    seen = version;
                }
                Err(error) => {
                    session.connection.set(Connection::Failing);
                    session.problem.set(Some(error.to_string()));
                    sleep(RETRY).await;
                }
            }
        }
    });
}

/// `false`, wenn die App inzwischen mit einem anderen Konto arbeitet. Dann lädt
/// die Seite gleich neu.
fn show(place: &Place, session: Session) -> bool {
    let Place::SignedIn {
        server,
        servers,
        is_provisional,
        on_second,
        id,
        is_admin,
        permissions,
        projects,
        link,
        problem,
        temp_server,
        ..
    } = place
    else {
        return false;
    };
    if session.account_id().map(|id| id.to_string()).as_ref() != Some(id) {
        return false;
    }
    session.server.set(server.clone());
    session.set_rights(*is_admin, read_codes(permissions), projects);
    session.servers.set(servers.clone());
    session.is_provisional.set(*is_provisional);
    let on_second = on_second.iter().filter_map(|id| id.parse().ok());
    session.on_second.set(on_second.collect());
    session.problem.set(problem.clone());
    // Sonst sähe die Liste der Uploads bei jeder Meldung neu nach.
    if session.file_limit.get_untracked() != temp_server.file_limit {
        session.file_limit.set(temp_server.file_limit);
    }
    session.temp_server.set((**temp_server).clone());
    session.connection.set(match link {
        Link::Connecting => Connection::Connecting,
        Link::Online => Connection::Online,
        Link::Offline => Connection::Offline,
        Link::Expired => Connection::Expired,
        Link::OtherServer => Connection::OtherServer,
        Link::Failing => Connection::Failing,
    });
    true
}

/// Projekte, die ohne Server auf diesem Rechner entstanden sind.
pub async fn local_projects() -> Vec<Project> {
    // Klappt es nicht, fehlt nur das Angebot, sie zu übernehmen.
    app::load_local()
        .await
        .map(|snapshot| Project::all(&snapshot.current))
        .unwrap_or_default()
}
