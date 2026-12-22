use std::{error::Error, fmt};

use crate::{Action, Field, Value};

/// Warum sich ein alter Stand nicht zurückholen lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RestoreError {
    /// Das Gerät hätte danach weder Seriennummer noch Bemerkung.
    NotRecognizable,
    /// Zurück im Lager kann nur sein, was gepackt ist.
    NotPacked,
    /// Der alte Wert ist beschädigt oder heute nicht erlaubt.
    Invalid,
}

impl fmt::Display for RestoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NotRecognizable => "Das Gerät braucht eine Seriennummer oder eine Bemerkung.",
            Self::NotPacked => "Der Eintrag ist nicht als gepackt markiert.",
            Self::Invalid => "Dieser alte Stand ist nicht gültig.",
        })
    }
}

impl Error for RestoreError {}

/// Eine Angabe beim Bearbeiten: was die Person gesehen hat, was jetzt gilt und
/// was sie eingegeben hat.
pub(crate) struct Edit<F> {
    pub field: F,
    pub before: Value,
    pub now: Value,
    pub new: Value,
}

/// Bestimmt, was zu schreiben ist.
///
/// Geschrieben wird nur, was die Person geändert hat. Wurde dieselbe Angabe
/// inzwischen anders geändert, stehen diese Angaben im Fehler, damit nichts
/// unbemerkt überschrieben wird.
pub(crate) fn changes<F: Copy>(
    edits: impl IntoIterator<Item = Edit<F>>,
    name: impl Fn(F) -> Field,
) -> Result<Vec<Action>, Vec<F>> {
    let mut actions = Vec::new();
    let mut changed_meanwhile = Vec::new();
    for edit in edits {
        if edit.new == edit.before || edit.new == edit.now {
            continue;
        }
        if edit.now != edit.before {
            changed_meanwhile.push(edit.field);
        }
        actions.push(Action::Set {
            field: name(edit.field),
            value: edit.new,
        });
    }
    if changed_meanwhile.is_empty() {
        Ok(actions)
    } else {
        Err(changed_meanwhile)
    }
}

/// Leerer Text zählt als leeres Feld.
pub(crate) fn text_value(text: &str) -> Value {
    if text.is_empty() {
        Value::Empty
    } else {
        Value::Text(text.to_owned())
    }
}
