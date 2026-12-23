use std::collections::BTreeMap;

use ep_core::{Choice, FileField, Id, ObjectRef, Scope};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    conflict_cards::{Candidate, Card, Question, Refusal, Verdict, rejected_text, verdicts},
    field_history::HistoryButton,
    file_conflict::has_versions,
    format::count,
    labels::time_text,
    route::Route,
    state::{AppState, Data, app_state},
};

const SHOWN_VERDICTS: usize = 20;

#[component]
pub fn ConflictPage() -> impl IntoView {
    let state = app_state();
    document().set_title("Konflikte, Event Planner");
    // Nur die Reihenfolge, damit eine angefangene Auswahl stehen bleibt, wenn
    // sich anderswo etwas ändert.
    let objects = Memo::new(move |_| {
        let cards = state.conflicts.read();
        cards.iter().map(|card| card.object).collect::<Vec<_>>()
    });
    let decided = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => verdicts(snapshot, SHOWN_VERDICTS),
            _ => Vec::new(),
        })
    });
    let may_resolve = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => {
                let account = &snapshot.account;
                objects
                    .read()
                    .iter()
                    .any(|object| account.may_resolve_in(object.project))
            }
            _ => false,
        })
    });
    // Nach einer Antwort verschwindet der Knopf. Der Tastaturfokus geht dann
    // hierher statt an den Anfang der Seite.
    let title = NodeRef::<html::H1>::new();
    let on_done = Callback::new(move |()| {
        if let Some(title) = title.get_untracked() {
            let _ = title.focus();
        }
    });

    view! {
        <div class="head"><h1 node_ref=title tabindex="-1">"Konflikte"</h1></div>
        <Refusals />
        <Show
            when=move || !objects.read().is_empty()
            fallback=|| {
                view! {
                    <div class="empty">
                        <h2>"Alles geklärt"</h2>
                        <p>"Es gibt keine widersprüchlichen Angaben."</p>
                    </div>
                }
            }
        >
            <p class="soft">
                {move || if may_resolve.get() {
                    "Hier haben mehrere Personen gleichzeitig etwas geändert. Entscheide, was gilt."
                } else {
                    "Hier haben mehrere Personen gleichzeitig etwas geändert. Entscheiden kann, wer das \
                     Recht „Konflikte entscheiden“ hat."
                }}
            </p>
            <For each=move || objects.get() key=|object| *object let(object)>
                <CardView object on_done />
            </For>
        </Show>
        <Show when=move || !decided.read().is_empty()>
            <details>
                <summary>"Zuletzt entschieden"</summary>
                <ul class="rows">
                    {move || decided.get().into_iter().map(verdict_row).collect_view()}
                </ul>
            </details>
        </Show>
    }
}

/// Eigene Entscheidungen, denen jemand zuvorgekommen ist.
#[component]
fn Refusals() -> impl IntoView {
    let state = app_state();
    let row = move |refusal: Refusal| {
        let label = format!("Verstanden: {}", refusal.text);
        let decision = refusal.decision;
        view! {
            <div class="alert" role="alert">
                <p>{refusal.text}</p>
                <button class="button" aria-label=label on:click=move |_| {
                    let decision = decision.clone();
                    spawn_local(async move {
                        if let Err(error) = state.discard_rejected(&decision).await {
                            state.alert.set(Some(error.to_string()));
                        }
                    });
                }>"Verstanden"</button>
            </div>
        }
    };
    move || state.refusals.get().into_iter().map(row).collect_view()
}

fn verdict_row(verdict: Verdict) -> impl IntoView {
    let when = time_text(verdict.decision.timestamp.time());
    view! {
        <li class="row">
            <span class="row-text">
                <b>{verdict.subject}</b>
                <span>{format!("Es gilt: {}", verdict.result)}</span>
                <span>{format!("Entschieden von: {}, {when}", verdict.person)}</span>
                {verdict
                    .is_pending
                    .then(|| view! { <span>"Der Server hat es noch nicht bestätigt."</span> })}
            </span>
        </li>
    }
}

#[component]
fn CardView(object: ObjectRef, on_done: Callback<()>) -> impl IntoView {
    let state = app_state();
    let may_resolve = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => snapshot.account.may_resolve_in(object.project),
            _ => false,
        })
    });
    let card = Memo::new(move |_| {
        let cards = state.conflicts.read();
        cards.iter().find(|card| card.object == object).cloned()
    });
    // Je Frage der gewählte Stand. Fragen ohne Eintrag bleiben offen.
    let selection = RwSignal::new(BTreeMap::<Id, Id>::new());
    let is_selecting = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let title_id = format!("conflict-{}-{}", object.project, object.object);

    let decide = move |choices: Vec<Choice>| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        spawn_local(async move {
            match decide(state, &choices, object).await {
                Ok(()) => on_done.run(()),
                // Die Karte kann schon weg sein, dann stünde der Text nirgends.
                Err(text) if card.try_get_untracked().flatten().is_none() => {
                    state.alert.set(Some(text));
                }
                Err(text) => problem.set(Some(text)),
            }
            let _ = saving.try_set(false);
        });
    };
    let selected = move || {
        let card = card.get()?;
        let selection = selection.read();
        let options = card.questions.into_iter().filter_map(|question| {
            let chosen = *selection.get(&question.conflict)?;
            let mut options = question.options.into_iter();
            options.find(|option| option.choice.keep == chosen)
        });
        Some(options.map(|option| option.choice).collect::<Vec<_>>())
    };
    let has_selected = move || selected().is_some_and(|choices| !choices.is_empty());

    let body = {
        let title_id = title_id.clone();
        move || {
            card.get().map(|card| {
                let open = count(card.questions.len() as i64, "Angabe offen", "Angaben offen");
                let needs_selection = needs_selection(&card);
                let answers = card
                    .answers
                    .into_iter()
                    .map(|answer| {
                        let text = if answer.is_me {
                            "Meine behalten".to_owned()
                        } else {
                            format!("{} behalten", possessive(&answer.name))
                        };
                        let choices = answer.choices;
                        view! {
                            <button
                                class="button"
                                class:primary=answer.is_me
                                disabled=saving
                                on:click=move |_| decide(choices.clone())
                            >
                                {text}
                            </button>
                        }
                    })
                    .collect_view();
                view! {
                    <div>
                        <h2 id=title_id.clone()>{card.name}</h2>
                        <p class="soft">{format!("{} · {open}", card.kind)}</p>
                    </div>
                    {card
                        .is_incomplete
                        .then(|| {
                            view! {
                                <p class="hint">
                                    "Es sind noch nicht alle Änderungen hier angekommen. Vielleicht klärt sich das von selbst."
                                </p>
                            }
                        })}
                    {card
                        .questions
                        .into_iter()
                        .map(|question| {
                            let can_select = Signal::derive(move || {
                                may_resolve.get() && is_selecting.get()
                            });
                            view! { <QuestionView object question selection can_select /> }
                        })
                        .collect_view()}
                    <p role="alert" class="problem">{problem}</p>
                    <Show when=move || may_resolve.get()>
                        <div class="actions" hidden=move || is_selecting.get()>
                            {answers.clone()}
                            {needs_selection
                                .then(|| {
                                    view! {
                                        <button class="button" on:click=move |_| is_selecting.set(true)>
                                            "Einzeln auswählen"
                                        </button>
                                    }
                                })}
                        </div>
                        <div class="actions" hidden=move || !is_selecting.get()>
                            <button class="button" on:click=move |_| is_selecting.set(false)>
                                "Zurück"
                            </button>
                            <button
                                class="button primary"
                                disabled=move || saving.get() || !has_selected()
                                on:click=move |_| decide(untrack(selected).unwrap_or_default())
                            >
                                "Auswahl speichern"
                            </button>
                        </div>
                    </Show>
                }
            })
        }
    };
    view! { <section class="conflict" aria-labelledby=title_id>{body}</section> }
}

/// Reicht „die von …“ nicht für jede mögliche Antwort?
fn needs_selection(card: &Card) -> bool {
    card.questions.len() > 1
        || card
            .questions
            .iter()
            .any(|question| question.options.len() > card.answers.len())
}

fn possessive(name: &str) -> String {
    format!("Die von {name}")
}

#[component]
fn QuestionView(
    object: ObjectRef,
    question: Question,
    selection: RwSignal<BTreeMap<Id, Id>>,
    #[prop(into)] can_select: Signal<bool>,
) -> impl IntoView {
    let state = app_state();
    let conflict = question.conflict;
    let is_deletion = question.scope == Scope::Deletion;
    let is_content = question.scope == Scope::Field(FileField::Content.of_file());
    let versions = move || {
        let route = Route::FileConflict(object.project, object.object);
        let label = if is_content {
            "Fassungen vergleichen"
        } else {
            "Fassung ansehen"
        };
        // Geht es nur um den Namen, gibt es keine Fassungen.
        let is_shown = is_content || (is_deletion && has_versions(state, object));
        is_shown.then(|| view! { <a class="button" href=route.to_string()>{label}</a> })
    };
    let history = match question.scope {
        Scope::Field(field) => Some(view! { <HistoryButton object field /> }),
        Scope::Deletion => None,
    };
    let options = question
        .options
        .into_iter()
        .map(|option| {
            let keep = option.choice.keep;
            view! {
                <label class="option" class:on=option.is_provisional>
                    <Show when=move || can_select.get()>
                        <input
                            type="radio"
                            name=conflict.to_string()
                            prop:checked=move || selection.read().get(&conflict) == Some(&keep)
                            on:change=move |_| {
                                selection.update(|chosen| { chosen.insert(conflict, keep); });
                            }
                        />
                    </Show>
                    <OptionText option=option.clone() />
                </label>
            }
        })
        .collect_view();
    view! {
        <fieldset class="question">
            <legend>{question.label}</legend>
            <div class="options">{options}</div>
            {versions}
            {history}
        </fieldset>
    }
}

#[component]
fn OptionText(option: Candidate) -> impl IntoView {
    let people = option
        .people
        .into_iter()
        .map(|(name, time)| view! { <span>{format!("{name}, {}", time_text(time))}</span> })
        .collect_view();
    view! {
        <span class="row-text">
            <b class="note-text">{option.value}</b>
            {people}
            {option.is_provisional.then(|| view! { <span class="badge">"Gilt vorläufig"</span> })}
        </span>
    }
}

pub async fn decide(state: AppState, choices: &[Choice], object: ObjectRef) -> Result<(), String> {
    match state.decide(choices).await {
        Ok(Ok(())) => {
            let cards = state.conflicts.get_untracked();
            let open = cards
                .iter()
                .find(|card| card.object == object)
                .map_or(0, |card| card.questions.len());
            state.notify(match open {
                0 => "Entschieden.".to_owned(),
                open => format!(
                    "Entschieden. {} noch offen.",
                    count(open as i64, "Angabe ist", "Angaben sind")
                ),
            });
            Ok(())
        }
        Ok(Err(reason)) => {
            // Zeigt, was inzwischen gilt.
            state.reload().await;
            Err(state.data.with_untracked(|data| match data {
                Data::Ready(snapshot) => rejected_text(snapshot, &reason),
                _ => reason.to_string(),
            }))
        }
        Err(error) => Err(format!("Nicht gespeichert. {error}")),
    }
}
