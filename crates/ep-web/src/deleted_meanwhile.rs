//! Sagt der Person, dass jemand gelöscht hat, was sie geändert hat, ohne davon
//! zu wissen. Das bleibt stehen, bis sie es wiederherstellt oder bestätigt.

use ep_core::{ChangeContent, ObjectRef, UnseenDeletion};
use ep_web_store::Snapshot;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::focus_main,
    deleted_list::{FOLDER_IS_DELETED, restore_object, when_and_who},
    labels::{object_kind, object_name},
    state::{AppState, app_state},
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeletedMeanwhile {
    deletion: ChangeContent,
    name: String,
    kind: String,
    in_deleted_folder: bool,
}

impl DeletedMeanwhile {
    /// Das zuletzt Gelöschte zuerst.
    pub fn all(snapshot: &Snapshot) -> Vec<Self> {
        // Ohne Konto gibt es nur eine Person, und die weiß Bescheid.
        let Some(me) = snapshot.account.id else {
            return Vec::new();
        };
        snapshot.view(|view| {
            let unseen = view.unseen_deletions(me);
            unseen
                .into_iter()
                .map(|UnseenDeletion { deletion }| Self {
                    name: object_name(&snapshot.current, deletion.object),
                    kind: object_kind(&snapshot.current, deletion.object),
                    in_deleted_folder: snapshot.current.is_folder_deleted(deletion.object),
                    deletion: deletion.clone(),
                })
                .collect()
        })
    }
}

/// Bestätigt für alle Geräte der Person, dass sie von den Löschungen weiß.
async fn acknowledge(state: AppState, objects: &[ObjectRef]) -> bool {
    let Some(me) = state.account.read_untracked().id else {
        return false;
    };
    let result = state
        .write(|history| {
            // Hat es inzwischen jemand zurückgeholt, ist nichts zu bestätigen.
            let is_deleted = |object: &&ObjectRef| {
                let state = history.object_state(**object);
                state.is_some_and(|state| state.is_deleted())
            };
            let deleted = objects.iter().filter(is_deleted);
            Ok::<_, ()>(
                deleted
                    .map(|object| (*object, UnseenDeletion::acknowledge(me)))
                    .collect(),
            )
        })
        .await;
    if let Err(error) = &result {
        state.alert.set(Some(format!("Nicht gespeichert. {error}")));
    }
    result.is_ok()
}

#[component]
pub fn DeletedMeanwhileHint() -> impl IntoView {
    let state = app_state();
    let busy = RwSignal::new(false);
    // Die Zeile mit dem Knopf ist danach weg, sonst verlöre die Tastatur ihren Platz.
    let finish = move |is_done: bool| {
        busy.set(false);
        if is_done {
            focus_main();
        }
    };
    let restore = move |object: ObjectRef, name: String| {
        busy.set(true);
        spawn_local(async move { finish(restore_object(state, object, &name).await) });
    };
    let confirm = move |objects: Vec<ObjectRef>| {
        busy.set(true);
        spawn_local(async move { finish(acknowledge(state, &objects).await) });
    };
    let row = move |one: DeletedMeanwhile| {
        let object = one.deletion.object;
        let when = when_and_who(&one.deletion, state.device.get(), &state.account.read());
        let name = one.name.clone();
        view! {
            <li class="row deleted">
                <span class="row-text">
                    <b>{one.name.clone()}</b>
                    <span>{one.kind}</span>
                    <span>{when}</span>
                    {one.in_deleted_folder.then(|| view! { <span class="problem">{FOLDER_IS_DELETED}</span> })}
                </span>
                <span class="row-actions">
                    <button
                        class="button"
                        aria-label=format!("Wiederherstellen: {}", one.name)
                        disabled=busy
                        on:click=move |_| restore(object, name.clone())
                    >
                        "Wiederherstellen"
                    </button>
                    <button
                        class="button"
                        aria-label=format!("Verstanden: {}", one.name)
                        disabled=busy
                        on:click=move |_| confirm(vec![object])
                    >
                        "Verstanden"
                    </button>
                </span>
            </li>
        }
    };
    let confirm_all = move |_| {
        let all = state.deleted_meanwhile.read_untracked();
        confirm(all.iter().map(|one| one.deletion.object).collect());
    };
    view! {
        <Show when=move || !state.deleted_meanwhile.read().is_empty()>
            <section class="deleted-meanwhile" aria-label="Inzwischen gelöscht">
                <details>
                    <summary>"Du hast etwas geändert, das inzwischen gelöscht ist"</summary>
                    <p>
                        "Beim Wiederherstellen gilt der neueste Stand, deine Änderung geht also nicht "
                        "verloren. Das geht auch später noch unter „Gelöschtes“."
                    </p>
                    <ul class="rows">
                        {move || state.deleted_meanwhile.get().into_iter().map(row).collect_view()}
                    </ul>
                    <Show when=move || { state.deleted_meanwhile.read().len() > 1 }>
                        <button class="button" disabled=busy on:click=confirm_all>
                            "Alles verstanden"
                        </button>
                    </Show>
                </details>
            </section>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Action, Change, Field, History, Id, Project, Value, WallTime};

    use super::*;

    #[test]
    fn only_someone_with_an_account_is_told() {
        let (kim, alex) = (Id::from_u128(7), Id::from_u128(8));
        let object = Project::object(Id::from_u128(5));
        let name = |text: &str| Action::Set {
            field: Field::new("name"),
            value: Value::Text(text.to_owned()),
        };
        let change = |history: &History, id, person, action| Change {
            content: history
                .next_change(
                    Id::from_u128(id),
                    WallTime::from_unix_millis(id as u64),
                    person,
                    person,
                    object,
                    action,
                )
                .unwrap(),
            signature: None,
        };
        let mut history = History::default();
        history.insert(change(&history, 1, kim, name("Gala")));
        let renamed = change(&history, 3, alex, name("Gala Nord"));
        history.insert(change(&history, 2, kim, Action::Delete));
        history.insert(renamed);
        let all = |id| {
            let mut snapshot = Snapshot::default();
            snapshot.history = history.clone();
            snapshot.account.id = id;
            snapshot.refresh();
            DeletedMeanwhile::all(&snapshot)
        };
        assert_eq!(all(None), []);
        assert_eq!(all(Some(kim)), []);
        let [told] = &all(Some(alex))[..] else {
            panic!("ein Hinweis fehlt");
        };
        assert_eq!(
            (told.name.as_str(), told.kind.as_str()),
            ("Gala Nord", "Projekt")
        );
        assert!(!told.in_deleted_folder);
    }
}
