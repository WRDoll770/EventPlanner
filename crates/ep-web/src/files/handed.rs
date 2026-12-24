//! Dateien aus Projekten, die in der Desktop-App ohne Server entstanden sind und mit
//! ihrem Projekt ins Konto gehen. Hochladen macht die App. Hier steht, wie weit sie ist
//! und was die Person entscheiden muss.

use std::time::Duration;

use ep_core::{Id, ObjectRef};
use ep_web_store::app::{self, HandedFile, HandedState};
use leptos::{prelude::*, task::spawn_local};

use super::uploads::tell_place;
use crate::{
    browser::sleep,
    format::file_size,
    session::use_session,
    state::{AppState, Data, app_state},
};

/// Beim Hochladen käme sonst zu viel auf einmal.
const PAUSE: Duration = Duration::from_millis(200);
/// So lange wartet die Seite, wenn die App gerade nichts sagen kann.
const RETRY: Duration = Duration::from_secs(5);

/// Was die App zuletzt gemeldet hat. Im Browser bleibt das leer.
#[derive(Clone, Copy)]
pub struct HandedUploads(RwSignal<Vec<HandedFile>>);

impl HandedUploads {
    pub fn new() -> Self {
        Self(RwSignal::default())
    }

    /// Hält den Stand aktuell, solange dieses Konto angemeldet ist.
    pub fn watch(self, state: AppState) {
        spawn_local(async move {
            let mut seen = 0;
            loop {
                match app::handed_files(seen).await {
                    Ok(new) => {
                        // Was schon beim Start dasteht, ist nicht neu.
                        if seen != 0 {
                            self.report_problems(state, &new.files);
                        }
                        seen = new.version;
                        self.0.set(new.files);
                        sleep(PAUSE).await;
                    }
                    // Nach einem Wechsel des Servers fängt die App neu an.
                    Err(_) => {
                        seen = 0;
                        sleep(RETRY).await;
                    }
                }
            }
        });
    }

    fn report_problems(self, state: AppState, new: &[HandedFile]) {
        let old = self.0.read_untracked();
        for file in new.iter().filter(|file| has_failed(file)) {
            let mut before = old.iter().filter(|before| has_failed(before));
            if !before.any(|before| before.object() == file.object())
                && let Some(object) = file.object()
            {
                tell_place(state, Some(object.project), &file.name, "hochgeladen");
            }
        }
    }

    /// Dateien, die noch nicht im Konto stehen.
    pub fn waiting(self) -> usize {
        self.0.read().iter().filter(|file| is_shown(file)).count()
    }
}

const fn has_failed(file: &HandedFile) -> bool {
    matches!(file.state, HandedState::Failed(_))
}

/// Eingetragene stehen schon bei den Dateien im Projekt.
fn is_shown(file: &HandedFile) -> bool {
    file.state != HandedState::Entered
}

fn state_text(file: &HandedFile, can_send: bool, is_provisional: bool) -> String {
    match &file.state {
        HandedState::Waiting if is_provisional => {
            "Geht weiter, sobald Server 1 zurück ist.".to_owned()
        }
        HandedState::Waiting if !can_send => {
            "Geht weiter, sobald dieser Rechner selbst mit dem Server verbunden ist.".to_owned()
        }
        HandedState::Waiting => "Wartet".to_owned(),
        HandedState::Sending(sent) => {
            format!("{} von {}", file_size(*sent), file_size(file.size))
        }
        HandedState::Entered => "Hochgeladen".to_owned(),
        HandedState::Failed(reason) => format!("Nicht hochgeladen. {reason}"),
    }
}

/// Übernommene Dateien, die noch hochladen oder auf eine Antwort warten.
#[component]
pub fn HandedList(
    /// `None` steht für alle, deren Projekt es hier nicht mehr gibt.
    project: Option<Id>,
) -> impl IntoView {
    let state = app_state();
    let own = Memo::new(move |_| -> Vec<ObjectRef> {
        if !state.data.with(|data| matches!(data, Data::Ready(_))) {
            return Vec::new();
        }
        let (files, projects) = (state.handed.0.read(), state.projects.read());
        let is_own = |object: &ObjectRef| match project {
            Some(project) => object.project == project,
            None => projects.iter().all(|project| project.id != object.project),
        };
        let shown = files.iter().filter(|file| is_shown(file));
        shown
            .filter_map(HandedFile::object)
            .filter(is_own)
            .collect()
    });
    view! {
        <Show when=move || !own.read().is_empty()>
            <h3 id="handed">"Aus der Zeit ohne Server"</h3>
            <ul class="uploads" aria-labelledby="handed">
                <For each=move || own.get() key=|object| *object let:object>
                    <Row object />
                </For>
            </ul>
            <p class="hint">
                "Diese Dateien bleiben auf diesem Rechner, bis der Server sie hat. Hochgeladen wird, solange die App offen ist."
            </p>
        </Show>
    }
}

#[component]
fn Row(object: ObjectRef) -> impl IntoView {
    let (state, session) = (app_state(), use_session());
    let file = Memo::new(move |_| {
        let files = state.handed.0.read();
        let mut files = files.iter();
        files.find(|file| file.object() == Some(object)).cloned()
    });
    let name = file.with_untracked(|file| {
        let name = file.as_ref().map(|file| file.name.clone());
        name.filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Ohne Namen".to_owned())
    });
    let is_problem = Memo::new(move |_| file.read().as_ref().is_some_and(has_failed));
    let text = move || {
        let (can_upload, is_provisional) = (session.can_upload(), session.is_provisional.get());
        let file = file.read();
        file.as_ref()
            .map(|file| state_text(file, can_upload, is_provisional))
    };
    let progress = move || match file.read().as_ref()? {
        HandedFile {
            state: HandedState::Sending(sent),
            size,
            ..
        } => Some(*sent as f64 / (*size as f64).max(1.0)),
        _ => None,
    };
    let kept = StoredValue::new(format!(
        "„{name}“ bleibt nur auf diesem Rechner. Ohne Server findest du sie mit ihrem Projekt \
         unter „Gelöschtes“."
    ));
    let is_sending = RwSignal::new(false);
    let decide = move |send: bool| {
        is_sending.set(true);
        // Danach kann die Zeile schon weg sein.
        let kept = kept.get_value();
        spawn_local(async move {
            match app::decide_handed_file(object, send).await {
                Ok(()) if !send => state.notify(kept),
                Ok(()) => {}
                Err(error) => state.alert.set(Some(error.to_string())),
            }
            is_sending.try_set(false);
        });
    };
    let labels = (
        format!("Noch einmal: {name}"),
        format!("Nicht übernehmen: {name}"),
        format!("Hochladen: {name}"),
    );
    let (again_label, keep_label, progress_label) = labels;
    view! {
        <li>
            <div class="row-text">
                <b>{name}</b>
                <span class:problem=is_problem role="status">{text}</span>
                {move || progress().map(|share| view! {
                    <progress max="1" prop:value=share aria-label=progress_label.clone()></progress>
                })}
            </div>
            <div class="row-actions">
                <Show when=move || is_problem.get()>
                    <button
                        type="button"
                        class="button"
                        aria-label=again_label.clone()
                        disabled=is_sending
                        on:click=move |_| decide(true)
                    >
                        "Noch einmal"
                    </button>
                </Show>
                <button
                    type="button"
                    class="button"
                    aria-label=keep_label
                    disabled=is_sending
                    on:click=move |_| decide(false)
                >
                    "Nicht übernehmen"
                </button>
            </div>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(state: HandedState) -> HandedFile {
        HandedFile {
            project: Id::from_u128(1).to_string(),
            entry: Id::from_u128(2).to_string(),
            name: "Plan.pdf".to_owned(),
            size: 4_000_000,
            state,
        }
    }

    #[test]
    fn text_says_what_the_file_waits_for() {
        let waiting = file(HandedState::Waiting);
        assert_eq!(state_text(&waiting, true, false), "Wartet");
        assert!(state_text(&waiting, false, false).contains("verbunden"));
        assert!(state_text(&waiting, false, true).contains("Server 1"));
        let sending = state_text(&file(HandedState::Sending(1_000_000)), true, false);
        assert_eq!(sending, "1,0 MB von 4,0 MB");
        let failed = file(HandedState::Failed("Zu groß.".to_owned()));
        assert_eq!(
            state_text(&failed, true, false),
            "Nicht hochgeladen. Zu groß."
        );
    }

    #[test]
    fn entered_files_are_no_longer_listed() {
        assert!(!is_shown(&file(HandedState::Entered)));
        assert!(is_shown(&file(HandedState::Failed(String::new()))));
        assert!(is_shown(&file(HandedState::Waiting)));
    }
}
