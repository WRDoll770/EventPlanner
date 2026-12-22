//! Projekte: welche Angaben erlaubt sind und wie sie im Verlauf stehen.

use std::{error::Error, fmt};

use crate::{
    Action, ChangeContent, ConflictView, Date, Day, Field, History, Id, ObjectRef, ObjectState,
    Period, Value,
    edit::{Edit, changes, text_value},
};

/// Ein Projekt, wie es sich aus dem Verlauf ergibt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Project {
    pub id: Id,
    pub name: String,
    /// Leer, solange sie noch nicht feststeht.
    pub location: String,
    /// Fehlt nur, wenn der Verlauf unvollständig oder beschädigt ist.
    pub period: Option<Period>,
    pub note: String,
}

impl Project {
    /// Das Objekt mit den Angaben des Projekts selbst. Es trägt dieselbe
    /// Kennung wie das Projekt, alle anderen Objekte darin eine eigene.
    pub const fn object(id: Id) -> ObjectRef {
        ObjectRef {
            project: id,
            object: id,
        }
    }

    /// Liest ein Projekt. `None`, wenn es unbekannt oder gelöscht ist.
    pub fn find(history: &History, id: Id) -> Option<Self> {
        Self::from_state(id, &history.object_state(Self::object(id))?)
    }

    /// Liest den gespeicherten Wert von [`ProjectField::Period`].
    pub fn read_period(value: &Value) -> Option<Period> {
        match value {
            Value::Text(text) => parse_period(text),
            _ => None,
        }
    }

    /// Alle nicht gelöschten Projekte, sortiert nach Beginn, Ende und Name.
    /// Projekte ohne Dauer stehen am Schluss.
    pub fn all(history: &History) -> Vec<Self> {
        let mut projects: Vec<Self> = history
            .state()
            .iter()
            .filter(|(object, _)| object.object == object.project)
            .filter_map(|(object, state)| Self::from_state(object.project, state))
            .collect();
        Self::sort(&mut projects);
        projects
    }

    /// Wie [`Self::all`], beachtet aber auch Konflikte und Entscheidungen.
    pub fn all_resolved(view: &ConflictView<'_>) -> Vec<Self> {
        let mut projects: Vec<Self> = view
            .objects()
            .filter(|object| object.object == object.project)
            .filter_map(|object| {
                let state = view.object(object)?;
                (!state.is_deleted()).then(|| {
                    Self::from_fields(object.project, |field| {
                        Some(state.fields.get(field)?.current)
                    })
                })
            })
            .collect();
        Self::sort(&mut projects);
        projects
    }

    fn sort(projects: &mut [Self]) {
        projects.sort_by_cached_key(|project| {
            let days = project.period.map(|period| (period.first(), period.last()));
            (
                days.is_none(),
                days,
                project.name.to_lowercase(),
                project.id,
            )
        });
    }

    fn from_state(id: Id, state: &ObjectState<'_>) -> Option<Self> {
        (!state.is_deleted())
            .then(|| Self::from_fields(id, |field| Some(state.fields.get(field)?.current)))
    }

    /// `current` liefert zu einer Angabe die geltende Änderung.
    fn from_fields<'a>(id: Id, current: impl Fn(&Field) -> Option<&'a ChangeContent>) -> Self {
        let text = |field: ProjectField| match &current(&field.to_field())?.action {
            Action::Set {
                value: Value::Text(text),
                ..
            } => Some(text.clone()),
            _ => None,
        };
        Self {
            id,
            name: text(ProjectField::Name).unwrap_or_default(),
            location: text(ProjectField::Location).unwrap_or_default(),
            period: text(ProjectField::Period).and_then(|text| parse_period(&text)),
            note: text(ProjectField::Note).unwrap_or_default(),
        }
    }

    fn value(&self, field: ProjectField) -> Value {
        match field {
            ProjectField::Name => text_value(&self.name),
            ProjectField::Location => text_value(&self.location),
            ProjectField::Period => self.period.map_or(Value::Empty, period_value),
            ProjectField::Note => text_value(&self.note),
        }
    }
}

/// Eine einzeln änderbare Angabe.
///
/// Beginn und Ende sind zusammen eine Angabe. Sonst könnten zwei Personen, die
/// gleichzeitig je eines davon ändern, ein Ende vor dem Beginn erzeugen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ProjectField {
    Name,
    Location,
    Period,
    Note,
}

impl ProjectField {
    pub const ALL: [Self; 4] = [Self::Name, Self::Location, Self::Period, Self::Note];

    // Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
    const fn name(self) -> &'static str {
        match self {
            Self::Name => "name",
            Self::Location => "location",
            Self::Period => "period",
            Self::Note => "note",
        }
    }

    pub fn to_field(self) -> Field {
        Field::new(self.name())
    }
}

/// Eingaben für ein Projekt, noch ungeprüft.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProjectDraft {
    pub name: String,
    pub location: String,
    pub first: Option<Day>,
    pub last: Option<Day>,
    pub note: String,
}

impl From<&Project> for ProjectDraft {
    fn from(project: &Project) -> Self {
        Self {
            name: project.name.clone(),
            location: project.location.clone(),
            first: project.period.map(Period::first),
            last: project.period.map(Period::last),
            note: project.note.clone(),
        }
    }
}

impl ProjectDraft {
    /// Übernimmt nach [`UpdateError::ChangedMeanwhile`] den jetzigen Stand in
    /// alle Angaben, die die Person nicht selbst geändert hat.
    ///
    /// Danach gilt `now` als der gesehene Stand.
    pub fn rebase(&mut self, before: &Project, now: &Project) {
        let (before, now) = (Self::from(before), Self::from(now));
        if self.name.trim() == before.name {
            self.name = now.name;
        }
        if self.location.trim() == before.location {
            self.location = now.location;
        }
        if (self.first, self.last) == (before.first, before.last) {
            (self.first, self.last) = (now.first, now.last);
        }
        if self.note.trim() == before.note {
            self.note = now.note;
        }
    }

    /// Prüft die Eingaben und entfernt Leerraum am Rand.
    ///
    /// Bei Fehlern stehen alle auf einmal im Ergebnis, in der Reihenfolge der
    /// Felder.
    pub fn check(&self) -> Result<ProjectDetails, Vec<ProjectError>> {
        let name = self.name.trim();
        let location = self.location.trim();
        let note = self.note.trim();
        let mut errors = Vec::new();

        if name.is_empty() {
            errors.push(ProjectError::NameMissing);
        }
        for (field, text) in [
            (ProjectField::Name, name),
            (ProjectField::Location, location),
        ] {
            if text.chars().count() > ProjectDetails::MAX_LINE {
                errors.push(ProjectError::TooLong(field));
            }
        }
        if self.first.is_none() {
            errors.push(ProjectError::FirstDayMissing);
        }
        if self.last.is_none() {
            errors.push(ProjectError::LastDayMissing);
        }
        let period =
            self.first
                .zip(self.last)
                .and_then(|(first, last)| match Period::new(first, last) {
                    Ok(period) => Some(period),
                    Err(_) => {
                        errors.push(ProjectError::EndsBeforeStart);
                        None
                    }
                });
        if note.chars().count() > ProjectDetails::MAX_NOTE {
            errors.push(ProjectError::TooLong(ProjectField::Note));
        }

        match period {
            Some(period) if errors.is_empty() => Ok(ProjectDetails {
                name: name.to_owned(),
                location: location.to_owned(),
                period,
                note: note.to_owned(),
            }),
            _ => Err(errors),
        }
    }
}

/// Was an den Eingaben nicht stimmt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum ProjectError {
    NameMissing,
    FirstDayMissing,
    LastDayMissing,
    EndsBeforeStart,
    TooLong(ProjectField),
}

impl fmt::Display for ProjectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NameMissing => f.write_str("Bitte gib einen Namen ein."),
            Self::FirstDayMissing => f.write_str("Bitte wähle den ersten Tag."),
            Self::LastDayMissing => f.write_str("Bitte wähle den letzten Tag."),
            Self::EndsBeforeStart => f.write_str("Das Ende liegt vor dem Beginn."),
            Self::TooLong(field) => {
                let limit = match field {
                    ProjectField::Note => ProjectDetails::MAX_NOTE,
                    _ => ProjectDetails::MAX_LINE,
                };
                write!(f, "Das ist zu lang. Erlaubt sind {limit} Zeichen.")
            }
        }
    }
}

impl Error for ProjectError {}

/// Geprüfte Angaben, entstanden aus [`ProjectDraft::check`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectDetails {
    name: String,
    location: String,
    period: Period,
    note: String,
}

impl ProjectDetails {
    /// Höchstlänge von Name und Location in Zeichen.
    pub const MAX_LINE: usize = 200;
    /// Höchstlänge der Notiz in Zeichen.
    pub const MAX_NOTE: usize = 10_000;

    /// Aktionen, die ein neues Projekt anlegen. Leere Angaben fehlen darin.
    pub fn create(&self) -> Vec<Action> {
        ProjectField::ALL
            .into_iter()
            .map(|field| (field, self.value(field)))
            .filter(|(_, value)| *value != Value::Empty)
            .map(|(field, value)| set(field, value))
            .collect()
    }

    /// Aktionen, die ein vorhandenes Projekt ändern.
    ///
    /// `before` ist der Stand, den die Person beim Bearbeiten gesehen hat,
    /// `now` der jetzige. Geschrieben wird nur, was die Person geändert hat.
    /// Wurde dieselbe Angabe inzwischen anders geändert, gibt es einen Fehler,
    /// damit die Person entscheidet und nichts unbemerkt überschreibt.
    pub fn update(
        &self,
        before: &Project,
        now: Option<&Project>,
    ) -> Result<Vec<Action>, UpdateError> {
        let now = now.ok_or(UpdateError::Deleted)?;
        let edits = ProjectField::ALL.map(|field| Edit {
            field,
            before: before.value(field),
            now: now.value(field),
            new: self.value(field),
        });
        changes(edits, ProjectField::to_field).map_err(UpdateError::ChangedMeanwhile)
    }

    fn value(&self, field: ProjectField) -> Value {
        match field {
            ProjectField::Name => text_value(&self.name),
            ProjectField::Location => text_value(&self.location),
            ProjectField::Period => period_value(self.period),
            ProjectField::Note => text_value(&self.note),
        }
    }
}

/// Etwas hat sich geändert, während es jemand bearbeitet hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateError<F = ProjectField> {
    Deleted,
    /// Diese Angaben wurden inzwischen anders geändert.
    ChangedMeanwhile(Vec<F>),
}

fn set(field: ProjectField, value: Value) -> Action {
    Action::Set {
        field: field.to_field(),
        value,
    }
}

/// Beide Tage als `2027-01-14/2027-01-18`.
fn period_value(period: Period) -> Value {
    let (first, last) = (Date::from(period.first()), Date::from(period.last()));
    Value::Text(format!("{first}/{last}"))
}

fn parse_period(text: &str) -> Option<Period> {
    let (first, last) = text.split_once('/')?;
    let day = |text| Date::from_iso(text)?.to_day();
    Period::new(day(first)?, day(last)?).ok()
}

#[cfg(test)]
mod tests;
