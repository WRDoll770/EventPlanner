//! DMX-Planer: Adressen, Nodes und Kabelwege im Plan, von oben oder in 3D.

mod cable_dialog;
mod fixture_dialog;
mod limits_dialog;
mod line_dialog;
mod lines;
mod location;
mod map;
mod node_dialog;
mod page;
mod position;
mod space;
mod universes;
mod view;

use ep_core::Id;
use leptos::prelude::*;
use planner_core::model::{Fixture, Line, Node};

pub use page::DmxPage;

/// Die Fenster des DMX-Planers. Sie bekommen den Stand, den die Person gesehen hat.
#[derive(Clone, Debug, PartialEq)]
pub enum DmxDialog {
    /// Ein neuer Node an dieser Stelle, x und y in Metern.
    CreateNode([f64; 2]),
    EditNode(Node),
    /// Position und Adressen eines Geräts.
    Fixture(Fixture),
    /// Woran dieses Gerät hängt.
    Cable(Fixture),
    Line(Line),
    Limits,
}

#[component]
pub fn DmxDialogs(project: Id, dialog: DmxDialog) -> impl IntoView {
    use cable_dialog::CableDialog;
    use fixture_dialog::FixtureDialog;
    use limits_dialog::LimitsDialog;
    use line_dialog::LineDialog;
    use node_dialog::NodeDialog;

    match dialog {
        DmxDialog::CreateNode([x, y]) => {
            let start = Node {
                x,
                y,
                ports: vec![None; 4],
                ..Default::default()
            };
            view! { <NodeDialog project node=start is_new=true /> }.into_any()
        }
        DmxDialog::EditNode(node) => view! { <NodeDialog project node is_new=false /> }.into_any(),
        DmxDialog::Fixture(fixture) => view! { <FixtureDialog project fixture /> }.into_any(),
        DmxDialog::Cable(fixture) => view! { <CableDialog project fixture /> }.into_any(),
        DmxDialog::Line(line) => view! { <LineDialog project line /> }.into_any(),
        DmxDialog::Limits => view! { <LimitsDialog project /> }.into_any(),
    }
}

/// Zum Beispiel „Spot 3 (103)“.
fn full_name(fixture: &Fixture) -> String {
    if fixture.fid.is_empty() {
        fixture.name.clone()
    } else {
        format!("{} ({})", fixture.name, fixture.fid)
    }
}
