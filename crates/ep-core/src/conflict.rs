//! Wann wird jemand gefragt, welcher Stand gilt?
//!
//! [`History`] löst jeden Widerspruch selbst: Der neueste Stand gilt. Dieses
//! Modul legt sich darüber und findet die Fälle, in denen eine Person mit dem
//! Recht „Konflikte entscheiden“ beteiligt ist. Dann entsteht ein [`Conflict`].
//! Bis zur Antwort gilt der neueste Stand dieser Person vorläufig.
//!
//! Der Stand hängt nur von den bekannten Änderungen, den bestätigten
//! [`Decisions`] und den Rechten der Verfasser ab. Geräte, die darin
//! übereinstimmen, sehen dieselben Konflikte mit denselben Kennungen.
//!
//! Zwei Regeln verhindern, dass eine offene Frage nebenbei verschwindet:
//!
//! - Schreibt jemand ohne das Recht weiter, obwohl ein Konflikt sichtbar war,
//!   ersetzt das nur die Stände anderer Personen ohne das Recht.
//! - Schreibt jemand weiter, ohne eine schon getroffene Entscheidung zu kennen,
//!   bleibt der entschiedene Stand stehen.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

use crate::{
    Action, Change, ChangeContent, Field, History, Id, ObjectRef, Timestamp, TimestampsExhausted,
    WallTime,
};

mod decision;
mod unseen_deletion;

pub use decision::{Decision, Decisions, Rejected};
pub use unseen_deletion::UnseenDeletion;

/// Wird auch gefragt, wenn sich nur Personen mit dem Recht widersprechen?
///
/// Das ist die Entscheidung E4. Mit `false` gilt zwischen ihnen einfach der
/// neueste Stand.
const ASK_IF_BOTH_MAY_RESOLVE: bool = true;

/// Muss jemand entscheiden, welcher der beiden Stände gilt?
fn needs_decision(a: &Contender<'_>, b: &Contender<'_>) -> bool {
    // Wer einen fremden Stand gewählt hat, hat damit nicht auf andere Fragen zu
    // diesem Stand geantwortet. Deshalb zählen Verfasser und Wählende.
    let people = [a.person, a.change.author, b.person, b.change.author];
    let is_own = people.iter().all(|person| *person == a.person);
    !is_own
        && a.change.action != b.change.action
        && match (a.may_resolve, b.may_resolve) {
            (false, false) => false,
            (true, true) => ASK_IF_BOTH_MAY_RESOLVE,
            _ => true,
        }
}

/// Worum es in einem Konflikt geht.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// Welchen Wert hat das Feld?
    Field(Field),
    /// Ist das Objekt gelöscht oder bleibt es?
    Deletion,
}

/// Ein Stand, der in einem Konflikt zur Wahl steht.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Contender<'a> {
    pub change: &'a ChangeContent,
    /// Wer hinter dem Stand steht: wer ihn geschrieben hat oder, wenn er schon
    /// einmal gewählt wurde, wer ihn gewählt hat.
    pub person: Id,
    /// Hat diese Person das Recht „Konflikte entscheiden“?
    pub may_resolve: bool,
    since: Timestamp,
}

/// Eine offene Frage. Beantwortet wird sie mit einer [`Choice`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict<'a> {
    /// Auf jedem Gerät gleich, solange dieselben Stände zur Wahl stehen.
    pub id: Id,
    pub object: ObjectRef,
    pub scope: Scope,
    /// Die neuesten zuerst.
    pub contenders: Vec<Contender<'a>>,
}

impl<'a> Conflict<'a> {
    fn new(object: ObjectRef, scope: Scope, contenders: Vec<Contender<'a>>) -> Self {
        let ids = contenders.iter().map(|c| c.change.id).collect();
        Self {
            id: conflict_id(object, &scope, &ids),
            object,
            scope,
            contenders,
        }
    }

    /// Der Stand, der bis zur Antwort gilt.
    pub fn provisional(&self) -> &Contender<'a> {
        provisional(&self.contenders)
    }

    /// Wählt den neuesten Stand einer Person.
    pub fn keep_person(&self, person: Id) -> Option<Choice> {
        let contender = self.contenders.iter().find(|c| c.person == person)?;
        self.keep_change(contender.change.id)
    }

    /// Wählt einen bestimmten Stand.
    pub fn keep_change(&self, change: Id) -> Option<Choice> {
        let contenders: BTreeSet<Id> = self.contenders.iter().map(|c| c.change.id).collect();
        contenders.contains(&change).then(|| Choice {
            conflict: self.id,
            object: self.object,
            scope: self.scope.clone(),
            contenders,
            keep: change,
        })
    }
}

/// Der neueste Stand einer Person mit dem Recht, sonst der neueste überhaupt.
/// `contenders` ist von neu nach alt sortiert und nicht leer.
fn provisional<'c, 'a>(contenders: &'c [Contender<'a>]) -> &'c Contender<'a> {
    contenders
        .iter()
        .find(|c| c.may_resolve)
        .unwrap_or(&contenders[0])
}

/// Kennung eines Konflikts, berechnet aus dem, was zur Wahl steht.
///
/// Sie wird gespeichert und zwischen Geräten verglichen. Jede Änderung an der
/// Berechnung braucht deshalb einen neuen Namen in `derive_key`.
fn conflict_id(object: ObjectRef, scope: &Scope, contenders: &BTreeSet<Id>) -> Id {
    let mut hasher = blake3::Hasher::new_derive_key("EventPlanner 2026-12-21 conflict id v1");
    hasher.update(&object.project.as_u128().to_be_bytes());
    hasher.update(&object.object.as_u128().to_be_bytes());
    match scope {
        Scope::Field(field) => {
            hasher.update(&[0]);
            hasher.update(&(field.as_str().len() as u64).to_be_bytes());
            hasher.update(field.as_str().as_bytes());
        }
        Scope::Deletion => {
            hasher.update(&[1]);
        }
    }
    for id in contenders {
        hasher.update(&id.as_u128().to_be_bytes());
    }
    let mut bytes = [0; 16];
    hasher.finalize_xof().fill(&mut bytes);
    Id::from_u128(u128::from_be_bytes(bytes))
}

/// Die Auswahl in einem Konflikt, noch ohne Person und Zeit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Choice {
    pub conflict: Id,
    pub object: ObjectRef,
    pub scope: Scope,
    /// Alle Stände, die zur Wahl standen.
    pub contenders: BTreeSet<Id>,
    /// Der gewählte Stand. Bei [`Scope::Deletion`] heißt eine Löschung hier
    /// „löschen“ und jede andere Änderung „behalten“.
    pub keep: Id,
}

/// Antwort auf alle offenen Fragen zu einem Objekt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    /// „keep mine“
    KeepMine,
    /// „keep user“: der Stand dieser Person.
    KeepUser(Id),
    /// „keep specific“: je Konflikt die gewählte Änderung.
    KeepSpecific(BTreeMap<Id, Id>),
}

/// Die Antwort passt zu keinem oder nicht zu jedem genannten Konflikt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotInConflict;

impl fmt::Display for NotInConflict {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Dieser Stand steht hier nicht zur Wahl")
    }
}

impl Error for NotInConflict {}

/// Stand eines Objekts mit offenen Fragen und getroffenen Entscheidungen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedObject<'a> {
    /// Die geltende Löschung. Sie ist vorläufig, solange `deletion_conflict`
    /// gesetzt ist.
    pub deleted_by: Option<&'a ChangeContent>,
    pub deletion_conflict: Option<Conflict<'a>>,
    /// Ist das Objekt endgültig gelöscht, gibt es hier keine Konflikte mehr.
    pub fields: BTreeMap<&'a Field, ResolvedField<'a>>,
    /// Änderungen, auf die sich eine andere bezieht, die hier aber fehlen.
    ///
    /// Bis sie ankommen, kann ein Konflikt gemeldet werden, der keiner ist.
    /// Die Oberfläche sollte dann noch nicht fragen.
    pub missing: BTreeSet<Id>,
    /// Alle Löschungen, die noch zählen.
    deletions: Vec<Id>,
    /// Alle Wiederherstellungen, die keine neuere, noch geltende Änderung ersetzt.
    restores: Vec<Id>,
}

/// Stand eines Feldes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedField<'a> {
    /// Der geltende Stand. Er ist vorläufig, solange `conflict` gesetzt ist.
    pub current: &'a ChangeContent,
    pub conflict: Option<Conflict<'a>>,
    /// Alle Stände, die keine neuere Änderung und keine Entscheidung ersetzt.
    heads: Vec<Id>,
}

impl<'a> ResolvedObject<'a> {
    pub fn is_deleted(&self) -> bool {
        self.deleted_by.is_some()
    }

    /// Alle offenen Fragen zu diesem Objekt.
    pub fn conflicts(&self) -> impl Iterator<Item = &Conflict<'a>> {
        let in_fields = self.fields.values().filter_map(|f| f.conflict.as_ref());
        self.deletion_conflict.iter().chain(in_fields)
    }

    /// Übersetzt eine Antwort in einzelne Auswahlen. `me` ist, wer antwortet.
    ///
    /// Konflikte, an denen die gewählte Person nicht beteiligt ist oder die in
    /// „keep specific“ fehlen, bleiben offen.
    pub fn answer(&self, answer: &Answer, me: Id) -> Result<Vec<Choice>, NotInConflict> {
        let of_person = |person| self.conflicts().filter_map(move |c| c.keep_person(person));
        let choices: Vec<Choice> = match answer {
            Answer::KeepMine => of_person(me).collect(),
            Answer::KeepUser(person) => of_person(*person).collect(),
            Answer::KeepSpecific(chosen) => chosen
                .iter()
                .map(|(conflict, change)| {
                    self.conflicts()
                        .find(|c| c.id == *conflict)
                        .and_then(|c| c.keep_change(*change))
                        .ok_or(NotInConflict)
                })
                .collect::<Result<_, _>>()?,
        };
        if choices.is_empty() {
            return Err(NotInConflict);
        }
        Ok(choices)
    }
}

/// Sicht auf den Verlauf, die Konflikte und Entscheidungen beachtet.
#[derive(Clone, Copy)]
pub struct ConflictView<'a> {
    history: &'a History,
    decisions: &'a Decisions,
    may_resolve: &'a dyn Fn(&ChangeContent) -> bool,
}

impl<'a> ConflictView<'a> {
    /// `may_resolve` sagt, ob die Person beim Schreiben der Änderung das Recht
    /// „Konflikte entscheiden“ hatte.
    ///
    /// Die Antwort muss für jede Änderung fest und auf allen Geräten gleich
    /// sein. Sie darf sich nicht ändern, wenn jemand das Recht später bekommt
    /// oder verliert, sonst entstehen und verschwinden alte Konflikte.
    pub fn new(
        history: &'a History,
        decisions: &'a Decisions,
        may_resolve: &'a dyn Fn(&ChangeContent) -> bool,
    ) -> Self {
        Self {
            history,
            decisions,
            may_resolve,
        }
    }

    pub(crate) const fn history(&self) -> &'a History {
        self.history
    }

    /// Berechnet den Stand aller Objekte, auch der gelöschten.
    pub fn state(&self) -> BTreeMap<ObjectRef, ResolvedObject<'a>> {
        self.history
            .objects()
            .filter_map(|object| Some((object, self.object(object)?)))
            .collect()
    }

    /// Ein Verlauf, in dem nur noch steht, was gerade gilt, auch vorläufig.
    ///
    /// Damit lesen [`crate::Project`], [`crate::StockItem`] und alle anderen den
    /// Stand mit Konflikten und Entscheidungen, ohne sie selbst zu kennen. Zum
    /// Schreiben und Weitergeben taugt er nicht, weil alles Frühere fehlt.
    pub fn current(&self) -> History {
        self.state()
            .into_values()
            .flat_map(|state| {
                let values = state.fields.into_values().map(|field| field.current);
                state.deleted_by.into_iter().chain(values)
            })
            .map(|change| Change {
                content: change.clone(),
                signature: None,
            })
            .collect()
    }

    /// Berechnet den Stand eines Objekts.
    pub fn object(&self, object: ObjectRef) -> Option<ResolvedObject<'a>> {
        let changes: Vec<_> = self.history.object_changes(object).collect();
        (!changes.is_empty()).then(|| Resolver::new(self, object, changes).resolve())
    }

    /// Bereitet eine neue Änderung vor, die alles hier Sichtbare kennt.
    ///
    /// Sie enthält damit auch, welche Entscheidungen bekannt waren. Aufgenommen
    /// wird sie erst mit [`History::insert`]. `id` muss neu und zufällig sein.
    pub fn next_change(
        &self,
        id: Id,
        now: WallTime,
        device: Id,
        author: Id,
        object: ObjectRef,
        action: Action,
    ) -> Result<ChangeContent, TimestampsExhausted> {
        let mut seen = BTreeSet::new();
        if let Some(state) = self.object(object) {
            seen.extend(&state.deletions);
            seen.extend(&state.restores);
            if action == Action::Restore {
                // Damit steht fest, dass die Frage beim Schreiben offen war.
                let conflict = state.deletion_conflict.iter();
                seen.extend(conflict.flat_map(|c| &c.contenders).map(|c| c.change.id));
            }
            for (field, field_state) in &state.fields {
                let is_affected = match &action {
                    Action::Set { field: target, .. } => *field == target,
                    Action::Delete | Action::Restore => true,
                };
                if is_affected {
                    seen.extend(&field_state.heads);
                }
            }
        }
        let seen_decisions = self
            .decisions
            .of_object(object)
            .map(|decision| &decision.choice)
            .filter(|choice| seen.contains(&choice.keep))
            .map(|choice| choice.conflict)
            .collect();
        Ok(ChangeContent {
            timestamp: self.next_timestamp(now, device)?,
            id,
            author,
            object,
            action,
            seen,
            seen_decisions,
        })
    }

    /// Macht aus einer Auswahl eine Entscheidung.
    ///
    /// Sie gilt erst, wenn der Hauptserver sie mit [`Decisions::accept`]
    /// angenommen hat.
    pub fn decide(
        &self,
        choice: Choice,
        now: WallTime,
        device: Id,
        author: Id,
    ) -> Result<Decision, TimestampsExhausted> {
        Ok(Decision {
            timestamp: self.next_timestamp(now, device)?,
            author,
            choice,
        })
    }

    fn next_timestamp(&self, now: WallTime, device: Id) -> Result<Timestamp, TimestampsExhausted> {
        let latest = self
            .history
            .latest_timestamp()
            .max(self.decisions.latest_timestamp());
        Timestamp::next(latest, now, device)
    }
}

/// Berechnet den Stand eines einzelnen Objekts.
struct Resolver<'a> {
    object: ObjectRef,
    /// Von alt nach neu.
    changes: Vec<&'a ChangeContent>,
    by_id: BTreeMap<Id, Vec<&'a ChangeContent>>,
    may_resolve: &'a dyn Fn(&ChangeContent) -> bool,
    decisions: Vec<Applied<'a>>,
    /// Je Änderung, was sie ersetzt, siehe [`Resolver::find_replaced`].
    replaced: BTreeMap<&'a ChangeContent, BTreeSet<Id>>,
}

/// Eine Entscheidung, deren gewählter Stand hier bekannt ist.
struct Applied<'a> {
    decision: &'a Decision,
    /// Die Stände, die durch sie nicht mehr gelten.
    losers: BTreeSet<Id>,
}

impl Applied<'_> {
    fn is_deletion(&self) -> bool {
        self.decision.choice.scope == Scope::Deletion
    }
}

fn is_delete(change: &ChangeContent) -> bool {
    change.action == Action::Delete
}

fn is_restore(change: &ChangeContent) -> bool {
    change.action == Action::Restore
}

/// Hat ein Wiederherstellen eine Löschung nicht aufgehoben, die die Person sah, muss
/// sie das erfahren, auch bei der eigenen. Dass die Löschung noch gilt, prüft der
/// Aufrufer.
fn is_ineffective(restore: &ChangeContent, deletion: &ChangeContent) -> bool {
    is_restore(restore) && is_delete(deletion) && restore.seen.contains(&deletion.id)
}

fn field_of(change: &ChangeContent) -> Option<&Field> {
    match &change.action {
        Action::Set { field, .. } => Some(field),
        Action::Delete | Action::Restore => None,
    }
}

impl<'a> Resolver<'a> {
    fn new(view: &ConflictView<'a>, object: ObjectRef, changes: Vec<&'a ChangeContent>) -> Self {
        let mut by_id: BTreeMap<Id, Vec<&ChangeContent>> = BTreeMap::new();
        for change in &changes {
            by_id.entry(change.id).or_default().push(change);
        }
        let decisions = view
            .decisions
            .of_object(object)
            .filter_map(|decision| {
                let choice = &decision.choice;
                // Fehlt der gewählte Stand noch, bleibt der alte sichtbar.
                let kept_delete = is_delete(by_id.get(&choice.keep)?.last()?);
                let loses = |id: &&Id| match choice.scope {
                    Scope::Field(_) => **id != choice.keep,
                    // Hier gewinnt eine ganze Seite, nicht nur eine Änderung.
                    Scope::Deletion => by_id
                        .get(id)
                        .is_some_and(|c| c.iter().all(|c| is_delete(c) != kept_delete)),
                };
                let losers = choice.contenders.iter().filter(loses).copied().collect();
                Some(Applied { decision, losers })
            })
            .collect();
        let mut resolver = Self {
            object,
            changes,
            by_id,
            may_resolve: view.may_resolve,
            decisions,
            replaced: BTreeMap::new(),
        };
        // Von alt nach neu, weil neuere Änderungen auf älteren aufbauen.
        for index in 0..resolver.changes.len() {
            let change = resolver.changes[index];
            let replaced = resolver.find_replaced(change);
            resolver.replaced.insert(change, replaced);
        }
        resolver
    }

    fn resolve(&self) -> ResolvedObject<'a> {
        let mut sets: BTreeMap<&Field, Vec<&ChangeContent>> = BTreeMap::new();
        for change in &self.changes {
            if let Some(field) = field_of(change) {
                sets.entry(field).or_default().push(change);
            }
        }
        let mut fields: BTreeMap<_, _> = sets
            .into_iter()
            .map(|(field, changes)| (field, self.resolve_field(field, &changes)))
            .collect();

        let deletions = self.live_deletions();
        let deletion_conflict = self.deletion_conflict(&deletions);
        let newest_first = match &deletion_conflict {
            Some(conflict) => vec![*conflict.provisional()],
            None => self.contenders(&deletions, &Scope::Deletion),
        };
        let deleted_by = newest_first
            .first()
            .map(|c| c.change)
            .filter(|change| is_delete(change));
        if deleted_by.is_some() && deletion_conflict.is_none() {
            for field in fields.values_mut() {
                field.conflict = None;
            }
        }

        let named = self.changes.iter().flat_map(|change| &change.seen);
        ResolvedObject {
            deleted_by,
            deletion_conflict,
            fields,
            missing: named
                .filter(|id| !self.by_id.contains_key(id))
                .copied()
                .collect(),
            deletions: deletions.iter().map(|change| change.id).collect(),
            restores: self.latest_restores(),
        }
    }

    /// `changes` sind alle Änderungen an diesem Feld von alt nach neu.
    fn resolve_field(&self, field: &Field, changes: &[&'a ChangeContent]) -> ResolvedField<'a> {
        let scope = Scope::Field(field.clone());
        let mut heads: Vec<&ChangeContent> = Vec::new();
        for change in changes {
            let replaced = &self.replaced[change];
            heads.retain(|head| !replaced.contains(&head.id));
            heads.push(change);
        }
        let losers = self.losers(false);
        heads.retain(|head| !losers.contains(&head.id));
        if heads.is_empty() {
            // Nur mit widersprüchlichen Daten möglich. Ein Wert muss trotzdem
            // gelten, sonst verschwindet das Feld.
            heads.extend(changes.last());
        }

        let contenders = self.contenders(&heads, &scope);
        let is_open = any_pair(&contenders, needs_decision);
        let conflict = is_open
            .then(|| Conflict::new(self.object, scope, contenders.clone()))
            .filter(|conflict| !self.is_decided(conflict));
        ResolvedField {
            current: match &conflict {
                Some(conflict) => conflict.provisional().change,
                None => contenders[0].change,
            },
            conflict,
            heads: heads.iter().map(|head| head.id).collect(),
        }
    }

    fn live_deletions(&self) -> Vec<&'a ChangeContent> {
        let (losers, undone) = (self.losers(true), self.undone_deletions());
        self.changes
            .iter()
            .copied()
            .filter(|change| is_delete(change))
            .filter(|change| !losers.contains(&change.id) && !undone.contains(&change.id))
            .collect()
    }

    /// Alle Löschungen, die ein Wiederherstellen aufhebt.
    ///
    /// Dazu gehören auch die, von denen nur eine aufgehobene Löschung wusste.
    fn undone_deletions(&self) -> BTreeSet<Id> {
        let restores = self.changes.iter().filter(|c| is_restore(c));
        restores
            .flat_map(|restore| self.replaced_through(restore, is_delete))
            .filter(|id| self.by_id[id].iter().any(|c| is_delete(c)))
            .collect()
    }

    /// Was die Änderung direkt oder über andere ersetzt. `passes` sagt, über
    /// welche.
    ///
    /// Was die Person sah, aber nicht ersetzen durfte, bleibt auch auf Umwegen
    /// bestehen. Dasselbe gilt für einen gewählten Stand, wenn sie von der
    /// Entscheidung nichts wusste.
    fn replaced_through(
        &self,
        change: &ChangeContent,
        passes: impl Fn(&ChangeContent) -> bool,
    ) -> BTreeSet<Id> {
        let direct = &self.replaced[change];
        let mut replaced = BTreeSet::new();
        let mut open: Vec<Id> = direct.iter().copied().collect();
        while let Some(id) = open.pop() {
            let was_kept = !direct.contains(&id)
                && (change.seen.contains(&id) || self.missed_decision(change, id));
            if !was_kept && replaced.insert(id) {
                let earlier = self.by_id[&id].iter().filter(|c| passes(c));
                open.extend(earlier.flat_map(|c| &self.replaced[*c]));
            }
        }
        replaced
    }

    fn latest_restores(&self) -> Vec<Id> {
        let losers = self.losers(true);
        let of_object = || self.changes.iter().filter(|c| field_of(c).is_none());
        // Eine abgewählte Änderung kennt der nächste Stand nicht mehr. Was nur
        // sie ersetzt hat, muss er deshalb selbst nennen.
        let replaced: BTreeSet<Id> = of_object()
            .filter(|change| !losers.contains(&change.id))
            .flat_map(|change| &self.replaced[*change])
            .copied()
            .collect();
        of_object()
            .filter(|change| is_restore(change))
            .map(|change| change.id)
            .filter(|id| !losers.contains(id) && !replaced.contains(id))
            .collect()
    }

    /// Prüft, ob eine Löschung und eine andere Änderung nichts voneinander
    /// wussten und deshalb jemand entscheiden muss.
    ///
    /// Ein Wiederherstellen widerspricht auch einer Löschung, die es kannte,
    /// aber nicht aufheben durfte.
    fn deletion_conflict(&self, deletions: &[&'a ChangeContent]) -> Option<Conflict<'a>> {
        if deletions.is_empty() {
            return None;
        }
        let replaced = self.replaced_by_deletions(deletions);
        let known = self.known_deletions(deletions);
        let (value_losers, deletion_losers) = (self.losers(false), self.losers(true));
        let opposing: Vec<&ChangeContent> = self
            .changes
            .iter()
            .copied()
            .filter(|change| {
                !is_delete(change)
                    && !replaced.contains(&change.id)
                    && !value_losers.contains(&change.id)
                    && !deletion_losers.contains(&change.id)
                    && deletions.iter().any(|d| self.opposes(change, d, &known))
            })
            .collect();

        let scope = Scope::Deletion;
        let is_open = deletions.iter().any(|deletion| {
            opposing
                .iter()
                .any(|change| self.contradicts(change, deletion, &known))
        });
        is_open
            .then(|| {
                let all = [deletions, &opposing].concat();
                Conflict::new(self.object, scope.clone(), self.contenders(&all, &scope))
            })
            .filter(|conflict| !self.is_decided(conflict))
    }

    /// Alles, was die Löschungen direkt oder über andere Änderungen ersetzen.
    fn replaced_by_deletions(&self, deletions: &[&ChangeContent]) -> BTreeSet<Id> {
        deletions
            .iter()
            .flat_map(|deletion| self.replaced_through(deletion, |_| true))
            .collect()
    }

    /// Je Änderung die Löschungen, von denen sie direkt oder indirekt wusste.
    fn known_deletions(&self, deletions: &[&ChangeContent]) -> BTreeMap<Id, BTreeSet<Id>> {
        let mut known: BTreeMap<Id, BTreeSet<Id>> = BTreeMap::new();
        for change in &self.changes {
            let mut here: BTreeSet<Id> = change
                .seen
                .iter()
                .filter_map(|id| known.get(id))
                .flatten()
                .copied()
                .collect();
            if deletions.contains(change) {
                here.insert(change.id);
            }
            known.entry(change.id).or_default().extend(here);
        }
        known
    }

    /// Welche älteren Stände ersetzt diese Änderung?
    ///
    /// Das sind die, die sie kannte, außer sie hätte damit eine offene Frage
    /// oder eine Entscheidung übergangen.
    ///
    /// Dafür muss `replaced` alle älteren Änderungen schon enthalten.
    fn find_replaced(&self, change: &ChangeContent) -> BTreeSet<Id> {
        let field = field_of(change);
        let scope = field.map_or(Scope::Deletion, |field| Scope::Field(field.clone()));
        // Ein Verweis zählt nur auf ältere Änderungen. Falsche Daten können so
        // keinen Kreis bilden.
        let seen: Vec<Contender<'_>> = change
            .seen
            .iter()
            .filter_map(|id| self.by_id.get(id))
            .flatten()
            .filter(|other| **other < change && (field.is_none() || field_of(other) == field))
            // Was offen war, hängt nur von den Entscheidungen ab, die beim
            // Schreiben bekannt waren. Spätere ändern daran nichts mehr.
            .map(|other| self.contender_after(other, &scope, |d| self.knew(change, d)))
            .collect();

        let saw_open_question = !(self.may_resolve)(change)
            && any_pair(&seen, |a, b| {
                let is_open = match (is_delete(a.change), is_delete(b.change)) {
                    (true, true) => false,
                    (true, false) => self.was_deletion_open(change, &seen, a.change, b.change),
                    (false, true) => self.was_deletion_open(change, &seen, b.change, a.change),
                    // Um Felder geht es beim Wiederherstellen nicht.
                    (false, false) => {
                        !is_restore(change)
                            && field_of(a.change).is_some()
                            && field_of(a.change) == field_of(b.change)
                    }
                };
                is_open
                    && (needs_decision(a, b)
                        || is_ineffective(a.change, b.change)
                        || is_ineffective(b.change, a.change))
            });
        seen.iter()
            .map(|other| other.change)
            .filter(|other| !(saw_open_question && self.contender(other, &scope).may_resolve))
            .map(|other| other.id)
            .filter(|id| !self.missed_decision(change, *id))
            .collect()
    }

    /// Wurde `id` gewählt, ohne dass die Änderung diese Entscheidung kannte?
    ///
    /// Wer nur den gewählten Stand kannte, hat von dem Konflikt nichts gesehen
    /// und baut einfach darauf auf.
    fn missed_decision(&self, change: &ChangeContent, id: Id) -> bool {
        self.decisions.iter().any(|applied| {
            let choice = &applied.decision.choice;
            choice.keep == id
                && !self.knew(change, applied.decision)
                && self.knew_any(change, &applied.losers)
                // Ob das Objekt bleibt, ist nur für Löschungen wichtig.
                && (!applied.is_deletion() || field_of(change).is_none())
        })
    }

    /// Spricht `change` dagegen, dass das Objekt gelöscht ist?
    ///
    /// Eine Änderung tut das, wenn sie von der Löschung nichts wusste. Ein
    /// Wiederherstellen tut es immer, solange es sie nicht aufgehoben hat.
    fn opposes(
        &self,
        change: &ChangeContent,
        deletion: &ChangeContent,
        known: &BTreeMap<Id, BTreeSet<Id>>,
    ) -> bool {
        if is_restore(change) {
            !self.replaced[change].contains(&deletion.id)
        } else {
            !known[&change.id].contains(&deletion.id)
        }
    }

    /// Muss jemand zwischen der Änderung und der Löschung entscheiden?
    fn contradicts(
        &self,
        change: &'a ChangeContent,
        deletion: &'a ChangeContent,
        known: &BTreeMap<Id, BTreeSet<Id>>,
    ) -> bool {
        let scope = Scope::Deletion;
        self.opposes(change, deletion, known)
            && (is_ineffective(change, deletion)
                || needs_decision(
                    &self.contender(deletion, &scope),
                    &self.contender(change, &scope),
                ))
    }

    /// War offen, ob das Objekt gelöscht ist oder wegen `other` bleibt?
    /// `seen` ist alles, was beim Schreiben von `change` zu sehen war.
    fn was_deletion_open(
        &self,
        change: &ChangeContent,
        seen: &[Contender<'_>],
        deletion: &ChangeContent,
        other: &ChangeContent,
    ) -> bool {
        let is_known = if is_restore(other) {
            self.replaced[other].contains(&deletion.id)
        } else {
            other.seen.contains(&deletion.id)
        };
        let is_deleted_knowingly = seen
            .iter()
            .any(|c| is_delete(c.change) && self.replaced[c.change].contains(&other.id));
        !is_known && !is_deleted_knowingly && !self.knew_answer(change, deletion, other)
    }

    /// War die Entscheidung beim Schreiben der Änderung schon bekannt?
    fn knew(&self, change: &ChangeContent, decision: &Decision) -> bool {
        change.seen_decisions.contains(&decision.choice.conflict)
    }

    /// Kannte die Änderung schon die Antwort, ob `a` oder `b` gilt?
    fn knew_answer(&self, change: &ChangeContent, a: &ChangeContent, b: &ChangeContent) -> bool {
        self.decisions.iter().any(|applied| {
            let choice = &applied.decision.choice;
            applied.is_deletion()
                && self.knew(change, applied.decision)
                && choice.contenders.contains(&a.id)
                && choice.contenders.contains(&b.id)
        })
    }

    /// Kannte die Änderung eine der genannten, direkt oder über andere?
    fn knew_any(&self, change: &ChangeContent, wanted: &BTreeSet<Id>) -> bool {
        let mut visited = BTreeSet::new();
        let mut open: Vec<Id> = change.seen.iter().copied().collect();
        while let Some(id) = open.pop() {
            if wanted.contains(&id) {
                return true;
            }
            if visited.insert(id) {
                let earlier = self.by_id.get(&id).into_iter().flatten();
                open.extend(earlier.flat_map(|c| &c.seen));
            }
        }
        false
    }

    fn losers(&self, deletion: bool) -> BTreeSet<Id> {
        self.decisions
            .iter()
            .filter(|applied| applied.is_deletion() == deletion)
            .flat_map(|applied| &applied.losers)
            .copied()
            .collect()
    }

    /// Nur bei doppelt vergebenen Kennungen kann eine beantwortete Frage noch
    /// einmal gleich entstehen. Sie wird dann nicht wieder gestellt.
    fn is_decided(&self, conflict: &Conflict<'_>) -> bool {
        self.decisions
            .iter()
            .any(|applied| applied.decision.choice.conflict == conflict.id)
    }

    /// Von neu nach alt.
    fn contenders(&self, changes: &[&'a ChangeContent], scope: &Scope) -> Vec<Contender<'a>> {
        let mut contenders: Vec<_> = changes.iter().map(|c| self.contender(c, scope)).collect();
        contenders.sort_by_key(|c| std::cmp::Reverse((c.since, c.change)));
        contenders
    }

    /// Ein gewählter Stand zählt wie einer der Person, die ihn gewählt hat.
    fn contender(&self, change: &'a ChangeContent, scope: &Scope) -> Contender<'a> {
        self.contender_after(change, scope, |_| true)
    }

    /// Wie [`Resolver::contender`], beachtet aber nur manche Entscheidungen.
    fn contender_after(
        &self,
        change: &'a ChangeContent,
        scope: &Scope,
        counts: impl Fn(&Decision) -> bool,
    ) -> Contender<'a> {
        let decision = self
            .decisions
            .iter()
            .filter(|applied| {
                applied.decision.choice.keep == change.id
                    && counts(applied.decision)
                    // „Behalten“ sagt nichts über den Wert eines Feldes.
                    && (*scope == Scope::Deletion || !applied.is_deletion())
            })
            .map(|applied| applied.decision)
            .max_by_key(|decision| (decision.timestamp, decision.choice.conflict));
        match decision {
            Some(decision) => Contender {
                change,
                person: decision.author,
                may_resolve: true,
                since: change.timestamp.max(decision.timestamp),
            },
            None => Contender {
                change,
                person: change.author,
                may_resolve: (self.may_resolve)(change),
                since: change.timestamp,
            },
        }
    }
}

fn any_pair<T>(items: &[T], matches: impl Fn(&T, &T) -> bool) -> bool {
    items
        .iter()
        .enumerate()
        .any(|(index, a)| items[index + 1..].iter().any(|b| matches(a, b)))
}

#[cfg(test)]
mod tests;
