//! Sagt auf den Seiten, was die Person dort darf. Prüfen muss es immer der Server.

use ep_core::{Area, Permission};
use leptos::prelude::*;

use crate::session::use_session;

/// Darf die Person das gerade? Ändert ein Admin das Recht, ändert sich der Wert.
pub fn may(permission: Permission) -> Memo<bool> {
    let session = use_session();
    Memo::new(move |_| session.may(permission))
}

/// Nichts, wenn die Person im Bereich lesen und schreiben darf.
#[component]
pub fn RightsHint(area: Area) -> impl IntoView {
    let (reads, writes) = (may(area.read()), may(area.write()));
    move || {
        text(area, reads.get(), writes.get())
            .map(|text| view! { <p class="rights-hint">{text}</p> })
    }
}

fn text(area: Area, reads: bool, writes: bool) -> Option<String> {
    let (read, write) = (area.read(), area.write());
    Some(match (reads, writes) {
        (true, true) => return None,
        (true, false) => format!(
            "Du darfst hier nur lesen. Zum Ändern fehlt dir das Recht „{write}“. Ein Admin kann \
             es dir geben."
        ),
        (false, true) => format!(
            "Du darfst hier nur schreiben. Was du anlegst, verschwindet von hier, sobald es auf \
             dem Server ist. Zum Ansehen fehlt dir das Recht „{read}“."
        ),
        (false, false) => format!(
            "Dir fehlen hier die Rechte „{read}“ und „{write}“. Ein Admin kann sie dir geben."
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_missing_right_is_named() {
        for area in Area::ALL {
            let names = |reads, writes| {
                let text = text(area, reads, writes).unwrap_or_default();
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
