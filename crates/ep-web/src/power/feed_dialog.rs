use ep_core::{Id, ObjectRef};
use ep_planner::{FeedDraft, Problem, create, field, object};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::Feed;

use super::{
    cable::{CableFields, CableForm},
    remove::Remove,
    save::{edit, error_for, not_saved, show_failure, write},
};
use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    state::{app_state, on},
};

/// Übliche Anschlüsse: Name, Nennstrom, Drehstrom, Stromkreise je Phase.
/// Die Stromkreise sind nur ein Anfang, sie hängen vom Verteiler ab.
const PRESETS: [(&str, u32, bool, u32); 6] = [
    ("Schuko 16 A", 16, false, 1),
    ("CEE 16 A, Drehstrom", 16, true, 1),
    ("CEE 32 A, Drehstrom", 32, true, 2),
    ("CEE 63 A, Drehstrom", 63, true, 4),
    ("CEE 125 A, Drehstrom", 125, true, 8),
    ("CEE 32 A, einphasig", 32, false, 2),
];

const NAME: &str = "feed-name";
const PRESET: &str = "feed-preset";
const AMPS: &str = "feed-amps";
const FUSE: &str = "feed-fuse";
const CIRCUITS: &str = "feed-circuits";
const CIRCUIT_AMPS: &str = "feed-circuit-amps";
const OUTLETS: &str = "feed-outlets";
const OUTLET_AMPS: &str = "feed-outlet-amps";

/// Legt eine Zuleitung an oder bearbeitet sie.
#[component]
pub fn FeedDialog(project: Id, feed: Option<Feed>) -> impl IntoView {
    let state = app_state();
    let is_new = feed.is_none();
    let removable = feed.clone();
    let original = StoredValue::new(feed.as_ref().map_or_else(new_draft, FeedDraft::from));
    let form = Form::new(&original.get_value());
    let seen = StoredValue::new(feed);
    let problems = RwSignal::new(Vec::<Problem>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let checked = form.draft().check();
        problems.set(checked.as_ref().err().cloned().unwrap_or_default());
        let Ok(new) = checked else {
            problem.set(Some("Bitte prüf die markierten Angaben.".to_owned()));
            return;
        };
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let before = seen.get_value();
            let id = match before.as_ref().map(|feed| feed.id.parse()) {
                Some(Ok(id)) => Ok(id),
                _ => new_id(),
            };
            let result = match id {
                Err(error) => Err((Id::from_u128(0), not_saved(error))),
                Ok(id) => write(state, project, |history| {
                    let object = ObjectRef {
                        project,
                        object: id,
                    };
                    match &before {
                        None => Ok(on(object, create(&new))),
                        Some(before) => edit(history, object, before, &new),
                    }
                })
                .await
                .map_err(|failure| (id, failure)),
            };
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Zuleitung gespeichert.");
                }
                Err((id, failure)) => {
                    let mut known = before.unwrap_or_default();
                    let text = show_failure(failure, &mut known, &new, id, |feed| {
                        form.fill(&feed.into());
                    });
                    if !is_new {
                        seen.set_value(Some(known));
                    }
                    problem.set(Some(text));
                }
            }
        });
    };

    let name_error = error_for(problems, field::FEED_NAME);
    let amps_error = error_for(problems, field::FEED_MILLIAMPS);
    let fuse_error = error_for(problems, field::FEED_FUSE);
    let circuits_error = error_for(problems, field::FEED_CIRCUITS);
    let circuit_amps_error = error_for(problems, field::FEED_CIRCUIT_MILLIAMPS);
    let outlets_error = error_for(problems, field::FEED_OUTLETS);
    let outlet_amps_error = error_for(problems, field::FEED_OUTLET_MILLIAMPS);

    view! {
        <DialogFrame
            title=if is_new { "Neue Zuleitung" } else { "Zuleitung bearbeiten" }
            is_dirty=move |()| form.draft() != original.get_value()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=name_error>
                    <input id=NAME autocomplete="off" placeholder="Zum Beispiel Bühne links" bind:value=form.name {..described(NAME, name_error)} />
                </Field>
                {is_new
                    .then(|| {
                        view! {
                            <Field id=PRESET label="Anschluss" error=Signal::stored(None::<String>)>
                                <select id=PRESET on:change=move |event| {
                                    let chosen = event_target_value(&event).parse::<usize>();
                                    if let Some(preset) = chosen.ok().and_then(|n| PRESETS.get(n)) {
                                        form.apply(preset);
                                    }
                                }>
                                    {PRESETS
                                        .iter()
                                        .enumerate()
                                        .map(|(index, (name, ..))| {
                                            view! { <option value=index.to_string()>{*name}</option> }
                                        })
                                        .collect_view()}
                                </select>
                            </Field>
                        }
                    })}
                <div class="pair">
                    <Field id=AMPS label="Nennstrom in A" error=amps_error>
                        <input id=AMPS inputmode="decimal" autocomplete="off" bind:value=form.amps {..described(AMPS, amps_error)} />
                    </Field>
                    <Field id=FUSE label="Vorsicherung in A, falls kleiner" error=fuse_error>
                        <input id=FUSE inputmode="decimal" autocomplete="off" bind:value=form.fuse {..described(FUSE, fuse_error)} />
                    </Field>
                </div>
                <label class="check">
                    <input type="checkbox" bind:checked=form.three_phase />
                    <span class="row-text">
                        <b>"Drehstrom"</b>
                        <span>"Drei Phasen L1, L2 und L3"</span>
                    </span>
                </label>
                <div class="pair">
                    <Field id=CIRCUITS label="Stromkreise je Phase" error=circuits_error>
                        <input id=CIRCUITS inputmode="numeric" autocomplete="off" bind:value=form.circuits {..described(CIRCUITS, circuits_error)} />
                    </Field>
                    <Field id=CIRCUIT_AMPS label="Absicherung je Stromkreis in A" error=circuit_amps_error>
                        <input id=CIRCUIT_AMPS inputmode="decimal" autocomplete="off" bind:value=form.circuit_amps {..described(CIRCUIT_AMPS, circuit_amps_error)} />
                    </Field>
                </div>
                <Show when=move || form.three_phase.get()>
                    <div class="pair">
                        <Field id=OUTLETS label="Drehstromanschlüsse" error=outlets_error>
                            <input id=OUTLETS inputmode="numeric" autocomplete="off" bind:value=form.outlets {..described(OUTLETS, outlets_error)} />
                        </Field>
                        <Field id=OUTLET_AMPS label="Absicherung je Drehstromanschluss in A" error=outlet_amps_error>
                            <input id=OUTLET_AMPS inputmode="decimal" autocomplete="off" bind:value=form.outlet_amps {..described(OUTLET_AMPS, outlet_amps_error)} />
                        </Field>
                    </div>
                </Show>
                <CableFields form=form.cable problems />
                <p class="soft">
                    "Einfache Länge vom Anschluss bis zum Verteiler, gerechnet als Kupfer. Fehlt etwas, wird der Spannungsfall nicht geprüft."
                </p>
                <p class="soft">"Wie viele Stromkreise es gibt, steht am Verteiler. Bitte prüf die Vorgabe."</p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    {removable
                        .and_then(|feed| {
                            let object = object(project, &feed.id)?;
                            Some(view! {
                                <Remove
                                    project
                                    object
                                    seen=feed
                                    question="Geräte an dieser Zuleitung bleiben und haben danach keinen Stromkreis."
                                    others=move |()| Vec::new()
                                />
                            })
                        })}
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

fn new_draft() -> FeedDraft {
    let mut draft = FeedDraft::from(&Feed::default());
    draft.name.clear();
    draft
}

/// Die Eingaben im Fenster.
#[derive(Clone, Copy)]
struct Form {
    name: RwSignal<String>,
    amps: RwSignal<String>,
    three_phase: RwSignal<bool>,
    fuse: RwSignal<String>,
    circuits: RwSignal<String>,
    circuit_amps: RwSignal<String>,
    outlets: RwSignal<String>,
    outlet_amps: RwSignal<String>,
    cable: CableForm,
}

impl Form {
    fn new(draft: &FeedDraft) -> Self {
        let form = Self {
            name: RwSignal::default(),
            amps: RwSignal::default(),
            three_phase: RwSignal::default(),
            fuse: RwSignal::default(),
            circuits: RwSignal::default(),
            circuit_amps: RwSignal::default(),
            outlets: RwSignal::default(),
            outlet_amps: RwSignal::default(),
            cable: CableForm::default(),
        };
        form.fill(draft);
        form
    }

    fn fill(self, draft: &FeedDraft) {
        self.name.set(draft.name.clone());
        self.amps.set(draft.amps.clone());
        self.three_phase.set(draft.three_phase);
        self.fuse.set(draft.fuse.clone());
        self.circuits.set(draft.circuits_per_phase.clone());
        self.circuit_amps.set(draft.circuit_amps.clone());
        self.outlets.set(draft.outlets.clone());
        self.outlet_amps.set(draft.outlet_amps.clone());
        self.cable.fill(&draft.cable);
    }

    fn apply(self, (_, amps, three_phase, circuits): &(&str, u32, bool, u32)) {
        self.amps.set(amps.to_string());
        self.three_phase.set(*three_phase);
        self.circuits.set(circuits.to_string());
    }

    fn draft(self) -> FeedDraft {
        FeedDraft {
            name: self.name.get_untracked(),
            amps: self.amps.get_untracked(),
            three_phase: self.three_phase.get_untracked(),
            fuse: self.fuse.get_untracked(),
            circuits_per_phase: self.circuits.get_untracked(),
            circuit_amps: self.circuit_amps.get_untracked(),
            outlets: self.outlets.get_untracked(),
            outlet_amps: self.outlet_amps.get_untracked(),
            cable: self.cable.draft(),
        }
    }
}
