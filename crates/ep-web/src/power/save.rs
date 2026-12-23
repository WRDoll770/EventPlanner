use std::fmt::Display;

use ep_core::{Action, History, Id, ObjectRef, Project, UpdateError};
use ep_planner::{Problem, Record, field, field_label, find, rebase, update};
use leptos::prelude::*;

use crate::state::{AppState, on};

/// Warum etwas nicht gespeichert wurde.
pub enum Failure<R> {
    Text(String),
    /// Dieselbe Angabe wurde inzwischen anders geändert: der jetzige Stand und
    /// die Namen der Felder.
    Changed(Box<R>, Vec<&'static str>),
}

pub fn not_saved<R>(error: impl Display) -> Failure<R> {
    Failure::Text(format!("Nicht gespeichert. {error}"))
}

/// Speichert, sofern es das Projekt noch gibt. Sonst entstünde etwas, das
/// nirgends mehr zu sehen ist.
pub async fn write<R>(
    state: AppState,
    project: Id,
    mut plan: impl FnMut(&History) -> Result<Vec<(ObjectRef, Action)>, Failure<R>>,
) -> Result<(), Failure<R>> {
    state
        .write(|history| {
            if Project::find(history, project).is_none() {
                return Err(not_saved("Das Projekt wurde inzwischen gelöscht."));
            }
            plan(history)
        })
        .await
        .map_err(not_saved)?
}

/// Aktionen für ein bearbeitetes Objekt.
pub fn edit<R: Record>(
    history: &History,
    object: ObjectRef,
    before: &R,
    new: &R,
) -> Result<Vec<(ObjectRef, Action)>, Failure<R>> {
    let now = find::<R>(history, object);
    match (update(before, now.as_ref(), new), now) {
        (Ok(actions), _) => Ok(on(object, actions)),
        (Err(UpdateError::ChangedMeanwhile(fields)), Some(now)) => {
            Err(Failure::Changed(Box::new(now), fields))
        }
        (Err(_), _) => Err(not_saved("Es wurde inzwischen gelöscht.")),
    }
}

/// Verarbeitet einen Fehler im Formular. Bei [`Failure::Changed`] gilt danach
/// der jetzige Stand als gesehen, und `fill` bekommt ihn zusammen mit den
/// eigenen Eingaben.
pub fn show_failure<R: Record>(
    failure: Failure<R>,
    seen: &mut R,
    mine: &R,
    id: Id,
    fill: impl FnOnce(&R),
) -> String {
    let (now, fields) = match failure {
        Failure::Text(text) => return text,
        Failure::Changed(now, fields) => (now, fields),
    };
    if let Some(merged) = rebase(id, seen, &now, mine) {
        fill(&merged);
    }
    *seen = *now;
    let mut names: Vec<String> = fields.into_iter().map(label).collect();
    names.dedup();
    format!(
        "Noch nicht gespeichert, denn inzwischen wurde etwas anderes eingetragen bei: {}. \
         Mit „Speichern“ gelten deine Angaben.",
        names.join(", ")
    )
}

fn label(name: &str) -> String {
    let name = match name {
        // Die Quelle steht nicht im Fenster, sie ändert sich mit der Leistung.
        field::TYPE_WATTS_SOURCE => field::TYPE_MILLIWATTS,
        name => name,
    };
    field_label(name).unwrap_or_else(|| "weitere Angaben".to_owned())
}

/// Der Fehlertext zu einem Feld.
pub fn error_for(problems: RwSignal<Vec<Problem>>, field: &'static str) -> Signal<Option<String>> {
    Signal::derive(move || {
        let problems = problems.read();
        let problem = problems.iter().find(|(name, _)| *name == field);
        problem.map(|(_, text)| text.clone())
    })
}
