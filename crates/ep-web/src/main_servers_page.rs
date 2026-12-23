//! Hier verwalten Admins die beiden Hauptserver.

use std::time::Duration;

use leptos::{ev, leptos_dom::helpers::set_interval_with_handle, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api::{
        ApiError,
        main_servers::{self, MainServers, Request, Second},
    },
    dialog::DialogFrame,
    form::{Field, focus},
    format::count,
    session::{Connection, use_session},
    state::app_state,
};

/// So oft fragt die offene Seite nach dem Stand der Kopie.
const REFRESH: Duration = Duration::from_secs(3);

const OWN_ADDRESS: &str = "own-address";
const ADDRESS: &str = "second-address";
const CODE: &str = "second-code";
const FORMER_ADDRESS: &str = "former-address";

#[component]
pub fn MainServersPage() -> impl IntoView {
    document().set_title("Hauptserver, Event Planner");
    let session = use_session();
    let obstacle = Memo::new(move |_| obstacle(session.connection.get()));
    let page = Page::default();
    view! {
        <h1>"Hauptserver"</h1>
        {move || match obstacle.get() {
            Some(text) => view! { <Locked text /> }.into_any(),
            None => view! { <Overview page /> }.into_any(),
        }}
        // Das Fenster bleibt offen, wenn die Verbindung kurz abbricht.
        {move || {
            Some(match page.dialog.get()? {
                Step::Swap => view! { <SwapDialog page /> }.into_any(),
                Step::Remove => view! { <RemoveDialog page /> }.into_any(),
                Step::Promote => view! { <PromoteDialog page /> }.into_any(),
            })
        }}
    }
}

/// Warum die Seite nichts zeigen kann.
///
/// Ein gestörter Abgleich zählt nicht dazu: Gerade dann braucht man sie, etwa wenn
/// Server 1 nach dem Einspielen eines Backups seinen zweiten nicht mehr kennt.
fn obstacle(connection: Connection) -> Option<&'static str> {
    match connection {
        Connection::NoServer | Connection::Expired => connection.obstacle(),
        _ => None,
    }
}

/// Zustand der Seite, solange sie offen ist.
#[derive(Clone, Copy, Default)]
struct Page {
    servers: RwSignal<Option<MainServers>>,
    /// Warum nichts zu sehen ist.
    failure: RwSignal<Option<ApiError>>,
    /// Warum der letzte Schritt nicht geklappt hat.
    problem: RwSignal<Option<String>>,
    /// Zu welcher Anfrage dieser Schritt gehörte.
    request: RwSignal<Option<String>>,
    sending: RwSignal<bool>,
    dialog: RwSignal<Option<Step>>,
    form: ConnectForm,
}

/// Was erst nach einer Rückfrage geschieht.
#[derive(Clone, Copy, PartialEq)]
enum Step {
    Swap,
    Remove,
    Promote,
}

/// Die Eingaben gehören der Seite, damit sie einen Verbindungsabbruch überstehen.
#[derive(Clone, Copy, Default)]
struct ConnectForm {
    /// Leer heißt: noch der Vorschlag.
    own_address: RwSignal<Option<String>>,
    address: RwSignal<String>,
    code: RwSignal<String>,
    former_address: RwSignal<String>,
}

impl Page {
    async fn load(self) {
        let result = main_servers::load().await;
        // Die Seite kann inzwischen zu sein. Während eines Schritts wäre die Antwort
        // vielleicht schon überholt.
        if self.sending.try_get_untracked() != Some(false) {
            return;
        }
        match result {
            Ok(servers) => {
                self.failure.set(None);
                self.servers.maybe_update(|current| {
                    let is_new = current.as_ref() != Some(&servers);
                    *current = Some(servers);
                    is_new
                });
            }
            Err(error) => self.failure.set(Some(error)),
        }
    }

    /// Führt einen Schritt aus, aber nie zwei gleichzeitig, und lädt danach neu.
    fn run<T: 'static>(
        self,
        step: impl Future<Output = Result<T, ApiError>> + 'static,
        on_done: impl FnOnce(T) + 'static,
    ) {
        if self.sending.get_untracked() {
            return;
        }
        self.sending.set(true);
        self.problem.set(None);
        self.request.set(None);
        spawn_local(async move {
            let result = step.await;
            if self.sending.try_set(false).is_some() {
                return;
            }
            match result {
                Ok(result) => {
                    self.dialog.set(None);
                    on_done(result);
                }
                Err(error) => self.problem.set(Some(problem_text(&error))),
            }
            self.load().await;
        });
    }

    fn ask(self, step: Step) {
        self.problem.set(None);
        self.dialog.set(Some(step));
    }
}

/// Ohne Antwort steht nicht fest, ob der Schritt gewirkt hat.
fn problem_text(error: &ApiError) -> String {
    match error {
        ApiError::Unreachable => "Der Server hat nicht rechtzeitig geantwortet. Vielleicht hat es \
                                  trotzdem geklappt. Sieh nach, was die Seite gleich zeigt."
            .to_owned(),
        error => error.text(),
    }
}

#[derive(Clone, PartialEq)]
enum Shown {
    Loading,
    /// Der Server lehnt diese Person ab.
    Refused(String),
    Failure(String),
    Alone,
    Pair,
    /// Hier antwortet Server 2, weil Server 1 fehlt.
    StandingIn,
}

#[component]
fn Overview(page: Page) -> impl IntoView {
    let reload = move || spawn_local(page.load());
    reload();
    if let Ok(timer) = set_interval_with_handle(reload, REFRESH) {
        on_cleanup(move || timer.clear());
    }
    let shown = Memo::new(move |_| match (page.failure.get(), &*page.servers.read()) {
        (Some(error @ ApiError::Refused(_)), _) => Shown::Refused(error.text()),
        (_, Some(servers)) if servers.is_standing_in => Shown::StandingIn,
        (_, Some(servers)) if servers.second.is_some() => Shown::Pair,
        (_, Some(_)) => Shown::Alone,
        (Some(error), None) => Shown::Failure(error.text()),
        (None, None) => Shown::Loading,
    });
    let is_outdated = Memo::new(move |_| {
        matches!(*page.failure.read(), Some(ApiError::Unreachable)) && page.servers.read().is_some()
    });
    let content = move || match shown.get() {
        Shown::Loading => view! { <p class="empty">"Wird geladen …"</p> }.into_any(),
        Shown::Refused(text) => view! { <Locked text /> }.into_any(),
        Shown::Failure(text) => view! {
            <div class="alert" role="alert">
                <p>{text}</p>
                <button class="button" on:click=move |_| reload()>"Noch einmal versuchen"</button>
            </div>
        }
        .into_any(),
        Shown::Alone => view! { <Alone page /> }.into_any(),
        Shown::Pair => view! { <Pair page /> }.into_any(),
        Shown::StandingIn => view! { <StandingIn page /> }.into_any(),
    };
    view! {
        <Show when=move || is_outdated.get()>
            <p role="status" class="problem">
                "Der Server antwortet gerade nicht. Die Seite zeigt den letzten bekannten Stand."
            </p>
        </Show>
        {content}
    }
}

/// Es gibt nur einen Hauptserver.
#[component]
fn Alone(page: Page) -> impl IntoView {
    let state = app_state();
    let form = page.form;
    let suggested = use_session().server.get_untracked();
    let own_address = Memo::new(move |_| form.own_address.get().unwrap_or(suggested.clone()));
    let connect = move |event: ev::SubmitEvent| {
        event.prevent_default();
        let (own, address) = (own_address.get_untracked(), form.address.get_untracked());
        let code = form.code.get_untracked();
        for (value, id, text) in [
            (
                &address,
                ADDRESS,
                "Bitte trag die Adresse des neuen Servers ein.",
            ),
            (
                &code,
                CODE,
                "Bitte trag den Einmalcode aus dem Protokoll ein.",
            ),
            (
                &own,
                OWN_ADDRESS,
                "Bitte trag die Adresse dieses Servers ein.",
            ),
        ] {
            if value.trim().is_empty() {
                page.problem.set(Some(text.to_owned()));
                focus(id);
                return;
            }
        }
        let step =
            async move { main_servers::connect(own.trim(), address.trim(), code.trim()).await };
        page.run(step, move |()| {
            form.address.set(String::new());
            form.code.set(String::new());
            state.notify("Server 2 ist verbunden. Er bekommt jetzt eine Kopie von allem.");
        });
    };
    let reconnect = move |event: ev::SubmitEvent| {
        event.prevent_default();
        let address = form.former_address.get_untracked();
        if address.trim().is_empty() {
            let text = "Bitte trag die Adresse von Server 2 ein.";
            page.problem.set(Some(text.to_owned()));
            focus(FORMER_ADDRESS);
            return;
        }
        let step = async move { main_servers::reconnect(address.trim()).await };
        page.run(step, move |()| {
            form.former_address.set(String::new());
            state.notify("Server 2 ist wieder da.");
        });
    };
    let no_error = Signal::stored(None::<String>);
    let requests = Memo::new(move |_| {
        let servers = page.servers.read();
        servers
            .as_ref()
            .map(|servers| servers.requests.clone())
            .unwrap_or_default()
    });
    // Was zu einer Anfrage gehört, steht bei ihr.
    let problem = move || page.problem.get().filter(|_| page.request.read().is_none());
    // Gilt sie nicht mehr, verschwindet sie. Der Grund bleibt trotzdem stehen.
    let request_gone = move || {
        let id = page.request.get()?;
        let is_open = requests.read().iter().any(|request| request.id == id);
        page.problem.get().filter(|_| !is_open)
    };
    view! {
        <section class="account-section login-service">
            <p>
                "Es gibt nur diesen einen Server. Mit einem zweiten geht die Arbeit weiter, wenn "
                "dieser ausfällt: Der zweite hält immer eine Kopie von allem und springt nach etwa "
                "10 Sekunden ein."
            </p>
        </section>
        <section class="account-section login-service">
            <h2>"Zweiten Server verbinden"</h2>
            <For each=move || requests.get() key=|request| request.id.clone() let:request>
                <RequestCard page request />
            </For>
            <p role="alert" class="problem">{request_gone}</p>
            <ol>
                <li>"Starte einen neuen, leeren Server mit einer eigenen Adresse und HTTPS."</li>
                <li>
                    "Öffne seine Adresse im Browser und wähl dort „Als zweiten Server verwenden“."
                </li>
                <li>"Danach erscheint hier seine Anfrage, und du bestätigst sie."</li>
            </ol>
            <details>
                <summary>"Lieber alles hier eintragen?"</summary>
                <p>
                    "Das geht auch. Richte den neuen Server dafür nicht ein. Den Einmalcode findest "
                    "du in seinem Protokoll."
                </p>
                <form novalidate on:submit=connect>
                    <Field id=ADDRESS label="Adresse des neuen Servers" error=no_error>
                        <input
                            id=ADDRESS
                            type="url"
                            placeholder="https://s2.example.com"
                            autocomplete="off"
                            autocapitalize="none"
                            bind:value=form.address
                        />
                    </Field>
                    <Field id=CODE label="Einmalcode aus seinem Protokoll" error=no_error>
                        <input
                            id=CODE
                            autocomplete="off"
                            autocapitalize="characters"
                            spellcheck="false"
                            bind:value=form.code
                        />
                    </Field>
                    <Field
                        id=OWN_ADDRESS
                        label="Adresse dieses Servers, unter der ihn der neue erreicht"
                        error=no_error
                    >
                        <input
                            id=OWN_ADDRESS
                            type="url"
                            autocomplete="off"
                            autocapitalize="none"
                            prop:value=own_address
                            on:input=move |event| form.own_address.set(Some(event_target_value(&event)))
                        />
                    </Field>
                    <p role="alert" class="problem">{problem}</p>
                    <div>
                        <button type="submit" class="button primary" disabled=page.sending>
                            {move || if page.sending.get() { "Wird verbunden …" } else { "Verbinden" }}
                        </button>
                    </div>
                </form>
            </details>
            <details>
                <summary>"Nach einem Backup fehlt Server 2 hier?"</summary>
                <p>
                    "Das passiert, wenn das Backup aus der Zeit vor dem Verbinden stammt. Verbinde "
                    "dann keinen neuen Server, sondern such den bisherigen. Einen Einmalcode "
                    "brauchst du dafür nicht."
                </p>
                <form novalidate on:submit=reconnect>
                    <Field id=FORMER_ADDRESS label="Adresse von Server 2" error=no_error>
                        <input
                            id=FORMER_ADDRESS
                            type="url"
                            autocomplete="off"
                            autocapitalize="none"
                            bind:value=form.former_address
                        />
                    </Field>
                    <div>
                        <button type="submit" class="button" disabled=page.sending>
                            "Server 2 wiederfinden"
                        </button>
                    </div>
                </form>
            </details>
        </section>
    }
}

/// Ein neuer Server möchte Server 2 werden.
#[component]
fn RequestCard(page: Page, request: Request) -> impl IntoView {
    let state = app_state();
    let Request {
        id,
        address,
        first_address,
    } = request;
    let field = format!("request-{id}");
    let number = RwSignal::new(String::new());
    let problem = {
        let id = id.clone();
        move || {
            let is_own = page.request.read().as_ref() == Some(&id);
            page.problem.get().filter(|_| is_own)
        }
    };
    let accept = {
        let (id, field) = (id.clone(), field.clone());
        move |event: ev::SubmitEvent| {
            event.prevent_default();
            let typed = number.get_untracked();
            if typed.trim().is_empty() {
                let text = "Bitte tipp die Zahl ab, die der neue Server zeigt.";
                page.problem.set(Some(text.to_owned()));
                page.request.set(Some(id.clone()));
                focus(&field);
                return;
            }
            let request = id.clone();
            let step = async move { main_servers::accept(&request, &typed).await };
            page.run(step, move |()| {
                state.notify("Server 2 ist verbunden. Er bekommt jetzt eine Kopie von allem.");
            });
            page.request.set(Some(id.clone()));
        }
    };
    let decline = move |_| {
        let request = id.clone();
        let step = async move { main_servers::decline(&request).await };
        page.run(step, move |()| state.notify("Die Anfrage ist abgelehnt."));
        page.request.set(Some(id.clone()));
    };
    view! {
        <form class="join-request" novalidate on:submit=accept>
            <h3>"Ein neuer Server möchte Server 2 werden"</h3>
            <dl class="settings-list">
                <dt>"Neuer Server"</dt>
                <dd>{address}</dd>
                <dt>"Dieser Server"</dt>
                <dd>{first_address}</dd>
            </dl>
            <p>
                "Bestätige nur, wenn du das gerade selbst eingerichtet hast. Er bekommt eine Kopie "
                "von allem, auch von den Konten."
            </p>
            <div class="field">
                <label for=field.clone()>"Zahl, die der neue Server zeigt"</label>
                <input
                    id=field
                    inputmode="numeric"
                    autocomplete="off"
                    placeholder="000 000"
                    bind:value=number
                />
            </div>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" disabled=page.sending on:click=decline>
                    "Ablehnen"
                </button>
                <button type="submit" class="button primary" disabled=page.sending>
                    {move || if page.sending.get() { "Einen Moment …" } else { "Bestätigen" }}
                </button>
            </div>
        </form>
    }
}

/// Wie es um die Kopie steht, in einem Satz.
fn copy_text(second: &Second) -> String {
    if second.is_complete {
        return "Vollständig".to_owned();
    }
    let changes = match second.missing_changes {
        None => return "Nicht bekannt, bis sich Server 2 meldet".to_owned(),
        Some(0) => None,
        Some(number) => Some(count(number.into(), "Änderung", "Änderungen")),
    };
    let files =
        (second.missing_files > 0).then(|| count(second.missing_files.into(), "Datei", "Dateien"));
    let missing: Vec<_> = changes.into_iter().chain(files).collect();
    if missing.is_empty() {
        "Wird verglichen".to_owned()
    } else if missing.len() == 1 && missing[0].starts_with("1 ") {
        format!("Es fehlt noch {}", missing[0])
    } else {
        format!("Es fehlen noch {}", missing.join(" und "))
    }
}

/// Warum die Rollen gerade nicht getauscht werden können.
fn swap_obstacle(second: &Second) -> Option<&'static str> {
    if !second.is_connected {
        Some("Tauschen geht erst, wenn beide Server verbunden sind.")
    } else if second.returning_files > 0 {
        Some("Tauschen geht erst, wenn Server 1 alle Dateien von Server 2 zurück hat.")
    } else if !second.is_complete {
        Some("Tauschen geht erst, wenn die Kopie auf Server 2 vollständig ist.")
    } else {
        None
    }
}

#[component]
fn Pair(page: Page) -> impl IntoView {
    // Je Angabe ein eigener Zwischenwert. Sonst verlöre alle paar Sekunden ein Knopf
    // den Tastaturfokus.
    let first = Memo::new(move |_| page.servers.read().as_ref()?.first.clone());
    let second = Memo::new(move |_| {
        let servers = page.servers.read();
        let second = servers.as_ref().and_then(|servers| servers.second.clone());
        second.unwrap_or_default()
    });
    let address = Memo::new(move |_| second.read().address.clone());
    let copy = Memo::new(move |_| copy_text(&second.read()));
    let link = Memo::new(move |_| match &*second.read() {
        Second {
            is_connected: true, ..
        } => "Verbunden",
        Second { problem: None, .. } => "Wird verbunden",
        Second { .. } => "Getrennt, Server 1 versucht es weiter",
    });
    let problem = Memo::new(move |_| {
        let second = second.read();
        let problem = second.problem.as_ref()?;
        Some(format!("{}.", problem.trim_end_matches('.')))
    });
    let returning = Memo::new(move |_| {
        let number = second.read().returning_files;
        (number > 0).then(|| {
            let files = count(number.into(), "Datei", "Dateien");
            format!("Server 1 holt sich gerade {files} von Server 2 zurück.")
        })
    });
    let obstacle = Memo::new(move |_| swap_obstacle(&second.read()));
    view! {
        <section class="account-section login-service">
            <h2>"Server 1"</h2>
            <dl class="settings-list">
                <dt>"Adresse"</dt>
                <dd>{first}</dd>
                <dt>"Aufgabe"</dt>
                <dd>"Speichert alles endgültig"</dd>
            </dl>
        </section>
        <section class="account-section login-service">
            <h2>"Server 2"</h2>
            <dl class="settings-list">
                <dt>"Adresse"</dt>
                <dd>{address}</dd>
                <dt>"Aufgabe"</dt>
                <dd>"Hält eine Kopie und springt ein, wenn Server 1 ausfällt"</dd>
                <dt>"Verbindung"</dt>
                <dd>{link}</dd>
                <dt>"Kopie"</dt>
                <dd>{copy}</dd>
            </dl>
            <p class="problem">{problem}</p>
            {move || returning.get().map(|text| view! { <p>{text}</p> })}
        </section>
        <section class="account-section login-service">
            <h2>"Rollen tauschen"</h2>
            <p>"Zum Beispiel vor einem Umzug oder längeren Arbeiten an Server 1."</p>
            {move || obstacle.get().map(|text| view! { <p class="soft">{text}</p> })}
            <div>
                <button
                    class="button"
                    disabled=move || obstacle.get().is_some() || page.sending.get()
                    on:click=move |_| page.ask(Step::Swap)
                >
                    "Rollen tauschen"
                </button>
            </div>
        </section>
        <section class="account-section login-service">
            <h2>"Server 2 trennen"</h2>
            <p>"Danach gibt es wieder nur Server 1, und bei einem Ausfall springt niemand ein."</p>
            <div>
                <button
                    class="button"
                    disabled=page.sending
                    on:click=move |_| page.ask(Step::Remove)
                >
                    "Server 2 trennen"
                </button>
            </div>
        </section>
        <section class="account-section login-service">
            <h2>"Wenn Server 1 für immer verloren ist"</h2>
            <p>
                "Diese Seite wechselt dann meist von selbst zu Server 2. Wenn nicht, öffne sie "
                "unter seiner Adresse. Dort kannst du ihn zu Server 1 machen."
            </p>
        </section>
    }
}

#[component]
fn StandingIn(page: Page) -> impl IntoView {
    let addresses = Memo::new(move |_| {
        let servers = page.servers.get().unwrap_or_default();
        let second = servers.second.map(|second| second.address);
        (servers.first, second)
    });
    view! {
        <section class="account-section login-service">
            <p class="badge">"Server 1 ist nicht erreichbar"</p>
            <dl class="settings-list">
                <dt>"Server 1"</dt>
                <dd>{move || addresses.get().0}</dd>
                <dt>"Server 2, springt gerade ein"</dt>
                <dd>{move || addresses.get().1}</dd>
            </dl>
            <p>
                "Meistens musst du nichts tun: Sobald Server 1 wieder läuft, bekommt er alles "
                "Neue von Server 2 und übernimmt von selbst wieder. Bis dahin ist Neues nur "
                "vorläufig gespeichert."
            </p>
        </section>
        <section class="account-section login-service">
            <h2>"Server 1 kommt nicht mehr zurück?"</h2>
            <p>
                "Nur wenn er dauerhaft verloren ist, etwa weil der Rechner kaputt ist, mach Server "
                "2 zum neuen Server 1."
            </p>
            <div>
                <button
                    class="button danger"
                    disabled=page.sending
                    on:click=move |_| page.ask(Step::Promote)
                >
                    "Server 2 zu Server 1 machen"
                </button>
            </div>
        </section>
    }
}

#[component]
fn SwapDialog(page: Page) -> impl IntoView {
    let state = app_state();
    let swap = move |_| {
        page.run(main_servers::swap(), move |()| {
            state.notify("Die Rollen sind getauscht.");
        });
    };
    view! {
        <DialogFrame title="Rollen tauschen?" on_close=move |()| page.dialog.set(None)>
            <p>
                "Server 2 wird Server 1 und umgekehrt. Dabei geht nichts verloren. Es dauert "
                "einige Sekunden, in denen alle kurz offline weiterarbeiten."
            </p>
            <DialogActions page label="Tauschen" is_ready=Signal::stored(true) on_confirm=swap />
        </DialogFrame>
    }
}

#[component]
fn RemoveDialog(page: Page) -> impl IntoView {
    let state = app_state();
    let remove = move |_| {
        page.run(main_servers::remove(), move |was_told| {
            state.notify(if was_told {
                "Server 2 ist getrennt."
            } else {
                "Server 2 ist getrennt. Er weiß es noch nicht, schalte ihn am besten ab."
            });
        });
    };
    view! {
        <DialogFrame title="Server 2 trennen?" on_close=move |()| page.dialog.set(None)>
            <p>
                "Er nimmt danach nichts mehr an und lässt sich nicht einfach wieder verbinden. "
                "Seine Kopie bleibt auf ihm liegen. Lösch sie dort selbst, wenn du sie nicht mehr "
                "brauchst."
            </p>
            <DialogActions page label="Trennen" is_ready=Signal::stored(true) on_confirm=remove />
        </DialogFrame>
    }
}

#[component]
fn PromoteDialog(page: Page) -> impl IntoView {
    let state = app_state();
    let is_sure = RwSignal::new(false);
    let promote = move |_| {
        page.run(main_servers::promote(), move |()| {
            state.notify("Dieser Server ist jetzt Server 1.");
        });
    };
    view! {
        <DialogFrame title="Server 2 zu Server 1 machen?" on_close=move |()| page.dialog.set(None)>
            <p>
                <b>"Ist Server 1 nur vorübergehend aus, brich hier ab."</b>
                " Er übernimmt sonst von selbst wieder, sobald er läuft."
            </p>
            <p>
                "Danach gilt nur noch, was dieser Server bestätigt. Was nur auf Server 1 lag und "
                "auf keinem Gerät mehr ist, fehlt, solange er weg ist. Kommt er doch zurück, wird "
                "er Server 2 und bringt es mit."
            </p>
            <label class="check">
                <input type="checkbox" bind:checked=is_sure />
                <span>"Server 1 ist dauerhaft verloren"</span>
            </label>
            <DialogActions
                page
                label="Zu Server 1 machen"
                is_ready=is_sure
                on_confirm=promote
            />
        </DialogFrame>
    }
}

#[component]
fn DialogActions(
    page: Page,
    label: &'static str,
    #[prop(into)] is_ready: Signal<bool>,
    on_confirm: impl Fn(ev::MouseEvent) + 'static,
) -> impl IntoView {
    view! {
        <p role="alert" class="problem">{page.problem}</p>
        <div class="actions">
            <button type="button" class="button" on:click=move |_| page.dialog.set(None)>
                "Abbrechen"
            </button>
            <button
                type="button"
                class="button danger"
                disabled=move || page.sending.get() || !is_ready.get()
                on:click=on_confirm
            >
                {move || if page.sending.get() { "Einen Moment …" } else { label }}
            </button>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn second() -> Second {
        Second {
            address: "https://s2.example.com".to_owned(),
            is_connected: true,
            is_complete: true,
            missing_changes: Some(0),
            ..Second::default()
        }
    }

    #[test]
    fn copy_says_what_is_missing() {
        assert_eq!(copy_text(&second()), "Vollständig");
        for (changes, files, expected) in [
            (None, 3, "Nicht bekannt, bis sich Server 2 meldet"),
            (Some(0), 0, "Wird verglichen"),
            (Some(1), 0, "Es fehlt noch 1 Änderung"),
            (Some(12), 0, "Es fehlen noch 12 Änderungen"),
            (Some(0), 1, "Es fehlt noch 1 Datei"),
            (Some(1), 1, "Es fehlen noch 1 Änderung und 1 Datei"),
            (Some(2), 5, "Es fehlen noch 2 Änderungen und 5 Dateien"),
        ] {
            let second = Second {
                is_complete: false,
                missing_changes: changes,
                missing_files: files,
                ..second()
            };
            assert_eq!(copy_text(&second), expected);
        }
    }

    #[test]
    fn page_works_while_the_sync_does_not() {
        for connection in [
            Connection::Online,
            Connection::Connecting,
            Connection::Offline,
            Connection::OtherServer,
            Connection::Failing,
        ] {
            assert_eq!(obstacle(connection), None);
        }
        assert!(obstacle(Connection::NoServer).is_some());
        assert!(obstacle(Connection::Expired).is_some());
    }

    #[test]
    fn swapping_needs_a_connected_and_complete_copy() {
        assert_eq!(swap_obstacle(&second()), None);
        let offline = Second {
            is_connected: false,
            ..second()
        };
        assert!(swap_obstacle(&offline).unwrap().contains("verbunden"));
        let incomplete = Second {
            is_complete: false,
            ..second()
        };
        assert!(swap_obstacle(&incomplete).unwrap().contains("vollständig"));
        // Die Kopie ist fertig, aber Server 1 fehlt selbst noch etwas.
        let returning = Second {
            returning_files: 1,
            ..second()
        };
        assert!(swap_obstacle(&returning).unwrap().contains("zurück"));
    }
}
