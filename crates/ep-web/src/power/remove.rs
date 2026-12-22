use ep_core::{Action, Id, ObjectRef};
use ep_planner::{Record, find};
use leptos::{prelude::*, task::spawn_local};

use super::save::{not_saved, write};
use crate::state::app_state;

/// Löschen in einem Fenster, erst nach einer Rückfrage.
///
/// `others` nennt, was außerdem verschwindet. Hat sich `seen` inzwischen
/// geändert, wird nichts gelöscht.
#[component]
pub fn Remove<R>(
    project: Id,
    object: ObjectRef,
    seen: R,
    #[prop(into)] question: Signal<String>,
    #[prop(into)] others: Callback<(), Vec<ObjectRef>>,
) -> impl IntoView
where
    R: Record + Clone + PartialEq + Send + Sync + 'static,
{
    let state = app_state();
    let asks = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let seen = StoredValue::new(seen);
    let remove = move |_| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let others = others.run(());
            let result = write::<R>(state, project, |history| {
                match find::<R>(history, object) {
                    // Schon in einem anderen Tab gelöscht.
                    None => Ok(Vec::new()),
                    Some(now) if now == seen.get_value() => {
                        let objects = std::iter::once(object).chain(others.iter().copied());
                        Ok(objects.map(|object| (object, Action::Delete)).collect())
                    }
                    Some(_) => Err(not_saved(
                        "Es wurde inzwischen geändert. Schließ das Fenster und sieh es dir noch einmal an.",
                    )),
                }
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    state.dialog.set(None);
                    state.notify("Gelöscht.");
                }
                Err(super::save::Failure::Text(text)) => problem.set(Some(text)),
                Err(super::save::Failure::Changed(..)) => {}
            }
        });
    };
    view! {
        <Show
            when=move || asks.get()
            fallback=move || {
                view! {
                    <button type="button" class="button danger" on:click=move |_| asks.set(true)>
                        "Löschen"
                    </button>
                }
            }
        >
            <div class="discard" role="alert">
                <p>{question}" Unter „Gelöschtes“ kannst du es wiederherstellen."</p>
                <button type="button" class="button danger" disabled=saving on:click=remove>
                    "Ja, löschen"
                </button>
                <button type="button" class="button" on:click=move |_| asks.set(false)>
                    "Behalten"
                </button>
            </div>
        </Show>
        <p role="alert" class="problem">{problem}</p>
    }
}
