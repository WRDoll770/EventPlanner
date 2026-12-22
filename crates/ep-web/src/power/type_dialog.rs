use ep_core::{Id, ObjectRef};
use ep_planner::{
    MAX_NEW_FIXTURES, Problem, TypeDraft, create, field, load, new_fixtures, object, read_count,
};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::{FixtureType, Trade};

use super::{
    TRADES,
    page::plan_of,
    remove::Remove,
    save::{edit, error_for, not_saved, show_failure, write},
};
use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    format::count,
    state::{app_state, on},
};

const NAME: &str = "type-name";
const TRADE: &str = "type-trade";
const WATTS: &str = "type-watts";
const COUNT: &str = "type-count";
const COS_PHI: &str = "type-cos-phi";
const CHANNELS: &str = "type-channels";
/// Die Anzahl ist kein Feld im Verlauf.
const COUNT_FIELD: &str = "count";

/// Legt einen Gerätetyp mit Geräten an oder bearbeitet ihn.
#[component]
pub fn TypeDialog(project: Id, kind: Option<FixtureType>) -> impl IntoView {
    let state = app_state();
    let is_new = kind.is_none();
    let removable = kind.clone();
    let base = kind.unwrap_or_default();
    let original = StoredValue::new(TypeDraft::from(&base));
    let form = Form::new(&original.get_value());
    let first_amount = if is_new { "1" } else { "" };
    form.amount.set(first_amount.to_owned());
    let seen = StoredValue::new(base);
    let problems = RwSignal::new(Vec::<Problem>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let before = seen.get_value();
        let checked = form.draft().check(&before);
        let mut found = checked.as_ref().err().cloned().unwrap_or_default();
        let amount = read_count(&form.amount.read_untracked(), MAX_NEW_FIXTURES)
            .filter(|amount| !is_new || *amount > 0);
        if amount.is_none() {
            let first = u32::from(is_new);
            found.push((
                COUNT_FIELD,
                format!("Bitte gib eine ganze Zahl von {first} bis {MAX_NEW_FIXTURES} ein."),
            ));
        }
        problems.set(found);
        let (Ok(mut new), Some(amount)) = (checked, amount) else {
            problem.set(Some("Bitte prüf die markierten Angaben.".to_owned()));
            return;
        };
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            let ids: Result<Vec<Id>, _> = (0..=amount).map(|_| new_id()).collect();
            let result = match ids {
                Err(error) => Err((Id::from_u128(0), not_saved(error))),
                Ok(mut ids) => {
                    let fresh = ids.remove(0);
                    let id = if is_new {
                        fresh
                    } else {
                        before.id.parse().unwrap_or(fresh)
                    };
                    new.id = id.to_string();
                    write(state, project, |history| {
                        let object = ObjectRef {
                            project,
                            object: id,
                        };
                        let mut changes = if is_new {
                            on(object, create(&new))
                        } else {
                            edit(history, object, &before, &new)?
                        };
                        let plan = load(history, project);
                        for (object, fixture) in new_fixtures(&plan, &new, ids.clone()) {
                            let object = ObjectRef { project, object };
                            changes.extend(on(object, create(&fixture)));
                        }
                        Ok(changes)
                    })
                    .await
                    .map_err(|failure| (id, failure))
                }
            };
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Geräte gespeichert.");
                }
                Err((id, failure)) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, id, |merged| {
                        form.fill(&merged.into());
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    let name_error = error_for(problems, field::TYPE_NAME);
    let watts_error = error_for(problems, field::TYPE_MILLIWATTS);
    let cos_phi_error = error_for(problems, field::TYPE_COS_PHI);
    let channels_error = error_for(problems, field::TYPE_CHANNELS);
    let count_error = error_for(problems, COUNT_FIELD);

    view! {
        <DialogFrame
            title=if is_new { "Geräte anlegen" } else { "Gerätetyp bearbeiten" }
            is_dirty=move |()| {
                form.draft() != original.get_value() || *form.amount.read_untracked() != first_amount
            }
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Gerätetyp" error=name_error>
                    <input id=NAME autocomplete="off" placeholder="Zum Beispiel Aktivbox 15 Zoll" bind:value=form.name {..described(NAME, name_error)} />
                </Field>
                <div class="pair">
                    <Field id=TRADE label="Gewerk" error=Signal::stored(None::<String>)>
                        <select id=TRADE on:change=move |event| {
                            let chosen = event_target_value(&event);
                            if let Some(one) = TRADES.into_iter().find(|one| one.label() == chosen) {
                                form.trade.set(one);
                            }
                        }>
                            {TRADES
                                .into_iter()
                                .map(|one: Trade| {
                                    view! {
                                        <option value=one.label() prop:selected=move || form.trade.get() == one>
                                            {one.label()}
                                        </option>
                                    }
                                })
                                .collect_view()}
                        </select>
                    </Field>
                    <Field id=WATTS label="Leistung je Gerät in W" error=watts_error>
                        <input id=WATTS inputmode="decimal" autocomplete="off" placeholder="Unbekannt" bind:value=form.watts {..described(WATTS, watts_error)} />
                    </Field>
                    <Field
                        id=COUNT
                        label=if is_new { "Anzahl" } else { "Weitere Geräte dazu" }
                        error=count_error
                    >
                        <input id=COUNT inputmode="numeric" autocomplete="off" placeholder="0" bind:value=form.amount {..described(COUNT, count_error)} />
                    </Field>
                    <Field id=COS_PHI label="Leistungsfaktor, falls bekannt" error=cos_phi_error>
                        <input id=COS_PHI inputmode="decimal" autocomplete="off" placeholder="Wie in den Annahmen" bind:value=form.cos_phi {..described(COS_PHI, cos_phi_error)} />
                    </Field>
                    <Field id=CHANNELS label="DMX-Kanäle je Gerät" error=channels_error>
                        <input id=CHANNELS autocomplete="off" placeholder="Kein DMX" bind:value=form.channels {..described(CHANNELS, channels_error)} />
                    </Field>
                </div>
                <label class="check">
                    <input type="checkbox" bind:checked=form.three_phase />
                    <span class="row-text">
                        <b>"Braucht Drehstrom"</b>
                        <span>"Zum Beispiel Kettenzüge oder große Dimmer"</span>
                    </span>
                </label>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    {removable
                        .and_then(|kind| {
                            let object = object(project, &kind.id)?;
                            let plan = plan_of(state, project);
                            let id = kind.id.clone();
                            let fixtures = Memo::new(move |_| {
                                let plan = plan.read();
                                let own = plan.fixtures.iter().filter(|one| one.type_id == id);
                                own.map(|one| one.id.clone()).collect::<Vec<_>>()
                            });
                            let question = Signal::derive(move || {
                                let own = fixtures.read().len() as i64;
                                format!(
                                    "{} dieses Typs verschwinden mit.",
                                    count(own, "Gerät", "Geräte"),
                                )
                            });
                            Some(view! {
                                <Remove
                                    project
                                    object
                                    seen=kind
                                    question
                                    others=move |()| {
                                        let own = fixtures.get_untracked();
                                        own.iter()
                                            .filter_map(|id| ep_planner::object(project, id))
                                            .collect()
                                    }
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

/// Die Eingaben im Fenster.
#[derive(Clone, Copy)]
struct Form {
    name: RwSignal<String>,
    trade: RwSignal<Trade>,
    watts: RwSignal<String>,
    cos_phi: RwSignal<String>,
    three_phase: RwSignal<bool>,
    channels: RwSignal<String>,
    /// Wie viele Geräte dazukommen.
    amount: RwSignal<String>,
}

impl Form {
    fn new(draft: &TypeDraft) -> Self {
        let form = Self {
            name: RwSignal::default(),
            trade: RwSignal::default(),
            watts: RwSignal::default(),
            cos_phi: RwSignal::default(),
            three_phase: RwSignal::default(),
            channels: RwSignal::default(),
            amount: RwSignal::default(),
        };
        form.fill(draft);
        form
    }

    fn fill(self, draft: &TypeDraft) {
        self.name.set(draft.name.clone());
        self.trade.set(draft.trade);
        self.watts.set(draft.watts.clone());
        self.cos_phi.set(draft.cos_phi.clone());
        self.three_phase.set(draft.three_phase);
        self.channels.set(draft.channels.clone());
    }

    fn draft(self) -> TypeDraft {
        TypeDraft {
            name: self.name.get_untracked(),
            trade: self.trade.get_untracked(),
            watts: self.watts.get_untracked(),
            cos_phi: self.cos_phi.get_untracked(),
            three_phase: self.three_phase.get_untracked(),
            channels: self.channels.get_untracked(),
        }
    }
}
