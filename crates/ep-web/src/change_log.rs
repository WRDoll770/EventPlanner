//! Protokoll zum Aufklappen: das Neueste zuerst, Älteres kommt auf Wunsch dazu.

use ep_core::WallTime;
use leptos::{ev, prelude::*, task::spawn_local};

use crate::{api::ApiError, labels::time_text};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    /// Fortlaufend, die neueste hat die höchste.
    pub number: u32,
    pub at: WallTime,
    pub title: String,
    pub details: Vec<String>,
}

pub struct LogPage {
    pub lines: Vec<LogLine>,
    pub has_more: bool,
}

/// Zugeklappt, denn meistens geht es auf der Seite um die Rechte selbst.
#[component]
pub fn ChangeLog<F: Future<Output = Result<LogPage, ApiError>> + 'static>(
    summary: &'static str,
    /// Steht da, solange es keinen Eintrag gibt.
    empty: &'static str,
    /// Liefert die neuesten Einträge, auf Wunsch nur die vor einer Nummer.
    load: impl Fn(Option<u32>) -> F + Copy + Send + Sync + 'static,
    /// Verfolgt, wonach das Protokoll neu geladen werden soll.
    track_changes: impl Fn() + 'static,
) -> impl IntoView {
    let is_open = RwSignal::new(false);
    let lines = RwSignal::new(None::<Vec<LogLine>>);
    let has_more = RwSignal::new(false);
    let loading = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    // Antworten auf eine ältere Anfrage zählen nicht mehr.
    let request = StoredValue::new(0_u32);

    let load = move |before: Option<u32>| {
        request.update_value(|request| *request += 1);
        let mine = request.get_value();
        loading.set(true);
        spawn_local(async move {
            let result = load(before).await;
            if request.try_get_value() != Some(mine) {
                return;
            }
            loading.set(false);
            problem.set(None);
            match result {
                Ok(page) => {
                    has_more.set(page.has_more);
                    lines.update(|lines| match lines {
                        Some(lines) if before.is_some() => lines.extend(page.lines),
                        _ => *lines = Some(page.lines),
                    });
                }
                Err(error) => problem.set(Some(error.text())),
            }
        });
    };
    Effect::new(move || {
        track_changes();
        if is_open.get() {
            load(None);
        }
    });
    let load_older = move |_| {
        let oldest = lines.with_untracked(|lines| Some(lines.as_ref()?.last()?.number));
        load(oldest);
    };
    let on_toggle = move |event: ev::Event| {
        let details: web_sys::HtmlDetailsElement = event_target(&event);
        is_open.set(details.open());
    };
    let row = |line: LogLine| {
        let details = line.details.into_iter();
        view! {
            <li class="row">
                <span class="row-text">
                    <b>{line.title}</b>
                    {details.map(|text| view! { <span>{text}</span> }).collect_view()}
                    <span>{time_text(line.at)}</span>
                </span>
            </li>
        }
    };
    view! {
        <details class="log" on:toggle=on_toggle>
            <summary>{summary}</summary>
            <p role="alert" class="problem">{problem}</p>
            {move || {
                let lines = lines.get()?;
                Some(
                    if lines.is_empty() {
                        view! { <p class="empty">{empty}</p> }.into_any()
                    } else {
                        let rows = lines.into_iter().map(row).collect_view();
                        view! { <ul class="rows">{rows}</ul> }.into_any()
                    },
                )
            }}
            <Show when=move || has_more.get()>
                <button class="button" disabled=loading on:click=load_older>
                    "Ältere anzeigen"
                </button>
            </Show>
        </details>
    }
}
