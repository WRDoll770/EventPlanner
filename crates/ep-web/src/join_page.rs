//! Macht einen neuen, leeren Server zum zweiten. Er fragt den ersten, und dort
//! bestätigt ein Admin.

use std::time::Duration;

use leptos::{ev, leptos_dom::helpers::set_interval_with_handle, prelude::*, task::spawn_local};

use crate::{
    access::Gate,
    api::{self, ApiError, JoinAnswer},
    form::{Field, focus},
    route::Route,
    servers,
};

/// So oft fragt die Seite, ob jemand bestätigt hat.
const ASK_EVERY: Duration = Duration::from_secs(3);

const CODE: &str = "join-code";
const FIRST_ADDRESS: &str = "first-address";
const OWN_ADDRESS: &str = "own-address";

#[derive(Clone, Debug, PartialEq, Eq)]
enum Progress {
    Form,
    /// Der erste Server wartet auf diese Zahl.
    Waiting(String),
    Connected,
}

#[derive(Clone, Copy)]
struct Join {
    progress: RwSignal<Progress>,
    code: RwSignal<String>,
    first_address: RwSignal<String>,
    own_address: RwSignal<String>,
    problem: RwSignal<Option<String>>,
    sending: RwSignal<bool>,
}

impl Join {
    /// Fragt an oder nach. Beim Warten ruft das ein Zeitgeber immer wieder auf.
    fn ask(self) {
        if self.sending.try_get_untracked() != Some(false) {
            return;
        }
        self.sending.set(true);
        spawn_local(async move {
            let result = self.next().await;
            // Die Seite kann inzwischen zu sein.
            if self.sending.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(progress) => {
                    self.problem.set(None);
                    // Sonst läse ein Screenreader die Zahl alle paar Sekunden vor.
                    self.progress.maybe_update(|current| {
                        let is_new = *current != progress;
                        *current = progress;
                        is_new
                    });
                }
                Err(text) => self.problem.set(Some(text)),
            }
        });
    }

    async fn next(self) -> Result<Progress, String> {
        let text = |error: ApiError| error.text();
        // Sobald er Server 2 ist, leitet er alles an den ersten weiter, und der ist
        // eingerichtet.
        if api::server_info().await.map_err(text)?.is_set_up {
            return Ok(Progress::Connected);
        }
        let (code, first) = (
            self.code.get_untracked(),
            self.first_address.get_untracked(),
        );
        let own = self.own_address.get_untracked();
        match api::join(code.trim(), first.trim(), own.trim()).await {
            Ok(JoinAnswer::Waiting(number)) => Ok(Progress::Waiting(number)),
            Ok(JoinAnswer::Declined) => {
                self.progress.set(Progress::Form);
                Err("Auf dem ersten Server hat ein Admin die Anfrage abgelehnt.".to_owned())
            }
            Err(error) => Err(error.text()),
        }
    }

    /// Zurück zum Formular. Die Anfrage gilt danach nicht mehr.
    fn cancel(self) {
        if self.sending.get_untracked() {
            return;
        }
        self.sending.set(true);
        spawn_local(async move {
            let result = api::cancel_join(self.code.get_untracked().trim()).await;
            self.sending.set(false);
            match result {
                Ok(()) => {
                    self.problem.set(None);
                    self.progress.set(Progress::Form);
                }
                Err(error) => self.problem.set(Some(error.text())),
            }
        });
    }
}

#[component]
pub fn JoinAsSecond(
    #[prop(into)] on_back: Callback<()>,
    #[prop(into)] on_done: Callback<()>,
) -> impl IntoView {
    document().set_title("Als zweiten Server verwenden, Event Planner");
    let join = Join {
        progress: RwSignal::new(Progress::Form),
        code: RwSignal::default(),
        first_address: RwSignal::default(),
        own_address: RwSignal::new(servers::own()),
        problem: RwSignal::default(),
        sending: RwSignal::new(false),
    };
    let ask_again = move || {
        if matches!(*join.progress.read_untracked(), Progress::Waiting(_)) {
            join.ask();
        }
    };
    if let Ok(timer) = set_interval_with_handle(ask_again, ASK_EVERY) {
        on_cleanup(move || timer.clear());
    }
    move || match join.progress.get() {
        Progress::Form => view! { <JoinForm join on_back /> }.into_any(),
        Progress::Waiting(number) => view! { <Waiting join number /> }.into_any(),
        Progress::Connected => view! {
            <Gate title="Dieser Server ist jetzt Server 2">
                <p>
                    "Er bekommt gerade eine Kopie von allem. Du kannst dich hier mit denselben "
                    "Konten anmelden wie auf dem ersten Server."
                </p>
                <button class="button primary" on:click=move |_| on_done.run(())>
                    "Zur Anmeldung"
                </button>
            </Gate>
        }
        .into_any(),
    }
}

#[component]
fn JoinForm(join: Join, on_back: Callback<()>) -> impl IntoView {
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        for (value, id, text) in [
            (
                join.code,
                CODE,
                "Bitte trag den Einmalcode aus dem Protokoll ein.",
            ),
            (
                join.first_address,
                FIRST_ADDRESS,
                "Bitte trag die Adresse des ersten Servers ein.",
            ),
            (
                join.own_address,
                OWN_ADDRESS,
                "Bitte trag die Adresse dieses neuen Servers ein.",
            ),
        ] {
            if value.read_untracked().trim().is_empty() {
                join.problem.set(Some(text.to_owned()));
                focus(id);
                return;
            }
        }
        join.problem.set(None);
        join.ask();
    };
    let no_error = Signal::stored(None::<String>);
    view! {
        <Gate title="Als zweiten Server verwenden">
            <p>
                "Dieser Server fragt deinen ersten, und dort bestätigst du es. Danach hält er eine "
                "Kopie von allem und springt ein, wenn der erste ausfällt."
            </p>
            <form novalidate on:submit=on_submit>
                <Field id=CODE label="Einmalcode aus dem Protokoll dieses neuen Servers" error=no_error>
                    <input id=CODE autocomplete="off" autocapitalize="characters" spellcheck="false" bind:value=join.code />
                </Field>
                <Field id=FIRST_ADDRESS label="Adresse des ersten Servers" error=no_error>
                    <input id=FIRST_ADDRESS type="url" placeholder="https://s1.example.com" autocomplete="off" autocapitalize="none" bind:value=join.first_address />
                </Field>
                <Field id=OWN_ADDRESS label="Adresse dieses neuen Servers" error=no_error>
                    <input id=OWN_ADDRESS type="url" autocomplete="off" autocapitalize="none" bind:value=join.own_address />
                </Field>
                <p role="alert" class="problem">{join.problem}</p>
                <button type="submit" class="button primary" disabled=join.sending>
                    {move || if join.sending.get() { "Einen Moment …" } else { "Beim ersten Server anfragen" }}
                </button>
            </form>
            <button type="button" class="button" on:click=move |_| on_back.run(())>"Zurück"</button>
        </Gate>
    }
}

#[component]
fn Waiting(join: Join, number: String) -> impl IntoView {
    let first = join.first_address.get_untracked();
    // Der Server hat die Adresse schon geprüft, sie beginnt mit http.
    let page = format!(
        "{}/{}",
        first.trim().trim_end_matches('/'),
        Route::MainServers
    );
    view! {
        <Gate title="Jetzt auf dem ersten Server bestätigen">
            <ol class="steps">
                <li>
                    "Öffne "
                    <a href=page target="_blank" rel="noopener">"die Seite „Hauptserver“"</a>
                    " auf dem ersten Server und melde dich als Admin an. Du findest sie auch unter "
                    "„Personen“."
                </li>
                <li>"Tipp dort bei der Anfrage diese Zahl ein:"</li>
            </ol>
            <p class="check-number">{number}</p>
            <p role="status">"Diese Seite wartet auf die Bestätigung. Lass sie so lange offen."</p>
            <p role="alert" class="problem">{join.problem}</p>
            <button type="button" class="button" on:click=move |_| join.cancel()>"Abbrechen"</button>
        </Gate>
    }
}
