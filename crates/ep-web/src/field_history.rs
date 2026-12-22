use std::collections::BTreeSet;

use ep_core::{Action, Field, History, Id, ObjectRef, Scope};
use ep_web_store::Snapshot;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    conflict_cards::{change_text, chosen_by},
    dialog::DialogFrame,
    labels::{field_label, object_name, person_name, time_text},
    route::Route,
    state::{AppState, Data, Dialog, app_state},
};

/// Eine frühere oder die jetzige Fassung eines Feldes.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Version {
    change: Id,
    action: Action,
    value: String,
    person: String,
    time: String,
    chosen_by: Option<String>,
    is_current: bool,
    /// Hat sie einen anderen Wert als die jetzige?
    is_different: bool,
}

/// Alles, was das Fenster zeigt.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Versions {
    object: String,
    /// Die neueste zuerst.
    list: Vec<Version>,
    /// Muss über das Feld oder das ganze Objekt noch jemand entscheiden?
    is_open: bool,
    is_deleted: bool,
}

impl Versions {
    fn new(snapshot: &Snapshot, object: ObjectRef, field: &Field) -> Self {
        let (is_open, is_deleted) = snapshot.view(|view| {
            view.object(object).map_or((false, false), |state| {
                let mut scopes = state.conflicts().map(|conflict| &conflict.scope);
                let is_open = scopes.any(|scope| {
                    *scope == Scope::Deletion || *scope == Scope::Field(field.clone())
                });
                (is_open, state.is_deleted())
            })
        });
        let current = current_change(&snapshot.current, object, field);
        let chosen_by = chosen_by(snapshot, object, field);
        Self {
            object: object_name(&snapshot.current, object),
            list: snapshot
                .history
                .field_changes(object, field)
                .map(|change| Version {
                    change: change.id,
                    action: change.action.clone(),
                    value: change_text(snapshot, change),
                    person: person_name(&snapshot.account, change.author),
                    time: time_text(change.timestamp.time()),
                    chosen_by: chosen_by.get(&change.id).cloned(),
                    is_current: current.as_ref().is_some_and(|(id, _)| *id == change.id),
                    is_different: current
                        .as_ref()
                        .is_some_and(|(_, action)| *action != change.action),
                })
                .collect(),
            is_open,
            is_deleted,
        }
    }
}

/// Die geltende Änderung an einem Feld.
fn current_change(current: &History, object: ObjectRef, field: &Field) -> Option<(Id, Action)> {
    let state = current.object_state(object)?;
    let change = state.fields.get(field)?.current;
    Some((change.id, change.action.clone()))
}

/// Zeigt alle Fassungen eines Feldes und holt eine alte zurück.
#[component]
pub fn FieldHistoryDialog(object: ObjectRef, field: Field) -> impl IntoView {
    let state = app_state();
    let label = field_label(&field);
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);
    let for_restore = field.clone();
    let versions = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => Some(Versions::new(snapshot, object, &field)),
            _ => None,
        })
    });

    let restore = Callback::new(move |old: Action| {
        if saving.get_untracked() {
            return;
        }
        let shown = versions.with_untracked(|versions| {
            let list = &versions.as_ref()?.list;
            list.iter().find(|v| v.is_current).map(|v| v.change)
        });
        saving.set(true);
        problem.set(None);
        let field = for_restore.clone();
        spawn_local(async move {
            let result = restore(state, object, &field, shown, old).await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Zurückgeholt.");
                }
                Err(text) => problem.set(Some(text)),
            }
        });
    });

    let row = move |version: Version, can_restore: bool| {
        let button = (can_restore && version.is_different).then(|| {
            let label = format!("Zurückholen: {}", version.value);
            let action = version.action.clone();
            view! {
                <button class="button" aria-label=label disabled=saving on:click=move |_| {
                    restore.run(action.clone());
                }>"Zurückholen"</button>
            }
        });
        view! {
            <li class="row">
                <span class="row-text">
                    <b class="note-text">{version.value}</b>
                    <span>{format!("{}, {}", version.person, version.time)}</span>
                    {version
                        .chosen_by
                        .map(|name| view! { <span>{format!("Ausgewählt von: {name}")}</span> })}
                    {version.is_current.then(|| view! { <span class="badge calm">"Gilt jetzt"</span> })}
                </span>
                {button}
            </li>
        }
    };
    view! {
        <DialogFrame title="Verlauf" on_close=move |()| close()>
            {move || versions.get().map(|versions| {
                let can_restore = !versions.is_open && !versions.is_deleted;
                view! {
                    <p><b>{format!("{}, {label}", versions.object)}</b></p>
                    {versions.is_open.then(|| view! {
                        <p class="hint">
                            "Hier muss erst jemand entscheiden, was gilt. Danach lässt sich ein alter Stand zurückholen."
                        </p>
                    })}
                    <ul class="rows history">
                        {versions
                            .list
                            .into_iter()
                            .map(|version| row(version, can_restore))
                            .collect_view()}
                    </ul>
                }
            })}
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Schließen"</button>
            </div>
        </DialogFrame>
    }
}

/// Schreibt den alten Wert neu. `shown` ist die Fassung, die die Person als
/// geltend gesehen hat.
async fn restore(
    state: AppState,
    object: ObjectRef,
    field: &Field,
    shown: Option<Id>,
    old: Action,
) -> Result<(), String> {
    let result = state
        .write(|current| {
            if current
                .object_state(object)
                .is_none_or(|state| state.is_deleted())
            {
                return Err("Es wurde inzwischen gelöscht.");
            }
            let now = current_change(current, object, field);
            if now.map(|(id, _)| id) != shown {
                return Err("Die Angabe wurde inzwischen geändert. Sieh noch einmal nach.");
            }
            Ok(vec![(object, old.clone())])
        })
        .await;
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(text)) => Err(format!("Nicht zurückgeholt. {text}")),
        Err(error) => Err(format!("Nicht zurückgeholt. {error}")),
    }
}

/// Steht neben einer Angabe: ob sie nur vorläufig gilt, und ihr Verlauf, sobald
/// es mehr als eine Fassung gibt.
#[component]
pub fn FieldTools(object: ObjectRef, #[prop(into)] field: Field) -> impl IntoView {
    let state = app_state();
    let label = field_label(&field);
    let scope = Scope::Field(field.clone());
    let is_open = Memo::new(move |_| is_open(state, object, &scope));
    let for_history = field.clone();
    let has_history = Memo::new(move |_| has_history(state, object, &for_history));
    view! {
        <Show when=move || is_open.get()>
            <a class="badge" href=Route::Conflicts.to_string()>
                "Gilt vorläufig"
                <span class="visually-hidden">{format!(" für {label}, zu den Konflikten")}</span>
            </a>
        </Show>
        <Show when=move || has_history.get()>
            <HistoryButton object field=field.clone() />
        </Show>
    }
}

/// Öffnet den Verlauf eines Feldes.
#[component]
pub fn HistoryButton(object: ObjectRef, field: Field) -> impl IntoView {
    let state = app_state();
    let label = field_label(&field);
    view! {
        <button class="button small" on:click=move |_| {
            state.dialog.set(Some(Dialog::FieldHistory(object, field.clone())));
        }>"Verlauf"<span class="visually-hidden">{format!(" von {label}")}</span></button>
    }
}

/// Hinweis in Listen, wenn an einem Objekt etwas offen ist.
#[component]
pub fn OpenHint(object: ObjectRef) -> impl IntoView {
    let state = app_state();
    let is_open = Memo::new(move |_| state.open.read().contains_key(&object));
    view! {
        <Show when=move || is_open.get()>
            <span class="badge">"Gilt vorläufig"</span>
        </Show>
    }
}

pub fn is_open(state: AppState, object: ObjectRef, scope: &Scope) -> bool {
    let open = state.open.read();
    open.get(&object)
        .is_some_and(|scopes: &BTreeSet<Scope>| scopes.contains(scope))
}

/// Gab es für das Feld schon mehr als einen Stand?
pub fn has_history(state: AppState, object: ObjectRef, field: &Field) -> bool {
    state.data.with(|data| match data {
        Data::Ready(snapshot) => snapshot
            .history
            .field_changes(object, field)
            .nth(1)
            .is_some(),
        _ => false,
    })
}
