//! Stromplaner: welches Gerät an welcher Zuleitung hängt und wo es eng wird.

mod cable;
mod feed_dialog;
mod feeds;
mod fixture_dialog;
mod fixtures;
mod gdtf_dialog;
mod import_dialog;
mod import_file;
mod page;
pub mod remove;
pub mod save;
mod settings_dialog;
mod type_dialog;

use ep_core::Id;
use leptos::prelude::*;
use planner_core::model::{Cable, Feed, Fixture, FixtureType, Project, Trade};

pub use page::{Issues, PowerPage, Safety, plan_of};

/// Die Fenster des Stromplaners. Sie bekommen den Stand, den die Person gesehen hat.
#[derive(Clone, Debug, PartialEq)]
pub enum PowerDialog {
    CreateFeed,
    EditFeed(Feed),
    /// Kennung des Stromkreises und seine Leitung.
    Cable(String, Cable),
    CreateType,
    EditType(FixtureType),
    Fixture(Fixture),
    Settings,
    /// Geräte und DMX-Kabel aus einer MVR-Datei.
    Import,
    /// Geräte aus einem Modus einer GDTF-Datei.
    ImportGdtf,
}

#[component]
pub fn PowerDialogs(project: Id, dialog: PowerDialog) -> impl IntoView {
    use cable::CableDialog;
    use feed_dialog::FeedDialog;
    use fixture_dialog::FixtureDialog;
    use gdtf_dialog::GdtfDialog;
    use import_dialog::ImportDialog;
    use settings_dialog::SettingsDialog;
    use type_dialog::TypeDialog;

    match dialog {
        PowerDialog::CreateFeed => view! { <FeedDialog project feed=None /> }.into_any(),
        PowerDialog::EditFeed(feed) => view! { <FeedDialog project feed=Some(feed) /> }.into_any(),
        PowerDialog::Cable(circuit, cable) => {
            view! { <CableDialog project circuit cable /> }.into_any()
        }
        PowerDialog::CreateType => view! { <TypeDialog project kind=None /> }.into_any(),
        PowerDialog::EditType(kind) => view! { <TypeDialog project kind=Some(kind) /> }.into_any(),
        PowerDialog::Fixture(fixture) => view! { <FixtureDialog project fixture /> }.into_any(),
        PowerDialog::Settings => view! { <SettingsDialog project /> }.into_any(),
        PowerDialog::Import => view! { <ImportDialog project /> }.into_any(),
        PowerDialog::ImportGdtf => view! { <GdtfDialog project /> }.into_any(),
    }
}

const TRADES: [Trade; 4] = [Trade::Light, Trade::Sound, Trade::Video, Trade::Other];

/// Fehlt die Leistung, oder lässt sich mit ihr nicht rechnen?
fn lacks_watts(plan: &Project, fixture: &Fixture) -> bool {
    let kind = plan.types.iter().find(|kind| kind.id == fixture.type_id);
    kind.is_none_or(|kind| planner_core::power::current(kind, &plan.settings).is_none())
}
