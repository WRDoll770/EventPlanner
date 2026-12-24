use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};

use ep_core::{
    Action, Area, Change, ChangeContent, Decision, Entry, HiddenBooking, Id, ObjectRef, Project,
    WallTime, hand_over,
};
use ep_json::{
    Absence, Account, Answer, DecideRequest, DecisionEntry, Entry as StoredEntry, Snapshot,
    SyncState, WriteRequest, encode, encode_decision,
};
use ep_store::Store;
use ep_sync::hidden_bookings_to_json;

use crate::{AppError, identity::new_id, lan_files::LanFiles, viewer::Viewer};

/// Eine Datenbank und wer darin schreibt.
///
/// Jedes Konto hat eine eigene, und das Arbeiten ohne Server auch.
#[derive(Clone, Debug)]
pub struct Workspace {
    pub store: Store,
    pub device: Id,
    pub author: Id,
    /// Weiß, welche Änderungen an Dateien am festgelegten PC nur für andere da sind. Ohne
    /// Konto fehlt es.
    pub lan_files: Option<Arc<LanFiles>>,
}

/// Was die App über die angemeldete Person weiß. Ohne Server ist es leer.
#[derive(Clone, Debug, Default)]
pub struct Person {
    pub may_resolve: bool,
    /// Projekte, in denen für dieses Recht etwas anderes gilt.
    pub resolves_in: BTreeMap<String, bool>,
    pub names: BTreeMap<String, String>,
    pub absent: BTreeMap<String, Absence>,
    /// Siehe [`Viewer::unreadable`].
    pub unreadable: BTreeSet<Area>,
}

/// Warum [`Store::save_planned`] nichts gespeichert hat.
enum NotWritten {
    Outdated,
    Failed(AppError),
}

impl From<AppError> for NotWritten {
    fn from(error: AppError) -> Self {
        Self::Failed(error)
    }
}

/// Alles Gespeicherte, so wie es die Oberfläche auch sieht.
struct Contents {
    changes: Vec<StoredEntry>,
    decisions: Vec<DecisionEntry>,
    hidden_bookings: Vec<HiddenBooking>,
}

impl Workspace {
    pub async fn load(&self, person: &Person) -> Result<Answer, AppError> {
        self.answer(true, person).await
    }

    /// Der Stand, so wie ihn die Oberfläche aus [`Self::load`] liest.
    pub async fn current(&self, person: &Person) -> Result<Snapshot, AppError> {
        Ok(self.contents(person).await?.snapshot(self.author, person))
    }

    /// Speichert alles aus `request` oder nichts.
    ///
    /// Kannte die Oberfläche nicht den neuesten Stand, bekommt sie ihn und muss
    /// neu entscheiden. Sonst überschriebe sie, was sie nie gesehen hat.
    pub async fn write(
        &self,
        request: WriteRequest,
        now: WallTime,
        person: &Person,
    ) -> Result<Answer, AppError> {
        let written = self.store.save_planned(|state| {
            let state = self.snapshot(state, person);
            if !request.has_seen(&state) {
                return Err(NotWritten::Outdated);
            }
            let actions = request.into_actions().ok_or(AppError::InvalidRequest)?;
            Ok(self.changes(state, actions, now)?)
        });
        self.finish(written.await?, person).await
    }

    /// Wie [`Self::write`], für Antworten auf offene Fragen.
    pub async fn decide(
        &self,
        request: DecideRequest,
        now: WallTime,
        person: &Person,
    ) -> Result<Answer, AppError> {
        let written = self.store.save_planned(|state| {
            let state = self.snapshot(state, person);
            if !request.has_seen(&state) {
                return Err(NotWritten::Outdated);
            }
            let choices = request.into_choices().ok_or(AppError::InvalidRequest)?;
            let decisions = state
                .decide(&choices, now, self.device, self.author)
                .map_err(AppError::from)?
                // Inzwischen fehlt das Recht. Mit dem neuen Stand sieht die
                // Oberfläche das selbst.
                .map_err(|_| NotWritten::Outdated)?;
            Ok(decisions.into_iter().map(Entry::Decision).collect())
        });
        self.finish(written.await?, person).await
    }

    /// Löscht eine eigene Entscheidung, die nicht gilt.
    pub async fn discard_rejected(
        &self,
        decision: &Decision,
        person: &Person,
    ) -> Result<(), AppError> {
        let state = self.current(person).await?;
        if state.rejected.iter().any(|(own, _)| own == decision) {
            self.store.discard_decision(decision).await?;
        }
        Ok(())
    }

    /// Löscht abgelehnte Änderungen.
    pub async fn discard_refused(&self, ids: &BTreeSet<Id>) -> Result<(), AppError> {
        for (entry, _) in self.store.refused().await? {
            if matches!(&entry, Entry::Change(change) if ids.contains(&change.id)) {
                self.store.discard_refused(&entry).await?;
            }
        }
        Ok(())
    }

    /// Die Änderungen, mit denen `projects` in `target` ankommen.
    pub async fn for_target(
        &self,
        projects: &BTreeSet<Id>,
        target: &Self,
    ) -> Result<Vec<ChangeContent>, AppError> {
        let history = self.store.load().await?;
        if projects
            .iter()
            .any(|project| Project::find(&history, *project).is_none())
        {
            return Err(AppError::InvalidRequest);
        }
        let known = target.store.load().await?;
        let known: BTreeSet<_> = known.iter().map(|(change, _)| change.id).collect();
        let mut changes = hand_over(&history, projects, target.device, target.author);
        changes.retain(|change| !known.contains(&change.id));
        Ok(changes)
    }

    /// Nimmt `changes` aus einem anderen Speicher auf, alle oder keine.
    pub async fn take(&self, changes: Vec<ChangeContent>) -> Result<(), AppError> {
        // Was der Server früher abgelehnt hat, geht damit noch einmal hin.
        let ids = changes.iter().map(|change| change.id).collect();
        self.discard_refused(&ids).await?;
        let entries = changes.into_iter().map(Entry::Change).collect();
        let saved = self.store.save_planned(|_| Ok::<_, AppError>(entries));
        saved.await?
    }

    /// Alle Änderungen hier, auch die abgelehnten.
    pub async fn known_ids(&self) -> Result<BTreeSet<Id>, AppError> {
        let changes = self.contents(&Person::default()).await?.changes;
        Ok(changes
            .into_iter()
            .map(|entry| entry.change.content.id)
            .collect())
    }

    /// Löscht `projects`, sofern sie nur aus Änderungen bestehen, für die
    /// `is_handed` gilt. Sie lassen sich wiederherstellen.
    pub async fn remove_projects(
        &self,
        projects: &BTreeSet<Id>,
        is_handed: impl Fn(Id) -> bool,
        now: WallTime,
    ) -> Result<bool, AppError> {
        let person = Person::default();
        let written = self
            .store
            .save_planned(|state| {
                let mut changes = state.history.iter().map(|(change, _)| change);
                if changes.any(|c| projects.contains(&c.object.project) && !is_handed(c.id)) {
                    return Err(NotWritten::Outdated);
                }
                let state = self.snapshot(state, &person);
                let delete = |id: &Id| (Project::object(*id), Action::Delete);
                let actions = projects.iter().map(delete).collect();
                Ok(self.changes(state, actions, now)?)
            })
            .await?;
        match written {
            Ok(()) => Ok(true),
            Err(NotWritten::Outdated) => Ok(false),
            Err(NotWritten::Failed(error)) => Err(error),
        }
    }

    fn changes(
        &self,
        mut state: Snapshot,
        actions: Vec<(ObjectRef, Action)>,
        now: WallTime,
    ) -> Result<Vec<Entry>, AppError> {
        let mut entries = Vec::with_capacity(actions.len());
        for (object, action) in actions {
            let id = new_id()?;
            let content = state
                .view(|view| view.next_change(id, now, self.device, self.author, object, action))?;
            state.add(change_entry(content.clone(), None, false, false));
            entries.push(Entry::Change(content));
        }
        Ok(entries)
    }

    async fn finish(
        &self,
        written: Result<(), NotWritten>,
        person: &Person,
    ) -> Result<Answer, AppError> {
        match written {
            Ok(()) => self.answer(true, person).await,
            Err(NotWritten::Outdated) => self.answer(false, person).await,
            Err(NotWritten::Failed(error)) => Err(error),
        }
    }

    async fn answer(&self, done: bool, person: &Person) -> Result<Answer, AppError> {
        let contents = self.contents(person).await?;
        Ok(Answer {
            done,
            entries: contents.changes.iter().map(encode).collect(),
            decisions: contents.decisions.iter().map(encode_decision).collect(),
            device: self.device.to_string(),
            author: self.author.to_string(),
            may_resolve: person.may_resolve,
            resolves_in: person.resolves_in.clone(),
            names: person.names.clone(),
            absent: person.absent.clone(),
            hidden_bookings: hidden_bookings_to_json(&contents.hidden_bookings),
        })
    }

    async fn contents(&self, person: &Person) -> Result<Contents, AppError> {
        // In dieser Reihenfolge fehlt nichts, was der Server dazwischen ablehnt.
        let state = self.store.snapshot().await?;
        let mut contents = Contents::accepted(&state, &self.viewer(person, &state));
        for (entry, refusal) in self.store.refused().await? {
            let state = SyncState {
                written_at: None,
                refusal: Some(refusal),
            };
            match entry {
                Entry::Change(content) => {
                    contents
                        .changes
                        .retain(|entry| entry.change.content != content);
                    let mut entry = change_entry(content, None, false, false);
                    entry.state = state;
                    contents.changes.push(entry);
                }
                Entry::Decision(decision) => {
                    contents
                        .decisions
                        .retain(|entry| entry.decision != decision);
                    contents.decisions.push(DecisionEntry {
                        decision,
                        confirmed: false,
                        state,
                        signature: None,
                        may_resolve: false,
                        receipt: None,
                    });
                }
            }
        }
        Ok(contents)
    }

    fn snapshot(&self, state: &ep_store::Snapshot, person: &Person) -> Snapshot {
        Contents::accepted(state, &self.viewer(person, state)).snapshot(self.author, person)
    }

    fn viewer(&self, person: &Person, state: &ep_store::Snapshot) -> Viewer {
        let files = self.lan_files.as_ref();
        Viewer {
            hidden: files
                .map(|files| files.hidden_changes(state))
                .unwrap_or_default(),
            account: Some(self.author),
            unreadable: person.unreadable.clone(),
        }
    }
}

impl Contents {
    /// Alles, was der Server nicht abgelehnt hat und `viewer` sehen darf.
    fn accepted(state: &ep_store::Snapshot, viewer: &Viewer) -> Self {
        let changes = state
            .history
            .iter()
            .filter(|(content, _)| viewer.sees(content, state))
            .map(|(content, signature)| {
                let confirmed = !state.unconfirmed.contains(&content.id);
                let may_resolve = state.may_resolve.contains(&content.id);
                change_entry(content.clone(), signature.cloned(), confirmed, may_resolve)
            })
            .collect();
        let confirmed = state.decisions.iter().map(|decision| (decision, true));
        let pending = state.pending_decisions.iter().map(|own| (own, false));
        let decisions = confirmed
            .chain(pending)
            .map(|(decision, confirmed)| DecisionEntry {
                decision: decision.clone(),
                confirmed,
                state: SyncState::default(),
                signature: None,
                may_resolve: false,
                receipt: None,
            })
            .collect();
        Self {
            changes,
            decisions,
            hidden_bookings: state.hidden_bookings.clone(),
        }
    }

    fn snapshot(self, author: Id, person: &Person) -> Snapshot {
        let account = Account {
            id: Some(author),
            may_resolve: person.may_resolve,
            resolves_in: person
                .resolves_in
                .iter()
                .filter_map(|(project, resolves)| Some((project.parse().ok()?, *resolves)))
                .collect(),
            ..Account::default()
        };
        let mut snapshot = Snapshot::new(account, self.changes, self.decisions);
        snapshot.hidden_bookings = self.hidden_bookings;
        snapshot
    }
}

fn change_entry(
    content: ChangeContent,
    signature: Option<ep_core::Signature>,
    confirmed: bool,
    may_resolve: bool,
) -> StoredEntry {
    StoredEntry {
        change: Change { content, signature },
        confirmed,
        may_resolve,
        state: SyncState::default(),
        // Bestätigungen führt `ep-store` selbst.
        receipt: None,
    }
}

/// So heißt der Speicher eines Kontos.
pub fn account_database(account: Id) -> String {
    format!("event-planner-{account}.db")
}

/// Legt den Ordner einer Datenbank an und öffnet sie.
pub async fn open_store(folder: &Path, name: &str) -> Result<Store, AppError> {
    std::fs::create_dir_all(folder)?;
    Ok(Store::open(folder.join(name)).await?)
}

/// Eine Uhr vor 1970 zählt als 1970. Die Reihenfolge der Änderungen stimmt
/// trotzdem, darum kümmert sich [`ep_core::ConflictView::next_change`].
pub fn local_time() -> WallTime {
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    WallTime::from_unix_millis(u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
}
