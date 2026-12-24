//! Admins legen fest, welcher PC mit welchen Projekten einspringt.

use std::collections::BTreeSet;

use ep_core::{Id, Project};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api::temp_server::{self, Pc, PcFiles, TempServerChoice},
    browser::today,
    format::{count, file_size},
    labels::time_text,
    project_list::{display_name, period_text},
    session::{Connection, use_session},
    state::app_state,
};

/// Warum sich gerade nichts festlegen lässt.
fn locked_text(connection: Connection) -> Option<&'static str> {
    match connection {
        Connection::Offline => Some(
            "Du bist offline. Welcher PC einspringt, legst du nur mit Verbindung zum Hauptserver \
             fest.",
        ),
        other => other.obstacle(),
    }
}

/// Bleibt bestehen, wenn die Verbindung kurz weg ist.
#[derive(Clone, Copy)]
struct Form {
    /// Was auf dem Server gilt.
    saved: RwSignal<Option<TempServerChoice>>,
    pc: RwSignal<Option<Id>>,
    projects: RwSignal<BTreeSet<Id>>,
    /// Warum sich die Angaben nicht laden ließen.
    failure: RwSignal<Option<String>>,
    problem: RwSignal<Option<String>>,
    sending: RwSignal<bool>,
}

impl Form {
    fn is_dirty(self) -> bool {
        self.saved.with_untracked(|saved| {
            let chosen = saved.as_ref().and_then(|saved| saved.chosen.as_ref());
            self.pc.get_untracked() != chosen.map(|chosen| chosen.pc)
                || chosen.map_or(!self.projects.read_untracked().is_empty(), |chosen| {
                    chosen.projects != *self.projects.read_untracked()
                })
        })
    }

    /// Ungespeicherte Eingaben bleiben stehen.
    async fn load(self) {
        let result = temp_server::load().await;
        // Die Seite kann inzwischen zu sein.
        if self.saved.is_disposed() {
            return;
        }
        match result {
            Ok(choice) => {
                if !self.is_dirty() {
                    self.show(&choice);
                }
                self.failure.set(None);
                self.saved.set(Some(choice));
            }
            Err(error) => self.failure.set(Some(error.text())),
        }
    }

    fn show(self, choice: &TempServerChoice) {
        let chosen = choice.chosen.clone();
        self.pc.set(chosen.as_ref().map(|chosen| chosen.pc));
        let projects = chosen.map(|chosen| chosen.projects);
        self.projects.set(projects.unwrap_or_default());
    }

    fn toggle(self, project: Id, is_chosen: bool) {
        self.projects.update(|projects| {
            if is_chosen {
                projects.insert(project);
            } else {
                projects.remove(&project);
            }
        });
    }
}

#[component]
pub fn Choice() -> impl IntoView {
    let session = use_session();
    let state = app_state();
    let form = Form {
        saved: RwSignal::new(None),
        pc: RwSignal::new(None),
        projects: RwSignal::new(BTreeSet::new()),
        failure: RwSignal::new(None),
        problem: RwSignal::new(None),
        sending: RwSignal::new(false),
    };
    let locked = Memo::new(move |_| locked_text(session.connection.get()));
    Effect::new(move || {
        if locked.get().is_none() {
            spawn_local(form.load());
        }
    });
    let save = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if form.sending.get_untracked() {
            return;
        }
        let Some(pc) = form.pc.get_untracked() else {
            form.problem.set(Some("Wähl einen PC aus.".to_owned()));
            return;
        };
        let projects = form.projects.get_untracked();
        if projects.is_empty() {
            let text = "Wähl mindestens ein Projekt aus.".to_owned();
            form.problem.set(Some(text));
            return;
        }
        form.sending.set(true);
        form.problem.set(None);
        spawn_local(async move {
            let result = temp_server::choose(pc, &projects).await;
            form.sending.try_set(false);
            match result {
                Ok(()) => {
                    state
                        .notify("Gespeichert. Die Desktop-Apps erfahren es beim nächsten Kontakt.");
                    form.load().await;
                }
                Err(error) => {
                    let text = format!("Nicht gespeichert. {}", error.text());
                    form.problem.try_set(Some(text));
                }
            }
        });
    };
    let remove = move |_| {
        if form.sending.get_untracked() {
            return;
        }
        form.sending.set(true);
        form.problem.set(None);
        spawn_local(async move {
            let result = temp_server::remove().await;
            form.sending.try_set(false);
            match result {
                Ok(()) => {
                    form.pc.try_set(None);
                    form.projects.try_set(BTreeSet::new());
                    form.saved.try_update(|saved| {
                        if let Some(saved) = saved {
                            saved.chosen = None;
                        }
                    });
                    state.notify("Es springt kein PC mehr ein.");
                }
                Err(error) => {
                    let text = format!("Nicht geändert. {}", error.text());
                    form.problem.try_set(Some(text));
                }
            }
        });
    };
    let has_chosen = Memo::new(move |_| {
        let saved = form.saved.read();
        saved.as_ref().is_some_and(|saved| saved.chosen.is_some())
    });
    let fields = move || {
        view! {
            <form class="temp-server" novalidate on:submit=save>
                <Pcs form />
                <Projects form />
                <p class="hint">{move || files_hint(form)}</p>
                <p role="alert" class="problem">{form.problem}</p>
                <div class="tools">
                    <button type="submit" class="button primary" disabled=form.sending>
                        "Speichern"
                    </button>
                    <Show when=move || has_chosen.get()>
                        <button type="button" class="button" disabled=form.sending on:click=remove>
                            "Keinen PC mehr einspringen lassen"
                        </button>
                    </Show>
                </div>
            </form>
        }
    };
    let is_loaded = Memo::new(move |_| form.saved.read().is_some());
    view! {
        <section>
            <h2>"Welcher PC springt ein?"</h2>
            {move || match locked.get() {
                Some(text) => view! { <Locked text /> }.into_any(),
                None => {
                    view! {
                        {move || {
                            form.failure
                                .get()
                                .map(|text| {
                                    view! {
                                        <div class="alert" role="alert">
                                            <p>{text}</p>
                                            <button
                                                class="button"
                                                on:click=move |_| spawn_local(form.load())
                                            >
                                                "Noch einmal versuchen"
                                            </button>
                                        </div>
                                    }
                                })
                        }}
                        {move || {
                            if is_loaded.get() {
                                Some(fields().into_any())
                            } else if form.failure.read().is_none() {
                                Some(view! { <p class="empty">"Wird geladen …"</p> }.into_any())
                            } else {
                                None
                            }
                        }}
                    }
                        .into_any()
                }
            }}
        </section>
    }
}

/// Welcher PC gewählt ist, und ob er wirklich einspringen könnte.
fn status_text(choice: &TempServerChoice) -> String {
    let Some(chosen) = &choice.chosen else {
        return "Noch ist kein PC festgelegt. Ohne Hauptserver arbeitet dann jedes Gerät allein."
            .to_owned();
    };
    let mut pcs = choice.pcs.iter();
    let name = pcs.find(|pc| pc.id == chosen.pc).map(|pc| &pc.name);
    let pc = name.map_or("Ein PC".to_owned(), |name| format!("Der PC von {name}"));
    if chosen.is_signed_in {
        format!("{pc} ist festgelegt. Damit er einspringt, muss dort die Desktop-App laufen.")
    } else {
        format!(
            "{pc} ist festgelegt, aber dort ist niemand mehr angemeldet. Er springt erst nach der \
             nächsten Anmeldung wieder ein."
        )
    }
}

/// Welche Dateien der gewählte PC schon hat.
fn files_state(choice: &TempServerChoice) -> Option<String> {
    choice.file_sizes.as_ref()?;
    let Some(files) = &choice.chosen.as_ref()?.files else {
        let text = "Welche Dateien er schon hat, hat der PC noch nicht gemeldet.";
        return Some(text.to_owned());
    };
    let time = time_text(files.reported_at);
    Some(format!("{} Stand: {time}.", files_text(files)))
}

fn files_text(files: &PcFiles) -> String {
    let &PcFiles {
        ready,
        ready_size,
        missing,
        missing_size,
        is_disk_full,
        ..
    } = files;
    if missing == 0 {
        match ready {
            0 => "In den gewählten Projekten gibt es noch keine Dateien.".to_owned(),
            1 => format!("Die Datei ist dort bereit ({}).", file_size(ready_size)),
            _ => format!(
                "Alle {ready} Dateien sind dort bereit ({}).",
                file_size(ready_size)
            ),
        }
    } else {
        let all = ready.saturating_add(missing);
        let missing_size = file_size(missing_size);
        let why = if is_disk_full {
            "Auf der Festplatte ist zu wenig Platz. Schaff dort Platz, dann lädt der PC von \
             selbst weiter."
        } else {
            "Sie kommen von selbst, solange der PC den Hauptserver erreicht."
        };
        let are = if ready == 1 { "ist" } else { "sind" };
        format!("{ready} von {all} Dateien {are} dort bereit, {missing_size} fehlen noch. {why}")
    }
}

/// Was die Auswahl für die Dateien bedeutet, noch vor dem Speichern.
fn files_hint(form: Form) -> Option<String> {
    let saved = form.saved.read();
    let saved = saved.as_ref()?;
    let pc = form.pc.get()?;
    let pc = saved.pcs.iter().find(|known| known.id == pc)?;
    let sizes = saved.file_sizes.as_ref()?;
    let projects = form.projects.read();
    let sizes = projects.iter().filter_map(|project| sizes.get(project));
    Some(hint_text(&pc.name, sizes.sum()))
}

fn hint_text(name: &str, size: u64) -> String {
    let size = file_size(size);
    format!(
        "Der PC von {name} speichert alle Dateien der ausgewählten Projekte, zurzeit {size}. \
         Dateien, die {name} nicht sehen darf, sind dort verschlüsselt und lassen sich nicht \
         öffnen. Was ohne Hauptserver neu dazukommt, ist auf dem PC nicht verschlüsselt. Nimm \
         deshalb einen PC, dessen Person du vertraust."
    )
}

#[component]
fn Pcs(form: Form) -> impl IntoView {
    let state = app_state();
    let row = move |pc: Pc| {
        let id = pc.id;
        let is_here = move || (state.device.get() == Some(id)).then_some(" (dieser PC)");
        view! {
            <li>
                <label class="check">
                    <input
                        type="radio"
                        name="temp-server-pc"
                        prop:checked=move || form.pc.get() == Some(id)
                        on:change=move |_| form.pc.set(Some(id))
                    />
                    <span class="row-text">
                        <b>"PC von " {pc.name} {is_here}</b>
                        <span>"Zuletzt verbunden: " {time_text(pc.last_seen)}</span>
                    </span>
                </label>
            </li>
        }
    };
    let pcs = move || {
        let saved = form.saved.read();
        let pcs = saved.as_ref().map(|saved| saved.pcs.clone());
        pcs.unwrap_or_default()
    };
    view! {
        <p>{move || form.saved.read().as_ref().map(status_text)}</p>
        <p>{move || form.saved.read().as_ref().and_then(files_state)}</p>
        <fieldset class="choices">
            <legend>"PC"</legend>
            {move || {
                let pcs = pcs();
                if pcs.is_empty() {
                    view! {
                        <p class="empty">
                            "Noch hat sich keine Desktop-App gemeldet. Öffne sie auf dem PC, der "
                            "einspringen soll, und melde dich dort an."
                        </p>
                    }
                        .into_any()
                } else {
                    let rows = pcs.into_iter().map(row).collect_view();
                    view! { <ul class="rows">{rows}</ul> }.into_any()
                }
            }}
        </fieldset>
        <p class="hint">
            "Hier steht jeder PC, auf dem sich die Desktop-App schon angemeldet hat. Am besten ist "
            "einer, der bei der Veranstaltung die ganze Zeit läuft. Wer ihn bedient, entscheidet "
            "dort, welche Geräte herein dürfen."
        </p>
        <div class="tools">
            <button type="button" class="button" on:click=move |_| spawn_local(form.load())>
                "Liste aktualisieren"
            </button>
        </div>
    }
}

#[component]
fn Projects(form: Form) -> impl IntoView {
    let state = app_state();
    let row = move |project: Project| {
        let id = project.id;
        view! {
            <li>
                <label class="check">
                    <input
                        type="checkbox"
                        prop:checked=move || form.projects.read().contains(&id)
                        on:change=move |event| form.toggle(id, event_target_checked(&event))
                    />
                    <span class="row-text">
                        <b>{display_name(&project)}</b>
                        <span>{period_text(project.period, today())}</span>
                    </span>
                </label>
            </li>
        }
    };
    let choose_all = move |_| {
        let all = state.projects.read_untracked();
        let ids: Vec<_> = all.iter().map(|project| project.id).collect();
        form.projects.update(|projects| projects.extend(ids));
    };
    // Gelöschte lassen sich wiederherstellen. Darum verschwinden sie nicht still
    // aus der Auswahl.
    let hidden = Memo::new(move |_| {
        let shown = state.projects.read();
        let chosen = form.projects.read();
        let hidden = chosen
            .iter()
            .filter(|id| shown.iter().all(|project| project.id != **id));
        i64::try_from(hidden.count()).unwrap_or(i64::MAX)
    });
    view! {
        <fieldset class="choices">
            <legend>"Projekte, die ohne Hauptserver weitergehen"</legend>
            {move || {
                let projects = state.projects.get();
                if projects.is_empty() {
                    view! { <p class="empty">"Es gibt noch kein Projekt."</p> }.into_any()
                } else {
                    let rows = projects.into_iter().map(row).collect_view();
                    view! { <ul class="rows">{rows}</ul> }.into_any()
                }
            }}
        </fieldset>
        {move || {
            (hidden.get() > 0)
                .then(|| {
                    view! {
                        <p class="hint">
                            "Dazu " {count(hidden.get(), "ausgewähltes Projekt", "ausgewählte Projekte")}
                            ", hier nicht zu sehen, weil gelöscht oder noch nicht angekommen."
                        </p>
                    }
                })
        }}
        <p class="hint">"Neue Projekte kommen nicht von selbst dazu."</p>
        <div class="tools">
            <button type="button" class="button" on:click=choose_all>"Alle auswählen"</button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use ep_core::WallTime;

    use super::*;
    use crate::api::temp_server::Chosen;

    #[test]
    fn status_says_when_the_pc_would_not_take_over() {
        let mut choice = TempServerChoice {
            pcs: vec![Pc {
                id: Id::from_u128(1),
                name: "Kim".to_owned(),
                last_seen: WallTime::from_unix_millis(0),
            }],
            chosen: None,
            file_sizes: None,
        };
        assert!(status_text(&choice).contains("kein PC"));
        let mut choose = |pc, is_signed_in| {
            choice.chosen = Some(Chosen {
                pc: Id::from_u128(pc),
                projects: BTreeSet::new(),
                is_signed_in,
                files: None,
            });
            status_text(&choice)
        };
        assert!(choose(1, true).starts_with("Der PC von Kim ist festgelegt. "));
        assert!(choose(1, false).contains("niemand mehr angemeldet"));
        // Das Konto dort kann inzwischen gelöscht sein.
        assert!(choose(2, false).starts_with("Ein PC ist festgelegt"));
    }

    #[test]
    fn files_say_what_is_missing_and_why() {
        let text = |ready, missing, is_disk_full| {
            files_text(&PcFiles {
                ready,
                ready_size: 1_500_000,
                missing,
                missing_size: 2_000,
                is_disk_full,
                reported_at: WallTime::from_unix_millis(0),
            })
        };
        assert!(text(0, 0, false).contains("noch keine Dateien"));
        assert_eq!(text(1, 0, false), "Die Datei ist dort bereit (1,5 MB).");
        let all = "Alle 3 Dateien sind dort bereit (1,5 MB).";
        assert_eq!(text(3, 0, false), all);
        let loading = text(3, 1, false);
        assert!(loading.starts_with("3 von 4 Dateien sind dort bereit, 2,0 KB fehlen noch."));
        assert!(!loading.contains("Platz"));
        assert!(text(1, 3, false).starts_with("1 von 4 Dateien ist dort bereit"));
        assert!(text(3, 1, true).contains("zu wenig Platz"));
    }

    #[test]
    fn older_servers_and_new_pcs_say_nothing_wrong() {
        let mut choice = TempServerChoice {
            pcs: Vec::new(),
            chosen: Some(Chosen {
                pc: Id::from_u128(1),
                projects: BTreeSet::new(),
                is_signed_in: true,
                files: None,
            }),
            // Ältere Server geben dem PC gar keine Dateien.
            file_sizes: None,
        };
        assert_eq!(files_state(&choice), None);
        choice.file_sizes = Some(BTreeMap::new());
        assert!(
            files_state(&choice)
                .unwrap()
                .contains("noch nicht gemeldet")
        );
        choice.chosen = None;
        assert_eq!(files_state(&choice), None);
    }
}
