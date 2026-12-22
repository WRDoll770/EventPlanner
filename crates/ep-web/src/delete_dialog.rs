use ep_core::{
    Action, ChatMessage, History, ObjectRef, Project, StockItem, StockUnit, Task, WikiPage,
};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::go_to,
    chat::{chat_route, excerpt},
    dialog::DialogFrame,
    format::count,
    media::summary,
    project_list::display_name,
    route::Route,
    state::{AppState, Deletion, app_state, on},
    unit_list::unit_name,
    wiki_list::pages_linking_to,
};

impl Deletion {
    fn object(&self) -> ObjectRef {
        match self {
            Self::Project(project) => Project::object(project.id),
            Self::Stock(item) => StockItem::object(item.id),
            Self::Unit(unit) => StockUnit::object(unit.id),
            Self::Task(project, task) => Task::object(*project, task.id),
            Self::WikiPage(page) => WikiPage::object(page.id),
            Self::Message(message) => ChatMessage::object(message.id),
        }
    }

    /// Der jetzige Stand. `None`, wenn es schon gelöscht ist.
    fn refreshed(&self, history: &History) -> Option<Self> {
        match self {
            Self::Project(project) => Project::find(history, project.id).map(Self::Project),
            Self::Stock(item) => StockItem::find(history, item.id).map(Self::Stock),
            Self::Unit(unit) => StockUnit::find(history, unit.id).map(Self::Unit),
            Self::Task(project, task) => {
                Task::find(history, *project, task.id).map(|now| Self::Task(*project, now))
            }
            Self::WikiPage(page) => WikiPage::find(history, page.id).map(Self::WikiPage),
            // Nachrichten ändern sich nie, nur der Server berichtigt manchmal die Zeit.
            Self::Message(message) => ChatMessage::find(history, message.id).map(|_| self.clone()),
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Project(_) => "Projekt löschen?",
            Self::Stock(_) => "Material löschen?",
            Self::Unit(_) => "Gerät löschen?",
            Self::Task(..) => "Aufgabe löschen?",
            Self::WikiPage(_) => "Wiki-Seite löschen?",
            Self::Message(_) => "Nachricht löschen?",
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Project(project) => display_name(project),
            Self::Stock(item) => item.title.clone(),
            Self::Unit(unit) => unit_name(unit),
            Self::Task(_, task) => task.title.clone(),
            Self::WikiPage(page) => page.title.clone(),
            Self::Message(message) => excerpt(&summary(message)),
        }
    }

    fn restore_hint(&self) -> &'static str {
        match self {
            Self::Project(_) | Self::Stock(_) | Self::Unit(_) => {
                " Unter „Gelöschtes“ kannst du es wiederherstellen."
            }
            Self::Task(..) | Self::WikiPage(_) => {
                " Unter „Gelöschtes“ kannst du sie wiederherstellen."
            }
            Self::Message(_) => {
                " Wiederherstellen lässt sie sich nicht. Im gespeicherten Verlauf auf dem Server \
                 und den Geräten bleibt der Text erhalten, Dateien löscht der Server nach einigen Tagen."
            }
        }
    }

    fn consequence(&self, state: AppState) -> String {
        match self {
            Self::Project(_) => {
                "Es verschwindet mit allen Angaben, Aufgaben, seiner Packliste und seinem Stromplan.".to_owned()
            }
            Self::Stock(item) => match state.inventory.read().of_material(item.id).count() {
                0 => "Es verschwindet mit allen Angaben.".to_owned(),
                entries => format!(
                    "Es steht noch auf {} und fehlt dort danach.",
                    count(entries as i64, "Packliste", "Packlisten")
                ),
            },
            Self::Unit(_) => "Die Stückzahl des Materials bleibt gleich.".to_owned(),
            Self::Task(..) => "Sie verschwindet aus der Checkliste.".to_owned(),
            Self::WikiPage(page) => match pages_linking_to(&state.wiki.read(), page.id) {
                0 => "Sie verschwindet mit ihrem Verlauf.".to_owned(),
                1 => "Eine andere Seite verlinkt noch darauf.".to_owned(),
                pages => format!("{pages} andere Seiten verlinken noch darauf."),
            },
            Self::Message(_) => "Danach ist sie in keinem Chat mehr zu sehen.".to_owned(),
        }
    }

    /// Wohin es danach geht.
    fn parent(&self, state: AppState) -> Route {
        match self {
            Self::Project(_) => Route::Projects,
            Self::Stock(_) => Route::Stock,
            Self::Unit(unit) => Route::StockItem(unit.material),
            Self::Task(project, _) => Route::Project(*project),
            Self::WikiPage(_) => Route::Wiki,
            Self::Message(message) => match state.chat.me() {
                Some(me) => chat_route(message.chat_for(me)),
                None => Route::Chat,
            },
        }
    }
}

#[component]
pub fn DeleteDialog(deletion: Deletion) -> impl IntoView {
    let state = app_state();
    let saving = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let close = move || state.dialog.set(None);
    let title = deletion.title();
    let deletion = RwSignal::new(deletion);

    let delete = move |_| {
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        problem.set(None);
        let shown = deletion.get_untracked();
        spawn_local(async move {
            let result = state
                .write(|history| match shown.refreshed(history) {
                    // Schon in einem anderen Tab gelöscht.
                    None => Ok(Vec::new()),
                    Some(now) if now == shown => Ok(on(shown.object(), vec![Action::Delete])),
                    Some(now) => Err(Box::new(now)),
                })
                .await;
            saving.set(false);
            match result {
                Ok(Ok(())) => {
                    close();
                    state.notify(format!("„{}“ ist gelöscht.", shown.name()));
                    go_to(shown.parent(state));
                }
                Ok(Err(now)) => {
                    deletion.set(*now);
                    problem.set(Some(
                        "Es wurde inzwischen geändert. Möchtest du es trotzdem löschen?".to_owned(),
                    ));
                }
                Err(error) => problem.set(Some(format!("Nicht gelöscht. {error}"))),
            }
        });
    };

    view! {
        <DialogFrame title on_close=move |()| close()>
            <p>
                <b>{move || deletion.read().name()}</b>
                <br />
                {move || deletion.read().consequence(state)}
                {move || deletion.read().restore_hint()}
            </p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button type="button" class="button danger" disabled=saving on:click=delete>
                    "Löschen"
                </button>
            </div>
        </DialogFrame>
    }
}
