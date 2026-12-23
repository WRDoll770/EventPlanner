//! Sagt auf den Seiten, was die Person dort darf. Prüfen muss es immer der Server.

use ep_core::{Area, Id, Permission};
use leptos::prelude::*;

use crate::session::use_session;

/// Darf die Person das gerade? Ändert ein Admin das Recht, ändert sich der Wert.
pub fn may(permission: Permission) -> Memo<bool> {
    let session = use_session();
    Memo::new(move |_| session.may(permission))
}

/// Wie [`may`], aber in diesem Projekt. Dort können auch seine Owner es ändern.
pub fn may_in(project: Id, permission: Permission) -> Memo<bool> {
    let session = use_session();
    Memo::new(move |_| session.may_in(project, permission))
}

/// Ohne Projekt gelten die allgemeinen Rechte.
pub fn may_at(project: Option<Id>, permission: Permission) -> Memo<bool> {
    match project {
        Some(project) => may_in(project, permission),
        None => may(permission),
    }
}

/// Woher ein fehlendes Recht kommen kann.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    Everywhere,
    Project,
}

/// Nichts, wenn die Person im Bereich lesen und schreiben darf. Mit `project` zählt,
/// was dort gilt.
#[component]
pub fn RightsHint(area: Area, #[prop(optional)] project: Option<Id>) -> impl IntoView {
    let session = use_session();
    let (reads, writes) = (may_at(project, area.read()), may_at(project, area.write()));
    let place = match project {
        Some(_) => Place::Project,
        None => Place::Everywhere,
    };
    move || {
        // Hier steht trotzdem etwas, nur eben nicht aus jedem Projekt.
        if project.is_none() && !reads.get() && session.may_in_some_project(area.read()) {
            let text = "Du siehst hier nur die Projekte, zu denen du Zugriff hast.";
            return Some(view! { <p class="rights-hint">{text}</p> }.into_any());
        }
        text(area, place, reads.get(), writes.get())
            .map(|text| view! { <p class="rights-hint">{text}</p> }.into_any())
    }
}

fn text(area: Area, place: Place, reads: bool, writes: bool) -> Option<String> {
    let who = match place {
        Place::Everywhere => "Ein Admin",
        Place::Project => "Ein Owner des Projekts oder ein Admin",
    };
    let (read, write) = (area.read(), area.write());
    Some(match (reads, writes) {
        (true, true) => return None,
        (true, false) => format!(
            "Du darfst hier nur lesen. Zum Ändern fehlt dir das Recht „{write}“. {who} kann \
             es dir geben."
        ),
        (false, true) => format!(
            "Du darfst hier nur schreiben. Was du anlegst, verschwindet von hier, sobald es auf \
             dem Server ist. Zum Ansehen fehlt dir das Recht „{read}“."
        ),
        (false, false) => {
            format!("Dir fehlen hier die Rechte „{read}“ und „{write}“. {who} kann sie dir geben.")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_missing_right_is_named() {
        for area in Area::ALL {
            let names = |reads, writes| {
                let text = text(area, Place::Project, reads, writes).unwrap_or_default();
                let names = |permission: Permission| text.contains(&format!("„{permission}“"));
                (names(area.read()), names(area.write()))
            };
            assert_eq!(names(true, true), (false, false));
            assert_eq!(names(true, false), (false, true));
            assert_eq!(names(false, true), (true, false));
            assert_eq!(names(false, false), (true, true));
        }
    }
}
