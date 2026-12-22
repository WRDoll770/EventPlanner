use ep_core::{
    Date, Day, Id, StockItem, StockUnit, UnitDetails, UnitDraft, UnitError, UnitField, UpdateError,
};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    form::{Field, changed_text, described, focus, is_unreadable},
    format,
    state::{AppState, Deletion, Dialog, app_state, on},
};

/// Erfasst ein einzelnes Gerät zu `material` oder bearbeitet `unit`.
#[component]
pub fn UnitDialog(material: Id, unit: Option<StockUnit>) -> impl IntoView {
    let state = app_state();
    let is_new = unit.is_none();
    let form = Form::new(unit.as_ref());
    // Der Stand, den die Person gesehen hat.
    let seen = RwSignal::new(unit);
    let errors = RwSignal::new(Vec::<UnitError>::new());
    let date_error = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let is_dirty = move |()| {
        let original = seen
            .get_untracked()
            .as_ref()
            .map_or_else(UnitDraft::default, UnitDraft::from);
        form.draft() != original || form.has_wrong_date()
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let has_wrong_date = form.has_wrong_date();
        date_error.set(
            has_wrong_date
                .then(|| "Bitte gib das ganze Datum ein oder lass das Feld leer.".to_owned()),
        );
        let checked = form.draft().check();
        errors.set(checked.as_ref().err().cloned().unwrap_or_default());
        let details = match checked {
            Ok(details) if !has_wrong_date => details,
            Err(found)
                if found
                    .iter()
                    .any(|error| field_of(*error) == UnitField::SerialNumber) =>
            {
                return focus(SERIAL_NUMBER);
            }
            _ if has_wrong_date => return focus(INSPECTION_DATE),
            _ => return focus(NOTE),
        };
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            match save(state, material, seen.get_untracked(), details).await {
                Ok(()) => close(),
                Err(Problem::Text(text)) => problem.set(Some(text)),
                Err(Problem::Changed(now, fields)) => {
                    if let Some(before) = seen.get_untracked() {
                        let mut draft = form.draft();
                        draft.rebase(&before, &now);
                        form.fill(&draft);
                    }
                    problem.set(Some(changed_text(
                        fields.iter().map(|field| shown_value(&now, *field)),
                    )));
                    seen.set(Some(*now));
                }
            }
            saving.set(false);
        });
    };

    let error_for = move |field: UnitField| {
        Signal::derive(move || {
            let errors = errors.read();
            let error = errors.iter().find(|error| field_of(**error) == field);
            error.map(UnitError::to_string)
        })
    };
    let serial_error = error_for(UnitField::SerialNumber);
    let note_error = error_for(UnitField::Note);

    view! {
        <DialogFrame
            title=if is_new { "Gerät erfassen" } else { "Gerät bearbeiten" }
            is_dirty
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=SERIAL_NUMBER label="Seriennummer" error=serial_error>
                    <input id=SERIAL_NUMBER autocomplete="off" bind:value=form.serial_number {..described(SERIAL_NUMBER, serial_error)} />
                </Field>
                <Field id=INSPECTION_DATE label="Nächste fällige Prüfung" error=date_error>
                    <input id=INSPECTION_DATE type="date" max="9999-12-31" bind:value=form.inspection_date {..described(INSPECTION_DATE, date_error.into())} />
                </Field>
                <label class="check">
                    <input type="checkbox" bind:checked=form.defective />
                    <span class="row-text">
                        <b>"Defekt"</b>
                        <span>"Zählt nicht als verfügbar"</span>
                    </span>
                </label>
                <Field id=NOTE label="Bemerkung" error=note_error>
                    <textarea id=NOTE rows="2" bind:value=form.note {..described(NOTE, note_error)}></textarea>
                </Field>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    {(!is_new)
                        .then(|| {
                            view! {
                                <button type="button" class="button danger" on:click=move |_| {
                                    let shown = seen.get_untracked().map(Deletion::Unit);
                                    state.dialog.set(shown.map(Dialog::Delete));
                                }>"Löschen"</button>
                            }
                        })}
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

const SERIAL_NUMBER: &str = "unit-serial-number";
const INSPECTION_DATE: &str = "unit-inspection-date";
const NOTE: &str = "unit-note";

fn field_of(error: UnitError) -> UnitField {
    match error {
        UnitError::NotRecognizable => UnitField::SerialNumber,
        UnitError::TooLong(field) => field,
    }
}

fn shown_value(now: &StockUnit, field: UnitField) -> (&'static str, String) {
    match field {
        UnitField::SerialNumber => ("Seriennummer", now.serial_number.clone()),
        UnitField::InspectionDate => (
            "Nächste fällige Prüfung",
            now.inspection_date.map(format::day).unwrap_or_default(),
        ),
        UnitField::Defective => (
            "Defekt",
            if now.defective { "ja" } else { "nein" }.to_owned(),
        ),
        UnitField::Note => ("Bemerkung", now.note.clone()),
    }
}

/// Die Eingaben im Fenster.
#[derive(Clone, Copy)]
struct Form {
    serial_number: RwSignal<String>,
    inspection_date: RwSignal<String>,
    defective: RwSignal<bool>,
    note: RwSignal<String>,
}

impl Form {
    fn new(unit: Option<&StockUnit>) -> Self {
        let form = Self {
            serial_number: RwSignal::default(),
            inspection_date: RwSignal::default(),
            defective: RwSignal::default(),
            note: RwSignal::default(),
        };
        if let Some(unit) = unit {
            form.fill(&unit.into());
        }
        form
    }

    fn fill(self, draft: &UnitDraft) {
        self.serial_number.set(draft.serial_number.clone());
        self.inspection_date.set(
            draft
                .inspection_date
                .map_or_else(String::new, |day| Date::from(day).to_string()),
        );
        self.defective.set(draft.defective);
        self.note.set(draft.note.clone());
    }

    fn day(self) -> Option<Day> {
        Date::from_iso(&self.inspection_date.read_untracked())?.to_day()
    }

    /// Ein leeres Datum ist in Ordnung, ein unvollständiges nicht.
    fn has_wrong_date(self) -> bool {
        is_unreadable(INSPECTION_DATE)
            || (!self.inspection_date.read_untracked().is_empty() && self.day().is_none())
    }

    fn draft(self) -> UnitDraft {
        UnitDraft {
            serial_number: self.serial_number.get_untracked(),
            inspection_date: self.day(),
            defective: self.defective.get_untracked(),
            note: self.note.get_untracked(),
        }
    }
}

enum Problem {
    Text(String),
    /// Der jetzige Stand und die Angaben, die sich überschneiden.
    Changed(Box<StockUnit>, Vec<UnitField>),
}

async fn save(
    state: AppState,
    material: Id,
    seen: Option<StockUnit>,
    details: UnitDetails,
) -> Result<(), Problem> {
    let not_saved =
        |error: &dyn std::fmt::Display| Problem::Text(format!("Nicht gespeichert. {error}"));
    let id = match &seen {
        Some(unit) => unit.id,
        None => new_id().map_err(|error| not_saved(&error))?,
    };
    let object = StockUnit::object(id);
    let result = state
        .write(|history| {
            // Sonst entstünde ein Gerät, das nirgends mehr zu sehen ist.
            if StockItem::find(history, material).is_none() {
                return Err(Problem::Text(
                    "Nicht gespeichert. Das Material wurde inzwischen gelöscht.".to_owned(),
                ));
            }
            let Some(before) = &seen else {
                return Ok(on(object, details.create(material)));
            };
            let now = StockUnit::find(history, id);
            match (details.update(before, now.as_ref()), now) {
                (Ok(actions), _) => Ok(on(object, actions)),
                (Err(UpdateError::ChangedMeanwhile(fields)), Some(now)) => {
                    Err(Problem::Changed(Box::new(now), fields))
                }
                (Err(_), _) => Err(Problem::Text(
                    "Nicht gespeichert. Das Gerät wurde inzwischen gelöscht.".to_owned(),
                )),
            }
        })
        .await
        .map_err(|error| not_saved(&error))?;
    result?;
    state.notify("Gerät gespeichert.");
    Ok(())
}
