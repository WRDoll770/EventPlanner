//! Was vor der eigentlichen App kommt: Ersteinrichtung und Anmeldung.

use ep_web_store::is_desktop_app;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::{self, ApiError, ServerInfo},
    app::App,
    browser::go_to,
    form::{Field, NewPassword, NewPasswordFields, focus},
    route::Route,
    session::{self, Account, Connection, Session, use_session},
    state::app_state,
    theme::ThemeChoice,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Checking,
    SetUp(ServerInfo),
    SignIn(ServerInfo),
    /// Angemeldet mit einem temporären Passwort. Vorher geht nichts anderes.
    ReplacePassword(Account),
    Unreachable,
    /// Direkt nach der Ersteinrichtung.
    OfferLoginService,
    /// `None` heißt, dass es hier keinen Server gibt.
    Open(Option<Account>),
}

/// Entscheidet, ob sich erst jemand anmelden muss.
#[component]
pub fn Access() -> impl IntoView {
    // Wer hier schon angemeldet war, kann sofort und auch ohne Netz arbeiten. Ob
    // die Sitzung noch gilt, klärt sich danach.
    let step = RwSignal::new(match session::remembered() {
        Some(account) => Step::Open(Some(account)),
        None => Step::Checking,
    });
    // Damit die Person das temporäre Passwort nicht gleich noch einmal eintippt.
    let typed = RwSignal::new(String::new());
    let check = move || {
        step.set(Step::Checking);
        spawn_local(async move { step.set(next_step().await) });
    };
    if step.get_untracked() == Step::Checking {
        check();
    }
    move || match step.get() {
        Step::Checking => view! {
            <main class="gate"><p class="empty">"Wird geladen …"</p></main>
        }
        .into_any(),
        Step::SetUp(info) => view! { <SetUp info step /> }.into_any(),
        Step::SignIn(info) => view! { <SignIn info step password=typed /> }.into_any(),
        Step::ReplacePassword(account) => {
            view! { <ReplacePassword account step typed /> }.into_any()
        }
        Step::Unreachable => {
            document().set_title("Server nicht erreichbar, Event Planner");
            view! {
                <Gate title="Der Server ist nicht erreichbar">
                    <p>
                        "In diesem Browser ist niemand angemeldet. Dafür braucht es einmal eine "
                        "Verbindung zum Server, danach geht es auch offline."
                    </p>
                    <button class="button primary" on:click=move |_| check()>
                        "Noch einmal versuchen"
                    </button>
                </Gate>
            }
            .into_any()
        }
        Step::OfferLoginService => {
            document().set_title("Server eingerichtet, Event Planner");
            let go_on = move || spawn_local(async move { step.set(next_step().await) });
            let set_up_now = move |_| {
                go_to(Route::LoginService);
                go_on();
            };
            view! {
                <Gate title="Der Server ist eingerichtet">
                    <p>
                        "Hat dein Team Konten in Keycloak? Dann können sich alle damit anmelden. "
                        "Sonst legst du die Konten unter „Personen“ selbst an."
                    </p>
                    <button class="button primary" on:click=set_up_now>"Keycloak einrichten"</button>
                    <button class="button" on:click=move |_| go_on()>"Später"</button>
                    <p class="hint">"Du findest die Einrichtung jederzeit unter „Personen“."</p>
                </Gate>
            }
            .into_any()
        }
        Step::Open(account) => {
            typed.set(String::new());
            provide_context(Session::start(account));
            view! { <App /> }.into_any()
        }
    }
}

async fn next_step() -> Step {
    // Die Desktop-App hat noch keinen Server, und ihre eigene Adresse ist keiner.
    if is_desktop_app() {
        return Step::Open(None);
    }
    match api::session().await {
        Ok(info) if info.needs_new_password => Step::ReplacePassword(info.account),
        Ok(info) => {
            session::remember(&info.account, info.is_admin);
            Step::Open(Some(info.account))
        }
        Err(ApiError::NoServer) => {
            session::remember_no_server();
            Step::Open(None)
        }
        Err(ApiError::NotSignedIn) => match api::server_info().await {
            Ok(info) if info.is_set_up => Step::SignIn(info),
            Ok(info) => Step::SetUp(info),
            Err(_) => Step::Unreachable,
        },
        // Ohne Netz startet auch eine Website, zu der nie ein Server gehörte.
        Err(_) if session::has_no_server() => Step::Open(None),
        Err(_) => Step::Unreachable,
    }
}

#[component]
fn Gate(title: &'static str, children: Children) -> impl IntoView {
    view! {
        <main class="gate">
            <p class="brand">"Event Planner"</p>
            <h1>{title}</h1>
            {children()}
            <ThemeChoice />
        </main>
    }
}

const CODE: &str = "setup-code";
const NAME: &str = "login-name";
const PASSWORD: &str = "login-password";

#[component]
fn SignIn(info: ServerInfo, step: RwSignal<Step>, password: RwSignal<String>) -> impl IntoView {
    document().set_title("Anmelden, Event Planner");
    let name = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = api::sign_in(&name.get_untracked(), &password.get_untracked()).await;
            sending.set(false);
            match result {
                Ok(()) => step.set(next_step().await),
                Err(error) => {
                    problem.set(Some(error.text()));
                    focus(PASSWORD);
                }
            }
        });
    };
    view! {
        <Gate title="Anmelden">
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=no_error>
                    <input id=NAME autocomplete="username" autocapitalize="none" bind:value=name />
                </Field>
                <Field id=PASSWORD label="Passwort" error=no_error>
                    <input id=PASSWORD type="password" autocomplete="current-password" bind:value=password />
                </Field>
                <p role="alert" class="problem">{problem}</p>
                <button type="submit" class="button primary" disabled=sending>"Anmelden"</button>
            </form>
            {info
                .has_oidc
                .then(|| {
                    view! {
                        <a class="button" href=api::OIDC_LOGIN>"Mit dem Konto deines Teams anmelden"</a>
                    }
                })}
            <p class="hint">"Passwort vergessen? Ein Admin kann ein neues setzen."</p>
        </Gate>
    }
}

/// Ersetzt das temporäre Passwort durch ein eigenes.
#[component]
fn ReplacePassword(
    account: Account,
    step: RwSignal<Step>,
    typed: RwSignal<String>,
) -> impl IntoView {
    document().set_title("Eigenes Passwort setzen, Event Planner");
    // Nach dem Neuladen der Seite ist es nicht mehr bekannt.
    let must_type = typed.read_untracked().is_empty();
    let new_password = NewPassword::default();
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let Some(password) = new_password.check() else {
            return;
        };
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let result = api::change_password(&typed.get_untracked(), &password).await;
            sending.set(false);
            match result {
                Ok(()) => step.set(next_step().await),
                Err(error) => problem.set(Some(error.text())),
            }
        });
    };
    let sign_out = move |_| {
        spawn_local(async move {
            match api::sign_out().await {
                Ok(()) => {
                    typed.set(String::new());
                    step.set(next_step().await);
                }
                Err(error) => problem.set(Some(error.text())),
            }
        });
    };
    view! {
        <Gate title="Eigenes Passwort setzen">
            <p>
                "Hallo " <b>{account.name}</b>
                ", dein Passwort ist nur temporär. Wähl jetzt ein eigenes, das nur du kennst. "
                "Danach geht es weiter."
            </p>
            <form novalidate on:submit=on_submit>
                {must_type
                    .then(|| {
                        view! {
                            <Field id=PASSWORD label="Temporäres Passwort" error=no_error>
                                <input id=PASSWORD type="password" autocomplete="current-password" bind:value=typed />
                            </Field>
                        }
                    })}
                <NewPasswordFields input=new_password />
                <p role="alert" class="problem">{problem}</p>
                <button type="submit" class="button primary" disabled=sending>
                    "Speichern und weiter"
                </button>
            </form>
            <button class="button" on:click=sign_out>"Abmelden"</button>
        </Gate>
    }
}

/// Legt den einen lokalen Admin an und meldet ihn gleich an.
#[component]
fn SetUp(info: ServerInfo, step: RwSignal<Step>) -> impl IntoView {
    document().set_title("Server einrichten, Event Planner");
    let code = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let new_password = NewPassword::default();
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let Some(password) = new_password.check() else {
            return;
        };
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let (code, name) = (code.get_untracked(), name.get_untracked());
            let result = api::set_up(code.trim(), &name, &password).await;
            sending.set(false);
            if let Err(error) = result {
                problem.set(Some(error.text()));
                return;
            }
            step.set(match api::sign_in(&name, &password).await {
                // Beim nächsten Öffnen der Seite kommt die Frage nicht noch einmal.
                Ok(()) if !info.has_oidc => Step::OfferLoginService,
                Ok(()) => next_step().await,
                // Der Admin ist angelegt, nur das Anmelden fehlt noch.
                Err(_) => Step::SignIn(ServerInfo {
                    is_set_up: true,
                    ..info
                }),
            });
        });
    };
    view! {
        <Gate title="Server einrichten">
            <p>
                "Hier entsteht das Konto des lokalen Admins. Das geht nur einmal. Den Einmalcode "
                "findest du im Protokoll des Servers."
            </p>
            <form novalidate on:submit=on_submit>
                <Field id=CODE label="Einmalcode" error=no_error>
                    <input id=CODE autocomplete="off" autocapitalize="characters" spellcheck="false" bind:value=code />
                </Field>
                <Field id=NAME label="Name" error=no_error>
                    <input id=NAME autocomplete="username" autocapitalize="none" bind:value=name />
                </Field>
                <NewPasswordFields input=new_password />
                <p role="alert" class="problem">{problem}</p>
                <button type="submit" class="button primary" disabled=sending>"Einrichten"</button>
            </form>
        </Gate>
    }
}

/// Steht statt einer Seite, die gerade nicht geht.
#[component]
pub fn Locked(#[prop(into)] text: String) -> impl IntoView {
    view! {
        <div class="empty">
            <h2>"Gerade gesperrt"</h2>
            <p>{text}</p>
        </div>
    }
}

/// Steht über der Seite, wenn beim Abgleich jemand etwas tun muss. Die Arbeit
/// geht weiter, denn alles liegt auch in diesem Browser.
#[component]
pub fn ConnectionHint() -> impl IntoView {
    let session = use_session();
    let state = app_state();
    let sign_in_again = move |_| {
        session::forget();
        let _ = window().location().reload();
    };
    let trust = move |_| {
        spawn_local(async move {
            match state.trust_new_server().await {
                Ok(()) => session.connection.set(Connection::Connecting),
                Err(error) => state.alert.set(Some(error.to_string())),
            }
        });
    };
    move || {
        match session.connection.get() {
        Connection::Expired => Some(
            view! {
                <div class="alert" role="alert">
                    <p>
                        "Du bist nicht mehr angemeldet. Deine Einträge bleiben in diesem Browser, "
                        "bis du dich wieder anmeldest."
                    </p>
                    <button class="button" on:click=sign_in_again>"Neu anmelden"</button>
                </div>
            }
            .into_any(),
        ),
        Connection::OtherServer => Some(
            view! {
                <div class="alert" role="alert">
                    <p>
                        "Unter dieser Adresse antwortet ein anderer Server als bisher, darum ruht der "
                        "Abgleich. Frag einen Admin, ob der Server neu aufgesetzt wurde."
                    </p>
                    <button class="button" on:click=trust>"Neuem Server vertrauen"</button>
                </div>
            }
            .into_any(),
        ),
        Connection::Failing => session.problem.get().map(|problem| {
            view! {
                <div class="alert" role="alert">
                    <p>{format!("Der Abgleich klappt gerade nicht. {problem}")}</p>
                </div>
            }
            .into_any()
        }),
        _ => None,
    }
    }
}
