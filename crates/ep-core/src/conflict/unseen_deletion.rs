//! Wessen Änderung gilt nicht, weil jemand anderes inzwischen gelöscht hat?

use std::cmp::Reverse;

use super::{ConflictView, Resolver, is_delete};
use crate::{
    Action, ChangeContent, Field, Id, ObjectRef, Project, StockItem, Value, chat::CHAT, gdtf::GDTF,
    plugin::PLUGINS, unit::MATERIAL, wiki::WIKI,
};

/// Eine Löschung, von der eine Person beim Ändern desselben Objekts nichts
/// wusste. Auch die löschende Person kannte diese Änderung nicht.
///
/// Mit [`crate::History::restore`] kommt das Objekt zurück und die Änderung mit
/// ihm. Mit [`UnseenDeletion::acknowledge`] bleibt es gelöscht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UnseenDeletion<'a> {
    /// Die neueste Löschung, die gilt.
    pub deletion: &'a ChangeContent,
}

impl UnseenDeletion<'_> {
    /// Hält im Verlauf fest, dass die Person von der Löschung weiß. So erfahren
    /// es auch ihre anderen Geräte.
    ///
    /// Jede Person hat ein eigenes Feld, damit daraus nie ein Konflikt entsteht.
    /// Der Wert ist egal: Es zählt nur, dass die Änderung die Löschung kannte.
    pub fn acknowledge(person: Id) -> Action {
        Action::Set {
            field: Field::new(format!("{ACKNOWLEDGED}{person}")),
            value: Value::Bool(true),
        }
    }

    /// Stammt das Feld aus [`UnseenDeletion::acknowledge`]?
    pub fn is_acknowledgement(field: &Field) -> bool {
        field.as_str().starts_with(ACKNOWLEDGED)
    }
}

const ACKNOWLEDGED: &str = "deletion_seen.";

impl<'a> ConflictView<'a> {
    /// Alles, was die Person geändert hat, ohne von der Löschung zu wissen, das
    /// zuletzt Gelöschte zuerst.
    ///
    /// Ist jemand mit dem Recht „Konflikte entscheiden“ beteiligt, fehlt es hier.
    /// Dann gibt es darüber einen Konflikt. Ist das Projekt selbst gelöscht oder
    /// das Material eines einzelnen Geräts, fehlt es ebenfalls, denn allein
    /// wiederhergestellt wäre es nirgends zu sehen.
    pub fn unseen_deletions(&self, person: Id) -> Vec<UnseenDeletion<'a>> {
        let mut unseen: Vec<_> = self
            .history()
            .objects()
            .filter(|object| object.project != CHAT)
            .filter_map(|object| self.unseen_deletion(object, person))
            .filter(|unseen| self.has_place(unseen.deletion.object))
            .collect();
        unseen.sort_by_key(|one| Reverse(one.deletion));
        unseen
    }

    fn unseen_deletion(&self, object: ObjectRef, person: Id) -> Option<UnseenDeletion<'a>> {
        let changes: Vec<_> = self.history().object_changes(object).collect();
        // Das trifft auf fast alles zu und spart die genaue Rechnung.
        let is_possible = changes.iter().any(|change| is_delete(change))
            && changes
                .iter()
                .any(|change| change.author == person && !is_delete(change));
        is_possible
            .then(|| Resolver::new(self, object, changes).unseen_deletion(person))
            .flatten()
    }

    /// Gibt es noch, wozu das Objekt gehört?
    fn has_place(&self, object: ObjectRef) -> bool {
        let exists = |parent| self.object(parent).is_some_and(|state| !state.is_deleted());
        if object == Project::object(object.project)
            || [WIKI, GDTF, PLUGINS].contains(&object.project)
        {
            true
        } else if object == StockItem::object(object.object) {
            self.material_of(object).is_none_or(exists)
        } else {
            exists(Project::object(object.project))
        }
    }

    /// `None`, wenn es kein einzelnes Gerät ist.
    fn material_of(&self, object: ObjectRef) -> Option<ObjectRef> {
        let state = self.object(object)?;
        match state.fields.get(&Field::new(MATERIAL))?.current.action {
            Action::Set {
                value: Value::Id(material),
                ..
            } => Some(StockItem::object(material)),
            _ => None,
        }
    }
}

impl<'a> Resolver<'a> {
    /// Fehlt noch eine Änderung, auf die sich die Löschung bezieht, kann hier
    /// kurz etwas stehen, was die löschende Person doch kannte.
    fn unseen_deletion(&self, person: Id) -> Option<UnseenDeletion<'a>> {
        let state = self.resolve();
        let deletion = state.deleted_by?;
        let deletions = self.live_deletions();
        let is_own = deletions.iter().any(|deletion| deletion.author == person);
        if state.deletion_conflict.is_some() || is_own {
            return None;
        }

        let known = self.known_deletions(&deletions);
        let mut own = (self.changes.iter()).filter(|change| change.author == person);
        if own.clone().any(|change| !known[&change.id].is_empty()) {
            return None;
        }
        let replaced = self.replaced_by_deletions(&deletions);
        let (value_losers, deletion_losers) = (self.losers(false), self.losers(true));
        own.any(|change| {
            !is_delete(change)
                && ![&replaced, &value_losers, &deletion_losers]
                    .iter()
                    .any(|settled| settled.contains(&change.id))
        })
        .then_some(UnseenDeletion { deletion })
    }
}
