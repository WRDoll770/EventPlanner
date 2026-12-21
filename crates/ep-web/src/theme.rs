//! Helle oder dunkle Darstellung. Die Wahl gilt für diesen Browser.

use leptos::prelude::*;

// Beide Namen stehen auch in `index.html` und `style.css`.
const STORAGE_KEY: &str = "theme";
const ATTRIBUTE: &str = "data-theme";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Theme {
    /// Richtet sich nach dem Gerät.
    System,
    Light,
    Dark,
}

impl Theme {
    const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    const fn name(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::System => "System",
            Self::Light => "Hell",
            Self::Dark => "Dunkel",
        }
    }

    /// Unbekanntes zählt als [`Theme::System`].
    fn from_name(name: &str) -> Self {
        let found = Self::ALL.into_iter().find(|theme| theme.name() == name);
        found.unwrap_or(Self::System)
    }

    /// Zeigt die Darstellung und merkt sie sich. Verbietet der Browser das
    /// Merken, gilt sie bis zum Neuladen.
    fn apply(self) {
        if let Some(root) = document().document_element() {
            let _ = root.set_attribute(ATTRIBUTE, self.name());
        }
        if let Ok(Some(storage)) = window().local_storage() {
            let _ = storage.set_item(STORAGE_KEY, self.name());
        }
    }
}

#[component]
pub fn ThemeChoice() -> impl IntoView {
    // `index.html` hat die gemerkte Wahl schon gesetzt, bevor etwas zu sehen war.
    let current = document()
        .document_element()
        .and_then(|root| root.get_attribute(ATTRIBUTE))
        .map_or(Theme::System, |name| Theme::from_name(&name));
    let options = Theme::ALL
        .map(|theme| {
            view! {
                <option value=theme.name() selected=theme == current>{theme.label()}</option>
            }
        })
        .collect_view();
    view! {
        <label class="theme">
            <span>"Darstellung"</span>
            <select on:change=move |event| {
                Theme::from_name(&event_target_value(&event)).apply();
            }>{options}</select>
        </label>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lead_back_to_their_theme() {
        for theme in Theme::ALL {
            assert_eq!(Theme::from_name(theme.name()), theme);
        }
        assert_eq!(Theme::from_name("bunt"), Theme::System);
    }
}
