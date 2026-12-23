use ep_core::{Area, Id, Permission, WikiField, WikiPage};
use leptos::prelude::*;

use crate::{
    markdown::Markdown,
    rights::{RightsHint, may},
    route::Route,
    state::{AppState, Data, Deletion, Dialog, app_state},
};

#[component]
pub fn WikiPageView(id: Id) -> impl IntoView {
    let state = app_state();
    let page = find_page(state, id);
    view! {
        <a class="back" href=Route::Wiki.to_string()>"Alle Seiten"</a>
        {move || match page.get() {
            Some(page) => view! { <Content page /> }.into_any(),
            None => view! { <MissingPage /> }.into_any(),
        }}
    }
}

pub fn find_page(state: AppState, id: Id) -> Memo<Option<WikiPage>> {
    Memo::new(move |_| {
        let entries = state.wiki.read();
        let entry = entries.iter().find(|entry| entry.page.id == id)?;
        Some(entry.page.clone())
    })
}

#[component]
pub fn MissingPage() -> impl IntoView {
    document().set_title("Seite nicht gefunden, Event Planner");
    view! {
        <h1>"Diese Seite gibt es hier nicht"</h1>
        <p>"Sie wurde gelöscht oder in einem anderen Browser angelegt."</p>
        <RightsHint area=Area::Wiki />
    }
}

#[component]
fn Content(page: WikiPage) -> impl IntoView {
    let state = app_state();
    let id = page.id;
    document().set_title(&format!("{}, Wiki, Event Planner", page.title));
    let (for_edit, for_delete) = (page.clone(), page.clone());
    let may_write = may(Permission::EditWiki);
    let overridden = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => WikiPage::overridden(&snapshot.history, id),
            _ => Vec::new(),
        })
    });
    view! {
        <div class="head">
            <h1>{page.title}</h1>
            <a class="button" href=Route::WikiHistory(id).to_string()>"Verlauf"</a>
            <Show when=move || may_write.get()>
                <button class="button" on:click={
                    let page = for_edit.clone();
                    move |_| state.dialog.set(Some(Dialog::EditWikiPage(page.clone())))
                }>"Bearbeiten"</button>
                <button class="button danger" on:click={
                    let deletion = Deletion::WikiPage(for_delete.clone());
                    move |_| state.dialog.set(Some(Dialog::Delete(deletion.clone())))
                }>"Löschen"</button>
            </Show>
        </div>
        <RightsHint area=Area::Wiki />
        {move || {
            overridden_text(&overridden.read())
                .map(|text| view! { <p class="warning">{text}</p> })
        }}
        {if page.text.is_empty() {
            view! { <p class="soft">"Hier steht noch nichts."</p> }.into_any()
        } else {
            view! { <Markdown text=page.text /> }.into_any()
        }}
    }
}

fn overridden_text(fields: &[WikiField]) -> Option<String> {
    let what = match fields {
        [] => return None,
        [WikiField::Title] => "Der Titel",
        [WikiField::Text] => "Der Text",
        _ => "Diese Seite",
    };
    Some(format!(
        "{what} wurde gleichzeitig auf zwei Geräten geändert. Hier siehst du die neuere Fassung, \
         die andere steht im Verlauf."
    ))
}
