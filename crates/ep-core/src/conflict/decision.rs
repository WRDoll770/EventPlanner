use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

use super::{Choice, ConflictView};
use crate::{
    Change, ChangeContent, Denied, History, Id, Object, ObjectRef, Permission, Person, Timestamp,
};

/// Eine Antwort auf einen Konflikt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision {
    pub timestamp: Timestamp,
    /// Wer entschieden hat.
    pub author: Id,
    pub choice: Choice,
}

/// Die Entscheidungen, die der Hauptserver angenommen hat.
///
/// Nur er ruft [`Decisions::accept`] auf und legt so fest, welche die erste
/// war. Alle anderen übernehmen das Ergebnis mit
/// [`Decisions::insert_confirmed`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Decisions {
    objects: BTreeMap<ObjectRef, BTreeMap<Id, Decision>>,
}

impl Decisions {
    /// Prüft eine Entscheidung und nimmt sie an, wenn sie die erste ist.
    ///
    /// `person` ist die geprüfte Person, von der die Entscheidung stammt. Wird
    /// dieselbe Entscheidung noch einmal gesendet, weil die Bestätigung
    /// verloren ging, ist das kein Fehler. `may_resolve` ist wie bei
    /// [`ConflictView::new`].
    ///
    /// Angenommen wird nur, was hier gerade offen ist. Dadurch wird ein einmal
    /// unterlegener Stand nie wieder gewählt, und Entscheidungen können sich
    /// nicht im Kreis widersprechen.
    pub fn accept(
        &mut self,
        history: &History,
        may_resolve: &dyn Fn(&ChangeContent) -> bool,
        person: Person,
        decision: Decision,
    ) -> Result<(), Rejected> {
        if person.account().id() != decision.author {
            return Err(Rejected::WrongAuthor);
        }
        let choice = &decision.choice;
        if self.of_object(choice.object).any(|d| *d == decision) {
            return Ok(());
        }
        person
            .check(
                Permission::ResolveConflicts,
                Object::Conflict(choice.conflict),
            )
            .map_err(Rejected::Denied)?;

        self.check(history, may_resolve, choice)?;
        self.insert_confirmed(decision);
        Ok(())
    }

    /// Ist die Frage noch genau so offen? Das Recht der Person prüft das nicht.
    pub fn check(
        &self,
        history: &History,
        may_resolve: &dyn Fn(&ChangeContent) -> bool,
        choice: &Choice,
    ) -> Result<(), Rejected> {
        let state = ConflictView::new(history, self, may_resolve).object(choice.object);
        let is_open = state.is_some_and(|state| {
            state
                .conflicts()
                .any(|conflict| conflict.keep_change(choice.keep).as_ref() == Some(choice))
        });
        if is_open {
            return Ok(());
        }
        Err(match self.earlier_answer(choice) {
            Some(earlier) => Rejected::AlreadyDecided(Box::new(earlier.clone())),
            None => Rejected::Outdated,
        })
    }

    /// Übernimmt eine Entscheidung wieder, die der Hauptserver schon einmal
    /// angenommen und dann vergessen hatte, etwa durch ein altes Backup.
    ///
    /// Anders als bei [`Decisions::accept`] muss die Frage nicht mehr genau so
    /// offen sein. Auch ohne Backup hätte eine spätere Änderung an der schon
    /// getroffenen Entscheidung nichts geändert. Nur wenn inzwischen jemand
    /// anders geantwortet hat, gilt dessen Antwort. Keiner der Stände hier ist
    /// also schon unterlegen, und es entsteht weiterhin kein Kreis.
    pub fn check_returned(&self, choice: &Choice) -> Result<(), Rejected> {
        match self.earlier_answer(choice) {
            Some(earlier) => Err(Rejected::AlreadyDecided(Box::new(earlier.clone()))),
            None => Ok(()),
        }
    }

    /// Der Stand, wie ihn das Gerät mit seinen eigenen Entscheidungen zeigt, die
    /// der Hauptserver noch nicht bestätigt hat.
    ///
    /// Jede wird so geprüft, wie es der Hauptserver tun wird: Er kennt alles
    /// Bestätigte und bekommt den Postausgang der Reihe nach. `unconfirmed` sind
    /// die Kennungen der Änderungen, die dort noch liegen. Was nicht mehr passt,
    /// steht mit dem Grund im zweiten Ergebnis.
    pub fn with_pending(
        &self,
        history: &History,
        may_resolve: &dyn Fn(&ChangeContent) -> bool,
        pending: &[Decision],
        unconfirmed: &BTreeSet<Id>,
    ) -> (Self, Vec<(Decision, Rejected)>) {
        let mut decisions = self.clone();
        let mut rejected = Vec::new();
        let mut pending: Vec<&Decision> = pending.iter().collect();
        pending.sort_by_key(|decision| decision.timestamp);
        for decision in pending {
            let is_confirmed = self
                .of_object(decision.choice.object)
                .any(|known| known.author == decision.author && known.choice == decision.choice);
            if is_confirmed {
                continue;
            }
            let known_then: History = history
                .object_changes(decision.choice.object)
                .filter(|change| {
                    !unconfirmed.contains(&change.id) || change.timestamp < decision.timestamp
                })
                .map(|change| Change {
                    content: change.clone(),
                    signature: None,
                })
                .collect();
            match decisions.check(&known_then, may_resolve, &decision.choice) {
                Ok(()) => decisions.insert_confirmed(decision.clone()),
                Err(reason) => rejected.push((decision.clone(), reason)),
            }
        }
        (decisions, rejected)
    }

    /// Übernimmt eine Entscheidung, die der Hauptserver angenommen hat.
    ///
    /// Eigene, noch nicht bestätigte Entscheidungen gehören nicht hierher. Um
    /// ihre Wirkung schon anzuzeigen, gibt es [`Decisions::with_pending`].
    pub fn insert_confirmed(&mut self, decision: Decision) {
        self.objects
            .entry(decision.choice.object)
            .or_default()
            .insert(decision.choice.conflict, decision);
    }

    /// Alle Entscheidungen, zum Beispiel zum Weitergeben an ein anderes Gerät.
    pub fn iter(&self) -> impl Iterator<Item = &Decision> {
        self.objects.values().flat_map(BTreeMap::values)
    }

    /// Alle Entscheidungen zu einem Objekt.
    pub fn of_object(&self, object: ObjectRef) -> impl Iterator<Item = &Decision> {
        self.objects
            .get(&object)
            .into_iter()
            .flat_map(BTreeMap::values)
    }

    pub(super) fn latest_timestamp(&self) -> Option<Timestamp> {
        self.iter().map(|decision| decision.timestamp).max()
    }

    /// Die Entscheidung, die dieselbe Frage oder einen Teil davon schon
    /// beantwortet hat.
    fn earlier_answer(&self, choice: &Choice) -> Option<&Decision> {
        let overlaps = |earlier: &Choice| {
            earlier.scope == choice.scope
                && earlier
                    .contenders
                    .intersection(&choice.contenders)
                    .any(|id| *id != earlier.keep)
        };
        self.of_object(choice.object)
            .filter(|d| d.choice.conflict == choice.conflict || overlaps(&d.choice))
            .max_by_key(|d| (d.choice.conflict == choice.conflict, d.timestamp))
    }
}

/// Warum der Hauptserver eine Entscheidung ablehnt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Rejected {
    /// Jemand war schneller. Wer und womit, steht in dieser Entscheidung.
    AlreadyDecided(Box<Decision>),
    /// Inzwischen stehen andere Stände zur Wahl, oder der Konflikt hat sich
    /// durch eine neuere Änderung erledigt.
    Outdated,
    Denied(Denied),
    /// Die Entscheidung stammt von einer anderen Person.
    WrongAuthor,
}

impl fmt::Display for Rejected {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::AlreadyDecided(earlier) => {
                write!(f, "Darüber hat schon {} entschieden", earlier.author)
            }
            Self::Outdated => f.write_str("Der Stand hat sich inzwischen geändert"),
            Self::Denied(denied) => denied.fmt(f),
            Self::WrongAuthor => f.write_str("Die Entscheidung stammt von einer anderen Person"),
        }
    }
}

impl Error for Rejected {}
