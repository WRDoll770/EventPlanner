use ep_core::{Id, Project};
use ep_planner::{Problem, SettingsDraft, field};
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::model::Settings;

use super::{
    page::plan_of,
    save::{edit, error_for, show_failure, write},
};
use crate::{
    dialog::DialogFrame,
    form::{Field, described},
    state::app_state,
};

const VOLTAGE: &str = "power-voltage";
const COS_PHI: &str = "power-cos-phi";
const RESERVE: &str = "power-reserve";
const SIMULTANEITY: &str = "power-simultaneity";
const IMBALANCE: &str = "power-imbalance";
const MAX_PER_CIRCUIT: &str = "power-max-per-circuit";
const VOLTAGE_DROP: &str = "power-voltage-drop";

/// Ändert, womit gerechnet wird.
#[component]
pub fn SettingsDialog(project: Id) -> impl IntoView {
    let state = app_state();
    let before = plan_of(state, project).with_untracked(|plan| plan.settings.clone());
    let form = Form::new(&before);
    let seen = StoredValue::new(before);
    let problems = RwSignal::new(Vec::<Problem>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let before = seen.get_value();
        let checked = form.draft().check(&before);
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
            let object = Project::object(project);
            let result = write(state, project, |history| {
                edit(history, object, &before, &new)
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Annahmen gespeichert.");
                }
                Err(failure) => {
                    let mut known = before;
                    let text = show_failure(failure, &mut known, &new, project, |merged| {
                        form.fill(&merged.into());
                    });
                    seen.set_value(known);
                    problem.set(Some(text));
                }
            }
        });
    };

    let voltage_error = error_for(problems, field::VOLTAGE);
    let cos_phi_error = error_for(problems, field::COS_PHI);
    let reserve_error = error_for(problems, field::RESERVE);
    let simultaneity_error = error_for(problems, field::SIMULTANEITY);
    let imbalance_error = error_for(problems, field::IMBALANCE);
    let max_error = error_for(problems, field::MAX_PER_CIRCUIT);
    let drop_error = error_for(problems, field::MAX_VOLTAGE_DROP);

    view! {
        <DialogFrame
            title="Annahmen"
            is_dirty=move |()| form.draft() != SettingsDraft::from(&seen.get_value())
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <div class="pair">
                    <Field id=VOLTAGE label="Spannung gegen Neutralleiter in V" error=voltage_error>
                        <input id=VOLTAGE inputmode="decimal" autocomplete="off" bind:value=form.voltage {..described(VOLTAGE, voltage_error)} />
                    </Field>
                    <Field id=COS_PHI label="Leistungsfaktor" error=cos_phi_error>
                        <input id=COS_PHI inputmode="decimal" autocomplete="off" bind:value=form.cos_phi {..described(COS_PHI, cos_phi_error)} />
                    </Field>
                    <Field id=RESERVE label="Reserve in %" error=reserve_error>
                        <input id=RESERVE inputmode="decimal" autocomplete="off" bind:value=form.reserve {..described(RESERVE, reserve_error)} />
                    </Field>
                    <Field id=SIMULTANEITY label="Gleichzeitigkeit in %" error=simultaneity_error>
                        <input id=SIMULTANEITY inputmode="decimal" autocomplete="off" bind:value=form.simultaneity {..described(SIMULTANEITY, simultaneity_error)} />
                    </Field>
                    <Field id=IMBALANCE label="Schieflast melden ab %" error=imbalance_error>
                        <input id=IMBALANCE inputmode="decimal" autocomplete="off" bind:value=form.max_imbalance {..described(IMBALANCE, imbalance_error)} />
                    </Field>
                    <Field id=MAX_PER_CIRCUIT label="Höchstens Geräte je Stromkreis" error=max_error>
                        <input id=MAX_PER_CIRCUIT inputmode="numeric" autocomplete="off" placeholder="Unbegrenzt" bind:value=form.max_per_circuit {..described(MAX_PER_CIRCUIT, max_error)} />
                    </Field>
                    <Field id=VOLTAGE_DROP label="Spannungsfall melden über %" error=drop_error>
                        <input id=VOLTAGE_DROP inputmode="decimal" autocomplete="off" bind:value=form.max_voltage_drop {..described(VOLTAGE_DROP, drop_error)} />
                    </Field>
                </div>
                <p class="soft">
                    "Die Gleichzeitigkeit gilt nur für Zuleitungen, nie für einzelne Stromkreise."
                </p>
                <p class="soft">
                    "Beim Spannungsfall gelten nach DIN VDE 0100-520 höchstens 4 % vom Hausanschluss bis zum Gerät. Gerechnet wird erst ab deinem Anschluss. Ist der Weg im Haus lang, nimm einen kleineren Wert."
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| {
                        form.fill(&(&Settings::default()).into());
                    }>"Vorgaben einsetzen"</button>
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
    voltage: RwSignal<String>,
    cos_phi: RwSignal<String>,
    reserve: RwSignal<String>,
    simultaneity: RwSignal<String>,
    max_imbalance: RwSignal<String>,
    max_per_circuit: RwSignal<String>,
    max_voltage_drop: RwSignal<String>,
}

impl Form {
    fn new(settings: &Settings) -> Self {
        let form = Self {
            voltage: RwSignal::default(),
            cos_phi: RwSignal::default(),
            reserve: RwSignal::default(),
            simultaneity: RwSignal::default(),
            max_imbalance: RwSignal::default(),
            max_per_circuit: RwSignal::default(),
            max_voltage_drop: RwSignal::default(),
        };
        form.fill(&settings.into());
        form
    }

    fn fill(self, draft: &SettingsDraft) {
        self.voltage.set(draft.voltage.clone());
        self.cos_phi.set(draft.cos_phi.clone());
        self.reserve.set(draft.reserve.clone());
        self.simultaneity.set(draft.simultaneity.clone());
        self.max_imbalance.set(draft.max_imbalance.clone());
        self.max_per_circuit.set(draft.max_per_circuit.clone());
        self.max_voltage_drop.set(draft.max_voltage_drop.clone());
    }

    fn draft(self) -> SettingsDraft {
        SettingsDraft {
            voltage: self.voltage.get_untracked(),
            cos_phi: self.cos_phi.get_untracked(),
            reserve: self.reserve.get_untracked(),
            simultaneity: self.simultaneity.get_untracked(),
            max_imbalance: self.max_imbalance.get_untracked(),
            max_per_circuit: self.max_per_circuit.get_untracked(),
            max_voltage_drop: self.max_voltage_drop.get_untracked(),
        }
    }
}
