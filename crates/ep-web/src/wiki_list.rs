use ep_core::{Area, History, Id, Permission, WikiPage};
use leptos::prelude::*;

use crate::{
    markdown,
    rights::{RightsHint, may},
    route::Route,
    state::{Dialog, app_state},
};

/// So viel vom Text steht in der Liste.
const EXCERPT_LENGTH: usize = 140;

/// Eine Seite mit dem, was Liste und Suche aus ihrem Text brauchen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WikiEntry {
    pub page: WikiPage,
    /// Der Text ohne Zeichen für die Formatierung.
    words: String,
    links: Vec<Id>,
}

impl WikiEntry {
    /// Alle Seiten nach Titel. Was sich seit `known` nicht geändert hat, wird
    /// nicht noch einmal gelesen.
    pub fn all(history: &History, known: &[Self]) -> Vec<Self> {
        WikiPage::all(history)
            .into_iter()
            .map(|page| match known.iter().find(|entry| entry.page == page) {
                Some(entry) => entry.clone(),
                None => Self::new(page),
            })
            .collect()
    }

    fn new(page: WikiPage) -> Self {
        let nodes = markdown::parse(&page.text);
        Self {
            words: markdown::plain_text(&nodes),
            links: markdown::linked_pages(&nodes),
            page,
        }
    }

    fn excerpt(&self) -> String {
        match self.words.char_indices().nth(EXCERPT_LENGTH) {
            Some((end, _)) => format!("{} …", self.words[..end].trim_end()),
            None => self.words.clone(),
        }
    }
}

/// Wie viele andere Seiten auf diese verlinken.
pub fn pages_linking_to(entries: &[WikiEntry], id: Id) -> usize {
    entries
        .iter()
        .filter(|entry| entry.page.id != id && entry.links.contains(&id))
        .count()
}

/// Seiten, in denen alle Wörter vorkommen. Zuerst die, bei denen schon der
/// Titel passt.
fn search<'a>(entries: &'a [WikiEntry], query: &str) -> Vec<&'a WikiEntry> {
    let wanted: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let has_all = |text: &str| wanted.iter().all(|word| text.contains(word));
    let (mut by_title, mut by_text) = (Vec::new(), Vec::new());
    for entry in entries {
        let title = entry.page.title.to_lowercase();
        if has_all(&title) {
            by_title.push(entry);
        } else if has_all(&format!("{title} {}", entry.words.to_lowercase())) {
            by_text.push(entry);
        }
    }
    by_title.extend(by_text);
    by_title
}

#[component]
pub fn WikiList() -> impl IntoView {
    let state = app_state();
    document().set_title("Wiki, Event Planner");
    let query = RwSignal::new(String::new());
    let (may_read, may_write) = (may(Permission::ReadWiki), may(Permission::EditWiki));
    let is_empty = Memo::new(move |_| state.wiki.read().is_empty());

    view! {
        <div class="head">
            <h1>"Wiki"</h1>
            <Show when=move || may_write.get()>
                <button class="button primary" on:click=move |_| {
                    state.dialog.set(Some(Dialog::CreateWikiPage));
                }>"Neue Seite"</button>
            </Show>
        </div>
        <RightsHint area=Area::Wiki />
        <Show
            when=move || !is_empty.get()
            fallback=move || {
                may_read
                    .get()
                    .then(|| {
                        view! {
                            <div class="empty">
                                <h2>"Noch keine Seite"</h2>
                                <Show when=move || may_write.get()>
                                    <p>"Schreib auf, was alle wissen sollen, zum Beispiel Anleitungen und Hinweise zu Geräten."</p>
                                </Show>
                            </div>
                        }
                    })
            }
        >
            <input
                type="search"
                placeholder="Titel oder Text suchen"
                aria-label="Wiki durchsuchen"
                bind:value=query
            />
            {move || {
                let entries = state.wiki.read();
                let rows: Vec<_> = search(&entries, &query.read()).into_iter().map(row).collect();
                if rows.is_empty() {
                    view! { <p class="empty">"Keine Seite passt dazu."</p> }.into_any()
                } else {
                    view! { <ul class="rows">{rows}</ul> }.into_any()
                }
            }}
        </Show>
    }
}

fn row(entry: &WikiEntry) -> impl IntoView + use<> {
    view! {
        <li>
            <a class="row" href=Route::WikiPage(entry.page.id).to_string()>
                <span class="row-text">
                    <b>{entry.page.title.clone()}</b>
                    <span>{entry.excerpt()}</span>
                </span>
            </a>
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: u128, title: &str, text: &str) -> WikiEntry {
        WikiEntry::new(WikiPage {
            id: Id::from_u128(id),
            title: title.to_owned(),
            text: text.to_owned(),
        })
    }

    fn found(entries: &[WikiEntry], query: &str) -> Vec<u128> {
        search(entries, query)
            .into_iter()
            .map(|entry| entry.page.id.as_u128())
            .collect()
    }

    #[test]
    fn title_matches_come_first() {
        let entries = [
            entry(1, "Aufbau", "Erst der **Neb**el, dann Licht"),
            entry(2, "Nebel", "Fluid nachfüllen"),
            entry(3, "Ton", ""),
        ];
        assert_eq!(found(&entries, ""), [1, 2, 3]);
        assert_eq!(found(&entries, "NEBEL"), [2, 1]);
        assert_eq!(found(&entries, "nebel fluid"), [2]);
        assert_eq!(found(&entries, "video"), []);
    }

    #[test]
    fn link_targets_are_not_searched_but_counted() {
        let link = markdown::page_link("Fluid", Id::from_u128(0xabc));
        let entries = [
            entry(1, "Aufbau", &format!("{link} und noch einmal {link}")),
            entry(0xabc, "Fluid", &link),
        ];
        assert_eq!(found(&entries, "abc"), []);
        assert_eq!(pages_linking_to(&entries, Id::from_u128(0xabc)), 1);
        assert_eq!(pages_linking_to(&entries, Id::from_u128(1)), 0);
    }

    #[test]
    fn long_text_is_shortened_between_characters() {
        let long = entry(1, "Lang", &"ä".repeat(EXCERPT_LENGTH + 1));
        assert_eq!(long.excerpt(), format!("{} …", "ä".repeat(EXCERPT_LENGTH)));
        let short = entry(1, "Kurz", &"ä".repeat(EXCERPT_LENGTH));
        assert_eq!(short.excerpt(), "ä".repeat(EXCERPT_LENGTH));
    }
}
