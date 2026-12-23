use ep_core::{
    Id, Permission, UpdateError, WikiDetails, WikiDraft, WikiError, WikiField, WikiPage,
};
use ep_web_store::new_id;
use leptos::{ev, html, prelude::*, task::spawn_local};

use crate::{
    browser::go_to,
    dialog::DialogFrame,
    form::{Field, described, focus},
    markdown::{Markdown, page_link},
    rights::may,
    route::Route,
    state::{AppState, app_state, on},
};

/// Legt eine Seite an oder bearbeitet `page`.
#[component]
pub fn WikiDialog(page: Option<WikiPage>) -> impl IntoView {
    let state = app_state();
    let is_new = page.is_none();
    let own_id = page.as_ref().map(|page| page.id);
    let form = Form::new(page.as_ref());
    // Der Stand, den die Person gesehen hat.
    let seen = RwSignal::new(page);
    let errors = RwSignal::new(Vec::<WikiError>::new());
    let problem = RwSignal::new(None::<Changed>);
    let saving = RwSignal::new(false);
    let may_read = may(Permission::ReadWiki);
    let shows_preview = RwSignal::new(false);
    let text_input = NodeRef::<html::Textarea>::new();
    let close = move || state.dialog.set(None);

    let is_dirty = move |()| {
        let original = seen
            .get_untracked()
            .as_ref()
            .map_or_else(WikiDraft::default, WikiDraft::from);
        form.draft() != original
    };

    let on_submit = move |event: ev::SubmitEvent| {
        event.prevent_default();
        problem.set(None);
        let details = match form.draft().check() {
            Ok(details) => details,
            Err(found) => {
                let first = found.first().copied();
                errors.set(found);
                shows_preview.set(false);
                if let Some(error) = first {
                    focus(input_id(field_of(error)));
                }
                return;
            }
        };
        errors.set(Vec::new());
        if saving.get_untracked() {
            return;
        }
        saving.set(true);
        spawn_local(async move {
            match save(
                state,
                seen.get_untracked(),
                details,
                may_read.get_untracked(),
            )
            .await
            {
                Ok(()) => close(),
                Err(Problem::Text(text)) => problem.set(Some(Changed {
                    message: text,
                    other_text: None,
                })),
                Err(Problem::Changed(now, fields)) => {
                    if let Some(before) = seen.get_untracked() {
                        let mut draft = form.draft();
                        draft.rebase(&before, &now);
                        form.fill(&draft);
                    }
                    problem.set(Some(Changed::new(&now, &fields)));
                    seen.set(Some(*now));
                }
            }
            saving.set(false);
        });
    };

    let error_for = move |field: WikiField| {
        Signal::derive(move || {
            let errors = errors.read();
            let error = errors.iter().find(|error| field_of(**error) == field);
            error.map(WikiError::to_string)
        })
    };
    let title_error = error_for(WikiField::Title);
    let text_error = error_for(WikiField::Text);

    let insert = Callback::new(move |link: String| {
        if let Some(input) = text_input.get_untracked() {
            // Ersetzt die Auswahl oder fügt am Cursor ein.
            let end = input.selection_end().ok().flatten().unwrap_or(0);
            let start = input.selection_start().ok().flatten().unwrap_or(end);
            if input.set_range_text(&link).is_ok() {
                let after = start + link.encode_utf16().count() as u32;
                let _ = input.set_selection_range(after, after);
                form.text.set(input.value());
                let _ = input.focus();
            }
        }
    });

    view! {
        <DialogFrame
            title=if is_new { "Neue Seite" } else { "Seite bearbeiten" }
            is_dirty
            on_close=move |()| close()
        >
            <form novalidate on:submit=on_submit>
                <Field id=TITLE label="Titel" error=title_error>
                    <input id=TITLE autocomplete="off" bind:value=form.title {..described(TITLE, title_error)} />
                </Field>
                // Bleibt beim Umschalten bestehen, damit Cursor und Rückgängig
                // nicht verloren gehen.
                <div class="editor" hidden=move || shows_preview.get()>
                    <Field id=TEXT label="Text" error=text_error>
                        <textarea
                            id=TEXT
                            class="wiki-text"
                            node_ref=text_input
                            bind:value=form.text
                            {..described(TEXT, text_error)}
                        ></textarea>
                    </Field>
                    <LinkPicker own_id insert />
                    <Help />
                </div>
                <Show when=move || shows_preview.get()>
                    // Links sind hier abgeschaltet, sie würden vom Bearbeiten wegführen.
                    <div class="preview" role="region" aria-label="Vorschau" inert>
                        <Markdown text=form.text.get() />
                    </div>
                </Show>
                <div role="alert">
                    {move || problem.get().map(Changed::into_view)}
                </div>
                <div class="actions">
                    <button type="button" class="button" on:click=move |_| {
                        shows_preview.update(|shown| *shown = !*shown);
                    }>
                        {move || if shows_preview.get() { "Weiter schreiben" } else { "Vorschau" }}
                    </button>
                    <button type="button" class="button" on:click=move |_| close()>"Abbrechen"</button>
                    <button type="submit" class="button primary" disabled=saving>
                        {if is_new { "Anlegen" } else { "Speichern" }}
                    </button>
                </div>
            </form>
        </DialogFrame>
    }
}

/// Fügt einen Link auf eine andere Seite ein.
#[component]
fn LinkPicker(own_id: Option<Id>, insert: Callback<String>) -> impl IntoView {
    let state = app_state();
    let chosen = RwSignal::new(None::<Id>);
    let others = Memo::new(move |_| {
        let entries = state.wiki.read();
        let others = entries.iter().filter(|entry| Some(entry.page.id) != own_id);
        others
            .map(|entry| (entry.page.id, entry.page.title.clone()))
            .collect::<Vec<_>>()
    });
    let on_insert = move |_| {
        let chosen = chosen.get_untracked();
        let others = others.read_untracked();
        if let Some((id, title)) = others.iter().find(|(id, _)| Some(*id) == chosen) {
            insert.run(page_link(title, *id));
        }
    };
    view! {
        <Show when=move || !others.read().is_empty()>
            <div class="insert">
                <select
                    aria-label="Seite zum Verlinken"
                    on:change=move |event| chosen.set(event_target_value(&event).parse().ok())
                >
                    <option value="">"Andere Seite verlinken …"</option>
                    {move || {
                        others
                            .get()
                            .into_iter()
                            .map(|(id, title)| {
                                let selected = chosen.get_untracked() == Some(id);
                                view! { <option value=id.to_string() selected=selected>{title}</option> }
                            })
                            .collect_view()
                    }}
                </select>
                <button
                    type="button"
                    class="button"
                    disabled=move || chosen.get().is_none()
                    on:click=on_insert
                >
                    "Einfügen"
                </button>
            </div>
        </Show>
    }
}

#[component]
fn Help() -> impl IntoView {
    let rows = [
        ("# Überschrift", "Überschrift, mit ## eine kleinere"),
        ("**wichtig**", "fett"),
        ("- Punkt", "Liste"),
        ("1. Schritt", "nummerierte Liste"),
        ("[Text](https://example.com)", "Link mit eigenem Text"),
    ];
    view! {
        <details>
            <summary>"So formatierst du"</summary>
            <dl class="facts">
                {rows
                    .map(|(input, meaning)| {
                        view! { <div><dt>{meaning}</dt><dd>{input}</dd></div> }
                    })
                    .collect_view()}
            </dl>
        </details>
    }
}

const TITLE: &str = "wiki-title";
const TEXT: &str = "wiki-text";

fn input_id(field: WikiField) -> &'static str {
    match field {
        WikiField::Title => TITLE,
        WikiField::Text => TEXT,
    }
}

fn field_of(error: WikiError) -> WikiField {
    match error {
        WikiError::TitleMissing => WikiField::Title,
        WikiError::TooLong(field) => field,
    }
}

/// Warum noch nicht gespeichert ist.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Changed {
    message: String,
    /// Der Text, den inzwischen jemand anderes gespeichert hat.
    other_text: Option<String>,
}

impl Changed {
    fn new(now: &WikiPage, fields: &[WikiField]) -> Self {
        let mut message =
            "Noch nicht gespeichert, denn die Seite wurde inzwischen geändert.".to_owned();
        if fields.contains(&WikiField::Title) {
            message += &format!(" Sie heißt jetzt „{}“.", now.title);
        }
        message += " Mit „Speichern“ gelten deine Angaben, die anderen bleiben im Verlauf.";
        Self {
            message,
            other_text: fields.contains(&WikiField::Text).then(|| now.text.clone()),
        }
    }

    fn into_view(self) -> impl IntoView {
        view! {
            <p class="problem">{self.message}</p>
            {self.other_text.map(|text| view! {
                <details>
                    <summary>"Den anderen Text ansehen"</summary>
                    <div class="preview note-text">{text}</div>
                </details>
            })}
        }
    }
}

/// Die Texte in den Eingabefeldern.
#[derive(Clone, Copy)]
struct Form {
    title: RwSignal<String>,
    text: RwSignal<String>,
}

impl Form {
    fn new(page: Option<&WikiPage>) -> Self {
        let form = Self {
            title: RwSignal::default(),
            text: RwSignal::default(),
        };
        if let Some(page) = page {
            form.fill(&page.into());
        }
        form
    }

    fn fill(self, draft: &WikiDraft) {
        self.title.set(draft.title.clone());
        self.text.set(draft.text.clone());
    }

    fn draft(self) -> WikiDraft {
        WikiDraft {
            title: self.title.get_untracked(),
            text: self.text.get_untracked(),
        }
    }
}

enum Problem {
    Text(String),
    /// Der jetzige Stand und die Angaben, die sich überschneiden.
    Changed(Box<WikiPage>, Vec<WikiField>),
}

async fn save(
    state: AppState,
    seen: Option<WikiPage>,
    details: WikiDetails,
    // Sieht die Person danach, was sie angelegt hat?
    may_read: bool,
) -> Result<(), Problem> {
    let not_saved =
        |error: &dyn std::fmt::Display| Problem::Text(format!("Nicht gespeichert. {error}"));
    let id = match &seen {
        Some(page) => page.id,
        None => new_id().map_err(|error| not_saved(&error))?,
    };
    let object = WikiPage::object(id);
    let result = state
        .write(|history| match &seen {
            None => Ok(on(object, details.create())),
            Some(before) => {
                let now = WikiPage::find(history, id).map(Box::new);
                details
                    .update(before, now.as_deref())
                    .map(|actions| on(object, actions))
                    .map_err(|error| (error, now))
            }
        })
        .await
        .map_err(|error| not_saved(&error))?;
    match result {
        Ok(()) if seen.is_none() && may_read => {
            state.notify("Seite angelegt.");
            go_to(Route::WikiPage(id));
            Ok(())
        }
        Ok(()) if seen.is_none() => {
            state.notify(format!(
                "Die Seite ist angelegt. Ansehen kannst du sie ohne das Recht „{}“ nicht.",
                Permission::ReadWiki
            ));
            Ok(())
        }
        Ok(()) => {
            state.notify("Seite gespeichert.");
            Ok(())
        }
        Err((UpdateError::ChangedMeanwhile(fields), Some(now))) => {
            Err(Problem::Changed(now, fields))
        }
        Err(_) => Err(Problem::Text(
            "Nicht gespeichert. Die Seite wurde inzwischen gelöscht. Kopiere deinen Text, \
             wenn du ihn behalten willst."
                .to_owned(),
        )),
    }
}
