use ep_core::{Id, WikiField, WikiPage, WikiVersion};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    labels::{person_name, time_text},
    markdown::Markdown,
    route::Route,
    state::{AppState, Data, app_state, on},
    wiki_page::{MissingPage, find_page},
};

/// Alle Fassungen einer Seite. Von hier lassen sie sich zurückholen.
#[component]
pub fn WikiHistory(id: Id) -> impl IntoView {
    let state = app_state();
    let page = find_page(state, id);
    let title = Memo::new(move |_| page.read().as_ref().map(|page| page.title.clone()));
    let versions = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => WikiVersion::all(&snapshot.history, id),
            _ => Vec::new(),
        })
    });
    let heading = NodeRef::<html::H1>::new();
    let restoring = RwSignal::new(false);
    let restore = Callback::new(move |version: WikiVersion| {
        if restoring.get_untracked() {
            return;
        }
        restoring.set(true);
        spawn_local(async move {
            if restore_version(state, id, version).await {
                // Der Knopf ist danach weg, der Tastaturfokus braucht einen Platz.
                if let Some(heading) = heading.get_untracked() {
                    let _ = heading.focus();
                }
            }
            restoring.set(false);
        });
    });

    view! {
        <a class="back" href=Route::WikiPage(id).to_string()>"Zurück zur Seite"</a>
        {move || match title.get() {
            None => view! { <MissingPage /> }.into_any(),
            Some(title) => {
                document().set_title(&format!("Verlauf von {title}, Event Planner"));
                view! {
                    <h1 node_ref=heading tabindex="-1">{format!("Verlauf von „{title}“")}</h1>
                    <p class="soft">
                        "Holst du eine frühere Fassung zurück, bleibt die jetzige hier stehen."
                    </p>
                    <ul class="rows">
                        <For
                            each=move || versions.get()
                            key=|version| (version.change, version.is_current)
                            let:version
                        >
                            <Version version restore />
                        </For>
                    </ul>
                }
                    .into_any()
            }
        }}
    }
}

#[component]
fn Version(version: WikiVersion, restore: Callback<WikiVersion>) -> impl IntoView {
    let state = app_state();
    let is_open = RwSignal::new(false);
    let time = time_text(version.timestamp.time());
    let is_text = version.field == WikiField::Text;
    let what = match version.field {
        WikiField::Title => format!("Titel: „{}“", version.content),
        WikiField::Text if version.content.is_empty() => "Text geleert".to_owned(),
        WikiField::Text => "Text".to_owned(),
    };
    let is_current = version.is_current;
    let can_open = is_text && !version.content.is_empty();
    let content = version.content.clone();
    let name = format!("{what}, {time}");
    let author = version.author;
    let person = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Ready(snapshot) => person_name(&snapshot.account, author),
            _ => String::new(),
        })
    });
    let who_and_when = move || format!("{}, {time}", person.get());
    let (open_label, restore_label) = (format!("Ansehen: {name}"), format!("Zurückholen: {name}"));
    view! {
        <li class="version">
            <div class="head">
                <p>
                    <b>{what}</b>
                    <span class="soft">{who_and_when}{is_current.then_some(", gilt jetzt")}</span>
                </p>
                {can_open
                    .then(|| {
                        view! {
                            <button
                                class="button"
                                aria-label=open_label
                                aria-expanded=move || is_open.get().to_string()
                                on:click=move |_| is_open.update(|open| *open = !*open)
                            >
                                {move || if is_open.get() { "Zuklappen" } else { "Ansehen" }}
                            </button>
                        }
                    })}
                {(!is_current)
                    .then(|| {
                        view! {
                            <button
                                class="button"
                                aria-label=restore_label
                                on:click=move |_| restore.run(version.clone())
                            >
                                "Zurückholen"
                            </button>
                        }
                    })}
            </div>
            <Show when=move || is_open.get()>
                <div class="old">
                    <Markdown text=content.clone() />
                </div>
            </Show>
        </li>
    }
}

/// Meldet, ob es geklappt hat. Den Grund zeigt sie sonst selbst.
async fn restore_version(state: AppState, id: Id, version: WikiVersion) -> bool {
    let result = state
        .write(|history| {
            version
                .restore(WikiPage::find(history, id).as_ref())
                .map(|actions| on(WikiPage::object(id), actions))
        })
        .await;
    let problem = match result {
        Ok(Ok(())) => {
            state.alert.set(None);
            state.notify("Frühere Fassung zurückgeholt.");
            return true;
        }
        Ok(Err(_)) => "Die Seite wurde inzwischen gelöscht.".to_owned(),
        Err(error) => error.to_string(),
    };
    state
        .alert
        .set(Some(format!("Nicht zurückgeholt. {problem}")));
    false
}
