//! Die Übersicht der Plugins für Lichtpulte.

use std::sync::Arc;

use ep_core::{Area, Id, Permission, Plugin, PluginField, PluginImage, PluginVersion};
use ep_web_store::{Snapshot, is_desktop_app};
use leptos::{html, prelude::*, task::spawn_local};

use crate::{
    api::files::{plugin_image, plugin_image_url},
    attachment_view::seen,
    browser::{ObjectUrl, blob},
    field_history::OpenHint,
    files::can_load_plugin,
    rights::{RightsHint, may},
    route::Route,
    session::{Connection, use_session},
    state::{Dialog, app_state},
};

/// Ein Plugin mit allen Versionen, auch gelöschten, die neueste zuerst.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginEntry {
    pub plugin: Plugin,
    pub versions: Vec<PluginVersion>,
}

impl PluginEntry {
    /// Alle Plugins nach Titel.
    pub fn all(snapshot: &Snapshot) -> Vec<Self> {
        let plugins = Plugin::all(&snapshot.current);
        if plugins.is_empty() {
            return Vec::new();
        }
        snapshot.view(|view| {
            let with_versions = |plugin: Plugin| Self {
                versions: PluginVersion::all(&view, plugin.id),
                plugin,
            };
            plugins.into_iter().map(with_versions).collect()
        })
    }

    pub fn newest(&self) -> Option<&PluginVersion> {
        self.versions.iter().find(|version| !version.is_deleted)
    }

    /// Kommen alle Wörter auf der Seite vor?
    fn matches(&self, query: &str) -> bool {
        let Plugin {
            title,
            description,
            desk,
            author,
            ..
        } = &self.plugin;
        let text = [title, desk, author, description].map(String::as_str);
        let text = text.join("\n").to_lowercase();
        let mut words = query.split_whitespace().map(str::to_lowercase);
        words.all(|word| text.contains(&word))
    }
}

#[component]
pub fn PluginList() -> impl IntoView {
    let state = app_state();
    document().set_title("Plugins, Event Planner");
    let query = RwSignal::new(String::new());
    let (may_read, may_write) = (may(Permission::ReadPlugins), may(Permission::WritePlugins));
    let is_empty = Memo::new(move |_| state.plugins.read().is_empty());
    let found = Memo::new(move |_| -> Vec<PluginEntry> {
        let (plugins, query) = (state.plugins.read(), query.read());
        let found = plugins.iter().filter(|entry| entry.matches(&query));
        found.cloned().collect()
    });
    view! {
        <div class="head">
            <h1>"Plugins"</h1>
            <Show when=move || may_write.get()>
                <button class="button primary" on:click=move |_| {
                    state.dialog.set(Some(Dialog::CreatePlugin));
                }>"Neues Plugin"</button>
            </Show>
        </div>
        <RightsHint area=Area::Plugins />
        <Show
            when=move || !is_empty.get()
            fallback=move || {
                may_read
                    .get()
                    .then(|| {
                        view! {
                            <div class="empty">
                                <h2>"Noch kein Plugin"</h2>
                                <p>
                                    "Hier teilt ihr Plugins für Lichtpulte, zum Beispiel für grandMA3. Der Event Planner verteilt nur die Dateien und führt sie nie aus."
                                </p>
                            </div>
                        }
                    })
            }
        >
            <input
                type="search"
                placeholder="Titel, Pult oder Beschreibung suchen"
                aria-label="Plugins durchsuchen"
                bind:value=query
            />
            <Show when=move || found.read().is_empty()>
                <p class="empty">"Kein Plugin passt dazu."</p>
            </Show>
            <ul class="plugins" aria-label="Plugins">
                // Bleibt ein Plugin gleich, lädt auch sein Bild nicht neu.
                <For
                    each=move || found.get()
                    key=|entry| {
                        let newest = entry.newest().map(|version| version.change);
                        (entry.plugin.id, format!("{:?}", entry.plugin), newest)
                    }
                    let:entry
                >
                    <Card entry />
                </For>
            </ul>
        </Show>
    }
}

#[component]
fn Card(entry: PluginEntry) -> impl IntoView {
    let version = entry.newest().map_or_else(
        || "Noch keine Version".to_owned(),
        |version| format!("Version {}", version.details.number().as_str()),
    );
    let Plugin {
        id,
        title,
        desk,
        images,
        ..
    } = entry.plugin;
    view! {
        <li>
            <a class="plugin" href=Route::Plugin(id).to_string()>
                // Der Titel daneben sagt schon alles.
                <span class="plugin-picture" aria-hidden="true">
                    {match images.first() {
                        Some(image) => {
                            view! { <Picture plugin=id image=*image alt=String::new() /> }.into_any()
                        }
                        None => view! { <span class="soft">"Kein Bild"</span> }.into_any(),
                    }}
                </span>
                <span class="row-text">
                    <b>{title}</b>
                    <span>{desk}</span>
                    <span>{version}</span>
                    <OpenHint object=Plugin::object(id) />
                </span>
            </a>
        </li>
    }
}

/// Ein Bild von der Seite eines Plugins, sobald es zu sehen ist und der Server oder der
/// temporäre Server es hat.
#[component]
pub fn Picture(plugin: Id, image: PluginImage, alt: String) -> impl IntoView {
    let session = use_session();
    let frame = NodeRef::<html::Div>::new();
    let is_visible = seen(frame);
    let is_ready = can_load_plugin(plugin, PluginField::Images.to_field());
    let address = RwSignal::new(None::<String>);
    // Die Adresse gilt nur, solange es den Wert gibt.
    let loaded = StoredValue::new(None::<Arc<ObjectUrl>>);
    let is_broken = RwSignal::new(false);
    let is_online = move || session.connection.get() == Connection::Online;
    // Kommt die Verbindung wieder, geht es weiter.
    Effect::new(move |_| {
        let can_load = is_visible.get() && is_ready.get();
        if !can_load || address.with_untracked(Option::is_some) {
            return;
        }
        is_broken.set(false);
        if !is_desktop_app() {
            address.set(Some(plugin_image_url(plugin, image.content)));
            return;
        }
        spawn_local(async move {
            let content = plugin_image(plugin, image.content).await.ok();
            let data = content.and_then(|content| blob(&content, image.format.media_type()).ok());
            match data.and_then(|data| ObjectUrl::of(&data).ok()) {
                Some(url) => {
                    address.try_set(Some(url.as_str().to_owned()));
                    loaded.try_set_value(Some(Arc::new(url)));
                }
                None => {
                    is_broken.try_set(true);
                }
            }
        });
    });
    let on_error = move |_| {
        address.set(None);
        is_broken.set(true);
    };
    let text = move || {
        // Am temporären Server fehlen ältere Bilder, auch wenn neue dazukamen.
        if !is_online() && (!is_ready.get() || is_broken.get()) {
            "Bild nur mit Verbindung zum Server"
        } else if is_broken.get() {
            "Bild lässt sich nicht laden"
        } else {
            "Bild lädt …"
        }
    };
    view! {
        <div class="plugin-image" node_ref=frame>
            {move || match address.get() {
                Some(address) => {
                    view! { <img src=address alt=alt.clone() on:error=on_error /> }.into_any()
                }
                None => view! { <span class="soft">{text}</span> }.into_any(),
            }}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_looks_at_the_whole_page() {
        let entry = PluginEntry {
            plugin: Plugin {
                id: Id::from_u128(7),
                title: "Farbkreis".to_owned(),
                description: "Legt Paletten an".to_owned(),
                desk: "grandMA3".to_owned(),
                author: "Beispielperson".to_owned(),
                images: Vec::new(),
            },
            versions: Vec::new(),
        };
        for query in ["", "FARB grandma", "paletten", "beispielperson farbkreis"] {
            assert!(entry.matches(query), "{query}");
        }
        for query in ["hog", "farbkreis hog", "kreislegt"] {
            assert!(!entry.matches(query), "{query}");
        }
        assert_eq!(entry.newest(), None);
    }
}
