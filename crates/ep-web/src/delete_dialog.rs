use ep_core::{
    Action, ChatMessage, FileNode, GdtfFile, History, NodeKind, ObjectRef, Plugin, Project,
    ProjectFiles, StockItem, StockUnit, Task, WikiPage,
};
use leptos::{prelude::*, task::spawn_local};

use crate::{
    browser::go_to,
    chat::{chat_route, excerpt},
    dialog::DialogFrame,
    files::shown_name,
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
            Self::Gdtf(file) => GdtfFile::object(file.content),
            Self::Plugin(plugin, _) | Self::PluginVersion(plugin, _) => Plugin::object(plugin.id),
            Self::Message(message) => ChatMessage::object(message.id),
            Self::File { node, .. } => node.object,
        }
    }

    pub fn of_file(files: &ProjectFiles, node: FileNode) -> Self {
        let id = node.object.object;
        Self::File {
            place: files.tree.parent_of(id),
            inside: files.delete(id).len().saturating_sub(1),
            node,
        }
    }

    /// Was alles zu löschen ist.
    fn actions(&self, history: &History) -> Vec<(ObjectRef, Action)> {
        match self {
            Self::File { node, .. } => {
                let ObjectRef { project, object } = node.object;
                ProjectFiles::from_history(history, project).delete(object)
            }
            Self::PluginVersion(_, version) => on(self.object(), vec![version.delete()]),
            _ => on(self.object(), vec![Action::Delete]),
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
            // Auch diese Dateien ändern sich nie.
            Self::Gdtf(file) => GdtfFile::find(history, file.id).map(|_| self.clone()),
            Self::Plugin(plugin, versions) => {
                Plugin::find(history, plugin.id).map(|now| Self::Plugin(now, *versions))
            }
            Self::PluginVersion(plugin, version) => {
                version.exists(history, plugin.id).then(|| self.clone())
            }
            // Nachrichten ändern sich nie, nur der Server berichtigt manchmal die Zeit.
            Self::Message(message) => ChatMessage::find(history, message.id).map(|_| self.clone()),
            Self::File { node, .. } => {
                let ObjectRef { project, object } = node.object;
                let files = ProjectFiles::from_history(history, project);
                let now = files.nodes.get(&object)?.clone();
                Some(Self::of_file(&files, now))
            }
        }
    }

    fn title(&self) -> &'static str {
        match self {
            Self::Project(_) => "Projekt löschen?",
            Self::Stock(_) => "Material löschen?",
            Self::Unit(_) => "Gerät löschen?",
            Self::Task(..) => "Aufgabe löschen?",
            Self::WikiPage(_) => "Wiki-Seite löschen?",
            Self::Gdtf(_) => "GDTF-Datei löschen?",
            Self::Plugin(..) => "Plugin löschen?",
            Self::PluginVersion(..) => "Version löschen?",
            Self::Message(_) => "Nachricht löschen?",
            Self::File { node, .. } if node.kind == NodeKind::Folder => "Ordner löschen?",
            Self::File { .. } => "Datei löschen?",
        }
    }

    fn name(&self) -> String {
        match self {
            Self::Project(project) => display_name(project),
            Self::Stock(item) => item.title.clone(),
            Self::Unit(unit) => unit_name(unit),
            Self::Task(_, task) => task.title.clone(),
            Self::WikiPage(page) => page.title.clone(),
            Self::Gdtf(file) => file.details.title(),
            Self::Plugin(plugin, _) => plugin.title.clone(),
            Self::PluginVersion(plugin, version) => {
                format!("{} {}", plugin.title, version.details.number().as_str())
            }
            Self::Message(message) => excerpt(&summary(message)),
            Self::File { node, .. } => shown_name(node),
        }
    }

    fn restore_hint(&self) -> &'static str {
        match self {
            Self::Project(_) | Self::Stock(_) | Self::Unit(_) | Self::Plugin(..) => {
                " Unter „Gelöschtes“ kannst du es wiederherstellen."
            }
            Self::Task(..) | Self::WikiPage(_) | Self::Gdtf(_) => {
                " Unter „Gelöschtes“ kannst du sie wiederherstellen."
            }
            Self::PluginVersion(..) => " Auf der Seite des Plugins kannst du sie wiederherstellen.",
            Self::File { .. } => " Unter „Gelöschtes“ kannst du das rückgängig machen.",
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
            Self::Gdtf(file) => {
                let version = match file.details.revision.as_str() {
                    "" => "Diese Fassung".to_owned(),
                    revision => format!("Die Fassung „{revision}“"),
                };
                format!("{version} verschwindet für alle aus der Ablage.")
            }
            Self::Plugin(_, 0) => "Es verschwindet für alle.".to_owned(),
            Self::Plugin(_, versions) => format!(
                "Es verschwindet für alle mit {}.",
                match versions {
                    1 => "seiner Version".to_owned(),
                    versions => format!("allen {versions} Versionen"),
                }
            ),
            Self::PluginVersion(..) => {
                "Sie verschwindet für alle. Ihre Nummer bleibt vergeben.".to_owned()
            }
            Self::File { inside: 0, .. } => "Das gilt für alle im Projekt.".to_owned(),
            Self::File { inside, .. } => format!(
                "Mit dem Ordner verschwindet für alle auch, was darin liegt: {}.",
                count(*inside as i64, "Eintrag", "Einträge")
            ),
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
            Self::Gdtf(_) => Route::Gdtf,
            Self::Plugin(..) => Route::Plugins,
            Self::PluginVersion(plugin, _) => Route::Plugin(plugin.id),
            Self::File { node, place, .. } => Route::Files(node.object.project, *place),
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
                    Some(now) if now == shown => Ok(shown.actions(history)),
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
