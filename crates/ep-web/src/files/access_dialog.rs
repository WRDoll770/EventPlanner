//! Wer eine Datei oder einen Ordner sieht: Freigaben für Personen und Links nach
//! außen. Beides kennt nur der Server.

use std::collections::BTreeSet;

use ep_core::{Date, FileNode, Id, NodeKind, ObjectRef, Permission, WallTime};
use ep_web_store::Absence;
use leptos::{ev, prelude::*, task::spawn_local};

use super::{is_known_to_server, read, shown_name};
use crate::{
    api::{
        ApiError,
        shares::{self, Link, LinkAccess, Links, Origin, PersonShare, Protection, Shares},
    },
    browser::start_of_day,
    copy_row::CopyRow,
    dialog::DialogFrame,
    form::{Field, described, focus, is_unreadable},
    labels::{present_people, time_text},
    rights::may_in,
    session::{Connection, use_session},
    state::app_state,
};

const PERSON: &str = "share-person";
const KIND: &str = "link-kind";
const PASSWORD: &str = "link-password";
const END: &str = "link-end";
const LINKS: &str = "links-title";
/// So kurz darf ein Passwort sein. Der Server prüft dasselbe.
const SHORTEST_PASSWORD: usize = 8;

const KINDS: [(Protection, &str, &str); 3] = [
    (Protection::Open, "open", "Alle, die den Link haben"),
    (
        Protection::Password,
        "password",
        "Alle mit Link und Passwort",
    ),
    (
        Protection::SignIn,
        "sign-in",
        "Alle, die hier ein Konto haben",
    ),
];

/// Was der Server zuletzt über einen Eintrag gesagt hat.
#[derive(Clone, Copy)]
struct Access {
    entry: ObjectRef,
    shares: RwSignal<Option<Shares>>,
    links: RwSignal<Option<Links>>,
    problem: RwSignal<Option<String>>,
    /// Läuft gerade eine Änderung?
    is_busy: RwSignal<bool>,
}

impl Access {
    /// Das Fenster kann inzwischen zu sein.
    async fn load(self) {
        let result = async {
            let shares = shares::shares(self.entry).await?;
            Ok::<_, ApiError>((shares, shares::links(self.entry).await?))
        };
        match result.await {
            Ok((shares, links)) => {
                self.shares.try_set(Some(shares));
                self.links.try_set(Some(links));
            }
            Err(error) => {
                self.problem.try_set(Some(error.text()));
            }
        }
    }

    /// Führt eine Änderung aus und lädt danach neu, auch nach einem Fehler: Ging
    /// nur die Antwort verloren, gilt die Änderung trotzdem.
    fn change<F>(self, work: F, failed: &'static str, on_done: impl FnOnce() + 'static)
    where
        F: Future<Output = Result<(), ApiError>> + 'static,
    {
        if self.is_busy.get_untracked() {
            return;
        }
        self.is_busy.set(true);
        self.problem.set(None);
        spawn_local(async move {
            let result = work.await;
            self.load().await;
            self.is_busy.try_set(false);
            match result {
                Ok(()) => on_done(),
                Err(error) => {
                    self.problem
                        .try_set(Some(format!("{failed} {}", error.text())));
                }
            }
        });
    }
}

#[component]
pub fn AccessDialog(node: FileNode) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let access = Access {
        entry: node.object,
        shares: RwSignal::new(None),
        links: RwSignal::new(None),
        problem: RwSignal::new(None),
        is_busy: RwSignal::new(false),
    };
    let is_online = Memo::new(move |_| session.connection.get() == Connection::Online);
    let is_known = is_known_to_server(&node);
    Effect::new(move || {
        // Vorher hieße es, die Datei gäbe es nicht.
        if is_known.get() {
            access.problem.set(None);
            spawn_local(access.load());
        }
    });
    let form = LinkForm::default();
    let is_dirty = move |()| !form.password.read_untracked().is_empty();
    let is_loaded = Memo::new(move |_| access.shares.read().is_some());
    let what = match node.kind {
        NodeKind::Folder => format!(
            "Für den Ordner „{}“ und alles, was darin liegt.",
            shown_name(&node)
        ),
        NodeKind::File(_) => format!("Für die Datei „{}“.", shown_name(&node)),
    };
    view! {
        <DialogFrame title="Zugriff" is_dirty on_close=move |()| state.dialog.set(None)>
            <div class="access">
                <p>{what}</p>
                <p role="alert" class="problem">{access.problem}</p>
                {move || match (is_online.get(), is_known.get(), is_loaded.get()) {
                    (false, _, _) => view! {
                        <p role="status">
                            "Wer Zugriff hat, weiß nur der Server. Zum Ansehen und Freigeben brauchst du eine Verbindung zu ihm."
                        </p>
                    }
                        .into_any(),
                    (true, false, _) => view! {
                        <p role="status">
                            {match node.kind {
                                NodeKind::Folder => "Das geht, sobald der Ordner beim Server ist.",
                                NodeKind::File(_) => "Das geht, sobald die Datei beim Server ist.",
                            }}
                        </p>
                    }
                        .into_any(),
                    (true, true, false) => view! {
                        <p role="status" class="soft">
                            {move || access.problem.read().is_none().then_some("Wird geladen …")}
                        </p>
                    }
                        .into_any(),
                    (true, true, true) => view! {
                        <WriteHint project=access.entry.project />
                        <PeopleSection access />
                        <LinkSection access form />
                    }
                        .into_any(),
                }}
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| state.dialog.set(None)>
                        "Schließen"
                    </button>
                </div>
            </div>
        </DialogFrame>
    }
}

/// Sagt, warum sich hier nichts ändern lässt.
#[component]
fn WriteHint(project: Id) -> impl IntoView {
    let may_write = may_in(project, Permission::WriteFiles);
    view! {
        <Show when=move || !may_write.get()>
            <p class="rights-hint">
                "Du darfst hier nur ansehen, wer Zugriff hat. Zum Ändern fehlt dir das Recht „Dateien schreiben“."
            </p>
        </Show>
    }
}

/// Eine Person mit allen Gründen, aus denen sie den Eintrag sieht.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Reader {
    account: Id,
    name: String,
    is_direct: bool,
    /// Freigegebene Ordner darüber. `None` steht für einen, den die angemeldete
    /// Person nicht sehen darf.
    folders: Vec<Option<Id>>,
}

/// Fasst die Freigaben je Person zusammen, nach Namen geordnet.
fn readers(shares: &[PersonShare]) -> Vec<Reader> {
    let mut readers: Vec<Reader> = Vec::new();
    for share in shares {
        let at = readers
            .iter()
            .position(|reader| reader.account == share.account)
            .unwrap_or_else(|| {
                readers.push(Reader {
                    account: share.account,
                    name: share.name.clone(),
                    is_direct: false,
                    folders: Vec::new(),
                });
                readers.len() - 1
            });
        match share.origin {
            Origin::Direct => readers[at].is_direct = true,
            Origin::Folder(folder) => readers[at].folders.push(folder),
        }
    }
    readers.sort_by_cached_key(|reader| (reader.name.to_lowercase(), reader.account));
    readers
}

/// Zum Beispiel „Über den Ordner „Licht““.
fn folder_text(access: Access, folder: Option<Id>) -> String {
    let state = app_state();
    let files = untrack(|| read(state, access.entry.project));
    match folder.and_then(|id| files.nodes.get(&id)) {
        Some(node) => format!("Über den Ordner „{}“", shown_name(node)),
        None => "Über einen Ordner darüber".to_owned(),
    }
}

#[component]
fn PeopleSection(access: Access) -> impl IntoView {
    let state = app_state();
    let may_change =
        Memo::new(move |_| (access.shares.read().as_ref()).is_some_and(|shares| shares.may_change));
    let list = Memo::new(move |_| {
        let shares = access.shares.read();
        shares
            .as_ref()
            .map(|shares| readers(&shares.people))
            .unwrap_or_default()
    });
    let choices = Memo::new(move |_| {
        let list = list.read();
        let direct: BTreeSet<Id> = list
            .iter()
            .filter(|reader| reader.is_direct)
            .map(|reader| reader.account)
            .collect();
        let mut people = present_people(&state.account.read());
        people.retain(|(id, _)| !direct.contains(id));
        people
    });
    let chosen = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        let Ok(account) = chosen.read_untracked().parse::<Id>() else {
            error.set(Some("Bitte wähl eine Person aus.".to_owned()));
            focus(PERSON);
            return;
        };
        error.set(None);
        let work = shares::share(access.entry, account, true);
        access.change(work, "Nicht freigegeben.", move || {
            chosen.try_set(String::new());
            state.notify("Freigegeben.");
        });
    };
    view! {
        <section class="access-part">
            <h3>"Personen"</h3>
            <p class="hint">
                "Admins und alle mit dem Recht „Alle Dateien lesen“ haben immer Zugriff, auch wenn sie hier nicht stehen."
            </p>
            {move || {
                let list = list.get();
                if list.is_empty() {
                    return view! { <p class="soft">"Noch für niemanden freigegeben."</p> }.into_any();
                }
                let rows = list
                    .into_iter()
                    .map(|reader| view! { <ReaderRow reader access may_change /> })
                    .collect_view();
                view! { <ul class="rows" aria-label="Freigegeben für">{rows}</ul> }.into_any()
            }}
            <Show when=move || may_change.get()>
                <form novalidate class="access-form" on:submit=on_submit>
                    <Field id=PERSON label="Freigeben für" error=error>
                        <select
                            {..described(PERSON, error.into())}
                            id=PERSON
                            prop:value=chosen
                            on:change=move |event| chosen.set(event_target_value(&event))
                        >
                            <option value="">"Person auswählen"</option>
                            {move || {
                                choices
                                    .get()
                                    .into_iter()
                                    .map(|(id, name)| view! { <option value=id.to_string()>{name}</option> })
                                    .collect_view()
                            }}
                        </select>
                    </Field>
                    <button type="submit" class="button primary" disabled=access.is_busy>
                        "Freigeben"
                    </button>
                </form>
            </Show>
        </section>
    }
}

#[component]
fn ReaderRow(reader: Reader, access: Access, may_change: Memo<bool>) -> impl IntoView {
    let state = app_state();
    let Reader {
        account,
        name,
        is_direct,
        folders,
    } = reader;
    let reasons = is_direct
        .then(|| "Direkt freigegeben".to_owned())
        .into_iter()
        .chain(folders.iter().map(|folder| folder_text(access, *folder)))
        .map(|reason| view! { <span>{reason}</span> })
        .collect_view();
    let blocked = move || {
        // Mit einem gelöschten Konto verschwinden auch dessen Freigaben.
        let is_blocked = state.account.read().absent.get(&account) == Some(&Absence::Blocked);
        is_blocked.then(|| view! { <span>"Gerade gesperrt"</span> })
    };
    let label = format!("Zurücknehmen: {name}");
    let keeps_access = !folders.is_empty();
    let shown = name.clone();
    let stop = move |_| {
        let name = name.clone();
        let work = shares::share(access.entry, account, false);
        access.change(work, "Nicht zurückgenommen.", move || {
            state.notify(if keeps_access {
                format!("Zurückgenommen. {name} hat über einen Ordner weiter Zugriff.")
            } else {
                "Zurückgenommen.".to_owned()
            });
        });
    };
    view! {
        <li class="row entry">
            <div class="row-text">
                <b>{shown}</b>
                {reasons}
                {blocked}
            </div>
            <Show when=move || is_direct && may_change.get()>
                <button
                    type="button"
                    class="button"
                    aria-label=label.clone()
                    disabled=access.is_busy
                    on:click=stop.clone()
                >
                    "Zurücknehmen"
                </button>
            </Show>
        </li>
    }
}

/// Eingaben für einen neuen Link. Sie gehören dem Fenster, damit sie beim
/// Neuladen der Liste stehen bleiben.
#[derive(Clone, Copy, Default)]
struct LinkForm {
    protection: RwSignal<Protection>,
    password: RwSignal<String>,
    /// Letzter Tag, an dem der Link gilt. Leer heißt unbegrenzt.
    end: RwSignal<String>,
    password_error: RwSignal<Option<String>>,
    end_error: RwSignal<Option<String>>,
}

/// Der erste Tag, an dem der Link nicht mehr gilt.
fn first_day_without(end: &str) -> Option<Date> {
    let last = Date::from_iso(end)?.to_day()?;
    last.next().map(Date::from)
}

impl LinkForm {
    /// Das Ablaufdatum, oder nichts, wenn die Eingaben nicht passen.
    fn check(self) -> Option<Option<WallTime>> {
        let needs_password = self.protection.get_untracked() == Protection::Password;
        let length = self.password.read_untracked().chars().count();
        self.password_error.set(
            (needs_password && length < SHORTEST_PASSWORD)
                .then(|| format!("Das Passwort braucht mindestens {SHORTEST_PASSWORD} Zeichen.")),
        );
        let text = self.end.get_untracked();
        let end = if text.is_empty() && !is_unreadable(END) {
            Ok(None)
        } else {
            first_day_without(&text)
                .map(start_of_day)
                .map(Some)
                .ok_or("Bitte gib ein ganzes Datum ein oder lass das Feld leer.")
        };
        let end = end.and_then(|end| match end {
            Some(end) if end <= now() => Err("Dieser Tag ist schon vorbei."),
            end => Ok(end),
        });
        self.end_error.set(end.err().map(str::to_owned));
        if self.password_error.read_untracked().is_some() {
            focus(PASSWORD);
            return None;
        }
        if end.is_err() {
            focus(END);
        }
        end.ok()
    }

    /// Geht auch, wenn das Fenster inzwischen zu ist.
    fn clear(self) {
        self.protection.try_set(Protection::default());
        self.password.try_set(String::new());
        self.end.try_set(String::new());
    }
}

fn now() -> WallTime {
    WallTime::from_unix_millis(js_sys::Date::now() as u64)
}

#[component]
fn LinkSection(access: Access, form: LinkForm) -> impl IntoView {
    let state = app_state();
    let links = Memo::new(move |_| {
        let links = access.links.read();
        links
            .as_ref()
            .map(|links| links.links.clone())
            .unwrap_or_default()
    });
    let may_change =
        Memo::new(move |_| (access.links.read().as_ref()).is_some_and(|links| links.may_change));
    let (may_write, may_download) = (
        may_in(access.entry.project, Permission::WriteFiles),
        may_in(access.entry.project, Permission::DownloadFiles),
    );
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        let Some(end) = form.check() else {
            return;
        };
        let work = async move {
            let password = form.password.try_get_untracked().unwrap_or_default();
            shares::create_link(
                access.entry,
                form.protection.get_untracked(),
                &password,
                end,
            )
            .await
        };
        access.change(work, "Kein Link erstellt.", move || {
            form.clear();
            focus(LINKS);
            state.notify("Link erstellt. Jetzt kannst du ihn kopieren.");
        });
    };
    let options = move || {
        KINDS
            .map(|(_, value, label)| view! { <option value=value>{label}</option> })
            .collect_view()
    };
    let kind = move || {
        let kind = form.protection.get();
        let found = KINDS.iter().find(|(protection, ..)| *protection == kind);
        found.map(|(_, value, _)| *value)
    };
    let on_kind = move |event: ev::Event| {
        let chosen = event_target_value(&event);
        if let Some((kind, ..)) = KINDS.iter().find(|(_, value, _)| *value == chosen) {
            form.protection.set(*kind);
        }
    };
    let LinkForm {
        password,
        end,
        password_error,
        end_error,
        ..
    } = form;
    let no_error = Signal::stored(None::<String>);
    view! {
        <section class="access-part">
            <h3 id=LINKS tabindex="-1">"Links nach außen"</h3>
            {move || {
                let links = links.get();
                if links.is_empty() {
                    return view! { <p class="soft">"Es gibt keinen Link."</p> }.into_any();
                }
                let rows = links
                    .into_iter()
                    .map(|link| view! { <LinkRow link access /> })
                    .collect_view();
                view! { <ul class="rows" aria-label="Links nach außen">{rows}</ul> }.into_any()
            }}
            // Fehlt auch das Recht zu schreiben, steht das schon oben.
            <Show when=move || may_write.get() && !may_download.get()>
                <p class="rights-hint">
                    "Über einen Link lässt sich die Datei herunterladen. Um Links zu erstellen oder zurückzunehmen, brauchst du darum selbst das Recht „Dateien herunterladen“."
                </p>
            </Show>
            <Show when=move || may_change.get()>
                <form novalidate class="access-form" on:submit=on_submit>
                    <Field id=KIND label="Wer darf den neuen Link öffnen?" error=no_error>
                        <select id=KIND prop:value=kind on:change=on_kind>{options()}</select>
                    </Field>
                    <Show when=move || form.protection.get() == Protection::Password>
                        <Field id=PASSWORD label="Passwort, mindestens 8 Zeichen" error=password_error>
                            // Sichtbar, denn die Person muss es weitergeben.
                            <input
                                {..described(PASSWORD, password_error.into())}
                                id=PASSWORD
                                autocomplete="off"
                                autocapitalize="none"
                                spellcheck="false"
                                maxlength="256"
                                bind:value=password
                            />
                        </Field>
                        <p class="hint">
                            "Schick das Passwort getrennt vom Link. Hier lässt es sich später nicht mehr ansehen."
                        </p>
                    </Show>
                    <Field id=END label="Gilt bis, leer heißt unbegrenzt" error=end_error>
                        <input
                            {..described(END, end_error.into())}
                            id=END
                            type="date"
                            max="9999-12-30"
                            bind:value=end
                        />
                    </Field>
                    <button type="submit" class="button primary" disabled=access.is_busy>
                        "Link erstellen"
                    </button>
                </form>
            </Show>
        </section>
    }
}

/// Wie lange ein Link gilt oder galt.
fn validity(link: &Link) -> String {
    let Some(end) = link.expires_at else {
        return "Gilt unbegrenzt".to_owned();
    };
    // Er endet mit dem Tag, nicht erst am nächsten.
    let last = WallTime::from_unix_millis(end.as_unix_millis().saturating_sub(1));
    let last = time_text(last);
    if link.is_expired {
        format!("Abgelaufen am {last}")
    } else {
        format!("Gilt bis {last}")
    }
}

#[component]
fn LinkRow(link: Link, access: Access) -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let asks = RwSignal::new(false);
    let found = KINDS
        .iter()
        .find(|(protection, ..)| *protection == link.protection);
    let kind = found.map(|(_, _, label)| *label);
    let origin = match link.origin {
        Origin::Direct => None,
        Origin::Folder(folder) => Some(folder_text(access, folder)),
    };
    let created = match &link.created_by {
        Some(name) => format!("Erstellt am {} von {name}", time_text(link.created_at)),
        None => format!("Erstellt am {}", time_text(link.created_at)),
    };
    let address =
        (link.access.as_ref())
            .filter(|_| !link.is_expired)
            .map(|LinkAccess { path, .. }| {
                let server = session.server.get_untracked();
                format!("{}{path}", server.trim_end_matches('/'))
            });
    let copy = address.map(|address| {
        view! { <dl class="copy-rows"><CopyRow name="Link" value=address /></dl> }
    });
    let id = StoredValue::new(link.access.as_ref().map(|access| access.id.clone()));
    let revoke = move |_| {
        let Some(id) = id.get_value() else {
            return;
        };
        let work = async move { shares::revoke_link(&id).await };
        access.change(work, "Nicht zurückgenommen.", move || {
            state.notify("Der Link gilt nicht mehr.");
        });
    };
    let is_expired = link.is_expired;
    let buttons = move || {
        id.read_value().as_ref()?;
        Some(if asks.get() {
            view! {
                <p role="alert">"Der Link geht danach nie wieder. Zurücknehmen?"</p>
                <button type="button" class="button danger" disabled=access.is_busy on:click=revoke>
                    "Ja, zurücknehmen"
                </button>
                <button type="button" class="button" on:click=move |_| asks.set(false)>
                    "Behalten"
                </button>
            }
            .into_any()
        } else if is_expired {
            view! {
                <button type="button" class="button" disabled=access.is_busy on:click=revoke>
                    "Aus der Liste entfernen"
                </button>
            }
            .into_any()
        } else {
            view! {
                <button type="button" class="button" on:click=move |_| asks.set(true)>
                    "Link zurücknehmen"
                </button>
            }
            .into_any()
        })
    };
    view! {
        <li class="link">
            <div class="row-text">
                <b>{kind}</b>
                {origin.map(|origin| view! { <span>{origin}</span> })}
                <span class:problem=is_expired>{validity(&link)}</span>
                <span>{created}</span>
            </div>
            {copy}
            <div class="link-actions">{buttons}</div>
        </li>
    }
}

/// Was sich beim Verschieben am Zugriff ändert.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct MoveEffect {
    gains: Vec<String>,
    loses: Vec<String>,
    links_added: usize,
    links_removed: usize,
}

/// `target` ist der Zugriff auf den neuen Ordner. Er fehlt auf der obersten Ebene.
fn move_effect(entry: (&Shares, &Links), target: Option<(&Shares, &Links)>) -> MoveEffect {
    let (shares, links) = entry;
    let before = readers(&shares.people);
    let there = target
        .map(|(shares, _)| readers(&shares.people))
        .unwrap_or_default();
    let keeps =
        |reader: &Reader| reader.is_direct || there.iter().any(|one| one.account == reader.account);
    let is_new = |reader: &Reader| before.iter().all(|one| one.account != reader.account);
    let names = |list: &[Reader], wanted: &dyn Fn(&Reader) -> bool| {
        let wanted = list.iter().filter(|reader| wanted(reader));
        wanted.map(|reader| reader.name.clone()).collect()
    };
    // Nicht jeder Link hat eine Kennung, die die Person sehen darf. Der Zeitpunkt
    // samt Person unterscheidet sie genauso.
    let key = |link: &Link| (link.created_at, link.created_by.clone(), link.protection);
    let (from, to): (Vec<_>, Vec<_>) = (
        (links.links.iter())
            .filter(|link| !link.is_expired && link.origin != Origin::Direct)
            .map(key)
            .collect(),
        target
            .iter()
            .flat_map(|(_, links)| &links.links)
            .filter(|link| !link.is_expired)
            .map(key)
            .collect(),
    );
    MoveEffect {
        gains: names(&there, &is_new),
        loses: names(&before, &|reader| !keeps(reader)),
        links_added: to.iter().filter(|link| !from.contains(link)).count(),
        links_removed: from.iter().filter(|link| !to.contains(link)).count(),
    }
}

impl MoveEffect {
    fn sentences(&self) -> Vec<String> {
        let links = |count: usize| match count {
            1 => "Ein Link nach außen führt".to_owned(),
            count => format!("{count} Links nach außen führen"),
        };
        let mut sentences = Vec::new();
        if !self.gains.is_empty() {
            let names = self.gains.join(", ");
            sentences.push(format!("Durch den neuen Ordner freigegeben für: {names}."));
        }
        if !self.loses.is_empty() {
            let names = self.loses.join(", ");
            sentences.push(format!("Nicht mehr freigegeben für: {names}."));
        }
        if self.links_added > 0 {
            sentences.push(format!("{} danach auch dorthin.", links(self.links_added)));
        }
        if self.links_removed > 0 {
            sentences.push(format!(
                "{} danach nicht mehr dorthin.",
                links(self.links_removed)
            ));
        }
        if sentences.is_empty() {
            sentences.push("Am Zugriff ändert sich dadurch nichts.".to_owned());
        }
        sentences
    }
}

async fn ask_effect(entry: ObjectRef, target: Option<Id>) -> Result<MoveEffect, ApiError> {
    let ask = async |entry| {
        Ok::<_, ApiError>((shares::shares(entry).await?, shares::links(entry).await?))
    };
    let (shares, links) = ask(entry).await?;
    let target = match target {
        None => None,
        Some(folder) => Some(ask(FileNode::object(entry.project, folder)).await?),
    };
    let target = target.as_ref().map(|(shares, links)| (shares, links));
    Ok(move_effect((&shares, &links), target))
}

/// Sagt vor dem Verschieben, wer dadurch Zugriff bekommt oder verliert.
#[component]
pub fn MoveHint(
    entry: ObjectRef,
    /// Der Ordner, in dem der Eintrag jetzt liegt.
    place: Option<Id>,
    /// Der ausgewählte.
    wanted: RwSignal<Option<Id>>,
) -> impl IntoView {
    let session = use_session();
    let text = RwSignal::new(None::<String>);
    let is_moving = Memo::new(move |_| wanted.get() != place);
    let is_online = Memo::new(move |_| session.connection.get() == Connection::Online);
    let has_server = Memo::new(move |_| session.connection.get() != Connection::NoServer);
    Effect::new(move || {
        let target = wanted.get();
        if !is_moving.get() || !has_server.get() {
            text.set(None);
            return;
        }
        const UNKNOWN: &str = "Beim Verschieben ändern sich auch die Freigaben über Ordner. Wer \
                               danach Zugriff hat, lässt sich gerade nicht zeigen.";
        if !is_online.get() {
            text.set(Some(UNKNOWN.to_owned()));
            return;
        }
        text.set(Some("Prüft, wer danach Zugriff hat …".to_owned()));
        spawn_local(async move {
            let effect = ask_effect(entry, target).await;
            // Inzwischen kann ein anderer Ordner ausgewählt sein.
            if wanted.try_get_untracked() == Some(target) {
                text.try_set(Some(match effect {
                    Ok(effect) => effect.sentences().join(" "),
                    Err(_) => UNKNOWN.to_owned(),
                }));
            }
        });
    });
    view! { <p role="status" class="hint">{text}</p> }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LIGHT: Id = Id::from_u128(20);

    fn share(account: u128, name: &str, origin: Origin) -> PersonShare {
        PersonShare {
            account: Id::from_u128(account),
            name: name.to_owned(),
            origin,
        }
    }

    fn shares(people: Vec<PersonShare>) -> Shares {
        Shares {
            may_change: true,
            people,
        }
    }

    fn link(created_at: u64, origin: Origin) -> Link {
        Link {
            access: None,
            protection: Protection::Open,
            expires_at: None,
            is_expired: false,
            created_at: WallTime::from_unix_millis(created_at),
            created_by: None,
            origin,
        }
    }

    fn links(links: Vec<Link>) -> Links {
        Links {
            may_change: true,
            links,
        }
    }

    #[test]
    fn every_person_appears_once_with_all_reasons() {
        let folder = Origin::Folder(Some(LIGHT));
        let list = readers(&[
            share(1, "zoe", Origin::Direct),
            share(2, "Alex", folder),
            share(1, "zoe", folder),
            share(1, "zoe", Origin::Folder(None)),
        ]);
        let [alex, zoe] = &list[..] else {
            panic!("{list:?}");
        };
        assert_eq!((alex.name.as_str(), alex.is_direct), ("Alex", false));
        assert!(zoe.is_direct);
        assert_eq!(zoe.folders, [Some(LIGHT), None]);
    }

    #[test]
    fn moving_tells_who_gains_and_loses_access() {
        let folder = Origin::Folder(None);
        // Zoe direkt, Alex und Kim nur über den bisherigen Ordner.
        let entry = shares(vec![
            share(1, "Zoe", Origin::Direct),
            share(2, "Alex", folder),
            share(3, "Kim", folder),
        ]);
        let entry_links = links(vec![
            link(1, Origin::Direct),
            link(2, folder),
            link(3, folder),
        ]);
        // Kim sieht auch den neuen, Robin nur den neuen. Der dritte Link hängt an
        // einem Ordner über beiden.
        let target = shares(vec![
            share(3, "Kim", Origin::Direct),
            share(4, "Robin", folder),
            share(1, "Zoe", Origin::Direct),
        ]);
        let expired = Link {
            is_expired: true,
            ..link(5, Origin::Direct)
        };
        let target_links = links(vec![link(4, Origin::Direct), expired, link(3, folder)]);
        let effect = move_effect((&entry, &entry_links), Some((&target, &target_links)));
        let expected = MoveEffect {
            gains: vec!["Robin".to_owned()],
            loses: vec!["Alex".to_owned()],
            links_added: 1,
            links_removed: 1,
        };
        assert_eq!(effect, expected);

        // Auf der obersten Ebene bleibt nur, was am Eintrag selbst hängt.
        let effect = move_effect((&entry, &entry_links), None);
        assert_eq!(effect.loses, ["Alex", "Kim"]);
        assert_eq!((effect.links_added, effect.links_removed), (0, 2));
        assert!(effect.gains.is_empty());
    }

    #[test]
    fn nothing_changes_without_shared_folders() {
        let entry = shares(vec![share(1, "Zoe", Origin::Direct)]);
        let entry_links = links(vec![link(1, Origin::Direct)]);
        let effect = move_effect((&entry, &entry_links), None);
        assert_eq!(effect, MoveEffect::default());
        assert_eq!(
            effect.sentences(),
            ["Am Zugriff ändert sich dadurch nichts."]
        );
    }

    #[test]
    fn link_ends_with_the_chosen_day() {
        let day = |text| first_day_without(text);
        assert_eq!(day("2026-12-31"), Date::from_iso("2027-01-01"));
        assert_eq!(day("2028-02-28"), Date::from_iso("2028-02-29"));
        assert_eq!(day("2027-02-29"), None);
        assert_eq!(day("morgen"), None);
    }
}
