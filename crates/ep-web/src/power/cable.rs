use ep_core::{Id, UpdateError};
use ep_planner::{
    CABLE_AREA, CABLE_LENGTH, CableDraft, Problem, circuit_cable, circuit_label, number_text,
    update_circuit_cable,
};
use leptos::{ev, prelude::*, task::spawn_local};
use planner_core::{
    model::Cable,
    voltage_drop::{DropStatus, VoltageDrop},
};

use super::{
    page::plan_of,
    save::{Failure, error_for, not_saved, write},
};
use crate::{
    dialog::DialogFrame,
    form::{Field, changed_text, described},
    state::app_state,
};

const LENGTH: &str = "cable-length";
const AREA: &str = "cable-area";

/// Zum Beispiel „Leitung 25 m, 2,5 mm²“. Leer, wenn nichts eingetragen ist.
pub fn cable_text(cable: &Cable) -> String {
    let length = cable.length_m.map(|m| format!("{} m", number_text(m)));
    let area = cable
        .area_mm2
        .map(|mm2| format!("{} mm²", number_text(mm2)));
    let parts: Vec<String> = length.into_iter().chain(area).collect();
    if parts.is_empty() {
        String::new()
    } else {
        format!("Leitung {}", parts.join(", "))
    }
}

/// Das Ergebnis als ganzer Satzteil und ob es ein Problem ist.
pub fn drop_text(drop: &VoltageDrop) -> (String, bool) {
    match drop.status {
        DropStatus::NotChecked => (format!("Spannungsfall {}", drop.text), false),
        DropStatus::Ok => (drop.text.clone(), false),
        DropStatus::TooHigh => (drop.text.clone(), true),
    }
}

/// Die Eingaben für eine Leitung.
#[derive(Clone, Copy, Default)]
pub struct CableForm {
    length: RwSignal<String>,
    area: RwSignal<String>,
}

impl CableForm {
    pub fn fill(self, draft: &CableDraft) {
        self.length.set(draft.length.clone());
        self.area.set(draft.area.clone());
    }

    pub fn draft(self) -> CableDraft {
        CableDraft {
            length: self.length.get_untracked(),
            area: self.area.get_untracked(),
        }
    }
}

#[component]
pub fn CableFields(form: CableForm, problems: RwSignal<Vec<Problem>>) -> impl IntoView {
    let length_error = error_for(problems, CABLE_LENGTH);
    let area_error = error_for(problems, CABLE_AREA);
    view! {
        <div class="pair">
            <Field id=LENGTH label="Länge der Leitung in m" error=length_error>
                <input id=LENGTH inputmode="decimal" autocomplete="off" placeholder="Unbekannt" bind:value=form.length {..described(LENGTH, length_error)} />
            </Field>
            <Field id=AREA label="Querschnitt in mm²" error=area_error>
                <input id=AREA inputmode="decimal" autocomplete="off" placeholder="Unbekannt" bind:value=form.area {..described(AREA, area_error)} />
            </Field>
        </div>
    }
}

/// Trägt die Leitung vom Verteiler bis zum letzten Gerät eines Stromkreises ein.
#[component]
pub fn CableDialog(project: Id, circuit: String, cable: Cable) -> impl IntoView {
    let state = app_state();
    let name = plan_of(state, project)
        .with_untracked(|plan| circuit_label(plan, &circuit))
        .unwrap_or_default();
    let circuit = StoredValue::new(circuit);
    let form = CableForm::default();
    form.fill(&(&cable).into());
    let seen = StoredValue::new(cable);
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
            let result = write(state, project, |history| {
                let circuit = circuit.get_value();
                update_circuit_cable(history, project, &circuit, &before, &new).map_err(|error| {
                    match (error, circuit_cable(history, project, &circuit)) {
                        (UpdateError::ChangedMeanwhile(_), Some(now)) => {
                            Failure::Changed(Box::new(now), Vec::new())
                        }
                        _ => not_saved("Diesen Stromkreis gibt es nicht mehr."),
                    }
                })
            })
            .await;
            saving.set(false);
            match result {
                Ok(()) => {
                    close();
                    state.notify("Leitung gespeichert.");
                }
                Err(Failure::Text(text)) => problem.set(Some(text)),
                Err(Failure::Changed(now, _)) => {
                    let draft = CableDraft::from(&*now);
                    problem.set(Some(changed_text([
                        ("Länge in m", draft.length),
                        ("Querschnitt in mm²", draft.area),
                    ])));
                    seen.set_value(*now);
                }
            }
        });
    };

    view! {
        <DialogFrame
            title="Leitung eintragen"
            is_dirty=move |()| form.draft() != CableDraft::from(&seen.get_value())
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <p><b>{name}</b></p>
                <CableFields form problems />
                <p class="soft">
                    "Einfache Länge vom Verteiler bis zum letzten Gerät, gerechnet als Kupfer. Fehlt etwas, wird der Spannungsfall nicht geprüft."
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}
