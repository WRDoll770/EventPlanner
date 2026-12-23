//! Übersicht der Chats und der einzelne Chat.

use std::{collections::BTreeSet, convert::Infallible};

use ep_core::{ChatMessage, ChatTarget, Id};
use ep_web_store::{Absence, new_id};
use leptos::{ev, html, prelude::*, task::spawn_local};

use crate::{
    browser::{go_to, has_touch_keyboard},
    chat::{chat_name, chat_route, excerpt},
    format::count,
    labels::{person_name, time_text},
    notification::{Permission, is_page_in_use},
    route::Route,
    session::use_session,
    state::{Data, Deletion, Dialog, app_state, on},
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
    view! {
        <h1>"Chat"</h1>
        <NotificationHint />
        <section>
            <div class="head"><h2>"Direktnachrichten"</h2><NewDirectChat me /></div>
            {move || match direct.get() {
                chats if chats.is_empty() => {
                    view! { <p class="soft">"Noch keine. Wähl oben eine Person aus."</p> }
                        .into_any()
                }
                chats => rows(chats).into_any(),
            }}
        </section>
        <section>
            <div class="head"><h2>"Projekte"</h2></div>
            {move || match projects.get() {
                chats if chats.is_empty() => {
                    view! { <p class="soft">"Jedes Projekt hat einen Chat. Noch gibt es keins."</p> }
                        .into_any()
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
            format!("{author}: {}", excerpt(&last.text))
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
        let account = state.account.read();
        let others = account
            .names
            .iter()
            .filter(|(id, _)| **id != me && !account.absent.contains_key(id));
        let mut people: Vec<(Id, String)> = others.map(|(id, name)| (*id, name.clone())).collect();
        people.sort_by_cached_key(|(id, name)| (name.to_lowercase(), *id));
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
    move || {
        let text = match permission.get() {
            Permission::NotAsked => {
                return view! {
                    <div class="assumptions">
                        <p>
                            "Lass dich über neue Nachrichten benachrichtigen, auch wenn du gerade "
                            "etwas anderes machst. Der Event Planner muss dafür geöffnet sein."
                        </p>
                        <button class="button" on:click=ask>"Benachrichtigungen einschalten"</button>
                    </div>
                }
                .into_any();
            }
            Permission::Granted => {
                "Benachrichtigungen sind auf diesem Gerät an, solange der Event Planner geöffnet ist."
            }
            Permission::Denied => {
                "Dieser Browser blockiert Benachrichtigungen für den Event Planner. Ändern kannst \
                 du das in den Einstellungen des Browsers für diese Seite."
            }
            Permission::NeedsHttps => {
                "Benachrichtigungen erlaubt der Browser nur über HTTPS. Neues zeigt das Menü."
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
    Effect::new(move |_| {
        messages.track();
        if let Some(list) = list.get()
            && is_at_end.get_value()
        {
            request_animation_frame(move || list.set_scroll_top(list.scroll_height()));
        }
    });

    let is_muted = Memo::new(move |_| state.chat.is_muted(chat));
    let absence = Memo::new(move |_| match chat {
        ChatTarget::Project(_) => None,
        ChatTarget::Person(person) => state.account.read().absent.get(&person).copied(),
    });
    let who = match chat {
        ChatTarget::Project(_) => "Alle mit einem Konto können hier mitlesen.",
        ChatTarget::Person(_) => {
            "Nur ihr beide seht diesen Chat im Event Planner. Wer den Server betreibt, käme an \
             die gespeicherten Daten."
        }
    };
    view! {
        <section class="chat" aria-label="Chat">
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
                <Show when=move || messages.read().1.is_empty()>
                    <p class="empty">"Noch keine Nachrichten."</p>
                </Show>
                <For each=move || messages.get().1 key=|message| (message.id, message.sent) let:message>
                    <Message message me />
                </For>
            </div>
            {move || match absence.get() {
                None => view! { <Composer chat /> }.into_any(),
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
        move || message.may_delete(me, is_admin.get())
    };
    let label = format!("Löschen: {}", excerpt(&message.text));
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
            <p class="note-text">{message.text}</p>
            <Show when=move || is_waiting.get()>
                <p class="soft">"Wird gesendet, sobald der Server erreichbar ist."</p>
            </Show>
        </article>
    }
}

#[component]
fn Composer(chat: ChatTarget) -> impl IntoView {
    let state = app_state();
    let text = RwSignal::new(state.chat.draft(chat));
    let problem = RwSignal::new(None::<String>);
    let sending = RwSignal::new(false);
    on_cleanup(move || {
        if let Some(text) = text.try_get_untracked() {
            state.chat.keep_draft(chat, text);
        }
    });
    let send = move || {
        if sending.get_untracked() {
            return;
        }
        let written = text.get_untracked();
        let action = match ChatMessage::create(chat, &written) {
            Ok(action) => action,
            Err(error) => {
                problem.set(Some(error.to_string()));
                return;
            }
        };
        problem.set(None);
        sending.set(true);
        spawn_local(async move {
            let result = match new_id() {
                Ok(id) => {
                    let object = ChatMessage::object(id);
                    let plan = |_: &_| Ok::<_, Infallible>(on(object, vec![action.clone()]));
                    state.write(plan).await
                }
                Err(error) => Err(error),
            };
            sending.try_set(false);
            match result {
                // Was inzwischen dazukam, ist eine neue Nachricht.
                Ok(_) => {
                    text.try_update(|text| {
                        if *text == written {
                            text.clear();
                        }
                    });
                }
                Err(error) => {
                    problem.try_set(Some(format!("Nicht gesendet. {error}")));
                }
            }
        });
    };
    let on_key = move |event: ev::KeyboardEvent| {
        // Am Handy fehlt die Umschalttaste für eine neue Zeile.
        let is_plain = !event.shift_key() && !event.is_composing();
        if event.key() == "Enter" && is_plain && !has_touch_keyboard() {
            event.prevent_default();
            send();
        }
    };
    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        send();
    };
    view! {
        <form class="composer" novalidate on:submit=on_submit>
            <textarea
                aria-label="Nachricht"
                placeholder="Nachricht"
                rows="2"
                bind:value=text
                on:keydown=on_key
            ></textarea>
            <button type="submit" class="button primary">"Senden"</button>
            <p role="alert" class="problem">{problem}</p>
        </form>
    }
}
