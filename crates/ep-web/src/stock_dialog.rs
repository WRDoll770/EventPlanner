use ep_core::{StockDetails, StockDraft, StockError, StockField, StockItem, UpdateError};
use ep_web_store::new_id;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    dialog::DialogFrame,
    form::{Field, changed_text, described, focus},
    state::{AppState, app_state, on},
    stock_list::places,
};

/// Legt Material an oder bearbeitet `item`.
#[component]
pub fn StockDialog(item: Option<StockItem>) -> impl IntoView {
    let state = app_state();
    let is_new = item.is_none();
    let form = Form::new(item.as_ref());
    // Der Stand, den die Person gesehen hat.
    let seen = RwSignal::new(item);
    let errors = RwSignal::new(Vec::<StockError>::new());
    let problem = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let close = move || state.dialog.set(None);

    let is_dirty = move |()| {
        let original = seen
            .get_untracked()
            .as_ref()
            .map_or_else(StockDraft::default, StockDraft::from);
        form.draft() != original
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let details = match form.draft().check() {
            Ok(details) => details,
            Err(found) => {
                let first = found.first().copied();
                errors.set(found);
                if let Some(error) = first {
                    focus(input_id(field_of(error)));
                }
                return;
            }
        };
        errors.set(Vec::new());
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            match save(state, seen.get_untracked(), details).await {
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

    let error_for = move |field: StockField| {
        Signal::derive(move || {
            let errors = errors.read();
            let error = errors.iter().find(|error| field_of(**error) == field);
            error.map(StockError::to_string)
        })
    };
    let title_error = error_for(StockField::Title);
    let quantity_error = error_for(StockField::Quantity);
    let place_error = error_for(StockField::Place);
    let description_error = error_for(StockField::Description);
    let specifics_error = error_for(StockField::Specifics);

    view! {
        <DialogFrame
            title=if is_new { "Neues Material" } else { "Material bearbeiten" }
            is_dirty
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=TITLE label="Titel" error=title_error>
                    <input id=TITLE autocomplete="off" bind:value=form.title {..described(TITLE, title_error)} />
                </Field>
                <div class="pair">
                    <Field id=QUANTITY label="Stückzahl" error=quantity_error>
                        <input id=QUANTITY inputmode="numeric" autocomplete="off" bind:value=form.quantity {..described(QUANTITY, quantity_error)} />
                    </Field>
                    <Field id=PLACE label="Standort" error=place_error>
                        <input id=PLACE list=KNOWN_PLACES autocomplete="off" bind:value=form.place {..described(PLACE, place_error)} />
                        // Der Browser filtert die Vorschläge beim Tippen selbst.
                        <datalist id=KNOWN_PLACES>
                            {move || {
                                places(&state.inventory.read().items)
                                    .into_iter()
                                    .map(|place| view! { <option value=place></option> })
                                    .collect_view()
                            }}
                        </datalist>
                    </Field>
                </div>
                <Field id=DESCRIPTION label="Beschreibung" error=description_error>
                    <textarea id=DESCRIPTION rows="2" bind:value=form.description {..described(DESCRIPTION, description_error)}></textarea>
                </Field>
                <Field id=SPECIFICS label="Besonderheiten" error=specifics_error>
                    <textarea id=SPECIFICS rows="2" bind:value=form.specifics {..described(SPECIFICS, specifics_error)}></textarea>
                </Field>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>
                        {if is_new { "Anlegen" } else { "Speichern" }}
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

const TITLE: &str = "stock-title";
const QUANTITY: &str = "stock-quantity";
const PLACE: &str = "stock-place";
const KNOWN_PLACES: &str = "stock-known-places";
const DESCRIPTION: &str = "stock-description";
const SPECIFICS: &str = "stock-specifics";

fn input_id(field: StockField) -> &'static str {
    match field {
        StockField::Title => TITLE,
        StockField::Quantity => QUANTITY,
        StockField::Place => PLACE,
        StockField::Description => DESCRIPTION,
        StockField::Specifics => SPECIFICS,
    }
}

fn field_of(error: StockError) -> StockField {
    match error {
        StockError::TitleMissing => StockField::Title,
        StockError::QuantityInvalid => StockField::Quantity,
        StockError::TooLong(field) => field,
    }
}

fn shown_value(now: &StockItem, field: StockField) -> (&'static str, String) {
    match field {
        StockField::Title => ("Titel", now.title.clone()),
        StockField::Quantity => ("Stückzahl", now.quantity.to_string()),
        StockField::Place => ("Standort", now.place.clone()),
        StockField::Description => ("Beschreibung", now.description.clone()),
        StockField::Specifics => ("Besonderheiten", now.specifics.clone()),
    }
}

/// Die Texte in den Eingabefeldern.
#[derive(Clone, Copy)]
struct Form {
    title: RwSignal<String>,
    quantity: RwSignal<String>,
    place: RwSignal<String>,
    description: RwSignal<String>,
    specifics: RwSignal<String>,
}

impl Form {
    fn new(item: Option<&StockItem>) -> Self {
        let form = Self {
            title: RwSignal::default(),
            quantity: RwSignal::default(),
            place: RwSignal::default(),
            description: RwSignal::default(),
            specifics: RwSignal::default(),
        };
        if let Some(item) = item {
            form.fill(&item.into());
        }
        form
    }

    fn fill(self, draft: &StockDraft) {
        self.title.set(draft.title.clone());
        // Eine unlesbare Zahl bleibt stehen, damit man sie verbessern kann.
        if let Some(quantity) = draft.quantity {
            self.quantity.set(quantity.to_string());
        }
        self.place.set(draft.place.clone());
        self.description.set(draft.description.clone());
        self.specifics.set(draft.specifics.clone());
    }

    fn draft(self) -> StockDraft {
        StockDraft {
            title: self.title.get_untracked(),
            quantity: self.quantity.read_untracked().trim().parse().ok(),
            place: self.place.get_untracked(),
            description: self.description.get_untracked(),
            specifics: self.specifics.get_untracked(),
        }
    }
}

enum Problem {
    Text(String),
    /// Der jetzige Stand und die Angaben, die sich überschneiden.
    Changed(Box<StockItem>, Vec<StockField>),
}

async fn save(
    state: AppState,
    seen: Option<StockItem>,
    details: StockDetails,
) -> Result<(), Problem> {
    let not_saved =
        |error: &dyn std::fmt::Display| Problem::Text(format!("Nicht gespeichert. {error}"));
    let id = match &seen {
        Some(item) => item.id,
        None => new_id().map_err(|error| not_saved(&error))?,
    };
    let object = StockItem::object(id);
    let result = state
        .write(|history| match &seen {
            None => Ok(on(object, details.create())),
            Some(before) => {
                let now = StockItem::find(history, id).map(Box::new);
                details
                    .update(before, now.as_deref())
                    .map(|actions| on(object, actions))
                    .map_err(|error| (error, now))
            }
        })
        .await
        .map_err(|error| not_saved(&error))?;
    match result {
        Ok(()) => {
            state.notify(if seen.is_none() {
                "Material angelegt."
            } else {
                "Material gespeichert."
            });
            Ok(())
        }
        Err((UpdateError::ChangedMeanwhile(fields), Some(now))) => {
            Err(Problem::Changed(now, fields))
        }
        Err(_) => Err(Problem::Text(
            "Nicht gespeichert. Das Material wurde inzwischen gelöscht.".to_owned(),
        )),
    }
}
