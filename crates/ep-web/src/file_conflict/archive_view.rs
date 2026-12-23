//! Zeigt, worin sich zwei Archive unterscheiden, und öffnet einzelne Einträge.
//!
//! Alles Entpackte liegt nur im Arbeitsspeicher und verschwindet mit der Ansicht.

use std::sync::Arc;

use ep_compare::{Archive, ArchiveEntry, ArchiveError, EntryChange, EntryKind};
use ep_core::FileName;
use ep_web_store::{app, is_desktop_app};
use futures_util::future::abortable;
use js_sys::Uint8Array;
use leptos::{html, prelude::*, task::spawn_local};

use super::contents::{Content, ContentsView, SideLabels, Sides};
use crate::{
    browser::{blob, breather, download_blob},
    format::{count, file_size},
    state::{AppState, app_state},
};

/// So viele Einträge kommen auf einmal auf die Seite.
const STEP: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Change {
    Same,
    Changed,
    OnlyLeft,
    OnlyRight,
}

impl Change {
    const fn label(self) -> &'static str {
        match self {
            Self::Same => "Gleich",
            Self::Changed => "Geändert",
            Self::OnlyLeft => "Nur links",
            Self::OnlyRight => "Nur rechts",
        }
    }
}

/// Ein Pfad aus den beiden Archiven.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Row {
    path: String,
    change: Change,
    /// Zum Beispiel „1,2 KB“ oder „Ordner“.
    note: String,
    /// Der wievielte Eintrag es links und rechts ist.
    indexes: [Option<usize>; 2],
    /// Ordner und Verknüpfungen haben keinen Inhalt zum Ansehen.
    is_file: bool,
}

impl From<EntryChange<'_>> for Row {
    fn from(change: EntryChange<'_>) -> Self {
        let (change, old, new) = match change {
            EntryChange::Same { old, new } => (Change::Same, Some(old), Some(new)),
            EntryChange::Changed { old, new } => (Change::Changed, Some(old), Some(new)),
            EntryChange::Removed(old) => (Change::OnlyLeft, Some(old), None),
            EntryChange::Added(new) => (Change::OnlyRight, None, Some(new)),
        };
        let entries = [old, new];
        let mut notes: Vec<_> = entries.into_iter().flatten().map(entry_note).collect();
        notes.dedup();
        Self {
            path: (entries.into_iter().flatten())
                .map(|entry| entry.path.clone())
                .next()
                .unwrap_or_default(),
            change,
            note: match &notes[..] {
                [left, right] => format!("links {left}, rechts {right}"),
                notes => notes.concat(),
            },
            indexes: entries.map(|entry| entry.map(|entry| entry.index)),
            is_file: (entries.into_iter().flatten()).all(|entry| entry.kind == EntryKind::File),
        }
    }
}

fn entry_note(entry: &ArchiveEntry) -> String {
    match entry.kind {
        EntryKind::File => file_size(entry.claimed_size),
        EntryKind::Folder => "Ordner".to_owned(),
        EntryKind::Link => "Verknüpfung".to_owned(),
    }
}

/// Der Name, unter dem ein Eintrag bei den Downloads landet. Der Pfad kommt aus dem
/// Archiv und kann alles enthalten.
fn entry_name(path: &str, addition: &str) -> String {
    FileName::with_addition(last_part(path), addition)
}

/// Der Name am Ende eines Pfads.
fn last_part(path: &str) -> &str {
    let name = path.rsplit(['/', '\\']).find(|part| !part.is_empty());
    name.unwrap_or("Datei")
}

type Archives = [Arc<Archive<'static>>; 2];

/// Arbeitet im Hintergrund, bis die Ansicht verschwindet.
fn work<T: Send + Sync + 'static>(
    task: impl Future<Output = Result<T, ArchiveError>> + 'static,
) -> RwSignal<Option<Result<Arc<T>, String>>> {
    let done = RwSignal::new(None);
    let (task, handle) = abortable(task);
    // Beim Schließen fällt damit auch alles schon Entpackte weg.
    on_cleanup(move || handle.abort());
    spawn_local(async move {
        if let Ok(result) = task.await {
            let result = result.map(Arc::new).map_err(|error| error.to_string());
            let _ = done.try_set(Some(result));
        }
    });
    done
}

#[component]
pub fn ArchiveView(
    old: Arc<Archive<'static>>,
    new: Arc<Archive<'static>>,
    sides: Arc<Sides>,
) -> impl IntoView {
    let archives: Archives = [old, new];
    let rows = {
        let [old, new] = archives.clone();
        work(async move {
            let changes = old.compare_in_steps(&new, breather()).await?;
            Ok(changes.into_iter().map(Row::from).collect::<Vec<_>>())
        })
    };
    let opened = RwSignal::new(None::<Row>);
    let shows_same = RwSignal::new(false);
    let limit = RwSignal::new(STEP);
    view! {
        <div class="archive" hidden=move || opened.read().is_some()>
            <SideLabels sides=sides.clone() />
            {move || match rows.get() {
                None => view! { <p role="status" class="soft">"Vergleicht die Archive …"</p> }.into_any(),
                Some(Err(text)) => {
                    view! {
                        <p role="alert" class="problem">
                            {text} " Lade die Fassungen herunter, um sie zu vergleichen."
                        </p>
                    }
                        .into_any()
                }
                Some(Ok(rows)) => {
                    view! { <RowList rows shows_same limit opened /> }.into_any()
                }
            }}
        </div>
        {move || {
            opened
                .get()
                .map(|row| {
                    let (archives, sides) = (archives.clone(), sides.clone());
                    view! { <OpenedEntry row archives sides opened /> }
                })
        }}
    }
}

#[component]
fn RowList(
    rows: Arc<Vec<Row>>,
    shows_same: RwSignal<bool>,
    limit: RwSignal<usize>,
    opened: RwSignal<Option<Row>>,
) -> impl IntoView {
    let same = rows.iter().filter(|row| row.change == Change::Same).count();
    let different = rows.len() - same;
    let summary = match different {
        0 => "In den Archiven steht dasselbe. Verschieden sind nur Angaben wie Zeit oder \
              Reihenfolge."
            .to_owned(),
        _ => {
            count(
                different as i64,
                "Eintrag ist verschieden",
                "Einträge sind verschieden",
            ) + "."
        }
    };
    let list = move || {
        let shown = (rows.iter()).filter(|row| shows_same.get() || row.change != Change::Same);
        let mut shown: Vec<_> = shown.take(limit.get() + 1).cloned().collect();
        let has_more = shown.len() > limit.get();
        shown.truncate(limit.get());
        let is_empty = shown.is_empty();
        let entries = shown
            .into_iter()
            .map(|row| row_view(row, opened))
            .collect_view();
        view! {
            {(!is_empty).then(|| view! { <ul class="rows" aria-label="Einträge im Archiv">{entries}</ul> })}
            {has_more
                .then(|| {
                    view! {
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| limit.update(|limit| *limit += STEP)
                        >
                            "Mehr zeigen"
                        </button>
                    }
                })}
        }
    };
    view! {
        <p>{summary}</p>
        {list}
        {(same > 0)
            .then(|| {
                let entries = count(same as i64, "gleichen Eintrag", "gleiche Einträge");
                view! {
                    <button
                        type="button"
                        class="button"
                        on:click=move |_| shows_same.update(|shows| *shows = !*shows)
                    >
                        {move || {
                            let action = if shows_same.get() { "ausblenden" } else { "zeigen" };
                            format!("{entries} {action}")
                        }}
                    </button>
                }
            })}
    }
}

fn row_view(row: Row, opened: RwSignal<Option<Row>>) -> impl IntoView {
    let is_calm = row.change == Change::Same;
    let text = view! {
        <span class="row-text">
            <b>{row.path.clone()}</b>
            <span>{row.note.clone()}</span>
        </span>
        <span class="badge" class:calm=is_calm>{row.change.label()}</span>
    };
    if row.is_file {
        let open = move |_| opened.set(Some(row.clone()));
        view! { <li><button type="button" class="row" on:click=open>{text}</button></li> }
            .into_any()
    } else {
        view! { <li class="row">{text}</li> }.into_any()
    }
}

#[component]
fn OpenedEntry(
    row: Row,
    archives: Archives,
    sides: Arc<Sides>,
    opened: RwSignal<Option<Row>>,
) -> impl IntoView {
    let contents = {
        let (archives, path) = (archives.clone(), row.path.clone());
        work(async move {
            let mut contents = [None, None];
            for ((archive, index), content) in archives.iter().zip(row.indexes).zip(&mut contents) {
                if let Some(index) = index {
                    let bytes = archive
                        .read_in_steps(&archive.entries()[index], breather())
                        .await?;
                    *content = Some(Arc::new(Content::inside(archive, last_part(&path), bytes)));
                }
            }
            Ok(contents)
        })
    };
    let title = NodeRef::<html::H3>::new();
    title.on_load(|title| {
        let _ = title.focus();
    });
    let downloads = (archives.into_iter().zip(row.indexes))
        .zip(["Links herunterladen", "Rechts herunterladen"])
        .zip(&sides.additions)
        .filter_map(|(((archive, index), label), addition)| {
            let (index, name) = (index?, entry_name(&row.path, addition));
            Some(view! { <EntryDownload archive index name label /> })
        })
        .collect_view();
    view! {
        <div class="archive">
            <button type="button" class="button" on:click=move |_| opened.set(None)>
                "Zurück zur Liste"
            </button>
            <h3 node_ref=title tabindex="-1">{row.path.clone()}</h3>
            <p class="soft">{format!("{}, {}", row.change.label(), row.note)}</p>
            <div class="version-actions">{downloads}</div>
            {move || match contents.get() {
                None => view! { <p role="status" class="soft">"Entpackt …"</p> }.into_any(),
                Some(Err(text)) => view! { <p role="alert" class="problem">{text}</p> }.into_any(),
                Some(Ok(contents)) => {
                    let [left, right] = (*contents).clone();
                    view! { <ContentsView left right sides=sides.clone() /> }.into_any()
                }
            }}
        </div>
    }
}

#[component]
fn EntryDownload(
    archive: Arc<Archive<'static>>,
    index: usize,
    name: String,
    label: &'static str,
) -> impl IntoView {
    let state = app_state();
    let is_saving = RwSignal::new(false);
    let save = move |_| {
        let (archive, name) = (archive.clone(), name.clone());
        is_saving.set(true);
        spawn_local(async move {
            let content = archive.read_in_steps(&archive.entries()[index], breather());
            let result = match content.await {
                Ok(content) => save_content(state, &name, &content).await,
                Err(error) => Err(error.to_string()),
            };
            if let Err(text) = result {
                state.alert.set(Some(text));
            }
            is_saving.try_set(false);
        });
    };
    view! {
        <button type="button" class="button" disabled=is_saving on:click=save>{label}</button>
    }
}

async fn save_content(state: AppState, name: &str, content: &[u8]) -> Result<(), String> {
    let bytes = Uint8Array::from(content);
    if is_desktop_app() {
        let saved = app::save_bytes(name, &bytes).await;
        let saved = saved.map_err(|error| error.to_string())?;
        state.notify(format!("„{saved}“ liegt jetzt bei deinen Downloads."));
        return Ok(());
    }
    // Nie als HTML oder Bild ausgeben, sonst könnte der Browser es öffnen.
    blob(&bytes.buffer(), "application/octet-stream")
        .and_then(|file| download_blob(name, &file))
        .map_err(|_| "Dein Browser konnte die Datei nicht speichern.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Archive mit nicht gepackten Einträgen, damit der Test kein Packprogramm braucht.
    fn archive(files: &[(&str, &str)]) -> Archive<'static> {
        let (mut content, mut directory) = (Vec::new(), Vec::new());
        for (path, text) in files {
            let mut shared = vec![20, 0, 0, 0, 0, 0, 0, 0, 0, 0];
            // Der Vergleich gleicher gepackter Daten achtet nicht auf die Prüfsumme.
            shared.extend(0u32.to_le_bytes());
            for _ in 0..2 {
                shared.extend(u32::try_from(text.len()).unwrap().to_le_bytes());
            }
            shared.extend(u16::try_from(path.len()).unwrap().to_le_bytes());
            shared.extend([0, 0]);
            directory.extend(b"PK\x01\x02\x14\0");
            directory.extend(&shared);
            directory.extend([0; 10]);
            directory.extend(u32::try_from(content.len()).unwrap().to_le_bytes());
            directory.extend(path.as_bytes());
            content.extend(b"PK\x03\x04");
            content.extend(shared);
            content.extend(path.as_bytes());
            content.extend(text.as_bytes());
        }
        let start = u32::try_from(content.len()).unwrap();
        let number = u16::try_from(files.len()).unwrap().to_le_bytes();
        content.extend(&directory);
        content.extend(b"PK\x05\x06\0\0\0\0");
        content.extend([number, number].concat());
        content.extend(u32::try_from(directory.len()).unwrap().to_le_bytes());
        content.extend(start.to_le_bytes());
        content.extend([0, 0]);
        Archive::open(content).unwrap()
    }

    #[test]
    fn rows_point_to_the_entries_on_both_sides() {
        let old = archive(&[("weg", "a"), ("a/", ""), ("gleich", "b")]);
        let new = archive(&[("gleich", "b"), ("a/", ""), ("neu", "abc")]);
        let rows: Vec<Row> = (old.compare(&new).unwrap().into_iter())
            .map(Row::from)
            .collect();
        let shown: Vec<_> = (rows.iter())
            .map(|row| {
                (
                    row.path.as_str(),
                    row.change,
                    row.note.as_str(),
                    row.indexes,
                )
            })
            .collect();
        assert_eq!(
            shown,
            [
                ("a/", Change::Same, "Ordner", [Some(1), Some(1)]),
                ("gleich", Change::Same, "1 Bytes", [Some(2), Some(0)]),
                ("neu", Change::OnlyRight, "3 Bytes", [None, Some(2)]),
                ("weg", Change::OnlyLeft, "1 Bytes", [Some(0), None]),
            ]
        );
        assert!(!rows[0].is_file && rows[1].is_file);
    }

    #[test]
    fn downloads_never_carry_a_path() {
        for (path, name) in [
            ("scene/Patch.xml", "Patch (Kim).xml"),
            ("../../etc/passwd", "passwd (Kim)"),
            ("C:\\x\\y.dll", "y (Kim).dll"),
            ("/", "Datei (Kim)"),
            ("", "Datei (Kim)"),
        ] {
            assert_eq!(entry_name(path, "Kim"), name);
        }
    }
}
