use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use crate::{
    Action, Change, ChangeContent, Field, Id, ObjectRef, Signature, Timestamp, TimestampsExhausted,
    WallTime,
};

/// Alle bekannten Änderungen, auch die unterlegenen.
///
/// Zwei Geräte mit denselben Änderungen haben denselben Verlauf und damit
/// denselben Stand, egal in welcher Reihenfolge und wie oft sie ankamen.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct History {
    // Je Objekt von alt nach neu, siehe die Ordnung von `ChangeContent`. Der
    // ganze Inhalt ist der Schlüssel: Wird eine Kennung fälschlich doppelt
    // vergeben, bleiben so beide Änderungen erhalten.
    objects: BTreeMap<ObjectRef, BTreeMap<ChangeContent, Option<Signature>>>,
}

impl History {
    /// Nimmt eine Änderung auf und meldet, ob sie etwas Neues enthielt.
    ///
    /// Kommt eine bekannte Änderung mit Unterschrift an, wird die Unterschrift
    /// ergänzt. Unterschriften müssen vorher geprüft sein: Gibt es mehrere
    /// verschiedene, bleibt auf jedem Gerät dieselbe übrig, nicht unbedingt die
    /// gültige.
    pub fn insert(&mut self, change: Change) -> bool {
        let Change { content, signature } = change;
        let changes = self.objects.entry(content.object).or_default();
        match changes.entry(content) {
            Entry::Vacant(entry) => {
                entry.insert(signature);
                true
            }
            Entry::Occupied(mut entry) => {
                let is_better = signature > *entry.get();
                if is_better {
                    entry.insert(signature);
                }
                is_better
            }
        }
    }

    /// Alle Änderungen, zum Beispiel zum Weitergeben an ein anderes Gerät.
    pub fn iter(&self) -> impl Iterator<Item = (&ChangeContent, Option<&Signature>)> {
        self.objects
            .values()
            .flatten()
            .map(|(content, signature)| (content, signature.as_ref()))
    }

    /// Alle Objekte, zu denen es Änderungen gibt.
    pub(crate) fn objects(&self) -> impl Iterator<Item = ObjectRef> {
        self.objects.keys().copied()
    }

    /// Alle Änderungen an einem Objekt, die älteste zuerst.
    pub(crate) fn object_changes(&self, object: ObjectRef) -> impl Iterator<Item = &ChangeContent> {
        self.objects
            .get(&object)
            .into_iter()
            .flat_map(|changes| changes.keys())
    }

    /// Alle Änderungen an einem Feld, die neueste zuerst.
    pub fn field_changes<'a>(
        &'a self,
        object: ObjectRef,
        field: &'a Field,
    ) -> impl Iterator<Item = &'a ChangeContent> {
        self.objects
            .get(&object)
            .into_iter()
            .flat_map(|changes| changes.keys().rev())
            .filter(
                move |change| matches!(&change.action, Action::Set { field: f, .. } if f == field),
            )
    }

    /// Der größte bekannte Zeitstempel.
    pub fn latest_timestamp(&self) -> Option<Timestamp> {
        self.objects
            .values()
            .filter_map(|changes| changes.keys().next_back())
            .map(|change| change.timestamp)
            .max()
    }

    /// Bereitet eine neue Änderung vor, die alles hier Sichtbare kennt.
    ///
    /// Konflikte und Entscheidungen beachtet das nicht. Wo ein Mensch etwas
    /// ändert, ist deshalb [`crate::ConflictView::next_change`] richtig.
    ///
    /// Aufgenommen wird sie erst mit [`History::insert`], damit sie vorher
    /// gespeichert werden kann. `id` muss neu und zufällig sein.
    pub fn next_change(
        &self,
        id: Id,
        now: WallTime,
        device: Id,
        author: Id,
        object: ObjectRef,
        action: Action,
    ) -> Result<ChangeContent, TimestampsExhausted> {
        let timestamp = Timestamp::next(self.latest_timestamp(), now, device)?;
        let mut seen = self.latest_deletions_and_restores(object);
        if let Some(state) = self.object_state(object) {
            for (field, field_state) in &state.fields {
                let is_affected = match &action {
                    Action::Set { field: target, .. } => *field == target,
                    Action::Delete => true,
                    // Hier zählen nur Löschungen, die Felder bleiben, wie sie sind.
                    Action::Restore => false,
                };
                if is_affected {
                    seen.insert(field_state.current.id);
                    seen.extend(field_state.concurrent.iter().map(|change| change.id));
                }
            }
        }
        Ok(ChangeContent {
            timestamp,
            id,
            author,
            object,
            action,
            seen,
            seen_decisions: BTreeSet::new(),
        })
    }

    /// Alle Löschungen und Wiederherstellungen, die keine neuere kannte.
    ///
    /// Von ihnen aus ist über `seen` jede Löschung erreichbar, die noch gilt.
    /// Wer diese hier kennt, kennt also alle.
    fn latest_deletions_and_restores(&self, object: ObjectRef) -> BTreeSet<Id> {
        let mut latest = BTreeSet::new();
        let mut seen_by_newer: BTreeSet<Id> = BTreeSet::new();
        let changes = self.objects.get(&object).into_iter().flatten();
        for (change, _) in changes.rev() {
            if matches!(change.action, Action::Delete | Action::Restore) {
                if !seen_by_newer.contains(&change.id) {
                    latest.insert(change.id);
                }
                seen_by_newer.extend(&change.seen);
            }
        }
        latest
    }

    /// Berechnet den aktuellen Stand aller Objekte, auch der gelöschten.
    pub fn state(&self) -> BTreeMap<ObjectRef, ObjectState<'_>> {
        self.objects
            .iter()
            .map(|(object, changes)| (*object, ObjectState::from_changes(changes.keys())))
            .collect()
    }

    /// Berechnet den aktuellen Stand eines Objekts.
    pub fn object_state(&self, object: ObjectRef) -> Option<ObjectState<'_>> {
        self.objects
            .get(&object)
            .map(|changes| ObjectState::from_changes(changes.keys()))
    }
}

impl Extend<Change> for History {
    fn extend<T: IntoIterator<Item = Change>>(&mut self, changes: T) {
        for change in changes {
            self.insert(change);
        }
    }
}

impl FromIterator<Change> for History {
    fn from_iter<T: IntoIterator<Item = Change>>(changes: T) -> Self {
        let mut history = Self::default();
        history.extend(changes);
        history
    }
}

/// Stand eines Objekts.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ObjectState<'a> {
    /// Die neueste Löschung, die niemand aufgehoben hat. Ist sie gesetzt, gilt
    /// das Objekt als gelöscht.
    ///
    /// Das bleibt auch dann so, wenn ein Gerät das Objekt später noch ändert,
    /// etwa weil es von der Löschung nichts wusste. Die Felder zeigen auch
    /// diese Änderungen, damit sie nicht unbemerkt verschwinden.
    ///
    /// Zurück kommt es nur mit [`Action::Restore`]. Das hebt jede Löschung auf,
    /// die beim Wiederherstellen bekannt war, auch mittelbar über andere
    /// Änderungen. Eine Löschung, von der es nichts wusste, gilt weiter, egal
    /// welche von beiden neuer ist.
    pub deleted_by: Option<&'a ChangeContent>,
    pub fields: BTreeMap<&'a Field, FieldState<'a>>,
    /// Änderungen, auf die sich eine andere bezieht, die hier aber fehlen.
    ///
    /// Der Stand gilt trotzdem. Bis sie ankommen, kann aber eine Änderung als
    /// gleichzeitig erscheinen, die in Wahrheit schon bekannt war.
    pub missing: BTreeSet<Id>,
}

impl<'a> ObjectState<'a> {
    pub fn is_deleted(&self) -> bool {
        self.deleted_by.is_some()
    }

    /// `changes` muss von alt nach neu sortiert sein.
    fn from_changes(
        changes: impl DoubleEndedIterator<Item = &'a ChangeContent> + Clone,
    ) -> ObjectState<'a> {
        let mut state = ObjectState::default();
        // Je Feld alles, was eine neuere Änderung schon kannte.
        let mut seen_by_newer: BTreeMap<&Field, BTreeSet<Id>> = BTreeMap::new();

        // Alles, was eine neuere Wiederherstellung kannte.
        let mut known_to_restore: BTreeSet<Id> = BTreeSet::new();

        // Von neu nach alt zählt ein Verweis nur, wenn er auf eine ältere
        // Änderung zeigt. Falsche Daten können so keinen Kreis bilden, in dem
        // jede Änderung als überholt gilt und gar kein Wert übrig bleibt.
        for change in changes.clone().rev() {
            let is_known_to_restore = known_to_restore.contains(&change.id);
            if is_known_to_restore || change.action == Action::Restore {
                known_to_restore.extend(&change.seen);
            }
            match &change.action {
                Action::Delete if is_known_to_restore => {}
                Action::Delete => {
                    state.deleted_by.get_or_insert(change);
                }
                Action::Restore => {}
                Action::Set { field, .. } => {
                    let seen = seen_by_newer.entry(field).or_default();
                    match state.fields.get_mut(field) {
                        None => {
                            let first = FieldState {
                                current: change,
                                concurrent: Vec::new(),
                            };
                            state.fields.insert(field, first);
                        }
                        Some(field_state) if !seen.contains(&change.id) => {
                            field_state.concurrent.push(change);
                        }
                        Some(_) => {}
                    }
                    seen.extend(&change.seen);
                }
            }
            state.missing.extend(&change.seen);
        }
        for change in changes {
            state.missing.remove(&change.id);
        }
        state
    }
}

/// Stand eines Feldes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FieldState<'a> {
    /// Die neueste Änderung. Ihr Wert gilt.
    pub current: &'a ChangeContent,
    /// Unterlegene Änderungen, die keine neuere kannte, die neueste zuerst.
    ///
    /// Ist die Liste leer, gibt es keinen Konflikt.
    pub concurrent: Vec<&'a ChangeContent>,
}

#[cfg(test)]
mod tests;
