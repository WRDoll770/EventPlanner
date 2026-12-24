use std::collections::{BTreeMap, BTreeSet};

use crate::{DecisionEntry, Entry};
use ep_core::{
    Action, ChangeContent, Choice, ConflictView, Decision, Decisions, Denied, Field, HiddenBooking,
    History, Id, ObjectRef, Permission, Refusal, Rejected, TimestampsExhausted, WallTime,
};
use serde::{Deserialize, Serialize};

/// Warum eine Person gerade nichts lesen kann, soweit das Gerät weiß.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Absence {
    Blocked,
    /// Das Konto gibt es nicht mehr.
    Deleted,
}

impl Absence {
    /// Aus den Angaben des Hauptservers. `None`, wenn die Person da ist.
    pub const fn new(is_blocked: bool, is_deleted: bool) -> Option<Self> {
        if is_deleted {
            Some(Self::Deleted)
        } else if is_blocked {
            Some(Self::Blocked)
        } else {
            None
        }
    }
}

/// Wer dieses Gerät benutzt und was er über andere weiß.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Account {
    /// Fehlt, solange ein Browser noch nichts gespeichert hat.
    pub id: Option<Id>,
    /// Hat die Person das Recht „Konflikte entscheiden“?
    ///
    /// Das ist der letzte bekannte Stand. Ob es wirklich gilt, prüft der
    /// Hauptserver, wenn eine Entscheidung dort ankommt.
    pub may_resolve: bool,
    /// Projekte, in denen für dieses Recht etwas anderes gilt.
    pub resolves_in: BTreeMap<Id, bool>,
    /// Bekannte Namen, auch der eigene.
    pub names: BTreeMap<Id, String>,
    /// Wer gesperrt oder gelöscht ist.
    pub absent: BTreeMap<Id, Absence>,
}

impl Account {
    /// Hat die Person das Recht in diesem Projekt, soweit bekannt?
    pub fn may_resolve_in(&self, project: Id) -> bool {
        self.resolves_in
            .get(&project)
            .copied()
            .unwrap_or(self.may_resolve)
    }
}

/// Alles, was dieses Gerät gerade gespeichert hat.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    /// Alle Änderungen, auch die unterlegenen.
    pub history: History,
    /// Nur, was gerade gilt, siehe [`ConflictView::current`]. Projekte, Material
    /// und Packlisten werden hieraus gelesen.
    pub current: History,
    /// Objekte mit Einträgen, die noch kein Hauptserver bestätigt hat.
    pub waiting: BTreeSet<ObjectRef>,
    /// Kennung dieses Geräts. Fehlt, solange ein Browser noch nichts gespeichert hat.
    pub device: Option<Id>,
    pub account: Account,
    /// Alle Entscheidungen, die hier gelten, auch noch nicht bestätigte eigene.
    pub decisions: Decisions,
    /// Eigene Entscheidungen, die nicht gelten, mit dem Grund. Sie bleiben, bis
    /// die Person sie zur Kenntnis genommen hat.
    pub rejected: Vec<(Decision, Rejected)>,
    /// Eigene Änderungen, die der Hauptserver abgelehnt hat, mit dem Grund. Sie
    /// zählen nicht mehr zum Stand und bleiben, bis die Person sie löscht.
    pub refused: Vec<(ChangeContent, Refusal)>,
    /// Was Projekte brauchen, die diese Person nicht lesen darf. Der letzte
    /// bekannte Stand vom Hauptserver.
    pub hidden_bookings: Vec<HiddenBooking>,
    /// Eigene Entscheidungen, die der Hauptserver abgelehnt hat.
    refused_decisions: Vec<(Decision, Refusal)>,
    /// Vom Hauptserver angenommen.
    confirmed: Decisions,
    /// Noch im Postausgang.
    pending: Vec<Decision>,
    unconfirmed: BTreeSet<Id>,
    /// Änderungen, deren Verfasser Konflikte entscheiden durften.
    may_resolve: BTreeSet<Id>,
}

impl Snapshot {
    pub fn new(
        account: Account,
        changes: impl IntoIterator<Item = Entry>,
        decisions: impl IntoIterator<Item = DecisionEntry>,
    ) -> Self {
        let mut snapshot = Self {
            account,
            ..Self::default()
        };
        for entry in changes {
            snapshot.add(entry);
        }
        for entry in decisions {
            snapshot.add_decision(entry);
        }
        snapshot.refresh();
        snapshot
    }

    /// Danach ist [`Snapshot::refresh`] nötig.
    pub fn add(&mut self, entry: Entry) {
        if let Some(refusal) = entry.state.refusal {
            self.refused.push((entry.change.content, refusal));
            return;
        }
        let content = &entry.change.content;
        if !entry.confirmed {
            self.waiting.insert(content.object);
            self.unconfirmed.insert(content.id);
        }
        // Bei eigenen, noch nicht bestätigten Änderungen weiß es nur dieses Gerät.
        let is_own = !entry.confirmed && self.account.id == Some(content.author);
        if entry.may_resolve || (is_own && self.account.may_resolve_in(content.object.project)) {
            self.may_resolve.insert(content.id);
        }
        self.history.insert(entry.change);
    }

    /// Danach ist [`Snapshot::refresh`] nötig.
    pub fn add_decision(&mut self, entry: DecisionEntry) {
        if entry.confirmed {
            self.confirmed.insert_confirmed(entry.decision);
        } else if let Some(refusal) = entry.state.refusal {
            self.refused_decisions.push((entry.decision, refusal));
        } else {
            self.waiting.insert(entry.decision.choice.object);
            self.pending.push(entry.decision);
        }
    }

    /// Kennt der verbundene Server vielleicht noch einen anderen Stand dieses Feldes?
    ///
    /// Anders als bei [`Self::waiting`] zählen Änderungen an anderen Feldern nicht und
    /// auch keine, die Server 2 schon hat. Welche das sind, sagt `on_second`, siehe
    /// [`Self::saved_on_second`].
    pub fn is_field_waiting(
        &self,
        object: ObjectRef,
        field: &Field,
        on_second: &BTreeSet<Id>,
    ) -> bool {
        // Löschen und Wiederherstellen betreffen jedes Feld.
        let concerns_field = |action: &Action| match action {
            Action::Set { field: changed, .. } => changed == field,
            _ => true,
        };
        self.waiting.contains(&object)
            && (self.history.object_changes(object).any(|change| {
                self.unconfirmed.contains(&change.id)
                    && !on_second.contains(&change.id)
                    && concerns_field(&change.action)
            }) || self.pending.iter().any(|decision| {
                decision.choice.object == object && !on_second.contains(&decision.choice.conflict)
            }))
    }

    /// Berechnet neu, was gilt.
    pub fn refresh(&mut self) {
        let may_resolve = |change: &ChangeContent| self.may_resolve.contains(&change.id);
        (self.decisions, self.rejected) = self.confirmed.with_pending(
            &self.history,
            &may_resolve,
            &self.pending,
            &self.unconfirmed,
        );
        for (decision, refusal) in &self.refused_decisions {
            // Wer zuvorgekommen ist, steht in den angenommenen Entscheidungen.
            let known = self
                .confirmed
                .check(&self.history, &may_resolve, &decision.choice);
            let reason = known.err().unwrap_or(match refusal {
                Refusal::MissingPermission(permission) => {
                    Rejected::Denied(Denied::MissingPermission(*permission))
                }
                _ => Rejected::Outdated,
            });
            self.rejected.push((decision.clone(), reason));
        }
        self.current = self.view(|view| view.current());
    }

    /// Sicht mit Konflikten und Entscheidungen.
    pub fn view<T>(&self, read: impl FnOnce(ConflictView<'_>) -> T) -> T {
        let may_resolve = |change: &ChangeContent| self.may_resolve.contains(&change.id);
        read(ConflictView::new(
            &self.history,
            &self.decisions,
            &may_resolve,
        ))
    }

    /// Durfte, wer diese Änderung schrieb, Konflikte entscheiden, soweit bekannt?
    pub(crate) fn could_resolve(&self, change: &ChangeContent) -> bool {
        self.may_resolve.contains(&change.id)
    }

    /// Wartende Objekte, von denen Server 2 schon alles vorläufig gespeichert hat.
    ///
    /// `entries` sind die Einträge, die er bestätigt hat, siehe
    /// [`Entry::key`](ep_core::Entry::key).
    pub fn saved_on_second(&self, entries: &BTreeSet<Id>) -> BTreeSet<ObjectRef> {
        let changes = self.history.iter().map(|(change, _)| change);
        let only_here = changes
            .filter(|change| self.unconfirmed.contains(&change.id))
            .filter(|change| !entries.contains(&change.id))
            .map(|change| change.object);
        let decisions = self.pending.iter().map(|decision| &decision.choice);
        let undecided = decisions
            .filter(|choice| !entries.contains(&choice.conflict))
            .map(|choice| choice.object);
        let only_here: BTreeSet<_> = only_here.chain(undecided).collect();
        &self.waiting - &only_here
    }

    /// Wartet diese Entscheidung noch auf den Hauptserver?
    pub fn is_pending(&self, decision: &Decision) -> bool {
        self.pending.contains(decision)
    }

    /// Macht aus Auswahlen Entscheidungen der Person `author`.
    ///
    /// Jede Frage muss noch genau so offen sein, wie die Person sie gesehen hat,
    /// sonst gilt keine der Antworten. Beantwortet eine davon weitere mit, etwa
    /// weil das Objekt gelöscht wird, fehlen diese im Ergebnis.
    pub fn decide(
        &self,
        choices: &[Choice],
        now: WallTime,
        device: Id,
        author: Id,
    ) -> Result<Result<Vec<Decision>, Rejected>, TimestampsExhausted> {
        if !self.account.may_resolve {
            let denied = Denied::MissingPermission(Permission::ResolveConflicts);
            return Ok(Err(Rejected::Denied(denied)));
        }
        let may_resolve = |change: &ChangeContent| self.may_resolve.contains(&change.id);
        let mut decisions = self.decisions.clone();
        for choice in choices {
            if let Err(rejected) = decisions.check(&self.history, &may_resolve, choice) {
                return Ok(Err(rejected));
            }
        }
        let mut made = Vec::new();
        for choice in choices {
            if decisions
                .check(&self.history, &may_resolve, choice)
                .is_err()
            {
                continue;
            }
            let view = ConflictView::new(&self.history, &decisions, &may_resolve);
            let decision = view.decide(choice.clone(), now, device, author)?;
            decisions.insert_confirmed(decision.clone());
            made.push(decision);
        }
        Ok(Ok(made))
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Action, Answer, Change, Field, Value};

    use super::*;
    use crate::SyncState;

    const ME: Id = Id::from_u128(3);
    const KIM: Id = Id::from_u128(4);
    const OBJECT: ObjectRef = ObjectRef {
        project: Id::from_u128(1),
        object: Id::from_u128(1),
    };

    fn name(text: &str) -> Action {
        Action::Set {
            field: Field::new("name"),
            value: Value::Text(text.to_owned()),
        }
    }

    /// Eine Änderung, die von keiner anderen weiß.
    fn entry(id: u128, author: Id, action: Action, confirmed: bool) -> Entry {
        let now = WallTime::from_unix_millis(id as u64);
        let content = History::default()
            .next_change(Id::from_u128(id), now, author, author, OBJECT, action)
            .unwrap();
        Entry {
            change: Change {
                content,
                signature: None,
            },
            confirmed,
            may_resolve: false,
            state: SyncState::default(),
            receipt: None,
        }
    }

    fn me(may_resolve: bool) -> Account {
        Account {
            id: Some(ME),
            may_resolve,
            ..Account::default()
        }
    }

    fn open_choices(snapshot: &Snapshot, answer: &Answer) -> Vec<Choice> {
        snapshot.view(|view| view.object(OBJECT).unwrap().answer(answer, ME).unwrap())
    }

    fn current_name(snapshot: &Snapshot) -> Action {
        let state = snapshot.current.object_state(OBJECT).unwrap();
        state.fields[&Field::new("name")].current.action.clone()
    }

    fn decide(snapshot: &Snapshot, choices: &[Choice]) -> Result<Vec<Decision>, Rejected> {
        let now = WallTime::from_unix_millis(100);
        snapshot.decide(choices, now, ME, ME).unwrap()
    }

    #[test]
    fn object_waits_until_every_entry_is_confirmed() {
        let (first, second) = (
            entry(10, ME, name("a"), true),
            entry(11, ME, name("b"), false),
        );
        let confirmed = Snapshot::new(me(false), [first.clone()], []);
        assert!(confirmed.waiting.is_empty());
        let mixed = Snapshot::new(me(false), [first, second], []);
        assert_eq!(mixed.waiting, BTreeSet::from([OBJECT]));
        assert_eq!(mixed.history.iter().count(), 2);
    }

    #[test]
    fn field_waits_only_for_what_concerns_it() {
        let (name_field, place) = (Field::new("name"), Field::new("place"));
        let nothing = BTreeSet::new();
        let first = entry(10, ME, name("a"), true);
        let with = |action| {
            let second = entry(11, ME, action, false);
            Snapshot::new(me(false), [first.clone(), second], [])
        };
        for action in [name("b"), Action::Delete, Action::Restore] {
            assert!(with(action).is_field_waiting(OBJECT, &name_field, &nothing));
        }
        let renamed = with(name("b"));
        assert!(!renamed.is_field_waiting(OBJECT, &place, &nothing));
        // Server 2 kennt sie schon, wenn auch nur vorläufig.
        let on_second = BTreeSet::from([Id::from_u128(11)]);
        assert!(!renamed.is_field_waiting(OBJECT, &name_field, &on_second));
        let entries = [
            first.clone(),
            entry(11, ME, name("b"), false),
            entry(12, ME, name("c"), false),
        ];
        let newer = Snapshot::new(me(false), entries, []);
        assert!(newer.is_field_waiting(OBJECT, &name_field, &on_second));
        let confirmed = Snapshot::new(me(false), [first.clone()], []);
        assert!(!confirmed.is_field_waiting(OBJECT, &name_field, &nothing));

        // Auch eine eigene Entscheidung ändert, was gilt.
        let mut mine = entry(10, ME, name("meins"), true);
        mine.may_resolve = true;
        let entries = [mine, entry(11, KIM, name("Kims"), true)];
        let open = Snapshot::new(me(true), entries.clone(), []);
        assert!(!open.is_field_waiting(OBJECT, &name_field, &nothing));
        let decision = decide(&open, &open_choices(&open, &Answer::KeepUser(KIM)))
            .unwrap()
            .remove(0);
        let on_second = BTreeSet::from([decision.choice.conflict]);
        let decision = DecisionEntry {
            decision,
            confirmed: false,
            state: SyncState::default(),
            signature: None,
            may_resolve: false,
            receipt: None,
        };
        let decided = Snapshot::new(me(true), entries, [decision]);
        assert!(decided.is_field_waiting(OBJECT, &name_field, &nothing));
        assert!(!decided.is_field_waiting(OBJECT, &name_field, &on_second));
    }

    #[test]
    fn object_is_on_second_only_with_all_of_its_entries() {
        let confirmed = entry(10, KIM, name("a"), true);
        let entries = [
            confirmed,
            entry(11, ME, name("b"), false),
            entry(12, ME, name("c"), false),
        ];
        let snapshot = Snapshot::new(me(false), entries, []);
        let on_second = |ids: &[u128]| {
            let ids = ids.iter().map(|&id| Id::from_u128(id)).collect();
            snapshot.saved_on_second(&ids)
        };
        assert!(on_second(&[]).is_empty());
        assert!(on_second(&[10, 11]).is_empty());
        assert_eq!(on_second(&[11, 12]), BTreeSet::from([OBJECT]));
    }

    #[test]
    fn decision_on_second_is_known_by_its_conflict() {
        let mut mine = entry(10, ME, name("meins"), true);
        mine.may_resolve = true;
        let changes = [mine, entry(11, KIM, name("Kims"), true)];
        let open = Snapshot::new(me(true), changes.clone(), []);
        let choices = open_choices(&open, &Answer::KeepUser(KIM));
        let decision = decide(&open, &choices).unwrap().remove(0);
        let conflict = decision.choice.conflict;
        let waiting = DecisionEntry {
            decision,
            confirmed: false,
            state: SyncState::default(),
            signature: None,
            may_resolve: false,
            receipt: None,
        };
        let decided = Snapshot::new(me(true), changes, [waiting]);
        assert!(decided.saved_on_second(&BTreeSet::new()).is_empty());
        let on_second = decided.saved_on_second(&BTreeSet::from([conflict]));
        assert_eq!(on_second, BTreeSet::from([OBJECT]));
    }

    #[test]
    fn own_right_counts_before_the_server_confirms_a_change() {
        let changes = || {
            [
                entry(10, ME, name("meins"), false),
                entry(11, KIM, name("Kims"), true),
            ]
        };
        let user = Snapshot::new(me(false), changes(), []);
        assert_eq!(current_name(&user), name("Kims"));
        let admin = Snapshot::new(me(true), changes(), []);
        assert_eq!(current_name(&admin), name("meins"));
        assert_eq!(open_choices(&admin, &Answer::KeepMine).len(), 1);
    }

    #[test]
    fn decision_applies_at_once_and_survives_loading() {
        let changes = [
            entry(10, ME, name("meins"), false),
            entry(11, KIM, name("Kims"), true),
        ];
        let open = Snapshot::new(me(true), changes.clone(), []);
        let choices = open_choices(&open, &Answer::KeepUser(KIM));
        let decision = decide(&open, &choices).unwrap().remove(0);

        let entry = DecisionEntry {
            decision: decision.clone(),
            confirmed: false,
            state: SyncState::default(),
            signature: None,
            may_resolve: false,
            receipt: None,
        };
        let decided = Snapshot::new(me(true), changes, [entry]);
        assert_eq!(current_name(&decided), name("Kims"));
        assert!(decided.is_pending(&decision));
        assert!(decided.rejected.is_empty());

        // Dieselbe Frage lässt sich kein zweites Mal beantworten.
        let error = decide(&decided, &choices).unwrap_err();
        assert_eq!(error, Rejected::AlreadyDecided(Box::new(decision)));
    }

    #[test]
    fn without_the_right_nothing_is_decided() {
        let mut kims = entry(11, KIM, name("Kims"), true);
        kims.may_resolve = true;
        let user = Snapshot::new(me(false), [entry(10, ME, name("meins"), false), kims], []);
        let choices = open_choices(&user, &Answer::KeepMine);
        let denied = Denied::MissingPermission(Permission::ResolveConflicts);
        assert_eq!(decide(&user, &choices), Err(Rejected::Denied(denied)));
    }

    #[test]
    fn deleting_answers_the_open_fields_too() {
        // Kim hat gelöscht und nichts von den Änderungen gewusst.
        let snapshot = Snapshot::new(
            me(true),
            [
                entry(10, ME, name("meins"), false),
                entry(11, KIM, name("Kims"), true),
                entry(12, KIM, Action::Delete, true),
            ],
            [],
        );
        let choices = open_choices(&snapshot, &Answer::KeepUser(KIM));
        assert_eq!(choices.len(), 2);
        assert_eq!(decide(&snapshot, &choices).unwrap().len(), 1);
    }

    #[test]
    fn refused_entries_do_not_count_but_stay_visible() {
        let first = entry(1, KIM, name("Gala"), true);
        let mut refused = entry(2, ME, name("Messe"), false);
        let refusal = Refusal::MissingPermission(Permission::EditProjects);
        refused.state.refusal = Some(refusal);
        let content = refused.change.content.clone();
        let snapshot = Snapshot::new(me(false), [first, refused], []);

        assert_eq!(current_name(&snapshot), name("Gala"));
        assert_eq!(snapshot.refused, [(content, refusal)]);
        // Darauf wartet nichts mehr, der Server hat schon geantwortet.
        assert!(snapshot.waiting.is_empty());
    }

    #[test]
    fn refused_decision_is_explained_and_does_not_count() {
        let mut mine = entry(10, ME, name("meins"), true);
        mine.may_resolve = true;
        let entries = [mine, entry(11, KIM, name("Kims"), true)];
        let open = Snapshot::new(me(true), entries.clone(), []);
        let choices = open_choices(&open, &Answer::KeepUser(KIM));
        let decision = decide(&open, &choices).unwrap().remove(0);
        let permission = Permission::ResolveConflicts;
        let refused = DecisionEntry {
            decision: decision.clone(),
            confirmed: false,
            state: SyncState {
                refusal: Some(Refusal::MissingPermission(permission)),
                ..SyncState::default()
            },
            signature: None,
            may_resolve: false,
            receipt: None,
        };
        let snapshot = Snapshot::new(me(true), entries, [refused]);
        let reason = Rejected::Denied(Denied::MissingPermission(permission));
        assert_eq!(snapshot.rejected, [(decision, reason)]);
        assert_eq!(
            snapshot.view(|view| view.state()[&OBJECT].conflicts().count()),
            1
        );
        assert!(snapshot.waiting.is_empty());
    }
}
