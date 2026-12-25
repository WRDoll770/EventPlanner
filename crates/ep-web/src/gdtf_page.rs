//! Die gemeinsame Ablage für GDTF-Dateien: suchen, hochladen und herunterladen.

use ep_core::{Area, GdtfFile, GdtfFixture, GdtfMode, History, Id, Permission, ProjectFiles};
use leptos::prelude::*;

use crate::{
    files::{
        Download, DownloadHint, DownloadSource, Picker, UploadList, can_load_gdtf, transfer_hint,
    },
    format::{count, file_size},
    labels::{person_name, time_text},
    rights::{RightsHint, may},
    session::{Connection, use_session},
    state::{Data, Deletion, Dialog, app_state},
};

/// Warum das Hoch- und Herunterladen gerade nicht geht.
fn obstacle(connection: Connection, is_provisional: bool) -> Option<&'static str> {
    match connection {
        Connection::Online if is_provisional => Some(
            "Hochladen geht erst wieder, wenn Server 1 zurück ist. Suchen und Herunterladen \
             gehen weiter.",
        ),
        Connection::Online => None,
        Connection::NoServer => {
            Some("Die Ablage liegt auf dem Server, und hier gibt es keinen. Melde dich dafür an.")
        }
        Connection::Connecting => Some(
            "Die Verbindung zum Server wird gerade aufgebaut. Danach gehen Hoch- und \
             Herunterladen.",
        ),
        Connection::Offline => Some(
            "Du bist offline. Hoch- und Herunterladen gehen erst wieder mit Verbindung zum \
             Server. Suchen kannst du weiter.",
        ),
        Connection::Expired => Some("Zum Hoch- und Herunterladen musst du dich neu anmelden."),
        Connection::OtherServer | Connection::Failing => Some(
            "Hoch- und Herunterladen gehen gerade nicht, weil der Abgleich mit dem Server \
             gestört ist. Oben steht, woran es liegt.",
        ),
    }
}

/// Was gilt, solange neue Dateien über den temporären Server gehen.
const OVER_PC: &str = "Der Hauptserver ist gerade nicht erreichbar. Neue Dateien gehen trotzdem \
                       über den temporären Server. Ältere lassen sich erst wieder herunterladen, \
                       wenn der Hauptserver zurück ist.";

/// Kommen alle Wörter in Hersteller, Name oder einem DMX-Modus vor?
fn matches(fixture: &GdtfFixture, query: &str) -> bool {
    let details = &fixture.newest().details;
    let mut text = details.title().to_lowercase();
    for mode in &details.modes {
        text.push('\n');
        text.push_str(&mode.name.to_lowercase());
    }
    let mut words = query.split_whitespace().map(str::to_lowercase);
    words.all(|word| text.contains(&word))
}

pub fn mode_text(mode: &GdtfMode) -> String {
    let name = if mode.name.is_empty() {
        "Ohne Namen"
    } else {
        &mode.name
    };
    match mode.channels {
        Some(channels) => {
            let channels = count(channels.into(), "Kanal", "Kanäle");
            format!("{name}, {channels}")
        }
        None => format!("{name}, Kanalzahl unbekannt"),
    }
}

/// Der Hersteller schreibt dazu, was neu ist. Manche lassen es weg.
fn version_name(file: &GdtfFile) -> String {
    match file.details.revision.as_str() {
        "" => "Fassung ohne Beschreibung".to_owned(),
        revision => revision.to_owned(),
    }
}

#[component]
pub fn GdtfPage() -> impl IntoView {
    let state = app_state();
    let session = use_session();
    document().set_title("GDTF, Event Planner");
    let query = RwSignal::new(String::new());
    let fixtures = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => GdtfFixture::all(&snapshot.current),
            _ => Vec::new(),
        })
    });
    let is_empty = Memo::new(move |_| fixtures.read().is_empty());
    let found = Memo::new(move |_| -> Vec<GdtfFixture> {
        let (fixtures, query) = (fixtures.read(), query.read());
        let found = fixtures.iter().filter(|fixture| matches(fixture, &query));
        found.cloned().collect()
    });
    let (may_read, may_write) = (may(Permission::ReadGdtf), may(Permission::WriteGdtf));
    // Ordner gibt es hier keine.
    let no_files = Memo::new(|_| ProjectFiles::from_history(&History::default(), Id::from_u128(0)));
    view! {
        <div class="head">
            <h1>"GDTF"</h1>
            <Show when=move || may_write.get()>
                <Picker
                    is_disabled=Signal::derive(move || {
                        !session.can_send(0) && !session.sends_gdtf_to_pc(0)
                    })
                    on_files=move |chosen| state.uploads.add_gdtf(state, session, chosen)
                />
            </Show>
        </div>
        <RightsHint area=Area::Gdtf />
        <DownloadHint project=None read=Permission::ReadGdtf />
        <p role="status" class="soft">
            {move || {
                if session.sends_gdtf_to_pc(0) {
                    Some(OVER_PC.to_owned())
                } else {
                    transfer_hint(session, obstacle)
                }
            }}
        </p>
        <UploadList project=None files=no_files />
        <Show
            when=move || !is_empty.get()
            fallback=move || {
                may_read
                    .get()
                    .then(|| {
                        view! {
                            <div class="empty">
                                <h2>"Noch keine Datei"</h2>
                                <p>
                                    "Hier liegen die GDTF-Dateien für alle: Beschreibungen von Scheinwerfern und anderen Geräten für Pulte und Planungsprogramme."
                                </p>
                            </div>
                        }
                    })
            }
        >
            <input
                type="search"
                placeholder="Hersteller, Gerät oder Modus suchen"
                aria-label="GDTF-Dateien durchsuchen"
                bind:value=query
            />
            <Show when=move || found.read().is_empty()>
                <p class="empty">"Kein Gerät passt dazu."</p>
            </Show>
            <ul class="fixtures" aria-label="Geräte">
                // Bleibt ein Gerät gleich, bleibt auch offen, was dort aufgeklappt ist.
                <For
                    each=move || found.get()
                    key=|fixture| {
                        let versions = fixture.versions().iter();
                        versions.map(|file| (file.id, file.added)).collect::<Vec<_>>()
                    }
                    let:fixture
                >
                    <Fixture fixture />
                </For>
            </ul>
        </Show>
    }
}

#[component]
fn Fixture(fixture: GdtfFixture) -> impl IntoView {
    let details = fixture.newest().details.clone();
    let title = details.title();
    let modes = details.modes.iter().map(mode_text);
    let modes = modes.map(|mode| view! { <li>{mode}</li> }).collect_view();
    let mode_count = count(details.modes.len() as i64, "DMX-Modus", "DMX-Modi");
    let older = &fixture.versions()[1..];
    let row = |file: &GdtfFile, is_newest| {
        let file = file.clone();
        view! { <VersionRow file is_newest /> }
    };
    let older_rows = older.iter().map(|file| row(file, false)).collect_view();
    let older_count = count(older.len() as i64, "ältere Fassung", "ältere Fassungen");
    view! {
        <li>
            <h2>{title.clone()}</h2>
            {if details.modes.is_empty() {
                view! { <p class="soft">"Keine DMX-Modi angegeben"</p> }.into_any()
            } else {
                view! {
                    <details>
                        <summary>{mode_count}</summary>
                        <ul class="modes">{modes}</ul>
                    </details>
                }
                    .into_any()
            }}
            <ul class="rows" aria-label=format!("Neueste Fassung von {title}")>
                {row(fixture.newest(), !older.is_empty())}
            </ul>
            {(!older.is_empty())
                .then(|| {
                    view! {
                        <details>
                            <summary>{older_count}</summary>
                            <ul class="rows" aria-label=format!("Ältere Fassungen von {title}")>
                                {older_rows}
                            </ul>
                        </details>
                    }
                })}
        </li>
    }
}

#[component]
fn VersionRow(
    file: GdtfFile,
    /// Gibt es daneben noch ältere?
    is_newest: bool,
) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let object = GdtfFile::object(file.content);
    let name = version_name(&file);
    let full_name = format!("{}, {name}", file.details.title());
    let bytes = file.content.size;
    let size = file_size(bytes);
    let (author, added) = (file.author, time_text(file.added.time()));
    let added = move || format!("{added}, {}", person_name(&state.account.read(), author));
    let is_ready = can_load_gdtf(file.content);
    let (may_delete, may_download) = (may(Permission::DeleteGdtf), may(Permission::DownloadFiles));
    let download_name = file.download_name().as_str().to_owned();
    let delete_label = format!("Löschen: {full_name}");
    view! {
        <li class="row entry">
            <div class="row-text">
                <b>{name}</b>
                <span>{size}</span>
                <span>{added}</span>
                {is_newest.then(|| view! { <span class="badge calm">"Neueste Fassung"</span> })}
                <Show when=move || session.can_load(bytes) && may_download.get() && !is_ready.get()>
                    <span>"Herunterladen geht, sobald der Server die Datei geprüft hat."</span>
                </Show>
                {move || session.too_large(bytes).map(|reason| view! { <span>{reason}</span> })}
            </div>
            <div class="row-actions">
                <Download
                    source=DownloadSource::File(object, None)
                    name=download_name
                    label=full_name
                    is_ready
                />
                <Show when=move || may_delete.get()>
                    <button
                        type="button"
                        class="button"
                        aria-label=delete_label.clone()
                        on:click={
                            let file = file.clone();
                            move |_| {
                                let deletion = Deletion::Gdtf(file.clone());
                                state.dialog.set(Some(Dialog::Delete(deletion)));
                            }
                        }
                    >
                        "Löschen"
                    </button>
                </Show>
            </div>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Change, FileContent, GdtfDetails, WallTime};

    use super::*;

    fn mode(name: &str, channels: Option<u32>) -> GdtfMode {
        GdtfMode {
            name: name.to_owned(),
            channels,
        }
    }

    fn fixture() -> GdtfFixture {
        let modes = [mode("Basic", Some(1)), mode("Extended", None)];
        let details = GdtfDetails::new("", "Beispiel", "Spot 1", "", modes).unwrap();
        let content = FileContent {
            hash: [1; 32],
            size: 5,
        };
        let mut history = History::default();
        let action = GdtfFile::add(&history, content, &details).remove(0);
        let (me, now) = (Id::from_u128(7), WallTime::from_unix_millis(1));
        let object = GdtfFile::object(content);
        let change = history.next_change(Id::from_u128(9), now, me, me, object, action);
        history.insert(Change {
            content: change.unwrap(),
            signature: None,
        });
        GdtfFixture::all(&history).remove(0)
    }

    #[test]
    fn search_looks_at_maker_device_and_modes() {
        let fixture = fixture();
        for query in ["", "BEISPIEL", "spot beisp", "extended", "1 basic"] {
            assert!(matches(&fixture, query), "{query}");
        }
        for query in ["wash", "spot wash", "basicextended"] {
            assert!(!matches(&fixture, query), "{query}");
        }
    }

    #[test]
    fn missing_details_are_named() {
        assert_eq!(mode_text(&mode("Basic", Some(1))), "Basic, 1 Kanal");
        assert_eq!(mode_text(&mode("Basic", Some(16))), "Basic, 16 Kanäle");
        assert_eq!(
            mode_text(&mode("", None)),
            "Ohne Namen, Kanalzahl unbekannt"
        );
        assert_eq!(
            version_name(fixture().newest()),
            "Fassung ohne Beschreibung"
        );
    }
}
