//! Welcher Stand der Oberfläche und des Servers läuft, für Fehlerberichte.

use ep_version::Version;
use ep_web_store::is_desktop_app;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    api,
    copy_row::copy_and_tell,
    route::Route,
    session::{Connection, use_session},
    state::app_state,
};

/// Was über die Version des Servers bekannt ist.
#[derive(Clone, Debug, PartialEq, Eq)]
enum ServerVersion {
    /// Ohne Verbindung oder ohne verständliche Antwort.
    Unknown,
    Loading,
    Known(Version),
}

impl ServerVersion {
    /// `answer` ist die Antwort aus der laufenden Verbindung, `None`, solange sie
    /// noch fehlt. Eine ältere Antwort zählt ohne Verbindung nicht mehr.
    fn of(connection: Connection, answer: Option<Option<Version>>) -> Self {
        match (connection, answer) {
            (Connection::Online, None) => Self::Loading,
            (Connection::Online, Some(Some(version))) => Self::Known(version),
            _ => Self::Unknown,
        }
    }

    fn text(&self) -> String {
        match self {
            Self::Unknown => "Gerade nicht bekannt".to_owned(),
            Self::Loading => "Wird geladen …".to_owned(),
            Self::Known(version) => version.to_string(),
        }
    }
}

const fn own_name(is_desktop_app: bool) -> &'static str {
    if is_desktop_app {
        "Diese App"
    } else {
        "Diese Website"
    }
}

fn for_report(own_name: &str, own: &Version, server: &ServerVersion) -> String {
    let server = match server {
        ServerVersion::Known(version) => version.to_string(),
        ServerVersion::Unknown | ServerVersion::Loading => "nicht bekannt".to_owned(),
    };
    format!("{own_name}: {own}\nVerbundener Server: {server}")
}

/// Die eigene Version, unten in der Seitenleiste.
#[component]
pub fn VersionLink(route: RwSignal<Route>) -> impl IntoView {
    view! {
        <a
            class="version-link"
            href=Route::Version.to_string()
            aria-current=move || (route.get() == Route::Version).then_some("page")
        >
            {format!("Version {}", Version::of_this_build())}
        </a>
    }
}

#[component]
pub fn VersionPage() -> impl IntoView {
    document().set_title("Version, Event Planner");
    let state = app_state();
    let connection = use_session().connection;
    let answer = RwSignal::new(None::<Option<Version>>);
    let attempt = StoredValue::new(0);
    // Nach jedem Verbinden neu, denn der Server kann inzwischen ein anderer Stand
    // sein.
    Effect::new(move |_| {
        answer.set(None);
        attempt.update_value(|attempt| *attempt += 1);
        let this = attempt.get_value();
        if connection.get() == Connection::Online {
            spawn_local(async move {
                let version = api::version().await.ok();
                // Die Seite kann inzwischen zu sein oder neu verbunden haben.
                if attempt.try_get_value() == Some(this) {
                    answer.set(Some(version));
                }
            });
        }
    });
    let server = Memo::new(move |_| ServerVersion::of(connection.get(), answer.get()));
    let own_name = own_name(is_desktop_app());
    let own = Version::of_this_build();
    let shown = own.to_string();
    let on_copy = move |_| {
        let text = server.with_untracked(|server| for_report(own_name, &own, server));
        copy_and_tell(state, "Versionen", text);
    };
    view! {
        <h1>"Version"</h1>
        <p>"Meldest du einen Fehler, schick diese Angaben mit."</p>
        <dl class="facts">
            <div>
                <dt>{own_name}</dt>
                <dd>{shown}</dd>
            </div>
            <div>
                <dt>"Verbundener Server"</dt>
                <dd>{move || server.with(ServerVersion::text)}</dd>
            </div>
        </dl>
        <div>
            <button class="button" on:click=on_copy>"Beides kopieren"</button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn version(commit: Option<&str>) -> Version {
        Version {
            number: "0.1.0".to_owned(),
            commit: commit.map(str::to_owned),
        }
    }

    #[test]
    fn server_version_needs_a_connection() {
        let known = Some(Some(version(Some("1a2b3c4"))));
        for connection in [
            Connection::NoServer,
            Connection::Connecting,
            Connection::Offline,
            Connection::Expired,
            Connection::OtherServer,
            Connection::Failing,
        ] {
            for answer in [None, Some(None), known.clone()] {
                let server = ServerVersion::of(connection, answer);
                assert_eq!(server.text(), "Gerade nicht bekannt", "{connection:?}");
            }
        }
        let text = |answer| ServerVersion::of(Connection::Online, answer).text();
        assert_eq!(text(None), "Wird geladen …");
        assert_eq!(text(known), "0.1.0 (1a2b3c4)");
        assert_eq!(text(Some(Some(version(None)))), "0.1.0 (Commit unbekannt)");
        // Zum Beispiel ein älterer Server, der die Anfrage noch nicht kennt.
        assert_eq!(text(Some(None)), "Gerade nicht bekannt");
    }

    #[test]
    fn report_keeps_both_versions_apart() {
        let own = version(Some("1a2b3c4"));
        assert_eq!(
            for_report(own_name(true), &own, &ServerVersion::Unknown),
            "Diese App: 0.1.0 (1a2b3c4)\nVerbundener Server: nicht bekannt"
        );
        let server = ServerVersion::Known(version(Some("5d6e7f8")));
        assert_eq!(
            for_report(own_name(false), &own, &server),
            "Diese Website: 0.1.0 (1a2b3c4)\nVerbundener Server: 0.1.0 (5d6e7f8)"
        );
    }
}
