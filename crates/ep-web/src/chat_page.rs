//! Übersicht der Chats und der einzelne Chat.

use std::collections::BTreeSet;

use ep_core::{Area, ChatMessage, ChatTarget, Id, Permission as Right};
use ep_web_store::{
    Absence,
    app::{TempServer, TempServerState},
};
use leptos::{ev, html, prelude::*, task::spawn_local};

use crate::{
    attachment_view::{AttachmentView, LocalFile},
    browser::go_to,
    chat::{chat_name, chat_route, excerpt},
    composer::{Composer, Picked},
    format::count,
    labels::{person_name, present_people, time_text},
    markdown::Markdown,
    media::{outgoing_summary, summary},
    notification::{Permission, is_page_in_use},
    outgoing::{largest_file, project_of},
    push::{PushSwitch, is_installed, is_iphone_or_ipad},
    rights::{RightsHint, may, may_at, may_in},
    route::Route,
    session::use_session,
    state::{Data, Deletion, Dialog, app_state},
};

const NO_SERVER: &str = "Ein Chat braucht einen Server mit Konten. Hier gibt es keinen.";
/// So viele Nachrichten kommen auf einmal dazu.
const PAGE: usize = 100;
/// So nah am Ende gilt die Liste als ganz unten, in Bildpunkten.
const NEAR_END: i32 = 80;

#[component]
pub fn ChatList() -> impl IntoView {
    document().set_title("Chat, Event Planner");
    let state = app_state();
    let Some(me) = state.chat.me() else {
        return view! {
            <h1>"Chat"</h1>
            <p class="empty">{NO_SERVER}</p>
        }
        .into_any();
    };
    // Die neueste Nachricht je Chat, der Chat mit der neuesten zuerst.
    let recent = Memo::new(move |_| {
        let mut chats: Vec<(ChatTarget, ChatMessage)> = Vec::new();
        let mut known = BTreeSet::new();
        for message in state.chat.messages.read().iter().rev() {
            let chat = message.chat_for(me);
            if known.insert(chat) {
                chats.push((chat, message.clone()));
            }
        }
        chats
    });
    let direct = Memo::new(move |_| {
        let recent = recent.read();
        let chats = recent
            .iter()
            .filter(|(chat, _)| matches!(chat, ChatTarget::Person(_)));
        chats
            .map(|(chat, last)| (*chat, Some(last.clone())))
            .collect::<Vec<_>>()
    });
    let projects = Memo::new(move |_| {
        let (recent, projects) = (recent.read(), state.projects.read());
        let last = |chat| recent.iter().position(|(other, _)| *other == chat);
        let mut chats: Vec<_> = projects
            .iter()
            .map(|project| {
                let chat = ChatTarget::Project(project.id);
                let place = last(chat);
                (place, chat, place.map(|place| recent[place].1.clone()))
            })
            .collect();
        // Ohne Nachricht hinten, in der Reihenfolge der Projektliste.
        chats.sort_by_key(|(place, ..)| place.unwrap_or(usize::MAX));
        chats
            .into_iter()
            .map(|(_, chat, last)| (chat, last))
            .collect::<Vec<_>>()
    });
    let rows = |chats: Vec<(ChatTarget, Option<ChatMessage>)>| {
        let rows: Vec<_> = chats
            .into_iter()
            .map(|(chat, last)| view! { <li><ChatRow chat last /></li> })
            .collect();
        view! { <ul class="rows">{rows}</ul> }
    };
    let (reads_direct, writes_direct) = (may(Right::ReadDirect), may(Right::WriteDirect));
    let session = use_session();
    let reads_projects = Memo::new(move |_| {
        session.may(Right::ReadProjects) || session.may_in_some_project(Right::ReadProjects)
    });
    view! {
        <h1>"Chat"</h1>
        <NotificationHint />
        <section>
            <div class="head"><h2>"Direktnachrichten"</h2>
                <Show when=move || writes_direct.get()><NewDirectChat me /></Show>
            </div>
            <RightsHint area=Area::DirectMessages />
            {move || match direct.get() {
                chats if chats.is_empty() => {
                    let text = match (reads_direct.get(), writes_direct.get()) {
                        (true, true) => "Noch keine. Wähl oben eine Person aus.",
                        (true, false) => "Noch keine.",
                        (false, true) => "Wähl oben aus, wem du schreiben willst.",
                        (false, false) => "",
                    };
                    view! { <p class="soft">{text}</p> }.into_any()
                }
                chats => rows(chats).into_any(),
            }}
        </section>
        <section>
            <div class="head"><h2>"Projekte"</h2></div>
            <RightsHint area=Area::ProjectChat />
            {move || match projects.get() {
                chats if chats.is_empty() => {
                    let text = if reads_projects.get() {
                        "Jedes Projekt hat einen Chat. Noch gibt es keins."
                    } else {
                        "Jedes Projekt hat einen Chat. Um sie hier zu sehen, brauchst du auch das \
                         Recht „Projekte lesen“."
                    };
                    view! { <p class="soft">{text}</p> }.into_any()
                }
                chats => rows(chats).into_any(),
            }}
        </section>
    }
    .into_any()
}

#[component]
fn ChatRow(chat: ChatTarget, last: Option<ChatMessage>) -> impl IntoView {
    let state = app_state();
    let unread = Memo::new(move |_| state.chat.unread.read().get(&chat).copied());
    let is_muted = Memo::new(move |_| state.chat.is_muted(chat));
    let preview = move || {
        last.as_ref().map(|last| {
            let author = person_name(&state.account.read(), last.author);
            format!("{author}: {}", excerpt(&summary(last)))
        })
    };
    view! {
        <a class="row" href=chat_route(chat).to_string()>
            <span class="row-text">
                <b>{move || chat_name(state, chat)}</b>
                <span class="chat-preview">{preview}</span>
                {move || is_muted.get().then(|| view! { <span>"Stummgeschaltet"</span> })}
            </span>
            {move || {
                unread
                    .get()
                    .map(|number| {
                        view! {
                            <span class="badge" class:calm=is_muted>
                                {format!("{number} neu")}
                            </span>
                        }
                    })
            }}
        </a>
    }
}

/// Auswahl einer Person für eine Direktnachricht.
#[component]
fn NewDirectChat(me: Id) -> impl IntoView {
    let state = app_state();
    let people = Memo::new(move |_| {
        let mut people = present_people(&state.account.read());
        people.retain(|(id, _)| *id != me);
        people
    });
    let on_change = move |event: ev::Event| {
        if let Ok(person) = event_target_value(&event).parse() {
            go_to(Route::DirectChat(person));
        }
    };
    let options = move || {
        let people = people.get().into_iter();
        let options =
            people.map(|(id, name)| view! { <option value=id.to_string()>{name}</option> });
        options.collect::<Vec<_>>()
    };
    view! {
        <select class="chat-person" aria-label="Neue Direktnachricht an" on:change=on_change>
            <option value="">"Neue Nachricht an …"</option>
            {options}
        </select>
    }
}

/// Sagt, ob dieses Gerät benachrichtigt, und bietet es an.
#[component]
fn NotificationHint() -> impl IntoView {
    let permission = RwSignal::new(Permission::current());
    let ask = move |_| {
        spawn_local(async move {
            let answer = Permission::request().await;
            permission.try_set(answer);
        });
    };
    // Vielleicht war die Person gerade in den Einstellungen.
    let listener = window_event_listener(ev::visibilitychange, move |_| {
        let now = Permission::current();
        if now != permission.get_untracked() {
            permission.set(now);
        }
    });
    on_cleanup(move || listener.remove());
    // Der Schalter bleibt stehen, während die Person auf die Frage antwortet.
    let has_one_switch = Memo::new(move |_| {
        is_iphone_or_ipad()
            && matches!(permission.get(), Permission::NotAsked | Permission::Granted)
    });
    move || {
        if has_one_switch.get() {
            return view! { <PushSwitch permission /> }.into_any();
        }
        let text = match permission.get() {
            Permission::NotAsked => {
                return view! {
                    <div class="assumptions">
                        <p>
                            "Lass dich über neue Nachrichten benachrichtigen, auch wenn du gerade "
                            "etwas anderes machst. Danach kannst du sie auch für die geschlossene Website "
                            "einschalten."
                        </p>
                        <button class="button" on:click=ask>"Benachrichtigungen einschalten"</button>
                    </div>
                }
                .into_any();
            }
            Permission::Granted => {
                let text = "Benachrichtigungen sind auf diesem Gerät an, solange der Event Planner \
                            geöffnet ist.";
                return view! {
                    <p class="soft">{text}</p>
                    <PushSwitch permission />
                }
                .into_any();
            }
            Permission::Denied if is_iphone_or_ipad() => {
                "Dieses Gerät blockiert Benachrichtigungen für den Event Planner. Ändern kannst du \
                 das in den Einstellungen des Geräts unter „Mitteilungen“."
            }
            Permission::Denied => {
                "Dieser Browser blockiert Benachrichtigungen für den Event Planner. Ändern kannst \
                 du das in den Einstellungen des Browsers für diese Seite."
            }
            Permission::NeedsHttps => {
                "Benachrichtigungen erlaubt der Browser nur über HTTPS. Neues zeigt das Menü."
            }
            Permission::Unsupported if is_iphone_or_ipad() && is_installed() => {
                "Benachrichtigungen gibt es auf iPhone und iPad erst ab Version 16.4 des Systems. \
                 Neues zeigt das Menü."
            }
            Permission::Unsupported if is_iphone_or_ipad() => {
                "Auf iPhone und iPad gibt es Benachrichtigungen nur, wenn der Event Planner auf dem \
                 Home-Bildschirm liegt. Tippe im Browser auf „Teilen“ und dann auf „Zum \
                 Home-Bildschirm“. Öffne ihn danach von dort und melde dich an. Gibt es dort schon ein \
                 Symbol, das nur den Browser öffnet, lösch es vorher."
            }
            Permission::Unsupported => {
                "Dieser Browser bietet hier keine Benachrichtigungen an. Neues zeigt das Menü."
            }
            Permission::DesktopApp => {
                "Solange die App geöffnet ist, meldet sie neue Nachrichten auch, wenn du gerade etwas \
                 anderes machst. Kommt nichts an, erlaube es in den Einstellungen des Systems."
            }
        };
        view! { <p class="soft">{text}</p> }.into_any()
    }
}

/// Der Chat mit einer Person als eigene Seite.
#[component]
pub fn DirectChatPage(person: Id) -> impl IntoView {
    let state = app_state();
    let chat = ChatTarget::Person(person);
    let name = Memo::new(move |_| chat_name(state, chat));
    Effect::new(move |_| document().set_title(&format!("{}, Chat, Event Planner", name.get())));
    view! {
        <a class="back" href=Route::Chat.to_string()>"Alle Chats"</a>
        <h1>{name}</h1>
        <ChatView chat />
    }
}

#[component]
pub fn ChatView(chat: ChatTarget) -> impl IntoView {
    let state = app_state();
    let Some(me) = use_session().account_id() else {
        return view! { <p class="empty">{NO_SERVER}</p> }.into_any();
    };
    if chat == ChatTarget::Person(me) {
        return view! { <p class="empty">"Dir selbst kannst du hier nicht schreiben."</p> }
            .into_any();
    }
    let area = match chat {
        ChatTarget::Project(_) => Area::ProjectChat,
        ChatTarget::Person(_) => Area::DirectMessages,
    };
    let project = project_of(chat);
    let (may_read, may_write) = (may_at(project, area.read()), may_at(project, area.write()));
    let limit = RwSignal::new(PAGE);
    let messages = Memo::new(move |_| {
        let messages = state.chat.messages.read();
        let mut here: Vec<ChatMessage> = messages
            .iter()
            .filter(|message| message.chat_for(me) == chat)
            .cloned()
            .collect();
        let hidden = here.len().saturating_sub(limit.get());
        (hidden, here.split_off(hidden))
    });
    let list = NodeRef::<html::Div>::new();

    // Gelesen ist nur, was die Person auch sehen kann.
    let read_now = move || {
        if is_page_in_use() {
            state.chat.mark_read(chat);
        }
    };
    Effect::new(move |_| {
        messages.track();
        read_now();
    });
    let on_focus = window_event_listener(ev::focus, move |_| read_now());
    on_cleanup(move || on_focus.remove());

    // Wer unten steht, bleibt unten. Wer Älteres liest, soll nicht springen.
    let is_at_end = StoredValue::new(true);
    let on_scroll = move |_| {
        if let Some(list) = list.get_untracked() {
            let rest = list.scroll_height() - list.scroll_top() - list.client_height();
            is_at_end.set_value(rest < NEAR_END);
        }
    };
    // Nachrichten mit Dateien, die noch hochladen. Gleich danach stehen sie schon im
    // Verlauf und für einen Augenblick auch noch hier.
    let outgoing = Memo::new(move |_| {
        let all = state.outgoing.messages.read();
        let sent = state.chat.messages.read();
        let here = all.iter().filter(|message| {
            message.target == chat && !sent.iter().any(|sent| sent.id == message.id)
        });
        here.map(|message| message.id).collect::<Vec<_>>()
    });
    Effect::new(move |_| {
        messages.track();
        outgoing.track();
        if let Some(list) = list.get()
            && is_at_end.get_value()
        {
            request_animation_frame(move || list.set_scroll_top(list.scroll_height()));
        }
    });

    let picked = Picked::new(state, chat);
    let on_drop = move |event: ev::DragEvent| {
        if let Some(files) = event.data_transfer().and_then(|data| data.files()) {
            event.prevent_default();
            if may_write.get_untracked() {
                picked.add(&files);
            }
        }
    };
    let is_muted = Memo::new(move |_| state.chat.is_muted(chat));
    let absence = Memo::new(move |_| match chat {
        ChatTarget::Project(_) => None,
        ChatTarget::Person(person) => state.account.read().absent.get(&person).copied(),
    });
    let who = match chat {
        ChatTarget::Project(_) => {
            "Hier liest mit, wer in diesem Projekt das Recht „Projekt-Chat lesen“ hat."
        }
        ChatTarget::Person(_) => {
            "Nur ihr beide seht diesen Chat im Event Planner. Wer den Server betreibt, käme an \
             die gespeicherten Daten."
        }
    };
    view! {
        <section class="chat" aria-label="Chat" on:dragover=|event| event.prevent_default() on:drop=on_drop>
            <div class="head">
                <p class="soft">{who}</p>
                <button
                    class="button"
                    aria-pressed=move || if is_muted.get() { "true" } else { "false" }
                    on:click=move |_| state.chat.set_muted(chat, !is_muted.get_untracked())
                >
                    {move || if is_muted.get() { "Stumm, wieder einschalten" } else { "Stummschalten" }}
                </button>
            </div>
            {match project {
                Some(project) => view! { <RightsHint area project /> }.into_any(),
                None => view! { <RightsHint area /> }.into_any(),
            }}
            <div class="messages" node_ref=list on:scroll=on_scroll tabindex="0" role="log" aria-label="Nachrichten">
                {move || {
                    let hidden = messages.read().0;
                    (hidden > 0)
                        .then(|| {
                            view! {
                                <button class="button" on:click=move |_| limit.update(|limit| *limit += PAGE)>
                                    {format!("Ältere anzeigen ({})", count(hidden as i64, "Nachricht", "Nachrichten"))}
                                </button>
                            }
                        })
                }}
                <Show when=move || messages.read().1.is_empty() && outgoing.read().is_empty()>
                    <p class="empty">
                        {move || if may_read.get() {
                            "Noch keine Nachrichten."
                        } else {
                            "Was hier geschrieben wird, siehst du nicht."
                        }}
                    </p>
                </Show>
                <For each=move || messages.get().1 key=|message| (message.id, message.sent) let:message>
                    <Message message me />
                </For>
                <For each=move || outgoing.get() key=|id| *id let:id>
                    <Unsent id />
                </For>
            </div>
            {move || match absence.get() {
                None => view! {
                    <Show when=move || may_write.get()>
                        <Composer chat picked />
                    </Show>
                }
                .into_any(),
                Some(absence) => {
                    let text = absence_text(&chat_name(state, chat), absence);
                    view! { <p class="soft">{text}</p> }.into_any()
                }
            }}
        </section>
    }
    .into_any()
}

/// Steht anstelle des Eingabefelds.
fn absence_text(name: &str, absence: Absence) -> String {
    match absence {
        Absence::Blocked => {
            format!(
                "{name} ist gesperrt und kann hier nichts lesen. Schreiben geht erst nach dem \
                 Entsperren wieder."
            )
        }
        Absence::Deleted => {
            format!("{name} hat kein Konto mehr und bekommt keine Nachrichten.")
        }
    }
}

/// Kommt eine eigene Nachricht auch ohne Hauptserver an?
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LocalWay {
    /// Über den temporären Server.
    Goes,
    /// Er ist da, gibt aber genau diese nicht weiter.
    Waits,
    /// Es gibt gerade keinen.
    Absent,
}

fn local_way(temp_server: &TempServer, target: ChatTarget, has_files: bool) -> LocalWay {
    let is_used = matches!(
        temp_server.state,
        TempServerState::Hosting | TempServerState::Connected
    );
    match target {
        ChatTarget::Project(project) if temp_server.chats.contains(&project.to_string()) => {
            // Ein PC mit einer älteren App nimmt keine Dateien im Chat.
            if has_files && !temp_server.chat_files.contains(&project.to_string()) {
                LocalWay::Waits
            } else {
                LocalWay::Goes
            }
        }
        ChatTarget::Person(person) if temp_server.direct_messages.contains(&person.to_string()) => {
            if has_files && !temp_server.direct_files.contains(&person.to_string()) {
                LocalWay::Waits
            } else {
                LocalWay::Goes
            }
        }
        ChatTarget::Person(_) if is_used => LocalWay::Waits,
        _ => LocalWay::Absent,
    }
}

#[component]
fn Message(message: ChatMessage, me: Id) -> impl IntoView {
    let state = app_state();
    let is_admin = use_session().is_admin;
    let is_own = message.author == me;
    let (author, object) = (message.author, ChatMessage::object(message.id));
    let is_waiting = Memo::new(move |_| {
        state.data.with(
            |data| matches!(data, Data::Ready(snapshot) if snapshot.waiting.contains(&object)),
        )
    });
    let for_delete = message.clone();
    let may_delete = {
        let message = message.clone();
        let may_write = match message.target {
            ChatTarget::Project(project) => may_in(project, Right::WriteChat),
            ChatTarget::Person(_) => may(Right::WriteDirect),
        };
        move || may_write.get() && message.may_delete(me, is_admin.get())
    };
    let (target, has_files) = (message.target, !message.attachments.is_empty());
    let session = use_session();
    let local_way = Memo::new(move |_| {
        session
            .temp_server
            .with(|temp_server| local_way(temp_server, target, has_files))
    });
    let waiting_text = move || {
        if !is_own {
            "Der Hauptserver hat diese Nachricht noch nicht bestätigt."
        } else {
            match local_way.get() {
                LocalWay::Goes => {
                    "Geht an die Geräte am temporären Server. Endgültig bestätigt sie erst der \
                     Hauptserver, sobald er erreichbar ist."
                }
                LocalWay::Waits => "Kommt erst über den Hauptserver an.",
                LocalWay::Absent => "Wird gesendet, sobald der Server erreichbar ist.",
            }
        }
    };
    let files: Vec<_> = (0..)
        .zip(message.attachments.clone())
        .map(|(number, attachment)| {
            view! { <AttachmentView message=message.id target number attachment is_waiting /> }
        })
        .collect();
    let label = format!("Löschen: {}", excerpt(&summary(&message)));
    let delete = move |_| {
        let deletion = Deletion::Message(for_delete.clone());
        state.dialog.set(Some(Dialog::Delete(deletion)));
    };
    view! {
        <article class="message" class:own=is_own>
            <div class="message-head">
                <p>
                    <b>{move || person_name(&state.account.read(), author)}</b>
                    " "
                    <span class="soft">{time_text(message.sent.time())}</span>
                </p>
                <Show when=may_delete>
                    <button class="button small" aria-label=label.clone() on:click=delete.clone()>
                        "Löschen"
                    </button>
                </Show>
            </div>
            {files}
            {(!message.text.is_empty()).then(|| view! { <Markdown text=message.text /> })}
            <Show when=move || is_waiting.get()>
                <p class="soft">{waiting_text}</p>
            </Show>
        </article>
    }
}

/// Eine eigene Nachricht, deren Dateien noch nicht beim Server sind.
#[component]
fn Unsent(id: Id) -> impl IntoView {
    let state = app_state();
    let outgoing = state.outgoing;
    let session = use_session();
    let message = outgoing.messages.with_untracked(|messages| {
        let mut messages = messages.iter();
        messages.find(|message| message.id == id).cloned()
    })?;
    let label = format!("Verwerfen: {}", excerpt(&outgoing_summary(&message)));
    let largest = largest_file(&message);
    let target = message.target;
    let files: Vec<_> = message
        .files
        .into_iter()
        .map(|file| view! { <LocalFile file /> })
        .collect();
    let problem = Memo::new(move |_| outgoing.problems.read().get(&id).cloned());
    let share = Memo::new(move |_| {
        let progress = outgoing
            .progress
            .get()
            .filter(|(sending, _)| *sending == id);
        progress.map(|(_, share)| share)
    });
    let status = move || {
        if let Some(problem) = problem.get() {
            format!("Nicht gesendet. {problem}")
        } else if let Some(share) = share.get() {
            format!("Wird gesendet, {:.0} %", (share * 100.0).floor())
        } else if session.is_provisional.get() {
            "Wird gesendet, sobald Server 1 wieder da ist.".to_owned()
        } else if session.can_load(largest) || session.sends_chat_to_pc(target, largest) {
            "Wird gleich gesendet.".to_owned()
        } else if let Some(reason) = session.too_large(largest) {
            reason
        } else {
            "Wird gesendet, sobald der Server erreichbar ist.".to_owned()
        }
    };
    let discard = move |_| {
        spawn_local(async move {
            if let Err(error) = outgoing.discard(id).await {
                state.alert.set(Some(format!("Nicht verworfen. {error}")));
            }
        });
    };
    Some(view! {
        <article class="message own">
            {files}
            {(!message.text.is_empty()).then(|| view! { <Markdown text=message.text /> })}
            <p class:problem=move || problem.read().is_some() class="soft">{status}</p>
            <Show when=move || share.read().is_some()>
                <progress aria-label="Hochladen" max="1" value=move || share.get().unwrap_or_default().to_string()></progress>
            </Show>
            <div class="message-actions">
                <Show when=move || problem.read().is_some()>
                    <button class="button small" on:click=move |_| outgoing.retry(id)>"Noch einmal versuchen"</button>
                </Show>
                <button class="button small" aria-label=label on:click=discard>"Verwerfen"</button>
            </div>
        </article>
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hint_says_what_the_temp_server_passes_on() {
        let [gala, alex, zoe, old] = [1, 2, 3, 4].map(Id::from_u128);
        let mut server = TempServer {
            state: TempServerState::Connected,
            chats: vec![gala.to_string(), old.to_string()],
            chat_files: vec![gala.to_string()],
            direct_messages: vec![alex.to_string()],
            ..TempServer::default()
        };
        let person = ChatTarget::Person;
        assert_eq!(local_way(&server, person(alex), false), LocalWay::Goes);
        assert_eq!(local_way(&server, person(alex), true), LocalWay::Waits);
        server.direct_files = vec![alex.to_string()];
        assert_eq!(local_way(&server, person(alex), true), LocalWay::Goes);
        assert_eq!(local_way(&server, person(zoe), false), LocalWay::Waits);
        assert_eq!(local_way(&server, person(zoe), true), LocalWay::Waits);
        let project = ChatTarget::Project;
        assert_eq!(local_way(&server, project(gala), false), LocalWay::Goes);
        assert_eq!(local_way(&server, project(gala), true), LocalWay::Goes);
        assert_eq!(local_way(&server, project(old), false), LocalWay::Goes);
        assert_eq!(local_way(&server, project(old), true), LocalWay::Waits);
        assert_eq!(local_way(&server, project(zoe), false), LocalWay::Absent);
        server = TempServer::default();
        assert_eq!(local_way(&server, person(alex), false), LocalWay::Absent);
    }
}
