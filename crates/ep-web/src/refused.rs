//! Zeigt Änderungen, die der Hauptserver abgelehnt hat. Sie bleiben hier, bis
//! die Person sie löscht.

use std::collections::BTreeMap;

use ep_core::{Action, Change, ChangeContent, Id, ObjectRef, Refusal};
use ep_web_store::Snapshot;
use leptos::{prelude::*, task::spawn_local};

use crate::{
    labels::{field_label, object_kind, object_name, value_text},
    state::app_state,
};

/// Alles Abgelehnte zu einem Objekt mit demselben Grund.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefusedGroup {
    changes: Vec<Id>,
    name: String,
    kind: String,
    reason: String,
    /// Was die Person wollte, zum Beispiel „Location: Halle 3“.
    wishes: Vec<String>,
}

pub fn refused_groups(snapshot: &Snapshot) -> Vec<RefusedGroup> {
    if snapshot.refused.is_empty() {
        return Vec::new();
    }
    // Ein neues Objekt steht nur in den abgelehnten Änderungen. Für seinen Namen
    // zählen sie deshalb hier mit.
    let mut wanted = snapshot.current.clone();
    let mut groups: BTreeMap<(ObjectRef, String), Vec<&ChangeContent>> = BTreeMap::new();
    for (content, refusal) in &snapshot.refused {
        wanted.insert(Change {
            content: content.clone(),
            signature: None,
        });
        let key = (content.object, reason_text(*refusal));
        groups.entry(key).or_default().push(content);
    }
    groups
        .into_iter()
        .map(|((object, reason), mut changes)| {
            changes.sort();
            RefusedGroup {
                name: object_name(&wanted, object),
                kind: object_kind(&wanted, object),
                reason,
                wishes: changes
                    .iter()
                    .map(|change| match &change.action {
                        Action::Set { field, value } => {
                            let value = value_text(&wanted, object, field, value);
                            format!("{}: {value}", field_label(field))
                        }
                        Action::Delete => "Löschen".to_owned(),
                        Action::Restore => "Wiederherstellen".to_owned(),
                    })
                    .collect(),
                changes: changes.iter().map(|change| change.id).collect(),
            }
        })
        .collect()
}

fn reason_text(refusal: Refusal) -> String {
    format!("{refusal}.")
}

#[component]
pub fn RefusedHint() -> impl IntoView {
    let state = app_state();
    let discard = move |changes: Vec<Id>| {
        spawn_local(async move {
            if let Err(error) = state.discard_refused(&changes).await {
                state.alert.set(Some(error.to_string()));
            }
        });
    };
    let row = move |group: RefusedGroup| {
        let label = format!("Löschen: {}", group.name);
        let changes = group.changes;
        view! {
            <li class="row">
                <span class="row-text">
                    <b>{group.name}</b>
                    <span>{format!("{}. {}", group.kind, group.reason)}</span>
                    <span class="note-text">{group.wishes.join(", ")}</span>
                </span>
                <button
                    class="button danger"
                    aria-label=label
                    on:click=move |_| discard(changes.clone())
                >
                    "Löschen"
                </button>
            </li>
        }
    };
    let discard_all = move |_| {
        let groups = state.refused.get_untracked();
        discard(groups.into_iter().flat_map(|group| group.changes).collect());
    };
    view! {
        <Show when=move || !state.refused.read().is_empty()>
            <section class="refused" aria-label="Abgelehnte Änderungen">
                <details>
                    <summary>"Der Server hat Änderungen abgelehnt"</summary>
                    <p>
                        "Sie gelten nicht und andere sehen sie nicht. Hier bleiben sie stehen, bis du "
                        "sie löschst."
                    </p>
                    <ul class="rows">{move || state.refused.get().into_iter().map(row).collect_view()}</ul>
                    <Show when=move || { state.refused.read().len() > 1 }>
                        <button class="button danger" on:click=discard_all>
                            "Alle löschen"
                        </button>
                    </Show>
                </details>
            </section>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Field, History, Permission, Project, Value, WallTime};

    use super::*;

    #[test]
    fn a_refused_new_project_is_shown_with_its_name() {
        let me = Id::from_u128(1);
        let object = Project::object(Id::from_u128(2));
        let now = WallTime::from_unix_millis(5);
        let action = Action::Set {
            field: Field::new("name"),
            value: Value::Text("Stadtfest".to_owned()),
        };
        let content = History::default()
            .next_change(Id::from_u128(3), now, me, me, object, action)
            .unwrap();
        let refusal = Refusal::MissingPermission(Permission::EditProjects);
        let mut snapshot = Snapshot::default();
        assert_eq!(refused_groups(&snapshot), []);

        snapshot.refused.push((content, refusal));
        let groups = refused_groups(&snapshot);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "Stadtfest");
        assert_eq!(groups[0].kind, "Projekt");
        assert_eq!(groups[0].wishes, ["Name: Stadtfest"]);
        assert_eq!(groups[0].changes, [Id::from_u128(3)]);
    }
}
