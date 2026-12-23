//! Wer darf was in diesem Projekt? Für Owner und Admins.

use ep_core::{Area, Id, Permission, PermissionSet};
use leptos::{ev, html, prelude::*, task::spawn_local};

use crate::{
    access::Locked,
    api::{
        ApiError,
        project_access::{self, Entry, Member, ProjectAccess, Role},
    },
    dialog::DialogFrame,
    project_access_log::AccessLog,
    session::{Session, use_session},
    state::{AppState, app_state},
};

const AREAS: [Area; 3] = [Area::Projects, Area::Files, Area::ProjectChat];

/// Rechte, die es nicht in jedem Bereich zum Lesen und Schreiben gibt.
const FURTHER: [(Permission, &str); 3] = [
    (
        Permission::DownloadFiles,
        "Dateien speichern, auch aus dem Chat.",
    ),
    (
        Permission::ViewAllFiles,
        "Auch Dateien, die nicht für die Person freigegeben sind. Wirkt nur zusammen mit \
         „Dateien lesen“.",
    ),
    (
        Permission::ResolveConflicts,
        "Nur in Bereichen, die die Person auch lesen darf.",
    ),
];

#[component]
pub fn ProjectAccessPage(project: Id) -> impl IntoView {
    let session = use_session();
    let locked = Memo::new(move |_| {
        if session.manages(project) {
            session.connection.get().obstacle()
        } else {
            Some("Den Zugriff verwalten nur die Owner des Projekts und Admins.")
        }
    });
    move || match locked.get() {
        None => view! { <Management project /> }.into_any(),
        Some(text) => view! { <Locked text /> }.into_any(),
    }
}

/// Zustand der Seite, solange sie offen ist.
#[derive(Clone, Copy)]
struct Page {
    project: Id,
    state: AppState,
    session: Session,
    /// Was der Server zuletzt gesagt hat.
    access: RwSignal<Option<ProjectAccess>>,
    problem: RwSignal<Option<String>>,
    /// Läuft gerade eine Änderung?
    is_busy: RwSignal<bool>,
    dialog: RwSignal<Option<RoleDialog>>,
}

#[derive(Clone, PartialEq)]
enum RoleDialog {
    Create,
    Rename(Role),
    Delete(Role),
}

impl Page {
    async fn load(self) {
        // Die Seite kann inzwischen zu sein.
        match project_access::load(self.project).await {
            Ok(access) => {
                self.problem.try_set(None);
                self.access.try_set(Some(access));
            }
            Err(error) => {
                self.problem.try_set(Some(error.text()));
            }
        }
    }

    /// Schickt eine Änderung und zeigt danach, was auf dem Server gilt. Klappt sie
    /// nicht, stellt `undo` das Bedienelement zurück.
    fn change(
        self,
        change: impl Future<Output = Result<(), ApiError>> + 'static,
        undo: impl FnOnce() + 'static,
    ) {
        if self.is_busy.get_untracked() {
            undo();
            return;
        }
        self.is_busy.set(true);
        spawn_local(async move {
            let result = change.await;
            if let Err(error) = &result {
                undo();
                let text = format!("Nichts ist geändert. {}", error.text());
                self.state.alert.set(Some(text));
            } else {
                self.state.alert.set(None);
            }
            // Auch nach einem Fehler, denn vielleicht hat jemand anderes etwas geändert.
            self.load().await;
            self.is_busy.try_set(false);
            if result.is_ok() {
                // Vielleicht ging es um das eigene Konto.
                self.session.recheck().await;
            }
        });
    }

    fn member(self, id: Id) -> Memo<Option<Member>> {
        Memo::new(move |_| {
            let access = self.access.read();
            let mut people = access.iter().flat_map(|access| &access.people);
            people.find(|member| member.id == id).cloned()
        })
    }

    fn role(self, id: Id) -> Memo<Option<Role>> {
        Memo::new(move |_| {
            let access = self.access.read();
            let mut roles = access.iter().flat_map(|access| &access.roles);
            roles.find(|role| role.id == id).cloned()
        })
    }
}

#[component]
fn Management(project: Id) -> impl IntoView {
    let page = Page {
        project,
        state: app_state(),
        session: use_session(),
        access: RwSignal::new(None),
        problem: RwSignal::new(None),
        is_busy: RwSignal::new(false),
        dialog: RwSignal::new(None),
    };
    spawn_local(page.load());
    let retry = move |_| spawn_local(page.load());
    let is_loaded = Memo::new(move |_| page.access.read().is_some());
    view! {
        <p class="soft">
            "Was du hier einstellst, gilt nur in diesem Projekt und sofort, auch auf Geräten, die "
            "gerade verbunden sind. Rechte zum Lesen und Schreiben sind getrennt: Wer nur "
            "schreiben darf, sieht dort nichts, auch nicht die eigenen Einträge."
        </p>
        {move || {
            page.problem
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
        <Show
            when=move || is_loaded.get()
            fallback=move || {
                page.problem
                    .read()
                    .is_none()
                    .then(|| view! { <p class="empty">"Wird geladen …"</p> })
            }
        >
            <Roles page />
            <People page />
            <AccessLog project track_changes=move || page.access.track() />
        </Show>
        {move || {
            page.dialog
                .get()
                .map(|dialog| match dialog {
                    RoleDialog::Create => view! { <NameDialog page role=None /> }.into_any(),
                    RoleDialog::Rename(role) => {
                        view! { <NameDialog page role=Some(role) /> }.into_any()
                    }
                    RoleDialog::Delete(role) => view! { <DeleteDialog page role /> }.into_any(),
                })
        }}
    }
}

#[component]
fn Roles(page: Page) -> impl IntoView {
    // Nur wer in welcher Reihenfolge zu sehen ist, damit nichts beim Schalten zuklappt.
    let roles = Memo::new(move |_| {
        let access = page.access.read();
        let roles = access.iter().flat_map(|access| &access.roles);
        roles.map(|role| role.id).collect::<Vec<_>>()
    });
    view! {
        <section class="project-access">
            <div class="head">
                <h2>"Rollen"</h2>
                <button class="button" on:click=move |_| page.dialog.set(Some(RoleDialog::Create))>
                    "Neue Rolle"
                </button>
            </div>
            <p class="soft">
                "Eine Rolle fasst Rechte zusammen, zum Beispiel „Licht“ oder „Helfer“. Änderst du "
                "sie, ändert sich das für alle, die sie haben."
            </p>
            <Show when=move || roles.read().is_empty()>
                <p class="empty">"Noch keine Rolle. Du kannst auch einzelne Rechte vergeben."</p>
            </Show>
            <ul class="people">
                <For each=move || roles.get() key=|id| *id let:id>
                    <RoleRow page id />
                </For>
            </ul>
        </section>
    }
}

#[component]
fn RoleRow(page: Page, id: Id) -> impl IntoView {
    let role = page.role(id);
    let name = Memo::new(move |_| {
        let role = role.read();
        role.as_ref()
            .map(|role| role.name.clone())
            .unwrap_or_default()
    });
    let permissions = Memo::new(move |_| {
        let role = role.read();
        role.as_ref()
            .map_or(PermissionSet::EMPTY, |role| role.permissions)
    });
    let holders = Memo::new(move |_| {
        let access = page.access.read();
        let people = access.iter().flat_map(|access| &access.people);
        people
            .filter(|member| member.entry.role == Some(id))
            .count()
    });
    let open = move |dialog: fn(Role) -> RoleDialog| {
        if let Some(role) = role.get_untracked() {
            page.dialog.set(Some(dialog(role)));
        }
    };
    let on_change = Callback::new(move |(permission, input): Switched| {
        let enabled = input.checked();
        let change = project_access::change_role_permission(page.project, id, permission, enabled);
        page.change(change, move || input.set_checked(!enabled));
    });
    view! {
        <li class="person">
            <div class="head">
                <div class="row-text">
                    <h3>{name}</h3>
                    <span>{move || holder_text(holders.get())}</span>
                    <span>{move || summary(permissions.get())}</span>
                </div>
                <button
                    class="button"
                    aria-label=move || format!("Umbenennen: {}", name.get())
                    on:click=move |_| open(RoleDialog::Rename)
                >
                    "Umbenennen"
                </button>
                <button
                    class="button"
                    aria-label=move || format!("Löschen: {}", name.get())
                    on:click=move |_| open(RoleDialog::Delete)
                >
                    "Löschen"
                </button>
            </div>
            <details>
                <summary>{move || format!("Rechte der Rolle „{}“", name.get())}</summary>
                <Rights permissions mark=|_| None is_busy=page.is_busy on_change />
            </details>
        </li>
    }
}

fn holder_text(count: usize) -> String {
    match count {
        0 => "Hat noch niemand".to_owned(),
        1 => "Hat eine Person".to_owned(),
        count => format!("Haben {count} Personen"),
    }
}

/// Alle Rechte in einem Satz, damit niemand dafür etwas aufklappen muss.
fn summary(permissions: PermissionSet) -> String {
    let names: Vec<_> = permissions
        .iter()
        .filter(|permission| permission.is_for_projects())
        .map(|permission| permission.to_string())
        .collect();
    if names.is_empty() {
        "Darf hier nichts".to_owned()
    } else {
        format!("Darf hier: {}", names.join(", "))
    }
}

#[component]
fn People(page: Page) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let shown = Memo::new(move |_| {
        let query = query.read().trim().to_lowercase();
        let access = page.access.read();
        let people = access.iter().flat_map(|access| &access.people);
        let (blocked, others): (Vec<_>, Vec<_>) = people
            .filter(|member| member.name.to_lowercase().contains(&query))
            .partition(|member| member.is_blocked);
        let sorted = others.into_iter().chain(blocked);
        sorted.map(|member| member.id).collect::<Vec<_>>()
    });
    let has_owner = Memo::new(move |_| {
        let access = page.access.read();
        let mut people = access.iter().flat_map(|access| &access.people);
        people.any(|member| member.is_owner)
    });
    view! {
        <section class="project-access">
            <div class="head"><h2>"Personen"</h2></div>
            <p class="soft">
                "Was eine Person allgemein darf, darf sie auch hier. Das vergibt ein Admin. Mit "
                "einer Rolle oder einzelnen Rechten darf sie in diesem Projekt mehr. Nimmst du "
                "ihr ein Recht weg, ist es nur hier verboten."
            </p>
            <Show when=move || !has_owner.get()>
                <p class="rights-hint">
                    "Dieses Projekt hat noch keinen Owner. Owner vergeben hier Rechte, ohne Admin "
                    "zu sein. Schalte es unten bei einer Person ein."
                </p>
            </Show>
            <input
                type="search"
                placeholder="Name suchen"
                aria-label="Personen durchsuchen"
                bind:value=query
            />
            <Show when=move || shown.read().is_empty()>
                <p class="empty">"Niemand heißt so."</p>
            </Show>
            <ul class="people">
                <For each=move || shown.get() key=|id| *id let:id>
                    <MemberRow page id />
                </For>
            </ul>
        </section>
    }
}

#[component]
fn MemberRow(page: Page, id: Id) -> impl IntoView {
    let is_me = page.session.account_id() == Some(id);
    let member = page.member(id);
    let read = move |read: fn(&Member) -> bool| {
        Memo::new(move |_| member.read().as_ref().is_some_and(read))
    };
    let is_admin = read(|member| member.is_admin);
    let is_owner = read(|member| member.is_owner);
    let is_blocked = read(|member| member.is_blocked);
    let name = Memo::new(move |_| {
        let member = member.read();
        member
            .as_ref()
            .map(|member| member.name.clone())
            .unwrap_or_default()
    });
    let permissions = Memo::new(move |_| {
        let member = member.read();
        member
            .as_ref()
            .map_or(PermissionSet::EMPTY, |member| member.permissions)
    });
    let may_change_owners = Memo::new(move |_| {
        let access = page.access.read();
        access
            .as_ref()
            .is_some_and(|access| access.may_change_owners)
    });
    let rights = move || {
        if is_admin.get() {
            "Darf als Admin alles, in jedem Projekt".to_owned()
        } else if is_owner.get() {
            "Darf hier alles und vergibt die Rechte".to_owned()
        } else {
            summary(permissions.get())
        }
    };
    view! {
        <li class="person">
            <div class="head">
                <div class="row-text">
                    <h3>{name}{is_me.then_some(" (du)")}</h3>
                    <span>{rights}</span>
                    <Show when=move || is_owner.get()>
                        <span class="badge calm">"Owner"</span>
                    </Show>
                    <Show when=move || is_admin.get()>
                        <span class="badge calm">"Admin"</span>
                    </Show>
                    <Show when=move || is_blocked.get()>
                        <span class="badge">"Gesperrt"</span>
                    </Show>
                </div>
            </div>
            <Show when=move || may_change_owners.get() && !is_admin.get()>
                <OwnerSwitch page id is_owner name />
            </Show>
            <Show when=move || !is_admin.get() && !is_owner.get()>
                <RoleChoice page id member name />
                <MemberRights page id member name permissions />
            </Show>
        </li>
    }
}

#[component]
fn OwnerSwitch(page: Page, id: Id, is_owner: Memo<bool>, name: Memo<String>) -> impl IntoView {
    let on_change = move |event: ev::Event| {
        let input: web_sys::HtmlInputElement = event_target(&event);
        let enabled = input.checked();
        let change = project_access::change_owner(page.project, id, enabled);
        page.change(change, move || input.set_checked(!enabled));
    };
    view! {
        <label class="check">
            <input
                type="checkbox"
                aria-label=move || format!("Owner: {}", name.get())
                prop:checked=is_owner
                on:change=on_change
            />
            <span class="row-text">
                <b>"Owner"</b>
                <span>"Darf in diesem Projekt alles und vergibt hier Rechte und Rollen."</span>
            </span>
        </label>
    }
}

/// Gibt einer Person eine Rolle oder keine.
#[component]
fn RoleChoice(
    page: Page,
    id: Id,
    member: Memo<Option<Member>>,
    name: Memo<String>,
) -> impl IntoView {
    let held = Memo::new(move |_| member.read().as_ref().and_then(|member| member.entry.role));
    let roles = Memo::new(move |_| {
        let access = page.access.read();
        let roles = access.iter().flat_map(|access| &access.roles);
        roles
            .map(|role| (role.id, role.name.clone()))
            .collect::<Vec<_>>()
    });
    // Ein leerer Wert steht für keine Rolle.
    let value = |role: Option<Id>| role.map(|role| role.to_string()).unwrap_or_default();
    let on_change = move |event: ev::Event| {
        let select: web_sys::HtmlSelectElement = event_target(&event);
        let before = value(held.get_untracked());
        let chosen = select.value().parse().ok();
        let change = project_access::change_member_role(page.project, id, chosen);
        page.change(change, move || select.set_value(&before));
    };
    let options = move || {
        let held = held.get();
        let option = |role: Option<Id>, text: String| {
            view! {
                <option value=value(role) selected=role == held>
                    {text}
                </option>
            }
        };
        let roles = roles.get().into_iter();
        let roles = roles.map(|(role, name)| option(Some(role), name));
        (
            option(None, "Keine Rolle".to_owned()),
            roles.collect::<Vec<_>>(),
        )
    };
    view! {
        <label class="access-choice">
            <span>"Rolle"</span>
            <select
                aria-label=move || format!("Rolle von {}", name.get())
                on:change=on_change
            >
                {options}
            </select>
        </label>
    }
}

/// Was eine Person hier darf. Was davon eigens eingestellt ist, steht dabei.
#[component]
fn MemberRights(
    page: Page,
    id: Id,
    member: Memo<Option<Member>>,
    name: Memo<String>,
    permissions: Memo<PermissionSet>,
) -> impl IntoView {
    let entry = Memo::new(move |_| {
        let member = member.read();
        member
            .as_ref()
            .map(|member| member.entry)
            .unwrap_or_default()
    });
    // Dürfte sie es, wenn dafür nichts eigens eingestellt wäre?
    let is_inherited = move |permission| {
        let member = member.read_untracked();
        let access = page.access.read_untracked();
        let mut roles = access.iter().flat_map(|access| &access.roles);
        member.as_ref().is_some_and(|member| {
            let role = roles.find(|role| Some(role.id) == member.entry.role);
            member.general.contains(permission)
                || role.is_some_and(|role| role.permissions.contains(permission))
        })
    };
    let on_change = Callback::new(move |(permission, input): Switched| {
        let enabled = input.checked();
        let wanted = (is_inherited(permission) != enabled).then_some(enabled);
        let change = project_access::change_permission(page.project, id, permission, wanted);
        page.change(change, move || input.set_checked(!enabled));
    });
    let mark = move |permission| own_setting(entry.get(), permission);
    let reset = move |_| page.change(project_access::reset_member(page.project, id), || ());
    view! {
        <details>
            <summary>{move || format!("Einzelne Rechte von {}", name.get())}</summary>
            <p class="soft">
                "Ein Haken heißt: Das darf die Person hier. Änderungen gelten nur in diesem "
                "Projekt. „Hier verboten“ bleibt auch dann, wenn die Person es allgemein oder "
                "mit ihrer Rolle darf."
            </p>
            <Rights permissions mark is_busy=page.is_busy on_change />
            <Show when=move || entry.get() != Entry::default()>
                <button
                    class="button"
                    aria-label=move || format!("Zurücksetzen: {}", name.get())
                    aria-describedby=format!("reset-{id}")
                    on:click=reset
                >
                    "Zurücksetzen"
                </button>
                <p class="soft" id=format!("reset-{id}")>
                    "Danach hat die Person hier keine Rolle mehr, und es gelten nur ihre "
                    "allgemeinen Rechte."
                </p>
            </Show>
        </details>
    }
}

/// Was für die Person eigens eingestellt ist, in zwei Wörtern.
fn own_setting(entry: Entry, permission: Permission) -> Option<&'static str> {
    if entry.revoked.contains(permission) {
        Some("hier verboten")
    } else if entry.granted.contains(permission) {
        Some("hier erlaubt")
    } else {
        None
    }
}

/// Ein Recht und der Haken dazu, der schon umgeschaltet ist.
type Switched = (Permission, web_sys::HtmlInputElement);

/// Haken für alle Rechte, die es in einem Projekt gibt.
#[component]
fn Rights(
    permissions: Memo<PermissionSet>,
    /// Hinweis neben dem Haken.
    mark: impl Fn(Permission) -> Option<&'static str> + Copy + Send + Sync + 'static,
    is_busy: RwSignal<bool>,
    on_change: Callback<Switched>,
) -> impl IntoView {
    let switch = move |permission: Permission| {
        view! {
            <input
                type="checkbox"
                aria-label=move || {
                    match mark(permission) {
                        Some(mark) => format!("{permission}, {mark}"),
                        None => permission.to_string(),
                    }
                }
                prop:checked=move || permissions.read().contains(permission)
                aria-busy=move || is_busy.get().to_string()
                on:change=move |event| on_change.run((permission, event_target(&event)))
            />
        }
    };
    // Für Screenreader steht es schon am Haken.
    let note = move |permission: Permission| {
        move || {
            mark(permission).map(|mark| {
                view! { <span class="differs" aria-hidden="true">{mark}</span> }
            })
        }
    };
    let cell = move |permission: Permission| {
        view! {
            <td>
                <label>{switch(permission)}{note(permission)}</label>
            </td>
        }
    };
    let rows = AREAS.map(|area| {
        view! {
            <tr>
                <th scope="row">{area.to_string()}</th>
                {cell(area.read())}
                {cell(area.write())}
            </tr>
        }
    });
    let further = FURTHER.map(|(permission, hint)| {
        view! {
            <label class="check">
                {switch(permission)}
                <span class="row-text">
                    <b>{permission.to_string()}</b>
                    <span>{hint}</span>
                    {note(permission)}
                </span>
            </label>
        }
    });
    view! {
        <div class="rights">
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
            <div class="more-rights">{further}</div>
        </div>
    }
}

/// Legt eine Rolle an oder benennt `role` um.
#[component]
fn NameDialog(page: Page, role: Option<Role>) -> impl IntoView {
    let name = RwSignal::new(
        role.as_ref()
            .map(|role| role.name.clone())
            .unwrap_or_default(),
    );
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let input = NodeRef::<html::Input>::new();
    let id = role.map(|role| role.id);
    let (title, action) = match id {
        Some(_) => ("Rolle umbenennen", "Umbenennen"),
        None => ("Neue Rolle", "Anlegen"),
    };
    let close = move || page.dialog.set(None);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            let name = name.get_untracked();
            let result = match id {
                Some(id) => project_access::rename_role(page.project, id, &name).await,
                None => project_access::create_role(page.project, &name).await,
            };
            match result {
                Ok(()) => {
                    page.load().await;
                    page.dialog.try_set(None);
                }
                Err(error) => {
                    sending.try_set(false);
                    problem.try_set(Some(error.text()));
                    if let Some(input) = input.try_get_untracked().flatten() {
                        let _ = input.focus();
                    }
                }
            }
        });
    };
    view! {
        <DialogFrame title on_close=move |()| close()>
            <form on:submit=on_submit novalidate>
                <div class="field">
                    <label for="role-name">"Name"</label>
                    <input
                        id="role-name"
                        node_ref=input
                        autocomplete="off"
                        placeholder="zum Beispiel Licht"
                        aria-describedby="role-name-error"
                        bind:value=name
                    />
                    <p id="role-name-error" class="problem" role="alert">{problem}</p>
                </div>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| close()>
                        "Abbrechen"
                    </button>
                    <button type="submit" class="button primary" disabled=sending>{action}</button>
                </div>
            </form>
        </DialogFrame>
    }
}

#[component]
fn DeleteDialog(page: Page, role: Role) -> impl IntoView {
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    let close = move || page.dialog.set(None);
    let delete = move |_| {
        if sending.get_untracked() {
            return;
        }
        sending.set(true);
        problem.set(None);
        spawn_local(async move {
            match project_access::delete_role(page.project, role.id).await {
                Ok(()) => {
                    page.load().await;
                    page.dialog.try_set(None);
                }
                Err(error) => {
                    sending.try_set(false);
                    let text = format!(
                        "{} Gib den Personen zuerst eine andere Rolle oder keine.",
                        error.text()
                    );
                    problem.try_set(Some(text));
                }
            }
        });
    };
    view! {
        <DialogFrame title="Rolle löschen?" on_close=move |()| close()>
            <p>{format!("Die Rolle „{}“ gibt es danach nicht mehr.", role.name)}</p>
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_offers_every_right_for_projects_once() {
        let mut offered: Vec<_> = AREAS
            .iter()
            .flat_map(|area| [area.read(), area.write()])
            .chain(FURTHER.map(|(permission, _)| permission))
            .map(Permission::code)
            .collect();
        offered.sort_unstable();
        let mut expected = Permission::IN_PROJECT.map(Permission::code);
        expected.sort_unstable();
        assert_eq!(offered, expected);
    }

    #[test]
    fn only_own_settings_are_marked() {
        let entry = Entry {
            role: Some(Id::from_u128(7)),
            granted: [Permission::ReadChat].into_iter().collect(),
            revoked: [Permission::ReadFiles].into_iter().collect(),
        };
        let mark = |permission| own_setting(entry, permission);
        assert_eq!(mark(Permission::ReadChat), Some("hier erlaubt"));
        assert_eq!(mark(Permission::ReadFiles), Some("hier verboten"));
        assert_eq!(mark(Permission::ReadProjects), None);
    }

    #[test]
    fn summary_names_only_rights_of_the_project() {
        let set = |permissions: &[Permission]| permissions.iter().copied().collect();
        assert_eq!(summary(set(&[Permission::EditWiki])), "Darf hier nichts");
        let text = summary(set(&[Permission::ReadChat, Permission::ReadProjects]));
        assert_eq!(text, "Darf hier: Projekte lesen, Projekt-Chat lesen");
    }
}
