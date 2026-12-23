//! Das 3D-Modell der Location: wie es am Projekt im Verlauf steht.
//!
//! Name und Inhalt sind zusammen eine Angabe, der Startpunkt und die Ausrichtung
//! im Plan je eine weitere. Das Modell selbst liegt in der Dateiablage. Startpunkt
//! und Ausrichtung nennen das Modell, zu dem sie gehören. Wählt jemand gleichzeitig
//! ein anderes, gelten sie dafür nicht.

use std::{error::Error, fmt, str::FromStr};

use crate::{
    Action, ChangeContent, Field, FileContent, FileName, History, Id, ObjectRef, Project,
    UpdateError, Value,
    edit::{Edit, changes},
};

// Diese Namen stehen in gespeicherten Änderungen und dürfen sich nicht ändern.
const MODEL: &str = "model";
const START: &str = "model.start";
const PLACEMENT: &str = "model.placement";

/// Eine einzeln änderbare Angabe.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ModelField {
    Model,
    Start,
    Placement,
}

impl ModelField {
    pub const ALL: [Self; 3] = [Self::Model, Self::Start, Self::Placement];

    pub fn to_field(self) -> Field {
        Field::new(match self {
            Self::Model => MODEL,
            Self::Start => START,
            Self::Placement => PLACEMENT,
        })
    }
}

/// Das Modell eines Projekts. Alle, die das Projekt sehen, dürfen es öffnen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectModel {
    pub name: FileName,
    pub content: FileContent,
}

impl ProjectModel {
    /// `None`, wenn das Projekt keines hat oder gelöscht ist.
    pub fn find(history: &History, project: Id) -> Option<Self> {
        read(history, project, ModelField::Model)
    }

    /// Liest den gespeicherten Wert von [`ModelField::Model`].
    pub fn read(value: &Value) -> Option<Self> {
        parse(value)
    }

    /// Das Modell, das diese Änderung einem Projekt gibt.
    pub fn of_change(change: &ChangeContent) -> Option<Self> {
        match &change.action {
            Action::Set { field, value }
                if field.as_str() == MODEL && change.object.object == change.object.project =>
            {
                Self::read(value)
            }
            _ => None,
        }
    }

    /// Aktionen, die dem Projekt das Modell `new` geben oder bei `None` keines.
    /// `seen` ist das Modell, das die Person dabei ersetzen will.
    pub fn replace(
        history: &History,
        project: Id,
        seen: Option<&Self>,
        new: Option<&Self>,
    ) -> Result<Vec<(ObjectRef, Action)>, UpdateError<ModelField>> {
        Project::find(history, project).ok_or(UpdateError::Deleted)?;
        let value = |model: Option<&Self>| model.map_or(Value::Empty, text);
        let edit = Edit {
            field: ModelField::Model,
            before: value(seen),
            now: value(Self::find(history, project).as_ref()),
            new: value(new),
        };
        let actions = changes([edit], ModelField::to_field).map_err(UpdateError::ChangedMeanwhile);
        Ok(on_project(project, actions?))
    }
}

/// Prüfsumme, Größe und Name, getrennt durch Leerzeichen.
impl fmt::Display for ProjectModel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.content, self.name.as_str())
    }
}

impl FromStr for ProjectModel {
    type Err = ParseModelError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        exact(text, || {
            let (hash, rest) = text.split_once(' ')?;
            let (size, name) = rest.split_once(' ')?;
            Some(Self {
                name: FileName::new(name).ok()?,
                content: format!("{hash} {size}").parse().ok()?,
            })
        })
    }
}

/// Wo man im Modell beginnt, in Metern und im Bogenmaß.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelStart {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub yaw: f64,
    pub pitch: f64,
    /// Art der Fortbewegung, so wie der Viewer sie nennt.
    pub mode: String,
}

/// Wie das Modell im Plan steht. Die Stelle ist die Mitte des Modells am Boden.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ModelPlacement {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    /// In Grad, von oben gesehen gegen den Uhrzeiger.
    pub turn: f64,
}

impl ModelStart {
    /// Der gemerkte Startpunkt, sofern er zum jetzigen Modell gehört.
    pub fn find(history: &History, project: Id) -> Option<Self> {
        of_current_model(history, project, ModelField::Start)
    }

    /// Liest den gespeicherten Wert von [`ModelField::Start`].
    pub fn read(value: &Value) -> Option<Self> {
        parse::<OfModel<Self>>(value).map(|found| found.note)
    }

    /// Aktionen, die ihn für alle merken. Ist `model` nicht mehr das Modell des
    /// Projekts, entsteht nichts.
    pub fn save(&self, history: &History, project: Id, model: FileContent) -> Actions {
        save(history, project, model, ModelField::Start, self)
    }
}

impl ModelPlacement {
    /// Die gemerkte Ausrichtung, sofern sie zum jetzigen Modell gehört.
    pub fn find(history: &History, project: Id) -> Option<Self> {
        of_current_model(history, project, ModelField::Placement)
    }

    /// Liest den gespeicherten Wert von [`ModelField::Placement`].
    pub fn read(value: &Value) -> Option<Self> {
        parse::<OfModel<Self>>(value).map(|found| found.note)
    }

    /// Wie [`ModelStart::save`].
    pub fn save(&self, history: &History, project: Id, model: FileContent) -> Actions {
        save(history, project, model, ModelField::Placement, self)
    }
}

type Actions = Vec<(ObjectRef, Action)>;

impl fmt::Display for ModelStart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self {
            x,
            y,
            z,
            yaw,
            pitch,
            mode,
        } = self;
        write!(f, "{x} {y} {z} {yaw} {pitch} {mode}")
    }
}

impl FromStr for ModelStart {
    type Err = ParseModelError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        exact(text, || {
            let (numbers, mode) = text.rsplit_once(' ')?;
            let [x, y, z, yaw, pitch] = read_numbers(numbers)?;
            // Den Namen gibt der Viewer vor. Von anderen kommt hier sonst alles an.
            let is_name = !mode.is_empty() && mode.bytes().all(|byte| byte.is_ascii_lowercase());
            is_name.then(|| Self {
                x,
                y,
                z,
                yaw,
                pitch,
                mode: mode.to_owned(),
            })
        })
    }
}

impl fmt::Display for ModelPlacement {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self { x, y, z, turn } = self;
        write!(f, "{x} {y} {z} {turn}")
    }
}

impl FromStr for ModelPlacement {
    type Err = ParseModelError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        exact(text, || {
            let [x, y, z, turn] = read_numbers(text)?;
            Some(Self { x, y, z, turn })
        })
    }
}

/// Eine Angabe zu genau diesem Modell. Der Inhalt steht im Text davor.
struct OfModel<T> {
    model: FileContent,
    note: T,
}

impl<T: fmt::Display> fmt::Display for OfModel<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}", self.model, self.note)
    }
}

impl<T: FromStr + fmt::Display> FromStr for OfModel<T> {
    type Err = ParseModelError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        exact(text, || {
            let (hash, rest) = text.split_once(' ')?;
            let (size, note) = rest.split_once(' ')?;
            Some(Self {
                model: format!("{hash} {size}").parse().ok()?,
                note: note.parse().ok()?,
            })
        })
    }
}

/// Der Text nennt kein gültiges Modell oder keine gültige Stelle darin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseModelError;

impl fmt::Display for ParseModelError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Die Angabe zum 3D-Modell ist nicht lesbar")
    }
}

impl Error for ParseModelError {}

/// Jeder Wert hat genau eine Schreibweise. Sonst sähen zwei gleiche verschieden aus
/// und lösten eine Frage aus.
fn exact<T: fmt::Display>(
    text: &str,
    read: impl FnOnce() -> Option<T>,
) -> Result<T, ParseModelError> {
    read()
        .filter(|found| found.to_string() == text)
        .ok_or(ParseModelError)
}

/// Genau `N` endliche Zahlen.
fn read_numbers<const N: usize>(text: &str) -> Option<[f64; N]> {
    let numbers: Vec<f64> = text
        .split(' ')
        .map(|number| {
            number
                .parse()
                .ok()
                .filter(|number: &f64| number.is_finite())
        })
        .collect::<Option<_>>()?;
    numbers.try_into().ok()
}

fn text(value: &impl fmt::Display) -> Value {
    Value::Text(value.to_string())
}

fn parse<T: FromStr>(value: &Value) -> Option<T> {
    match value {
        Value::Text(text) => text.parse().ok(),
        _ => None,
    }
}

fn read<T: FromStr>(history: &History, project: Id, field: ModelField) -> Option<T> {
    let state = history.object_state(Project::object(project))?;
    if state.is_deleted() {
        return None;
    }
    match &state.fields.get(&field.to_field())?.current.action {
        Action::Set { value, .. } => parse(value),
        _ => None,
    }
}

fn of_current_model<T: FromStr + fmt::Display>(
    history: &History,
    project: Id,
    field: ModelField,
) -> Option<T> {
    let found: OfModel<T> = read(history, project, field)?;
    let model = ProjectModel::find(history, project)?;
    (found.model == model.content).then_some(found.note)
}

fn save<T: FromStr + fmt::Display + Clone + PartialEq>(
    history: &History,
    project: Id,
    model: FileContent,
    field: ModelField,
    note: &T,
) -> Actions {
    let is_current = ProjectModel::find(history, project).is_some_and(|now| now.content == model);
    if !is_current || of_current_model(history, project, field).as_ref() == Some(note) {
        return Vec::new();
    }
    let note = note.clone();
    let action = Action::Set {
        field: field.to_field(),
        value: text(&OfModel { model, note }),
    };
    on_project(project, vec![action])
}

fn on_project(project: Id, actions: Vec<Action>) -> Actions {
    let object = Project::object(project);
    actions.into_iter().map(|action| (object, action)).collect()
}

#[cfg(test)]
mod tests;
