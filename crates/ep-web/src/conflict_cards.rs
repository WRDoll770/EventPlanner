//! Bereitet offene Fragen und Entscheidungen zum Anzeigen auf.

use std::collections::{BTreeMap, BTreeSet};

use ep_core::{
    Action, Answer, ChangeContent, Choice, Conflict, Contender, Decision, Field, Id, ObjectRef,
    Rejected, ResolvedObject, Scope, WallTime,
};
use ep_web_store::Snapshot;

use crate::labels::{field_label, object_kind, object_name, object_title, person_name, value_text};

/// Alle offenen Fragen zu einem Objekt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Card {
    pub object: ObjectRef,
    pub name: String,
    pub kind: String,
    pub questions: Vec<Question>,
    /// Antworten, die alles auf einmal klären, soweit die Person beteiligt ist.
    pub answers: Vec<PersonAnswer>,
    /// Es fehlen Änderungen, auf die sich andere beziehen. Vielleicht erledigt
    /// sich die Frage, sobald sie ankommen.
    pub is_incomplete: bool,
}

/// „Meine behalten“ oder die einer anderen Person, so wie sie hier stehen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersonAnswer {
    pub name: String,
    pub is_me: bool,
    pub choices: Vec<Choice>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub conflict: Id,
    pub scope: Scope,
    pub label: String,
    /// Die neuesten zuerst.
    pub options: Vec<Candidate>,
}

/// Ein Stand, der zur Wahl steht.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Candidate {
    pub choice: Choice,
    pub value: String,
    /// Wer dahintersteht und seit wann.
    pub people: Vec<(String, WallTime)>,
    /// Gilt dieser Stand bis zur Antwort?
    pub is_provisional: bool,
}

/// Angaben, über die noch jemand entscheiden muss. [`Scope::Deletion`] heißt, ob
/// es das Objekt überhaupt noch gibt.
pub type Open = BTreeMap<ObjectRef, BTreeSet<Scope>>;

pub fn open_scopes(snapshot: &Snapshot) -> Open {
    snapshot.view(|view| {
        view.state()
            .into_iter()
            .map(|(object, state)| {
                let scopes = state.conflicts().map(|conflict| conflict.scope.clone());
                (object, scopes.collect::<BTreeSet<_>>())
            })
            .filter(|(_, scopes)| !scopes.is_empty())
            .collect()
    })
}

/// Alle Objekte mit offenen Fragen, sortiert nach Name.
pub fn cards(snapshot: &Snapshot) -> Vec<Card> {
    let mut cards: Vec<Card> = snapshot.view(|view| {
        view.state()
            .iter()
            .filter(|(_, state)| state.conflicts().next().is_some())
            .map(|(object, state)| card(snapshot, *object, state))
            .collect()
    });
    cards.sort_by_cached_key(|card| (card.name.to_lowercase(), card.object));
    cards
}

fn card(snapshot: &Snapshot, object: ObjectRef, state: &ResolvedObject<'_>) -> Card {
    let account = &snapshot.account;
    let people: BTreeSet<Id> = state
        .conflicts()
        .flat_map(|conflict| &conflict.contenders)
        .map(|contender| contender.person)
        .collect();
    let mut answers: Vec<PersonAnswer> = people
        .into_iter()
        .filter_map(|person| {
            Some(PersonAnswer {
                name: person_name(account, person),
                is_me: account.id == Some(person),
                choices: state.answer(&Answer::KeepUser(person), person).ok()?,
            })
        })
        .collect();
    answers.sort_by_cached_key(|answer| (!answer.is_me, answer.name.to_lowercase()));
    Card {
        object,
        name: object_name(&snapshot.current, object),
        kind: object_kind(&snapshot.current, object),
        questions: state
            .conflicts()
            .map(|conflict| question(snapshot, conflict))
            .collect(),
        answers,
        is_incomplete: !state.missing.is_empty(),
    }
}

fn question(snapshot: &Snapshot, conflict: &Conflict<'_>) -> Question {
    let provisional = conflict.provisional().change;
    let option = |contenders: &[&Contender<'_>], value: String| {
        let kept = contenders.first()?.change;
        Some(Candidate {
            choice: conflict.keep_change(kept.id)?,
            value,
            people: contenders
                .iter()
                .map(|contender| {
                    let name = person_name(&snapshot.account, contender.person);
                    (name, contender.change.timestamp.time())
                })
                .collect(),
            is_provisional: contenders.iter().any(|c| c.change == provisional),
        })
    };
    let (label, options) = match &conflict.scope {
        Scope::Field(field) => (
            field_label(field),
            conflict
                .contenders
                .iter()
                .filter_map(|contender| {
                    option(&[contender], change_text(snapshot, contender.change))
                })
                .collect(),
        ),
        // Hier gibt es nur zwei Antworten, egal wie viele Änderungen dafür
        // sprechen.
        Scope::Deletion => {
            let (delete, keep): (Vec<_>, Vec<_>) = conflict
                .contenders
                .iter()
                .partition(|contender| contender.change.action == Action::Delete);
            (
                "Löschen oder behalten?".to_owned(),
                option(&delete, "Löschen".to_owned())
                    .into_iter()
                    .chain(option(&keep, format!("Behalten{}", edited_text(&keep))))
                    .collect(),
            )
        }
    };
    Question {
        conflict: conflict.id,
        scope: conflict.scope.clone(),
        label,
        options,
    }
}

/// Zum Beispiel „ (geändert: Location, Notiz)“.
fn edited_text(contenders: &[&Contender<'_>]) -> String {
    let mut labels: Vec<String> = Vec::new();
    for contender in contenders {
        if let Action::Set { field, .. } = &contender.change.action {
            let label = field_label(field);
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    if labels.is_empty() {
        String::new()
    } else {
        format!(" (geändert: {})", labels.join(", "))
    }
}

/// Der Wert, den eine Änderung an einem Feld gesetzt hat.
pub fn change_text(snapshot: &Snapshot, change: &ChangeContent) -> String {
    if let Action::Set { field, value } = &change.action {
        value_text(&snapshot.current, change.object, field, value)
    } else {
        "Kein Wert".to_owned()
    }
}

/// Eine getroffene Entscheidung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Verdict {
    pub decision: Decision,
    /// Worum es ging, zum Beispiel „Gala, Location“.
    pub subject: String,
    pub person: String,
    pub result: String,
    pub is_pending: bool,
}

impl Verdict {
    fn new(snapshot: &Snapshot, decision: &Decision) -> Self {
        let choice = &decision.choice;
        let name = object_title(&snapshot.current, choice.object);
        let kept = snapshot
            .history
            .iter()
            .map(|(change, _)| change)
            .find(|change| change.object == choice.object && change.id == choice.keep);
        let is_delete = kept.is_some_and(|change| change.action == Action::Delete);
        let (subject, result) = match &choice.scope {
            Scope::Field(field) => (
                format!("{name}, {}", field_label(field)),
                kept.map_or_else(
                    || "Der Wert fehlt hier noch".to_owned(),
                    |change| change_text(snapshot, change),
                ),
            ),
            Scope::Deletion if is_delete => (name, "Löschen".to_owned()),
            Scope::Deletion => (name, "Behalten".to_owned()),
        };
        Self {
            decision: decision.clone(),
            subject,
            person: person_name(&snapshot.account, decision.author),
            result,
            is_pending: snapshot.is_pending(decision),
        }
    }
}

/// Die neuesten Entscheidungen, höchstens `limit`.
pub fn verdicts(snapshot: &Snapshot, limit: usize) -> Vec<Verdict> {
    let mut decisions: Vec<&Decision> = snapshot.decisions.iter().collect();
    decisions.sort_by_key(|decision| std::cmp::Reverse(decision.timestamp));
    decisions
        .into_iter()
        .take(limit)
        .map(|decision| Verdict::new(snapshot, decision))
        .collect()
}

/// Entscheidungen zu einem Feld, je gewählter Änderung wer sie gewählt hat.
pub fn chosen_by(snapshot: &Snapshot, object: ObjectRef, field: &Field) -> BTreeMap<Id, String> {
    let mut decisions: Vec<&Decision> = snapshot
        .decisions
        .of_object(object)
        .filter(|decision| decision.choice.scope == Scope::Field(field.clone()))
        .collect();
    decisions.sort_by_key(|decision| decision.timestamp);
    decisions
        .into_iter()
        .map(|decision| {
            let name = person_name(&snapshot.account, decision.author);
            (decision.choice.keep, name)
        })
        .collect()
}

/// Eine eigene Entscheidung, die nicht gilt, mit einer Erklärung.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub decision: Decision,
    pub text: String,
}

pub fn refusals(snapshot: &Snapshot) -> Vec<Refusal> {
    snapshot
        .rejected
        .iter()
        .map(|(decision, reason)| {
            let subject = Verdict::new(snapshot, decision).subject;
            Refusal {
                decision: decision.clone(),
                text: format!("{subject}: {}", rejected_text(snapshot, reason)),
            }
        })
        .collect()
}

/// Warum eine Entscheidung nicht gilt.
pub fn rejected_text(snapshot: &Snapshot, reason: &Rejected) -> String {
    match reason {
        Rejected::AlreadyDecided(earlier) => {
            let verdict = Verdict::new(snapshot, earlier);
            if snapshot.account.id == Some(earlier.author) {
                format!("Du hast das schon entschieden: „{}“.", verdict.result)
            } else {
                format!(
                    "{} hat zuerst entschieden: „{}“.",
                    verdict.person, verdict.result
                )
            }
        }
        Rejected::Outdated => {
            "Deine Entscheidung gilt nicht, denn der Stand hat sich inzwischen geändert.".to_owned()
        }
        Rejected::Denied(_) | Rejected::WrongAuthor => format!("{reason}."),
    }
}
