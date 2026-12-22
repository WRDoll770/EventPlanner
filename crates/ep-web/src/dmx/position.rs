use ep_planner::{AXES, Problem};
use leptos::prelude::*;

use crate::{
    form::{Field, described},
    power::save::error_for,
};

const FIELDS: [(&str, &str); 3] = [
    ("position-x", "Quer in m, nach rechts"),
    ("position-y", "Tiefe in m, nach hinten"),
    ("position-z", "Höhe in m"),
];

/// Die drei Eingaben einer Position.
#[derive(Clone, Copy)]
pub struct Position([RwSignal<String>; 3]);

impl Position {
    pub fn new(texts: &[String; 3]) -> Self {
        Self(texts.clone().map(RwSignal::new))
    }

    pub fn fill(self, texts: &[String; 3]) {
        for (signal, text) in self.0.into_iter().zip(texts) {
            signal.set(text.clone());
        }
    }

    pub fn texts(self) -> [String; 3] {
        self.0.map(|signal| signal.get_untracked())
    }
}

#[component]
pub fn PositionFields(position: Position, problems: RwSignal<Vec<Problem>>) -> impl IntoView {
    let fields = FIELDS.into_iter().zip(AXES).zip(position.0);
    let fields = fields.map(|(((id, label), axis), text)| {
        let error = error_for(problems, axis);
        view! {
            <Field id label error>
                <input id=id inputmode="text" autocomplete="off" placeholder="0" {..described(id, error)} bind:value=text />
            </Field>
        }
    });
    view! { <div class="pair">{fields.collect_view()}</div> }
}
