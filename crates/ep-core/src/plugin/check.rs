//! Was der Hauptserver an einer Änderung prüft, bevor sie bei einem Plugin gilt.

use super::{
    version::{VERSION, is_empty},
    *,
};

/// Löscht die Änderung ein Plugin oder eine Version? Dafür gibt es ein eigenes Recht.
pub(crate) fn is_plugin_deletion(change: &ChangeContent) -> bool {
    match &change.action {
        Action::Delete => true,
        Action::Set { field, .. } => is_version(field) && is_empty(change),
        Action::Restore => false,
    }
}

/// Bekommt damit ein neues Plugin seinen Titel oder sein Pult? Ohne beides gibt es keins,
/// und leer sind sie später nie wieder.
pub(crate) fn creates_plugin(change: &ChangeContent) -> bool {
    let Action::Set { field, .. } = &change.action else {
        return false;
    };
    let needed = [PluginField::Title, PluginField::Desk];
    let is_needed = needed.iter().any(|needed| needed.to_field() == *field);
    change.object.project == PLUGINS && is_needed && change.seen.is_empty()
}

/// Fügt die Änderung eine Version hinzu, löscht sie oder holt sie zurück?
pub(crate) fn is_about_version(change: &ChangeContent) -> bool {
    matches!(&change.action, Action::Set { field, .. }
        if change.object.project == PLUGINS && is_version(field))
}

fn is_version(field: &Field) -> bool {
    field.as_str().starts_with(VERSION)
}

/// Prüft eine Änderung an einem Plugin. Das nötige Recht ist schon geprüft.
///
/// `history` enthält alles, was zu diesem Plugin bestätigt ist. `is_own` sagt, ob
/// die Person alle Dateien und Bilder darin selbst hat, `is_genuine`, ob die Bilder wirklich das Format haben, das dabei steht.
pub(crate) fn check_plugin_change(
    history: &History,
    change: &ChangeContent,
    is_own: bool,
    is_genuine: bool,
) -> Result<(), Refusal> {
    // Unter dieser Kennung stünde sonst ein Projekt.
    if change.object.object == PLUGINS {
        return Err(Refusal::InvalidPlugin);
    }
    let Action::Set { field, value } = &change.action else {
        return Ok(());
    };
    if is_version(field) {
        check_version(history, change, field)?;
    } else if !is_valid_on_page(field, value) {
        return Err(Refusal::InvalidPlugin);
    }
    // Zuerst, denn wer nur die Prüfsumme kennt, soll nicht erfahren, was für ein
    // Inhalt es ist.
    if !plugin_contents(change).is_empty() && !is_own {
        return Err(Refusal::ContentMissing);
    }
    if !PluginImage::of_change(change).is_empty() && !is_genuine {
        return Err(Refusal::InvalidPlugin);
    }
    Ok(())
}

fn check_version(history: &History, change: &ChangeContent, field: &Field) -> Result<(), Refusal> {
    let known: Vec<_> = history.field_changes(change.object, field).collect();
    let seen = || known.iter().filter(|known| change.seen.contains(&known.id));
    if is_empty(change) {
        // Sonst löschte jemand, dessen eigene Version abgelehnt ist, stattdessen die
        // fremde mit derselben Nummer.
        return seen().next().map(|_| ()).ok_or(Refusal::InvalidPlugin);
    }
    let version = PluginVersion::from_change(change).ok_or(Refusal::InvalidPlugin)?;
    if known.is_empty() {
        let has_page = has_complete_page(history, change.object);
        return has_page.then_some(()).ok_or(Refusal::InvalidPlugin);
    }
    // Es zählt, was der Server schon hat, egal welcher Zeitstempel daran steht.
    // Erlaubt ist nur, eine gelöschte Version unverändert zurückzuholen.
    let first = known
        .iter()
        .filter_map(|known| PluginVersion::from_change(known))
        .min_by_key(|version| (version.added, version.change));
    let is_same = first.is_some_and(|first| first.details == version.details);
    let is_restoring = is_same && seen().any(|known| is_empty(known));
    is_restoring.then_some(()).ok_or(Refusal::PluginNumberTaken)
}

/// Hat das Plugin alle Angaben, die es braucht? Sie kommen einzeln an, deshalb fällt
/// das erst bei der ersten Version auf. Ohne Version gibt es nichts herunterzuladen.
fn has_complete_page(history: &History, plugin: ObjectRef) -> bool {
    history.object_state(plugin).is_some_and(|state| {
        let page = Plugin::read(plugin.object, &state);
        PluginDraft::from(&page).check().is_ok()
    })
}

/// Erlaubt [`PluginDraft::check`] diese Angabe genau so? Für sich allein, denn beim
/// gleichzeitigen Bearbeiten kommen die übrigen von jemand anderem.
fn is_valid_on_page(field: &Field, value: &Value) -> bool {
    if UnseenDeletion::is_acknowledgement(field) {
        return *value == Value::Bool(true);
    }
    let Some(field) = PluginField::ALL
        .into_iter()
        .find(|f| f.to_field() == *field)
    else {
        return false;
    };
    let text = match value {
        Value::Text(text) => text.clone(),
        Value::Empty => String::new(),
        _ => return false,
    };
    let mut draft = PluginDraft {
        title: "Titel".into(),
        desk: "Pult".into(),
        ..PluginDraft::default()
    };
    match field {
        PluginField::Title => draft.title = text,
        PluginField::Description => draft.description = text,
        PluginField::Desk => draft.desk = text,
        PluginField::Author => draft.author = text,
        // Fehlt danach ein unlesbares, ist es unten nicht mehr derselbe Wert.
        PluginField::Images => {
            draft.images = text.lines().filter_map(|line| line.parse().ok()).collect();
        }
    }
    let details = draft.check();
    // Jede Angabe hat genau eine Schreibweise.
    details.is_ok_and(|details| details.0.value(field) == *value)
}

/// Alle Dateien oder Bilder, die eine Änderung an einem Plugin nennt.
///
/// Auch dann, wenn die übrigen Angaben ungültig sind. So bleiben Inhalte erhalten,
/// falls eine spätere Version des Programms sie anders prüft.
pub fn plugin_contents(change: &ChangeContent) -> Vec<FileContent> {
    let Action::Set {
        field,
        value: Value::Text(text),
    } = &change.action
    else {
        return Vec::new();
    };
    if change.object.project != PLUGINS {
        return Vec::new();
    }
    let content = |line: &str| {
        let (end, _) = line.match_indices(' ').nth(1)?;
        line[..end].parse().ok()
    };
    if *field == PluginField::Images.to_field() {
        text.lines().filter_map(content).collect()
    } else if is_version(field) {
        let mut lines = text.lines().skip(2);
        let count = lines.next().and_then(|count| count.parse().ok());
        lines.take(count.unwrap_or(0)).filter_map(content).collect()
    } else {
        Vec::new()
    }
}
