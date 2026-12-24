//! Hinweise, die erst einige Zeit nach dem Laden kommen.
//!
//! Über der Seite schöben sie alles nach unten, während die Person schon klickt. Darum
//! erscheinen sie zuerst am unteren Rand und rücken beim nächsten Wechsel der Seite nach
//! oben, denn dann ist ohnehin alles neu.

use leptos::prelude::*;

use crate::route::Route;

/// Steht der Hinweis schon oben?
#[derive(Clone, Copy)]
pub struct LatePlace(RwSignal<bool>);

impl LatePlace {
    pub fn new(route: RwSignal<Route>, is_shown: Memo<bool>) -> Self {
        let is_top = RwSignal::new(false);
        Effect::new(move |previous: Option<Route>| {
            let now = route.get();
            let has_moved = previous.is_some_and(|previous| previous != now);
            if !is_shown.get() {
                is_top.set(false);
            } else if has_moved {
                is_top.set(true);
            }
            now
        });
        Self(is_top)
    }
}

/// Zeigt den Hinweis nur, wenn er gerade hierhin gehört.
#[component]
pub fn LateHint(place: LatePlace, is_top: bool, children: ChildrenFn) -> impl IntoView {
    view! { <Show when=move || place.0.get() == is_top>{children()}</Show> }
}
