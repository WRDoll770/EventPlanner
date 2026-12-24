//! Protokoll auf der Seite „Zugriff“: wer wann was geändert hat, in ganzen Sätzen.

use ep_core::{Id, PermissionSet};
use leptos::prelude::*;

use crate::{
    api::project_access::{
        self, AccessChange, ChangedAccess, LoggedEntry, LoggedMember, LoggedPerson,
    },
    change_log::{ChangeLog, LogLine, LogPage},
};

#[component]
pub fn AccessLog(project: Id, track_changes: impl Fn() + 'static) -> impl IntoView {
    let load = move |before| async move {
        let (changes, has_more) = project_access::log(project, before).await?;
        Ok(LogPage {
            lines: changes.iter().map(line).collect(),
            has_more,
        })
    };
    view! {
        <ChangeLog
            summary="Protokoll: wer wann den Zugriff geändert hat"
            empty="Noch hat niemand den Zugriff geändert."
            load
            track_changes
        />
    }
}

fn line(change: &AccessChange) -> LogLine {
    let (title, details) = describe(change);
    LogLine {
        number: change.number,
        at: change.at,
        title,
        details,
    }
}

fn describe(change: &AccessChange) -> (String, Vec<String>) {
    let author = person_text(&change.author);
    let steps = |before: String, after: String| {
        vec![format!("Vorher: {before}"), format!("Jetzt: {after}")]
    };
    match &change.what {
        ChangedAccess::Role {
            before: None,
            after: None,
        } => (format!("{author} hat eine Rolle geändert"), Vec::new()),
        ChangedAccess::Role {
            before: None,
            after: Some(role),
        } => (
            format!("{author} hat die Rolle „{}“ angelegt", role.name),
            Vec::new(),
        ),
        ChangedAccess::Role {
            before: Some(role),
            after: None,
        } => (
            format!("{author} hat die Rolle „{}“ gelöscht", role.name),
            vec![format!("Vorher: {}", rights_text(role.permissions))],
        ),
        ChangedAccess::Role {
            before: Some(before),
            after: Some(after),
        } => {
            let title = if before.name == after.name {
                format!(
                    "{author} hat die Rechte der Rolle „{}“ geändert",
                    after.name
                )
            } else {
                format!(
                    "{author} hat die Rolle „{}“ in „{}“ umbenannt",
                    before.name, after.name
                )
            };
            let details = if before.permissions == after.permissions {
                Vec::new()
            } else {
                steps(
                    rights_text(before.permissions),
                    rights_text(after.permissions),
                )
            };
            (title, details)
        }
        ChangedAccess::Member {
            person,
            before,
            after,
            replaced_general,
        } => {
            let is_self = person.id == change.author.id;
            let name = person_text(person);
            let title = match (before.is_owner, after.is_owner) {
                (false, true) if is_self => format!("{author} ist jetzt Owner"),
                (false, true) => format!("{author} hat {name} zum Owner gemacht"),
                (true, false) if is_self => format!("{author} ist nicht mehr Owner"),
                (true, false) => format!("{author} hat {name} als Owner entfernt"),
                _ if is_self => format!("{author} hat den eigenen Zugriff geändert"),
                _ => format!("{author} hat den Zugriff von {name} geändert"),
            };
            let details = if before.entry == after.entry {
                Vec::new()
            } else {
                let text = |member: &LoggedMember| match &member.entry {
                    None => "allgemeine Rechte".to_owned(),
                    Some(entry) if *replaced_general => old_entry_text(entry),
                    Some(entry) => entry_text(entry),
                };
                steps(text(before), text(after))
            };
            (title, details)
        }
    }
}

/// Nach dem Löschen eines Kontos kann jemand anderes denselben Namen haben.
fn person_text(person: &LoggedPerson) -> String {
    if person.is_deleted {
        format!("{} (gelöscht)", person.name)
    } else {
        person.name.clone()
    }
}

fn names(permissions: PermissionSet) -> String {
    let names: Vec<_> = permissions.iter().map(|one| one.to_string()).collect();
    names.join(", ")
}

fn rights_text(permissions: PermissionSet) -> String {
    if permissions == PermissionSet::EMPTY {
        "keine Rechte".to_owned()
    } else {
        names(permissions)
    }
}

/// Was zu den allgemeinen Rechten dazukam und was verboten war.
fn entry_text(entry: &LoggedEntry) -> String {
    let mut text = "allgemeine Rechte".to_owned();
    if let Some(role) = &entry.role {
        text.push_str(&format!(" und Rolle „{role}“"));
    }
    text + &details_text(entry, "zusätzlich", "verboten")
}

fn details_text(entry: &LoggedEntry, granted: &str, revoked: &str) -> String {
    [(granted, entry.granted), (revoked, entry.revoked)]
        .into_iter()
        .filter(|(_, permissions)| *permissions != PermissionSet::EMPTY)
        .map(|(word, permissions)| format!(", {word}: {}", names(permissions)))
        .collect()
}

/// Ein Eintrag aus der Zeit, als er die allgemeinen Rechte noch ersetzte.
fn old_entry_text(entry: &LoggedEntry) -> String {
    let Some(role) = &entry.role else {
        return format!(
            "nur einzelne Rechte: {}",
            match names(entry.granted) {
                names if names.is_empty() => "keine".to_owned(),
                names => names,
            }
        );
    };
    format!("nur Rolle „{role}“") + &details_text(entry, "zusätzlich", "aber ohne")
}

#[cfg(test)]
mod tests {
    use ep_core::{Permission, WallTime};

    use super::*;
    use crate::api::project_access::LoggedRole;

    fn person(id: u128, name: &str) -> LoggedPerson {
        LoggedPerson {
            id: Id::from_u128(id),
            name: name.to_owned(),
            is_deleted: false,
        }
    }

    fn set(permissions: &[Permission]) -> PermissionSet {
        permissions.iter().copied().collect()
    }

    /// Was Kim geändert hat.
    fn text(what: ChangedAccess) -> (String, Vec<String>) {
        describe(&AccessChange {
            number: 1,
            at: WallTime::from_unix_millis(0),
            author: person(1, "Kim"),
            what,
        })
    }

    #[test]
    fn roles_are_told_with_their_names() {
        let role = |name: &str, permissions: &[Permission]| {
            Some(LoggedRole {
                name: name.to_owned(),
                permissions: set(permissions),
            })
        };
        let read = Permission::ReadProjects;
        for (before, after, title, details) in [
            (
                None,
                role("Licht", &[]),
                "Kim hat die Rolle „Licht“ angelegt",
                &[][..],
            ),
            (
                role("Licht", &[]),
                role("Licht", &[read, Permission::ReadChat]),
                "Kim hat die Rechte der Rolle „Licht“ geändert",
                &[
                    "Vorher: keine Rechte",
                    "Jetzt: Projekte lesen, Projekt-Chat lesen",
                ],
            ),
            (
                role("Licht", &[read]),
                role("Ton", &[read]),
                "Kim hat die Rolle „Licht“ in „Ton“ umbenannt",
                &[],
            ),
            (
                role("Ton", &[read]),
                None,
                "Kim hat die Rolle „Ton“ gelöscht",
                &["Vorher: Projekte lesen"],
            ),
        ] {
            let (shown, lines) = text(ChangedAccess::Role { before, after });
            assert_eq!(shown, title);
            assert_eq!(lines, details);
        }
    }

    #[test]
    fn people_are_told_with_old_and_new_access() {
        let member = |is_owner, entry| LoggedMember { is_owner, entry };
        let single = |permissions: &[Permission]| {
            Some(LoggedEntry {
                role: None,
                granted: set(permissions),
                revoked: PermissionSet::EMPTY,
            })
        };
        let role = Some(LoggedEntry {
            role: Some("Licht".to_owned()),
            granted: set(&[Permission::EditProjects]),
            revoked: set(&[Permission::ReadChat]),
        });
        let (kim, alex) = (person(1, "Kim"), person(2, "Alex"));
        let gone = LoggedPerson {
            is_deleted: true,
            ..alex.clone()
        };
        for (person, before, after, replaced_general, title, details) in [
            (
                &alex,
                member(false, None),
                member(true, None),
                false,
                "Kim hat Alex zum Owner gemacht",
                &[][..],
            ),
            (
                &kim,
                member(false, None),
                member(true, None),
                false,
                "Kim ist jetzt Owner",
                &[],
            ),
            (
                &alex,
                member(false, None),
                member(false, single(&[])),
                true,
                "Kim hat den Zugriff von Alex geändert",
                &[
                    "Vorher: allgemeine Rechte",
                    "Jetzt: nur einzelne Rechte: keine",
                ],
            ),
            (
                &kim,
                member(true, single(&[Permission::ReadFiles])),
                member(true, role.clone()),
                true,
                "Kim hat den eigenen Zugriff geändert",
                &[
                    "Vorher: nur einzelne Rechte: Dateien lesen",
                    "Jetzt: nur Rolle „Licht“, zusätzlich: Projekte schreiben, aber ohne: \
                     Projekt-Chat lesen",
                ],
            ),
            (
                &alex,
                member(false, single(&[Permission::ReadFiles])),
                member(false, role.clone()),
                false,
                "Kim hat den Zugriff von Alex geändert",
                &[
                    "Vorher: allgemeine Rechte, zusätzlich: Dateien lesen",
                    "Jetzt: allgemeine Rechte und Rolle „Licht“, zusätzlich: Projekte schreiben, \
                     verboten: Projekt-Chat lesen",
                ],
            ),
            (
                &gone,
                member(true, None),
                member(false, None),
                false,
                "Kim hat Alex (gelöscht) als Owner entfernt",
                &[],
            ),
        ] {
            let (shown, lines) = text(ChangedAccess::Member {
                person: person.clone(),
                before,
                after,
                replaced_general,
            });
            assert_eq!(shown, title);
            assert_eq!(lines, details);
        }
    }
}
