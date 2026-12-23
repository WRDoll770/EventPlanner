//! Die Fassungen einer Datei nebeneinander, über die jemand entscheiden muss.

mod text_view;
mod versions;

use std::{collections::BTreeMap, sync::Arc};

use ep_compare::{Text, TextError};
use ep_core::{Choice, FileName, Id, ObjectRef, Permission, Preview};
use ep_web_store::new_id;
use js_sys::Uint8Array;
use leptos::{prelude::*, task::spawn_local};
use text_view::{Difference, TextView};
use versions::{FileConflict, KeepAll, Version};

use crate::{
    api::files::file_content,
    browser::{go_to, time_in_file_name},
    conflict_cards::verdicts,
    conflict_page::decide,
    files::{Download, obstacle},
    format::file_size,
    labels::time_text,
    rights::may_in,
    route::Route,
    session::{Connection, use_session},
    state::{AppState, Data, app_state},
};

/// Was von einer Fassung hier angekommen ist.
#[derive(Clone)]
enum Loaded {
    Waiting,
    Ready(Arc<Vec<u8>>),
    Failed(String),
}

/// Lässt sich der Inhalt dieser Datei hier ansehen?
pub fn has_versions(state: AppState, file: ObjectRef) -> bool {
    state.data.with(|data| match data {
        Data::Ready(snapshot) => FileConflict::find(snapshot, file).is_some(),
        _ => false,
    })
}

#[component]
pub fn FileConflictPage(file: ObjectRef) -> impl IntoView {
    let state = app_state();
    let conflict = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => FileConflict::find(snapshot, file),
            _ => None,
        })
    });
    Effect::new(move |_| {
        let name = conflict.with(|one| one.as_ref().map(|one| one.name.clone()));
        let name = name.unwrap_or_else(|| "Konflikt".to_owned());
        document().set_title(&format!("{name}, Event Planner"));
    });
    // Nur beim Wechsel zwischen offen und geklärt neu aufbauen, sonst ginge die
    // Ansicht bei jeder Änderung von vorn los.
    let is_open = Memo::new(move |_| conflict.read().is_some());
    move || {
        if is_open.get() {
            let conflict = Signal::derive(move || conflict.get());
            view! { <OpenConflict file conflict /> }.into_any()
        } else {
            view! { <Settled file /> }.into_any()
        }
    }
}

#[component]
fn Settled(file: ObjectRef) -> impl IntoView {
    let state = app_state();
    let last = move || {
        state.data.with(|data| {
            let Data::Ready(snapshot) = data else {
                return None;
            };
            let mut all = verdicts(snapshot, usize::MAX).into_iter();
            all.find(|one| one.decision.choice.object == file)
        })
    };
    view! {
        <div class="empty">
            <h1>"Hier ist nichts mehr zu entscheiden"</h1>
            {move || {
                last()
                    .map(|verdict| {
                        let when = time_text(verdict.decision.timestamp.time());
                        view! {
                            <p>
                                {format!(
                                    "{}: Es gilt „{}“. Entschieden von: {}, {when}",
                                    verdict.subject,
                                    verdict.result,
                                    verdict.person,
                                )}
                            </p>
                        }
                    })
            }}
            <p><a class="button" href=Route::Conflicts.to_string()>"Zu den Konflikten"</a></p>
        </div>
    }
}

#[component]
fn OpenConflict(file: ObjectRef, conflict: Signal<Option<FileConflict>>) -> impl IntoView {
    let state = app_state();
    let may_resolve = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => snapshot.account.may_resolve_in(file.project),
            _ => false,
        })
    });
    let name = Memo::new(move |_| conflict.get().map_or(String::new(), |one| one.name));
    let versions = Memo::new(move |_| conflict.get().map_or(Vec::new(), |one| one.versions));
    let may_write = may_in(file.project, Permission::WriteFiles);
    let saving = RwSignal::new(false);
    let answer = Callback::new(move |answer: Answer| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            match answer.save(state, file).await {
                Ok(()) => go_to(Route::Conflicts),
                // Hat jemand anderes schon entschieden, ist diese Ansicht weg.
                Err(text) => state.alert.set(Some(text)),
            }
            let _ = saving.try_set(false);
        });
    });
    let about = move |read: fn(FileConflict) -> String| conflict.get().map(read);
    let keep_all = move || {
        let all = conflict.get()?.keep_all(time_in_file_name)?;
        let names: Vec<_> = (all.copies.iter())
            .map(|(name, _)| format!("„{}“", name.as_str()))
            .collect();
        let text = format!(
            "„{}“ behält die Fassung von {}. Daneben entsteht {}.",
            conflict.get()?.name,
            by(&all.person),
            names.join(" und ")
        );
        let label = if all.copies.len() > 1 {
            "Alle behalten"
        } else {
            "Beide behalten"
        };
        (!all.copies.is_empty()).then(|| {
            view! {
                <div class="keep-all">
                    <button
                        type="button"
                        class="button"
                        disabled=move || saving.get() || !may_write.get()
                        on:click=move |_| answer.run(Answer::All(all.clone()))
                    >
                        {label}
                    </button>
                    <p class="soft">
                        {text}
                        " Wer nur für die alte Datei eine Freigabe hat, sieht die neue nicht."
                    </p>
                    <Show when=move || !may_write.get()>
                        <p class="hint">
                            {format!(
                                "Eine neue Datei anlegen darfst du nicht. Dafür fehlt dir das Recht \
                                 „{}“. Ein Owner des Projekts oder ein Admin kann es dir geben.",
                                Permission::WriteFiles,
                            )}
                        </p>
                    </Show>
                </div>
            }
        })
    };
    view! {
        <div class="head">
            <h1 class="file-name">{move || about(|one| one.name)}</h1>
            <a class="button" href=Route::Conflicts.to_string()>"Schließen"</a>
        </div>
        <p class="soft">
            {move || about(|one| one.kind)} ". "
            {move || {
                let is_deletion = versions.read().iter().all(|one| one.choice.is_none());
                match (is_deletion, may_resolve.get()) {
                    (true, _) => {
                        "Jemand hat die Datei gelöscht, während jemand anderes diese Fassung \
                         hochgeladen hat. Ob sie bleibt, entscheidest du auf der Seite „Konflikte“."
                    }
                    (false, true) => {
                        "Mehrere Personen haben gleichzeitig eine neue Fassung hochgeladen. \
                         Entscheide, welche gilt. Du kannst auch schließen, dann bleibt die Frage \
                         offen."
                    }
                    (false, false) => {
                        "Mehrere Personen haben gleichzeitig eine neue Fassung hochgeladen. \
                         Entscheiden kann, wer das Recht „Konflikte entscheiden“ hat."
                    }
                }
            }}
        </p>
        <Show when=move || conflict.read().as_ref().is_some_and(|one| one.is_incomplete)>
            <p class="hint">
                "Es sind noch nicht alle Änderungen hier angekommen. Vielleicht klärt sich das von selbst."
            </p>
        </Show>
        <div class="file-versions">
            {move || {
                let Some(conflict) = conflict.get() else {
                    return Vec::new();
                };
                (conflict.versions.iter())
                    .map(|version| {
                        let name = conflict.download_name(version, time_in_file_name);
                        let version = version.clone();
                        view! { <VersionCard file version name may_resolve saving answer /> }
                    })
                    .collect()
            }}
        </div>
        <Show when=move || may_resolve.get()>{keep_all}</Show>
        <Show when=move || { conflict.read().as_ref().is_some_and(|one| one.other_questions > 0) }>
            <p>
                "Zu dieser Datei ist noch mehr offen. Das steht auf der Seite "
                <a href=Route::Conflicts.to_string()>"Konflikte"</a> "."
            </p>
        </Show>
        <Show when=move || { versions.read().len() > 1 }>
            <Compared file name versions />
        </Show>
    }
}

/// „dir“ oder der Name, nach „von“.
fn by(person: &str) -> &str {
    if person == "Du" { "dir" } else { person }
}

#[component]
fn VersionCard(
    file: ObjectRef,
    version: Version,
    name: String,
    may_resolve: Memo<bool>,
    saving: RwSignal<bool>,
    answer: Callback<Answer>,
) -> impl IntoView {
    let session = use_session();
    let is_online = Signal::derive(move || session.connection.get() == Connection::Online);
    let when = time_text(version.time);
    let label = format!("Fassung von {}, {when}", by(&version.person));
    let title = format!("Fassung von {}", by(&version.person));
    let keep = version.choice.map(|choice| {
        let label = format!("Diese behalten: {label}");
        view! {
            <Show when=move || may_resolve.get()>
                <button
                    type="button"
                    class="button primary"
                    aria-label=label.clone()
                    disabled=saving
                    on:click={
                        let choice = choice.clone();
                        move |_| answer.run(Answer::One(choice.clone()))
                    }
                >
                    "Diese behalten"
                </button>
            </Show>
        }
    });
    view! {
        <section class="file-version" aria-label=label.clone()>
            <h2>{title}</h2>
            <p>{when}<br />{file_size(version.content.size)}</p>
            {version.chosen_by.map(|person| view! { <p class="soft">{format!("Schon einmal gewählt von: {person}")}</p> })}
            {version.is_provisional.then(|| view! { <p><span class="badge">"Gilt vorläufig"</span></p> })}
            <div class="version-actions">
                <Download file version=Some(version.change) name label=label.clone() is_ready=is_online />
                {keep}
            </div>
        </section>
    }
}

/// Was die Person entschieden hat.
#[derive(Clone)]
enum Answer {
    One(Choice),
    All(KeepAll),
}

impl Answer {
    /// Erst die Entscheidung, dann die neuen Dateien. Ist jemand zuvorgekommen,
    /// entsteht so nichts Überflüssiges.
    async fn save(self, state: AppState, file: ObjectRef) -> Result<(), String> {
        let all = match self {
            Self::One(choice) => return decide(state, &[choice], file).await,
            Self::All(all) => all,
        };
        let ids = (all.copies.iter())
            .map(|_| new_id())
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("Nicht gespeichert. {error}"))?;
        decide(state, std::slice::from_ref(&all.choice), file).await?;
        let created = state
            .write(|history| Ok::<_, ()>(all.create_copies(history, file, &ids)))
            .await;
        match created {
            Ok(_) => Ok(()),
            Err(error) => Err(format!(
                "Entschieden, aber die andere Fassung ist keine eigene Datei geworden. {error} Sie \
                 bleibt im Verlauf gespeichert."
            )),
        }
    }
}

/// Zwei Fassungen im Vergleich. Gibt es mehr, wählt die Person aus.
#[component]
fn Compared(file: ObjectRef, name: Memo<String>, versions: Memo<Vec<Version>>) -> impl IntoView {
    let session = use_session();
    // Was die App auch sonst selbst zeigt, gibt der Server jedem, der die Datei sieht.
    let may_download = may_in(file.project, Permission::DownloadFiles);
    let may_load = Memo::new(move |_| {
        let is_shown =
            || FileName::new(&name.read()).is_ok_and(|name| Preview::of(&name).is_some());
        may_download.get() || is_shown()
    });
    let loaded = RwSignal::new(BTreeMap::<Id, Loaded>::new());
    let chosen = RwSignal::new((None::<Id>, None::<Id>));
    let attempts = RwSignal::new(0);
    let pair = Memo::new(move |_| {
        let versions = versions.read();
        let (left, right) = chosen.get();
        let known = |id: Option<Id>| versions.iter().find(|one| Some(one.change) == id);
        let newest = versions.last()?;
        let right = known(right).unwrap_or(newest);
        let other = versions.iter().rfind(|one| one.change != right.change)?;
        let left = known(left).unwrap_or(other);
        Some((left.clone(), right.clone()))
    });
    Effect::new(move |_| {
        attempts.track();
        let can_load = session.connection.get() == Connection::Online && may_load.get();
        let Some((left, right)) = pair.get().filter(|_| can_load) else {
            return;
        };
        for version in [left, right] {
            let is_started = matches!(
                loaded.read_untracked().get(&version.change),
                Some(Loaded::Waiting | Loaded::Ready(_))
            );
            if is_started || too_large(&version) {
                continue;
            }
            loaded.update(|all| {
                all.insert(version.change, Loaded::Waiting);
            });
            spawn_local(async move {
                let result = match file_content(file, Some(version.change)).await {
                    Ok(content) => Loaded::Ready(Arc::new(Uint8Array::new(&content).to_vec())),
                    Err(error) => Loaded::Failed(error.text()),
                };
                loaded.try_update(|all| all.insert(version.change, result));
            });
        }
    });
    let picker = move |label: &'static str, is_left: bool| {
        let selected = move || {
            let pair = pair.read();
            let (left, right) = pair.as_ref()?;
            Some(if is_left { left.change } else { right.change })
        };
        let options = move || {
            let versions = versions.get().into_iter();
            versions
                .map(|version| {
                    let text = format!("{}, {}", version.person, time_text(version.time));
                    let id = version.change;
                    view! {
                        <option value=id.to_string() selected=move || selected() == Some(id)>
                            {text}
                        </option>
                    }
                })
                .collect_view()
        };
        view! {
            <label class="stacked">
                {label}
                <select on:change=move |event| {
                    let id = event_target_value(&event).parse().ok();
                    chosen.update(|(left, right)| *if is_left { left } else { right } = id);
                }>{options}</select>
            </label>
        }
    };
    view! {
        <section class="compared" aria-labelledby="compared-title">
            <h2 id="compared-title">"Unterschiede"</h2>
            <Show when=move || { versions.read().len() > 2 }>
                <div class="version-pickers">{picker("Links", true)} {picker("Rechts", false)}</div>
            </Show>
            {move || {
                let (left, right) = pair.get()?;
                let sides = view! {
                    <p class="diff-sides">
                        <span>{format!("− Links: {}, {}", left.person, time_text(left.time))}</span>
                        <span>{format!("+ Rechts: {}, {}", right.person, time_text(right.time))}</span>
                    </p>
                };
                Some(match
                    compare(&left, &right, &loaded.read(), session.connection.get(), may_load.get())
                 {
                    Ok(difference) => view! { {sides} <TextView difference /> }.into_any(),
                    Err(Missing::Reason(text)) => {
                        view! { <p role="status" class="soft">{text}</p> }.into_any()
                    }
                    Err(Missing::Failure(text)) => {
                        view! {
                            <p role="alert" class="problem">{text}</p>
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| attempts.update(|number| *number += 1)
                            >
                                "Noch einmal versuchen"
                            </button>
                        }
                            .into_any()
                    }
                })
            }}
        </section>
    }
}

fn too_large(version: &Version) -> bool {
    version.content.size > Text::MAX_BYTES as u64
}

/// Warum kein Vergleich zu sehen ist.
enum Missing {
    Reason(String),
    /// Das Laden ist gescheitert, vielleicht klappt es beim nächsten Mal.
    Failure(String),
}

/// Der Vergleich oder der Grund, warum es (noch) keinen gibt.
fn compare(
    left: &Version,
    right: &Version,
    loaded: &BTreeMap<Id, Loaded>,
    connection: Connection,
    may_load: bool,
) -> Result<Arc<Difference>, Missing> {
    const DOWNLOAD: &str = "Lade die Fassungen herunter, um sie zu vergleichen.";
    let reason = |text: String| Err(Missing::Reason(text));
    if left.content == right.content {
        return reason("Beide Fassungen sind genau gleich.".to_owned());
    }
    if !may_load {
        return reason(format!(
            "Zum Vergleichen dieser Art von Datei fehlt dir das Recht „{}“. Ein Owner des Projekts oder ein Admin kann es dir geben.",
            Permission::DownloadFiles
        ));
    }
    if too_large(left) || too_large(right) {
        let largest = Text::MAX_BYTES / (1024 * 1024);
        return reason(format!(
            "Hier lassen sich nur Texte bis {largest} MB vergleichen. {DOWNLOAD}"
        ));
    }
    let mut contents = Vec::new();
    for version in [left, right] {
        match loaded.get(&version.change) {
            Some(Loaded::Ready(content)) => contents.push(content),
            _ if connection != Connection::Online => {
                let why = obstacle(connection, false).unwrap_or_default();
                return reason(format!("Der Inhalt ist hier nicht gespeichert. {why}"));
            }
            Some(Loaded::Failed(why)) => {
                return Err(Missing::Failure(format!("Nicht geladen. {why}")));
            }
            Some(Loaded::Waiting) | None => return reason("Lädt …".to_owned()),
        }
    }
    let read = |content: &Arc<Vec<u8>>| {
        Text::read(content).map_err(|error| {
            Missing::Reason(match error {
                TextError::NotText => format!(
                    "Diese Art von Datei lässt sich hier nicht nebeneinander zeigen. {DOWNLOAD}"
                ),
                error => format!("{error} {DOWNLOAD}"),
            })
        })
    };
    let (left, right) = (read(contents[0])?, read(contents[1])?);
    Ok(Arc::new(Difference::new(&left, &right)))
}
