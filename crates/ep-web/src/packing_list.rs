use ep_core::{Id, ObjectRef, PackingEntry, PackingField};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    field_history::{OpenHint, has_history},
    state::{AppState, Dialog, app_state, on},
    stock_list::{place_text, project_names},
};

/// Was gerade abgehakt wird.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Packing,
    Returning,
}

#[component]
pub fn PackingList(project: Id) -> impl IntoView {
    let state = app_state();
    let step = RwSignal::new(Step::Packing);
    let entries = Memo::new(move |_| {
        let inventory = state.inventory.read();
        inventory.of_project(project).copied().collect::<Vec<_>>()
    });
    let is_empty = Memo::new(move |_| entries.read().is_empty());
    // Nur die Reihenfolge, damit beim Abhaken keine Zeile neu entsteht und der
    // Tastaturfokus bleibt.
    let groups = Memo::new(move |_| {
        let shown = |entry: &&PackingEntry| step.get() == Step::Packing || entry.packed;
        let inventory = state.inventory.read();
        let mut rows: Vec<(String, String, ObjectRef)> = entries
            .read()
            .iter()
            .filter(shown)
            .map(|entry| match inventory.item(entry.material) {
                Some(item) => (place_text(item), item.title.clone(), entry.object),
                None => (
                    "Gelöschtes Material".to_owned(),
                    String::new(),
                    entry.object,
                ),
            })
            .collect();
        rows.sort_by_cached_key(|(place, title, object)| {
            (place.to_lowercase(), title.to_lowercase(), *object)
        });
        let mut groups: Vec<(String, Vec<ObjectRef>)> = Vec::new();
        for (place, _, object) in rows {
            match groups.last_mut() {
                Some((last, objects)) if *last == place => objects.push(object),
                _ => groups.push((place, vec![object])),
            }
        }
        groups
    });
    let progress = move || {
        let entries = entries.read();
        let packed = entries.iter().filter(|entry| entry.packed).count();
        match step.get() {
            Step::Packing => (packed, entries.len()),
            Step::Returning => (
                entries.iter().filter(|entry| entry.returned).count(),
                packed,
            ),
        }
    };
    let progress_text = move || {
        let (done, total) = progress();
        match step.get() {
            Step::Packing => format!("{done} von {total} gepackt"),
            Step::Returning => format!("{done} von {total} zurück im Lager"),
        }
    };
    let choose = move |value: Step, text: &'static str| {
        view! {
            <label>
                <input
                    type="radio"
                    name="packing-step"
                    prop:checked=move || step.get() == value
                    on:change=move |_| step.set(value)
                />
                {text}
            </label>
        }
    };

    view! {
        <Show
            when=move || !is_empty.get()
            fallback=|| {
                view! {
                    <div class="empty">
                        <h2>"Die Packliste ist leer"</h2>
                        <p>"Mit „Material einplanen“ kommt etwas darauf."</p>
                    </div>
                }
            }
        >
            <fieldset class="steps">
                <legend class="visually-hidden">"Was möchtest du abhaken?"</legend>
                {choose(Step::Packing, "Einpacken")}
                {choose(Step::Returning, "Zurückbringen")}
            </fieldset>
            <div class="progress">
                <p id="packing-progress">{progress_text}</p>
                <progress
                    aria-labelledby="packing-progress"
                    max=move || progress().1.max(1).to_string()
                    prop:value=move || progress().0 as f64
                ></progress>
            </div>
            <Show when=move || groups.read().is_empty()>
                <p class="empty">"Es ist noch nichts gepackt."</p>
            </Show>
            <For each=move || groups.get() key=|group| group.clone() let((place, objects))>
                <section>
                    <h2 class="place">{place}</h2>
                    <ul class="rows">
                        {objects
                            .into_iter()
                            .map(|object| view! { <Row object entries step /> })
                            .collect_view()}
                    </ul>
                </section>
            </For>
        </Show>
    }
}

#[component]
fn Row(object: ObjectRef, entries: Memo<Vec<PackingEntry>>, step: RwSignal<Step>) -> impl IntoView {
    let state = app_state();
    let entry = Memo::new(move |_| {
        entries
            .read()
            .iter()
            .find(|entry| entry.object == object)
            .copied()
    });
    let item = Memo::new(move |_| {
        let material = entry.get()?.material;
        state.inventory.read().item(material).cloned()
    });
    let title = move || {
        item.get()
            .map_or_else(|| "Gelöschtes Material".to_owned(), |item| item.title)
    };
    let specifics = move || {
        item.get()
            .map(|item| item.specifics)
            .filter(|text| !text.is_empty())
            .map(|text| view! { <span class="note-text">{text}</span> })
    };
    let shortage = move || {
        let inventory = state.inventory.read();
        let shortage = inventory.shortage(object.project, entry.get()?.material)?;
        let missing = shortage.missing;
        let text = if shortage.others.is_empty() {
            format!("{missing} zu wenig im Lager")
        } else {
            let names = project_names(&state.projects.read(), &inventory, &shortage.others);
            format!("{missing} zu wenig, auch gebraucht für {names}")
        };
        Some(view! { <span class="problem">{text}</span> })
    };
    let checked = move || {
        entry.get().is_some_and(|entry| match step.get() {
            Step::Packing => entry.packed,
            Step::Returning => entry.returned,
        })
    };
    let on_change = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        let wanted = input.checked();
        spawn_local(async move {
            if let Err(text) = check(state, object, step.get_untracked(), wanted).await {
                // Der Haken zeigt wieder, was wirklich gespeichert ist.
                input.set_checked(!wanted);
                state.alert.set(Some(text));
            }
        });
    };
    let quantity_changed =
        Memo::new(move |_| has_history(state, object, &PackingField::Quantity.to_field()));
    let show_history = move |_| {
        let fields = vec![PackingField::Quantity.to_field()];
        state.dialog.set(Some(Dialog::History(object, fields)));
    };
    view! {
        <li class="row" class:done=checked>
            <label class="check">
                <input type="checkbox" prop:checked=checked on:change=on_change />
                <span class="amount">{move || entry.get().map(|entry| entry.quantity)}</span>
                <span class="row-text"><b>{title}</b>{specifics}{shortage}<OpenHint object /></span>
            </label>
            <Show when=move || step.get() == Step::Packing>
                <span class="row-actions">
                    <Show when=move || quantity_changed.get()>
                        <button
                            class="button"
                            aria-label=move || format!("Verlauf der Menge: {}", title())
                            on:click=show_history
                        >
                            "Verlauf"
                        </button>
                    </Show>
                    <button
                        class="button"
                        aria-label=move || format!("Menge ändern: {}", title())
                        on:click=move |_| {
                            state.dialog.set(entry.get_untracked().map(Dialog::Quantity));
                        }
                    >
                        "Menge"
                    </button>
                </span>
            </Show>
        </li>
    }
}

async fn check(
    state: AppState,
    object: ObjectRef,
    step: Step,
    checked: bool,
) -> Result<(), String> {
    let result = state
        .write(|history| {
            let entry = PackingEntry::find(history, object)
                .ok_or("Der Eintrag steht nicht mehr auf der Packliste.")?;
            if step == Step::Returning && !entry.packed {
                return Err("Der Eintrag ist nicht mehr als gepackt markiert.");
            }
            Ok(on(
                object,
                match step {
                    Step::Packing => entry.set_packed(checked),
                    Step::Returning => entry.set_returned(checked),
                },
            ))
        })
        .await;
    match result {
        Ok(Ok(())) => Ok(()),
        Ok(Err(text)) => Err(format!("Haken nicht gespeichert. {text}")),
        Err(error) => Err(format!("Haken nicht gespeichert. {error}")),
    }
}
