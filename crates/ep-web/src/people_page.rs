//! Nutzerverwaltung: Konten anlegen, sperren und löschen, Rechte schalten, Protokoll.

use ep_core::{Area, Id, Permission};
use leptos::{ev, html, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api::accounts::{self, PermissionChange, Person},
    dialog::DialogFrame,
    form::{Field, NewPassword, NewPasswordFields},
    labels::time_text,
    route::Route,
    session::{Connection, use_session},
    state::app_state,
};

/// Warum die Verwaltung gerade zu ist.
fn locked_text(connection: Connection, is_admin: bool) -> Option<&'static str> {
    // Wer kein Admin ist, dem hilft auch keine Verbindung.
    if connection != Connection::NoServer && !is_admin {
        return Some("Personen und ihre Rechte verwalten nur Admins.");
    }
    connection.obstacle()
}

#[component]
pub fn PeoplePage() -> impl IntoView {
    document().set_title("Personen, Event Planner");
    let session = use_session();
    let locked = Memo::new(move |_| locked_text(session.connection.get(), session.is_admin.get()));
    move || match locked.get() {
        None => view! { <Management /> }.into_any(),
        Some(text) => view! {
            <h1>"Personen"</h1>
            <Locked text />
            // Gerade bei einer Störung führt der Weg oft über diese Seite.
            <Show when=move || session.is_admin.get()>
                <div class="tools">
                    <a class="button" href=Route::MainServers.to_string()>"Hauptserver"</a>
                </div>
            </Show>
        }
        .into_any(),
    }
}

#[derive(Clone, PartialEq)]
enum PeopleDialog {
    Create,
    Block(Person),
    Delete(Person),
    NewPassword(Person),
}

/// Zustand der Seite, solange sie offen ist.
#[derive(Clone, Copy)]
struct People {
    list: RwSignal<Option<Vec<Person>>>,
    problem: RwSignal<Option<String>>,
    dialog: RwSignal<Option<PeopleDialog>>,
    /// Zählt Rechteänderungen, damit das Protokoll nachlädt.
    changes: RwSignal<u32>,
}

impl People {
    async fn load(self) {
        let result = accounts::list().await;
        // Die Seite kann inzwischen zu sein.
        match result {
            Ok(list) => {
                self.problem.try_set(None);
                self.list.try_set(Some(list));
            }
            Err(error) => {
                self.problem.try_set(Some(error.text()));
            }
        }
    }

    fn update(self, person: Id, change: impl FnOnce(&mut Person)) {
        self.list.try_update(|list| {
            let mut people = list.iter_mut().flatten();
            if let Some(person) = people.find(|other| other.id == person) {
                change(person);
            }
        });
    }
}

#[component]
fn Management() -> impl IntoView {
    let people = People {
        list: RwSignal::new(None),
        problem: RwSignal::new(None),
        dialog: RwSignal::new(None),
        changes: RwSignal::new(0),
    };
    let query = RwSignal::new(String::new());
    let retry = move |_| spawn_local(people.load());
    spawn_local(people.load());

    // Nur wer in welcher Reihenfolge zu sehen ist. So behält eine Zeile beim
    // Schalten den Tastaturfokus.
    let shown = Memo::new(move |_| {
        let query = query.read().trim().to_lowercase();
        people.list.with(|list| {
            let list = list.as_ref()?;
            let matching = list
                .iter()
                .filter(|person| person.name.to_lowercase().contains(&query));
            // Gesperrte stehen ganz unten, sonst bleibt die Reihenfolge nach Namen.
            let (blocked, others): (Vec<_>, Vec<_>) =
                matching.partition(|person| person.is_blocked);
            let sorted = others.into_iter().chain(blocked);
            Some(sorted.map(|person| person.id).collect::<Vec<_>>())
        })
    });

    view! {
        <div class="head">
            <h1>"Personen"</h1>
            <button
                class="button primary"
                on:click=move |_| people.dialog.set(Some(PeopleDialog::Create))
            >
                "Neue Person"
            </button>
        </div>
        <p class="soft">
            "Ein Recht gilt sofort, auch auf Geräten, die gerade verbunden sind. Wer nur schreiben "
            "darf, sieht dort nichts, auch nicht die eigenen Einträge. Für ein einzelnes Projekt lässt "
            "sich unter „Zugriff“ etwas anderes einstellen, und Owner dürfen dort alles. Das bleibt, "
            "auch wenn du hier etwas wegnimmst. Admins dürfen alles. Wer Admin ist, legst du nicht hier fest, sondern über die Rolle in Keycloak. "
            "Dazu kommt der lokale Admin aus der Einrichtung des Servers."
        </p>
        <div class="tools">
            <a class="button" href=Route::LoginService.to_string()>"Anmeldung über Keycloak"</a>
            <a class="button" href=Route::Backups.to_string()>"Backups"</a>
            <a class="button" href=Route::MainServers.to_string()>"Hauptserver"</a>
            <a class="button" href=Route::TempServer.to_string()>"Temporärer Server"</a>
        </div>
        {move || {
            people
                .problem
                .get()
                .map(|text| {
                    view! {
                        <div class="alert" role="alert">
                            <p>{text}</p>
                            <button class="button" on:click=retry>"Noch einmal versuchen"</button>
                        </div>
                    }
                })
        }}
        <input
            type="search"
            placeholder="Name suchen"
            aria-label="Personen durchsuchen"
            bind:value=query
        />
        {move || match shown.with(|shown| shown.as_ref().map(Vec::is_empty)) {
            None if people.problem.read().is_some() => None,
            None => Some(view! { <p class="empty">"Wird geladen …"</p> }),
            Some(true) => Some(view! { <p class="empty">"Niemand heißt so."</p> }),
            Some(false) => None,
        }}
        <ul class="people">
            <For each=move || shown.get().unwrap_or_default() key=|id| *id let:id>
                <PersonRow id people />
            </For>
        </ul>
        <PermissionLog changes=people.changes />
        {move || {
            people
                .dialog
                .get()
                .map(|dialog| match dialog {
                    PeopleDialog::Create => view! { <CreateDialog people /> }.into_any(),
                    PeopleDialog::Block(person) => {
                        view! { <BlockDialog person people /> }.into_any()
                    }
                    PeopleDialog::Delete(person) => {
                        view! { <DeleteDialog person people /> }.into_any()
                    }
                    PeopleDialog::NewPassword(person) => {
                        view! { <PasswordDialog person people /> }.into_any()
                    }
                })
        }}
    }
}

#[component]
fn PersonRow(id: Id, people: People) -> impl IntoView {
    let is_me = use_session().account_id() == Some(id);
    let person = Memo::new(move |_| {
        people.list.with(|list| {
            let mut list = list.iter().flatten();
            list.find(|person| person.id == id).cloned()
        })
    });
    let text = move || {
        let person = person.get()?;
        let source = if person.is_local {
            "Meldet sich mit Name und Passwort an"
        } else {
            "Konto aus Keycloak, dort lässt es sich auch sperren"
        };
        Some(view! {
            <h2>{person.name}{is_me.then_some(" (du)")}</h2>
            <span>{source}</span>
            {person.is_admin.then(|| view! { <span class="badge calm">"Admin"</span> })}
            {person.is_blocked.then(|| view! { <span class="badge">"Gesperrt"</span> })}
        })
    };
    // Der lokale Admin lässt sich nie sperren, und sein Passwort setzt nur ein
    // Befehl auf dem Server neu.
    let can_manage = Memo::new(move |_| {
        let person = person.read();
        person
            .as_ref()
            .is_some_and(|person| person.is_local && !person.is_admin)
    });
    // Den lokalen Admin und das eigene Konto lehnt auch der Server ab.
    let can_delete = Memo::new(move |_| {
        let person = person.read();
        person
            .as_ref()
            .is_some_and(|person| !is_me && !(person.is_local && person.is_admin))
    });
    let is_admin = Memo::new(move |_| person.read().as_ref().is_some_and(|person| person.is_admin));
    let is_local = Memo::new(move |_| person.read().as_ref().is_some_and(|person| person.is_local));
    let name = Memo::new(move |_| person.read().as_ref().map(|person| person.name.clone()));
    view! {
        <li class="person">
            <div class="head">
                <div class="row-text">{text}</div>
                <Show when=move || can_manage.get()>
                    <PasswordButton person people />
                    <BlockButton person people />
                </Show>
                <Show when=move || can_delete.get()>
                    <DeleteButton person people />
                </Show>
            </div>
            <Show
                when=move || !is_admin.get()
                fallback=move || {
                    view! {
                        <p>"Darf alles, auch ohne einzelne Rechte."</p>
                        <Show when=move || is_local.get()>
                            <p class="soft">
                                "Ist dieses Passwort vergessen, setzt es auf dem Server der Befehl "
                                <code>"ep-server reset-admin-password"</code> " neu."
                            </p>
                        </Show>
                    }
                }
            >
                <fieldset class="rights">
                    <legend class="visually-hidden">
                        {move || format!("Rechte von {}", name.get().unwrap_or_default())}
                    </legend>
                    <RightsTable id person people />
                    <div class="more-rights">
                        {FURTHER
                            .map(|(permission, hint)| {
                                view! { <FurtherRight id person permission hint people /> }
                            })}
                    </div>
                </fieldset>
            </Show>
        </li>
    }
}

/// Rechte, die es nicht in jedem Bereich zum Lesen und Schreiben gibt.
const FURTHER: [(Permission, &str); 6] = [
    (
        Permission::DownloadFiles,
        "Dateien speichern, auch aus dem Chat. Ohne dieses Recht lässt sich nur ansehen, was die \
         App selbst zeigt. Ganz verhindern lässt sich das Speichern damit nicht: Wer etwas sieht, \
         kann es zum Beispiel abfotografieren.",
    ),
    (
        Permission::ViewAllFiles,
        "Auch Dateien, die nicht für die Person freigegeben sind. Wirkt nur zusammen mit \
         „Dateien lesen“.",
    ),
    (
        Permission::DeleteGdtf,
        "Dateien aus der gemeinsamen GDTF-Ablage nehmen. Sie lassen sich wiederherstellen.",
    ),
    (
        Permission::DeletePlugins,
        "Plugins oder einzelne Versionen löschen. Sie lassen sich wiederherstellen.",
    ),
    (
        Permission::ResolveConflicts,
        "Nur in Bereichen, die die Person auch lesen darf.",
    ),
    (
        Permission::ShareTemporarily,
        "Dateien mit einem QR-Code weitergeben.",
    ),
];

/// Eine Zeile je Bereich, mit je einem Haken für Lesen und Schreiben.
#[component]
fn RightsTable(id: Id, person: Memo<Option<Person>>, people: People) -> impl IntoView {
    let rows = Area::ALL.map(|area| {
        let cell = |permission| {
            view! {
                <td>
                    <label><PermissionSwitch id person permission people /></label>
                </td>
            }
        };
        view! {
            <tr>
                <th scope="row">{area.to_string()}</th>
                {cell(area.read())}
                {cell(area.write())}
            </tr>
        }
    });
    view! {
        <table class="rights-table">
            <thead>
                <tr>
                    <th scope="col">"Bereich"</th>
                    <th scope="col">"Lesen"</th>
                    <th scope="col">"Schreiben"</th>
                </tr>
            </thead>
            <tbody>{rows}</tbody>
        </table>
    }
}

#[component]
fn FurtherRight(
    id: Id,
    person: Memo<Option<Person>>,
    permission: Permission,
    hint: &'static str,
    people: People,
) -> impl IntoView {
    view! {
        <label class="check">
            <PermissionSwitch id person permission people />
            <span class="row-text"><b>{permission.to_string()}</b><span>{hint}</span></span>
        </label>
    }
}

/// Nur der Haken. Wofür er steht, sagt auch sein Name für Screenreader.
#[component]
fn PermissionSwitch(
    id: Id,
    person: Memo<Option<Person>>,
    permission: Permission,
    people: People,
) -> impl IntoView {
    let state = app_state();
    let is_on = Memo::new(move |_| {
        let person = person.read();
        person
            .as_ref()
            .is_some_and(|person| person.permissions.contains(&permission))
    });
    let sending = RwSignal::new(false);
    let on_change = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        let enabled = input.checked();
        if sending.get_untracked() {
            input.set_checked(!enabled);
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let result = accounts::change_permission(id, permission, enabled).await;
            sending.try_set(false);
            match result {
                Ok(()) => {
                    state.alert.set(None);
                    people.update(id, |person| {
                        person.permissions.retain(|other| *other != permission);
                        if enabled {
                            person.permissions.push(permission);
                        }
                    });
                    people.changes.try_update(|changes| *changes += 1);
                }
                Err(error) => {
                    // Der Haken zeigt nur, was auf dem Server gilt.
                    input.set_checked(!enabled);
                    let text = format!("Das Recht ist nicht geändert. {}", error.text());
                    state.alert.set(Some(text));
                }
            }
        });
    };
    view! {
        <input
            type="checkbox"
            aria-label=permission.to_string()
            prop:checked=is_on
            aria-busy=move || sending.get().to_string()
            on:change=on_change
        />
    }
}

/// Bleibt beim Umschalten derselbe Knopf, damit der Tastaturfokus nicht springt.
#[component]
fn BlockButton(person: Memo<Option<Person>>, people: People) -> impl IntoView {
    let state = app_state();
    let button = NodeRef::<html::Button>::new();
    let sending = RwSignal::new(false);
    let label = move || match person.read().as_ref() {
        Some(person) if person.is_blocked => "Entsperren",
        _ => "Sperren",
    };
    let full_label = move || {
        let name = person.with(|person| person.as_ref().map(|person| person.name.clone()));
        format!("{}: {}", label(), name.unwrap_or_default())
    };
    let on_click = move |_| {
        let Some(person) = person.get_untracked() else {
            return;
        };
        if !person.is_blocked {
            people.dialog.set(Some(PeopleDialog::Block(person)));
            return;
        }
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        spawn_local(async move {
            let result = accounts::set_blocked(person.id, false).await;
            sending.try_set(false);
            match result {
                Ok(()) => {
                    state.alert.set(None);
                    people.update(person.id, |person| person.is_blocked = false);
                    // Die Zeile rückt nach oben und verliert dabei den Fokus.
                    request_animation_frame(move || {
                        if let Some(button) = button.try_get_untracked().flatten() {
                            let _ = button.focus();
                        }
                    });
                    state.notify(format!("{} kann sich wieder anmelden.", person.name));
                }
                Err(error) => {
                    let text = format!("Nicht entsperrt. {}", error.text());
                    state.alert.set(Some(text));
                }
            }
        });
    };
    view! {
        <button node_ref=button class="button" aria-label=full_label on:click=on_click>
            {label}
        </button>
    }
}

#[component]
fn BlockDialog(person: Person, people: People) -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let close = move || people.dialog.set(None);
    let (id, name) = (person.id, person.name.clone());
    let block = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        let name = name.clone();
        spawn_local(async move {
            match accounts::set_blocked(id, true).await {
                Ok(()) => {
                    people.update(id, |person| person.is_blocked = true);
                    people.dialog.try_set(None);
                    state.notify(format!("{name} ist gesperrt."));
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(format!("Nicht gesperrt. {}", error.text())));
                }
            }
        });
    };
    view! {
        <DialogFrame title="Konto sperren?" on_close=move |()| close()>
            <p>
                {person.name}
                " wird auf allen Geräten abgemeldet und kann sich nicht mehr anmelden. Rechte und "
                "Einträge bleiben. Du kannst das Konto jederzeit wieder entsperren."
            </p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button type="button" class="button danger" disabled=sending on:click=block>
                    "Sperren"
                </button>
            </div>
        </DialogFrame>
    }
}

#[component]
fn DeleteButton(person: Memo<Option<Person>>, people: People) -> impl IntoView {
    let label = move || {
        let name = person.with(|person| person.as_ref().map(|person| person.name.clone()));
        format!("Löschen: {}", name.unwrap_or_default())
    };
    let on_click = move |_| {
        if let Some(person) = person.get_untracked() {
            people.dialog.set(Some(PeopleDialog::Delete(person)));
        }
    };
    view! {
        <button class="button" aria-label=label on:click=on_click>"Löschen"</button>
    }
}

#[component]
fn DeleteDialog(person: Person, people: People) -> impl IntoView {
    let state = app_state();
    let sending = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let close = move || people.dialog.set(None);
    let (id, name) = (person.id, person.name.clone());
    let delete = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        let name = name.clone();
        spawn_local(async move {
            match accounts::delete(id).await {
                Ok(()) => {
                    people.dialog.try_set(None);
                    state.notify(format!("{name} ist gelöscht."));
                    people.load().await;
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(format!("Nicht gelöscht. {}", error.text())));
                }
            }
        });
    };
    let hint = if person.is_local {
        "Das lässt sich nicht rückgängig machen. Soll die Person nur vorübergehend nicht \
         hineinkommen, sperr das Konto."
    } else {
        "Lösch oder sperr das Konto auch in Keycloak. Sonst kann sich die Person wieder \
         anmelden und erscheint hier neu, aber ohne Rechte."
    };
    view! {
        <DialogFrame title="Person löschen?" on_close=move |()| close()>
            <p>
                <b>{person.name}</b>
                " wird auf allen Geräten abgemeldet und verliert alle Rechte, Dateifreigaben und App-Passwörter. "
                "Was ein Gerät noch nicht abgeglichen hat, kommt nicht mehr an."
            </p>
            <p>"Projekte und andere Einträge bleiben, im Verlauf auch der Name."</p>
            <p>{hint}</p>
            <p role="alert" class="problem">{problem}</p>
            <div class="actions">
                <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                <button type="button" class="button danger" disabled=sending on:click=delete>
                    "Löschen"
                </button>
            </div>
        </DialogFrame>
    }
}

#[component]
fn PasswordButton(person: Memo<Option<Person>>, people: People) -> impl IntoView {
    let label = move || {
        let name = person.with(|person| person.as_ref().map(|person| person.name.clone()));
        format!("Neues Passwort: {}", name.unwrap_or_default())
    };
    let on_click = move |_| {
        if let Some(person) = person.get_untracked() {
            people.dialog.set(Some(PeopleDialog::NewPassword(person)));
        }
    };
    view! {
        <button class="button" aria-label=label on:click=on_click>"Neues Passwort"</button>
    }
}

/// Für Leute, die ihr Passwort vergessen haben.
#[component]
fn PasswordDialog(person: Person, people: People) -> impl IntoView {
    let state = app_state();
    let new_password = NewPassword::default();
    let is_temporary = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || people.dialog.set(None);
    let text = format!(
        "{} wird auf allen Geräten abgemeldet und braucht danach das neue Passwort. Gib es \
         persönlich weiter.",
        person.name
    );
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
        let name = person.name.clone();
        spawn_local(async move {
            match accounts::reset_password(&name, &password, is_temporary.get_untracked()).await {
                Ok(()) => {
                    people.dialog.try_set(None);
                    state.notify(format!("{name} hat ein neues Passwort."));
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(error.text()));
                }
            }
        });
    };
    view! {
        <DialogFrame
            title="Neues Passwort setzen"
            is_dirty=move |()| !new_password.is_empty()
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <p>{text}</p>
                <NewPasswordFields input=new_password />
                <TemporarySwitch is_temporary />
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=sending>"Speichern"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

#[component]
fn TemporarySwitch(is_temporary: RwSignal<bool>) -> impl IntoView {
    view! {
        <label class="check">
            <input type="checkbox" bind:checked=is_temporary />
            <span class="row-text">
                <b>"Temporäres Passwort"</b>
                <span>"Muss bei der nächsten Anmeldung geändert werden"</span>
            </span>
        </label>
    }
}

const NAME: &str = "person-name";

#[component]
fn CreateDialog(people: People) -> impl IntoView {
    let state = app_state();
    let name = RwSignal::new(String::new());
    let new_password = NewPassword::default();
    let is_temporary = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let no_error = Signal::derive(|| None::<String>);
    let close = move || people.dialog.set(None);
    let is_dirty = move |()| !name.read_untracked().is_empty() || !new_password.is_empty();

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
            let name = name.get_untracked();
            match accounts::create(&name, &password, is_temporary.get_untracked()).await {
                Ok(()) => {
                    people.dialog.try_set(None);
                    state.notify(format!(
                        "{} ist angelegt, sieht aber noch nichts. Gib der Person unten Rechte.",
                        name.trim()
                    ));
                    people.load().await;
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(error.text()));
                }
            }
        });
    };
    view! {
        <DialogFrame title="Neue Person" is_dirty on_close=move |()| close()>
            <form novalidate on:submit=on_submit>
                <Field id=NAME label="Name" error=no_error>
                    <input id=NAME autocomplete="off" autocapitalize="none" bind:value=name />
                </Field>
                <NewPasswordFields input=new_password />
                <TemporarySwitch is_temporary />
                <p class="soft">
                    "Gib Name und Passwort persönlich weiter. Wer ein Konto in Keycloak hat, "
                    "braucht hier keins und erscheint nach der ersten Anmeldung von selbst."
                </p>
                <p role="alert" class="problem">{problem}</p>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=sending>"Anlegen"</button>
                </div>
            </form>
        </DialogFrame>
    }
}

fn change_text(change: &PermissionChange) -> String {
    let PermissionChange {
        author,
        person,
        permission,
        enabled,
        ..
    } = change;
    let verb = if *enabled { "gegeben" } else { "entzogen" };
    format!("{author} hat {person} „{permission}“ {verb}")
}

/// Zugeklappt, denn meistens geht es um die Rechte selbst.
#[component]
fn PermissionLog(changes: RwSignal<u32>) -> impl IntoView {
    let is_open = RwSignal::new(false);
    let entries = RwSignal::new(None::<Vec<PermissionChange>>);
    let has_more = RwSignal::new(false);
    let loading = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    // Antworten auf eine ältere Anfrage zählen nicht mehr.
    let request = StoredValue::new(0_u32);

    let load = move |before: Option<u32>| {
        request.update_value(|request| *request += 1);
        let mine = request.get_value();
        loading.set(true);
        spawn_local(async move {
            let result = accounts::permission_log(before).await;
            if request.try_get_value() != Some(mine) {
                return;
            }
            loading.set(false);
            problem.set(None);
            match result {
                Ok(page) => {
                    has_more.set(page.last().is_some_and(|change| change.number > 1));
                    entries.update(|entries| match entries {
                        Some(entries) if before.is_some() => entries.extend(page),
                        _ => *entries = Some(page),
                    });
                }
                Err(error) => problem.set(Some(error.text())),
            }
        });
    };
    Effect::new(move || {
        changes.track();
        if is_open.get() {
            load(None);
        }
    });
    let load_older = move |_| {
        let oldest = entries.with_untracked(|entries| Some(entries.as_ref()?.last()?.number));
        load(oldest);
    };
    let on_toggle = move |event: ev::Event| {
        let details: web_sys::HtmlDetailsElement = event_target(&event);
        is_open.set(details.open());
    };
    view! {
        <details class="log" on:toggle=on_toggle>
            <summary>"Protokoll: wer wann welches Recht geändert hat"</summary>
            <p role="alert" class="problem">{problem}</p>
            {move || match entries.get() {
                None => None,
                Some(entries) if entries.is_empty() => {
                    Some(view! { <p class="empty">"Noch hat niemand ein Recht geändert."</p> }.into_any())
                }
                Some(entries) => {
                    let rows = entries
                        .iter()
                        .map(|change| {
                            view! {
                                <li class="row">
                                    <span class="row-text">
                                        <b>{change_text(change)}</b>
                                        <span>{time_text(change.at)}</span>
                                    </span>
                                </li>
                            }
                        })
                        .collect_view();
                    Some(view! { <ul class="rows">{rows}</ul> }.into_any())
                }
            }}
            <Show when=move || has_more.get()>
                <button class="button" disabled=loading on:click=load_older>
                    "Ältere anzeigen"
                </button>
            </Show>
        </details>
    }
}

#[cfg(test)]
mod tests {
    use ep_core::WallTime;

    use super::*;

    #[test]
    fn only_connected_admins_get_in() {
        use Connection::*;
        for connection in [
            NoServer,
            Connecting,
            Online,
            Offline,
            Expired,
            OtherServer,
            Failing,
        ] {
            assert!(locked_text(connection, false).is_some(), "{connection:?}");
            let is_open = locked_text(connection, true).is_none();
            assert_eq!(is_open, connection == Online, "{connection:?}");
        }
    }

    #[test]
    fn log_says_who_did_what() {
        let mut change = PermissionChange {
            number: 1,
            at: WallTime::from_unix_millis(0),
            author: "Kim".to_owned(),
            person: "Alex".to_owned(),
            permission: Permission::EditProjects,
            enabled: true,
        };
        assert_eq!(
            change_text(&change),
            "Kim hat Alex „Projekte schreiben“ gegeben"
        );
        change.enabled = false;
        assert_eq!(
            change_text(&change),
            "Kim hat Alex „Projekte schreiben“ entzogen"
        );
    }
}
