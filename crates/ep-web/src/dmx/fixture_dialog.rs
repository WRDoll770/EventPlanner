use ep_core::{Id, ObjectRef};
use ep_planner::{PatchDraft, Problem, field, object};
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::Fixture;

use super::{
    full_name,
    position::{Position, PositionFields},
};
use crate::{
    dialog::DialogFrame,
    power::{
        plan_of,
        remove::Remove,
        save::{edit, error_for, show_failure, write},
    },
    state::app_state,
};

const ADDRESS_ERROR: &str = "fixture-address-error";

/// Ändert Position und Adressen eines Geräts.
#[component]
pub fn FixtureDialog(project: Id, fixture: Fixture) -> impl IntoView {
    let state = app_state();
    let kind = plan_of(state, project).with_untracked(|plan| {
        let mut types = plan.types.iter();
        types.find(|kind| kind.id == fixture.type_id).cloned()
    });
    let kind = StoredValue::new(kind.unwrap_or_default());
    let title = full_name(&fixture);
    let removable = fixture.clone();
    let original = StoredValue::new(PatchDraft::new(&fixture, &kind.read_value()));
    let form = Form::new(&original.get_value());
    let seen = StoredValue::new(fixture);
    let problems = RwSignal::new(Vec::<Problem>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let before = seen.get_value();
        let checked = form.draft().check(&before, &kind.read_value());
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
            let id = before.id.parse().unwrap_or(Id::from_u128(0));
            let object = ObjectRef {
                project,
                object: id,
            };
            let result = write(state, project, |history| {
                edit(history, object, &before, &new)
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Gerät gespeichert.");
                }
                Err(failure) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, id, |merged| {
                        form.fill(&PatchDraft::new(merged, &kind.read_value()));
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    let address_error = error_for(problems, field::FIXTURE_PATCH);
    let channels = kind.read_value().channels.clone();
    let has_dmx = !channels.is_empty();
    let is_single = channels.len() == 1;
    let addresses = channels
        .into_iter()
        .enumerate()
        .map(move |(index, channels)| {
            let part = if is_single {
                String::new()
            } else {
                format!(" {}", index + 1)
            };
            view! {
                <label>
                    {format!("Adresse{part}, {channels} Kanäle")}
                    <input
                        autocomplete="off"
                        placeholder="Zum Beispiel 2.101"
                        aria-describedby=ADDRESS_ERROR
                        aria-invalid=move || address_error.read().is_some().then_some("true")
                        prop:value=move || form.addresses.read().get(index).cloned()
                        on:input=move |event| {
                            if let Some(address) = form.addresses.write().get_mut(index) {
                                *address = event_target_value(&event);
                            }
                        }
                    />
                </label>
            }
        });

    view! {
        <DialogFrame
            title="Gerät bearbeiten"
            is_dirty=move |()| form.draft() != original.get_value()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <p><b>{title}</b></p>
                {if has_dmx {
                    view! {
                        <div class="outputs wide">{addresses.collect_view()}</div>
                        <p id=ADDRESS_ERROR class="problem">{address_error}</p>
                        <p class="soft">
                            "Universum und Adresse mit Punkt dazwischen. Leer lassen, wenn der Vorschlag eine vergeben soll."
                        </p>
                        <label class="check">
                            <input type="checkbox" bind:checked=form.shared_address />
                            <span class="row-text">
                                <b>"Multipatch"</b>
                                <span>"Teilt sich die Adresse absichtlich mit gleichen Geräten"</span>
                            </span>
                        </label>
                    }
                        .into_any()
                } else {
                    view! {
                        <p class="soft">
                            "Für diesen Gerätetyp sind keine DMX-Kanäle eingetragen. Das geht unter „Gerätetypen“."
                        </p>
                    }
                        .into_any()
                }}
                <PositionFields position=form.position problems />
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    {object(project, &removable.id)
                        .map(|object| {
                            view! {
                                <Remove
                                    project
                                    object
                                    seen=removable
                                    question="Das Gerät verschwindet aus dem Plan, auch beim Strom."
                                    others=move |()| Vec::new()
                                />
                            }
                        })}
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

/// Die Eingaben im Fenster.
#[derive(Clone, Copy)]
struct Form {
    position: Position,
    addresses: RwSignal<Vec<String>>,
    shared_address: RwSignal<bool>,
}

impl Form {
    fn new(draft: &PatchDraft) -> Self {
        Self {
            position: Position::new(&draft.position),
            addresses: RwSignal::new(draft.addresses.clone()),
            shared_address: RwSignal::new(draft.shared_address),
        }
    }

    fn fill(self, draft: &PatchDraft) {
        self.position.fill(&draft.position);
        self.addresses.set(draft.addresses.clone());
        self.shared_address.set(draft.shared_address);
    }

    fn draft(self) -> PatchDraft {
        PatchDraft {
            position: self.position.texts(),
            addresses: self.addresses.get_untracked(),
            shared_address: self.shared_address.get_untracked(),
        }
    }
}
