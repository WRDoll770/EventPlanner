//! Was vor der eigentlichen App kommt: Ersteinrichtung und Anmeldung, in der
//! Desktop-App auch die Wahl des Servers.

use ep_version::Version;
use ep_web_store::{
    app::{self as desktop_app, Place},
    is_desktop_app, read_codes,
};
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{
    api::{self, ApiError, ServerInfo},
    app::App,
    browser::{go_to, keeps_sign_in},
    form::{Field, NewPassword, NewPasswordFields, described, focus},
    join_page::JoinAsSecond,
    route::Route,
    session::{self, Account, Connection, Session, use_session},
    state::{AppState, app_state},
    theme::ThemeChoice,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum Step {
    Checking,
    /// Mit einem Server oder ohne? Das fragt nur die Desktop-App.
    Choose,
    SetUp(ServerInfo),
    /// Dieser neue Server soll der zweite zu einem vorhandenen werden.
    JoinAsSecond(ServerInfo),
    SignIn(ServerInfo),
    /// Die Desktop-App wartet, bis sich die Person im Browser angemeldet hat.
    SignInWithBrowser(ServerInfo),
    /// Eine Anmeldung ginge hier sofort wieder verloren. Der Titel sagt, was die
    /// Person vorhatte.
    NeedsHttps(&'static str),
    /// Angemeldet mit einem temporären Passwort. Vorher geht nichts anderes.
    ReplacePassword(Account),
    Unreachable,
    /// Direkt nach der Ersteinrichtung.
    OfferLoginService,
    /// `None` heißt, dass es hier keinen Server gibt.
    Open(Option<Account>),
}

/// Öffnet die Wahl des Servers.
#[derive(Clone, Copy)]
pub struct ChooseServer(pub Callback<()>);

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
    // Den Zustand der App gibt es, solange die Seite offen ist. In der Desktop-App lässt
    // sie sich verlassen, während noch etwas speichert oder lädt. Griffe das danach auf
    // einen abgebauten Zustand zu, bräche die ganze Oberfläche ab.
    let lasting = Owner::current().expect("jede Komponente hat einen Besitzer");
    provide_context(ChooseServer(Callback::new(move |()| {
        step.set(Step::Choose)
    })));
    move || match step.get() {
        Step::Checking => view! {
            <main class="gate"><p class="empty">"Wird geladen …"</p></main>
        }
        .into_any(),
        Step::Choose => view! { <Choose step /> }.into_any(),
        Step::SetUp(info) => view! { <SetUp info step /> }.into_any(),
        Step::JoinAsSecond(info) => {
            let on_back = move |()| step.set(Step::SetUp(info));
            view! { <JoinAsSecond on_back on_done=move |()| check() /> }.into_any()
        }
        Step::NeedsHttps(title) => view! { <NeedsHttps title /> }.into_any(),
        Step::SignIn(info) => view! { <SignIn info step password=typed /> }.into_any(),
        Step::SignInWithBrowser(info) => view! { <SignInWithBrowser info step /> }.into_any(),
        Step::ReplacePassword(account) => {
            view! { <ReplacePassword account step typed /> }.into_any()
        }
        Step::Unreachable => {
            document().set_title("Server nicht erreichbar, Event Planner");
            view! {
                <Gate title="Der Server ist nicht erreichbar">
                    <p>
                        {if is_desktop_app() { "Auf diesem Rechner" } else { "In diesem Browser" }}
                        " ist niemand angemeldet. Dafür braucht es einmal eine Verbindung zum "
                        "Server, danach geht es auch offline."
                    </p>
                    <button class="button primary" on:click=move |_| check()>
                        "Noch einmal versuchen"
                    </button>
                    <ServerLine step />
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
            let (session, state) = lasting.with(|| {
                let session = Session::start(account);
                (session, AppState::start(session))
            });
            provide_context(session);
            provide_context(state);
            view! { <App /> }.into_any()
        }
    }
}

async fn next_step() -> Step {
    if is_desktop_app()
        && let Some(step) = desktop_step().await
    {
        return step;
    }
    match api::session().await {
        Ok(info) if info.needs_new_password => Step::ReplacePassword(info.account),
        Ok(info) => {
            session::remember(
                &info.account,
                info.is_admin,
                info.permissions,
                &info.projects,
            );
            Step::Open(Some(info.account))
        }
        Err(ApiError::NoServer) => {
            session::remember_no_server();
            Step::Open(None)
        }
        Err(ApiError::NotSignedIn) => match api::server_info().await {
            // Vor dem Formular, damit niemand sein Passwort unverschlüsselt sendet.
            Ok(info) if !keeps_sign_in() => Step::NeedsHttps(if info.is_set_up {
                "Anmelden"
            } else {
                "Server einrichten"
            }),
            Ok(info) if info.is_set_up => Step::SignIn(info),
            Ok(info) => Step::SetUp(info),
            Err(_) => Step::Unreachable,
        },
        // Ohne Netz startet auch eine Website, zu der nie ein Server gehörte.
        Err(_) if session::has_no_server() => Step::Open(None),
        Err(_) => Step::Unreachable,
    }
}

/// `None`, wenn erst der Server gefragt werden muss.
async fn desktop_step() -> Option<Step> {
    Some(match desktop_app::overview(0).await.map(|now| now.place) {
        Ok(Place::Undecided) => Step::Choose,
        Ok(Place::Local) => Step::Open(None),
        Ok(Place::SignedOut { .. }) => return None,
        Ok(Place::SignedIn {
            id,
            name,
            is_admin,
            permissions,
            projects,
            ..
        }) => {
            let account = Account {
                id: id.parse().ok()?,
                name,
            };
            session::remember(&account, is_admin, read_codes(&permissions), &projects);
            Step::Open(Some(account))
        }
        // Dann lassen sich auch die Daten nicht öffnen. Die Seite zeigt den Grund.
        Err(_) => Step::Open(None),
    })
}

const ADDRESS: &str = "server-address";

/// Die erste Frage in der Desktop-App. Später führt die Seitenleiste hierher.
#[component]
fn Choose(step: RwSignal<Step>) -> impl IntoView {
    document().set_title("Mit oder ohne Server, Event Planner");
    let address = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let choose = move |address: Option<String>| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let result = desktop_app::connect(address.as_deref()).await;
            sending.set(false);
            match result {
                Ok(()) => {
                    // Was bisher offen war, gibt es dort nicht.
                    go_to(Route::Projects);
                    step.set(next_step().await);
                }
                Err(error) => {
                    problem.set(Some(error.to_string()));
                    focus(ADDRESS);
                }
            }
        });
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        choose(Some(address.get_untracked()));
    };
    view! {
        <Gate title="Mit oder ohne Server arbeiten?">
            <p>"Du kannst das später ändern. Was auf diesem Rechner liegt, bleibt in jedem Fall."</p>
            <form novalidate on:submit=on_submit>
                <Field id=ADDRESS label="Adresse des Servers" error=problem>
                    <input id=ADDRESS type="url" autocomplete="url" placeholder="planer.example.com" {..described(ADDRESS, problem.into())} bind:value=address />
                </Field>
                <button type="submit" class="button primary" disabled=sending>"Mit Server verbinden"</button>
            </form>
            <p>
                "Ohne Server liegen deine Projekte nur auf diesem Rechner. Später wählst du aus, "
                "welche davon auf einen Server kommen."
            </p>
            <button type="button" class="button" disabled=sending on:click=move |_| choose(None)>
                "Ohne Server arbeiten"
            </button>
        </Gate>
    }
}

/// Zeigt in der Desktop-App den gewählten Server und lässt ihn ändern.
#[component]
fn ServerLine(step: RwSignal<Step>) -> impl IntoView {
    let server = RwSignal::new(String::new());
    is_desktop_app().then(|| {
        spawn_local(async move {
            let place = desktop_app::overview(0).await.map(|now| now.place);
            if let Ok(Place::SignedOut {
                server: address, ..
            }) = place
            {
                server.set(address);
            }
        });
        view! {
            <p class="hint">"Server: " {server}</p>
            <button type="button" class="button" on:click=move |_| step.set(Step::Choose)>
                "Anderer Server oder ohne Server"
            </button>
        }
    })
}

#[component]
pub fn Gate(title: &'static str, children: Children) -> impl IntoView {
    view! {
        <main class="gate">
            <p class="brand">"Event Planner"</p>
            <h1>{title}</h1>
            {children()}
            <ThemeChoice />
            // Auf der Website nicht: Sie kommt vom Server, und dessen Stand sollen nur
            // Angemeldete sehen.
            {is_desktop_app()
                .then(|| view! { <p class="hint">{format!("Version {}", Version::of_this_build())}</p> })}
        </main>
    }
}

/// Steht statt des Formulars, wenn die Seite ohne HTTPS geöffnet ist.
#[component]
fn NeedsHttps(title: &'static str) -> impl IntoView {
    document().set_title(&format!("{title}, Event Planner"));
    view! {
        <Gate title>
            <p>
                "Diese Seite ist ohne HTTPS geöffnet, also unverschlüsselt. Dein Passwort könnte "
                "jemand mitlesen, und der Browser merkt sich die Anmeldung nicht. Darum geht es "
                "hier nicht weiter."
            </p>
            <p>
                "Öffne die Seite mit " <b>"https://"</b> " am Anfang der Adresse. Klappt das nicht, "
                "muss die Person, die den Server betreut, erst HTTPS dafür einrichten."
            </p>
            <p class="hint">
                "Auf dem Rechner, auf dem der Server läuft, geht es auch ohne HTTPS, wenn in der "
                "Adresse „localhost“ steht."
            </p>
        </Gate>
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
            {(info.has_oidc && is_desktop_app())
                .then(|| {
                    view! {
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| step.set(Step::SignInWithBrowser(info))
                        >
                            "Mit dem Konto deines Teams anmelden"
                        </button>
                    }
                })}
            {(info.has_oidc && !is_desktop_app())
                .then(|| {
                    view! {
                        <a class="button" href=api::OIDC_LOGIN>"Mit dem Konto deines Teams anmelden"</a>
                    }
                })}
            <p class="hint">"Passwort vergessen? Ein Admin kann ein neues setzen."</p>
            <ServerLine step />
        </Gate>
    }
}

/// Meldet in der Desktop-App über den Browser des Systems an. Das eigene Fenster
/// zeigt nie eine fremde Seite.
#[component]
fn SignInWithBrowser(info: ServerInfo, step: RwSignal<Step>) -> impl IntoView {
    document().set_title("Im Browser anmelden, Event Planner");
    let problem = RwSignal::new(None::<String>);
    let open = move || {
        problem.set(None);
        spawn_local(async move {
            match desktop_app::sign_in_with_browser().await {
                Ok(true) => step.set(next_step().await),
                // Abgebrochen, oder ein neuer Versuch läuft schon.
                Ok(false) => {}
                // Vielleicht ist die Person schon wieder auf der vorigen Seite.
                Err(error) => drop(problem.try_set(Some(error.to_string()))),
            }
        });
    };
    let cancel = move |_| {
        spawn_local(async move {
            // Ohne Abbruch endet das Warten in der App nach zehn Minuten von selbst.
            let _ = desktop_app::cancel_browser_login().await;
            // Erst jetzt, sonst könnte der Abbruch einen neuen Versuch treffen.
            step.set(Step::SignIn(info));
        });
    };
    open();
    view! {
        <Gate title="Im Browser anmelden">
            <p>
                "Dein Browser öffnet sich. Melde dich dort mit dem Konto deines Teams an, danach "
                "geht es hier von selbst weiter."
            </p>
            <p role="alert" class="problem">{problem}</p>
            <button type="button" class="button" on:click=move |_| open()>
                "Browser noch einmal öffnen"
            </button>
            <button type="button" class="button" on:click=cancel>"Abbrechen"</button>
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
                // Beim nächsten Öffnen der Seite kommt die Frage nicht noch einmal. In der
                // Desktop-App geht die Einrichtung nicht.
                Ok(()) if !info.has_oidc && !is_desktop_app() => Step::OfferLoginService,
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
            // In der Desktop-App ist nicht bekannt, unter welcher Adresse der neue Server läuft.
            {(!is_desktop_app())
                .then(|| {
                    view! {
                        <h2>"Hast du schon einen Server?"</h2>
                        <p>
                            "Dann kann dieser hier der zweite werden. Er bekommt eine Kopie von allem "
                            "und springt ein, wenn der erste ausfällt."
                        </p>
                        <button
                            type="button"
                            class="button"
                            on:click=move |_| step.set(Step::JoinAsSecond(info))
                        >
                            "Als zweiten Server verwenden"
                        </button>
                    }
                })}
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

/// Steht unten im Bild, wenn beim Abgleich jemand etwas tun muss. Die Arbeit
/// geht weiter, denn alles liegt auch in diesem Browser.
#[component]
pub fn ConnectionHint() -> impl IntoView {
    let session = use_session();
    let state = app_state();
    let sign_in_again = move |_| {
        spawn_local(async move {
            if is_desktop_app()
                && let Err(error) = api::sign_out().await
            {
                // Sonst öffnete die App beim Neuladen wieder dasselbe Konto.
                state.alert.set(Some(error.text()));
                return;
            }
            session::forget();
            let _ = window().location().reload();
        });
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
                        "Du bist nicht mehr angemeldet. Deine Einträge bleiben "
                        {if is_desktop_app() { "auf diesem Rechner, " } else { "in diesem Browser, " }}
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
