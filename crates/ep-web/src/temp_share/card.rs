use std::collections::BTreeSet;

use ep_core::{TempShare, WallTime};
use ep_sync::temp_share::{
    DownloadResult, Link, Place, Share, Status, Transfer, TransferState, Ways,
};
use ep_web_store::is_desktop_app;
use leptos::prelude::*;

use super::{desktop::DirectCode, qr::QrImage, use_sharing};
use crate::{
    browser::local_time,
    copy_row::CopyRow,
    dialog::DialogFrame,
    format::{count, file_size},
    session::use_session,
    state::app_state,
};

/// Ein Tempshare mit Link, Zeit und Downloads. `now` läuft von selbst weiter.
#[component]
pub fn ShareCard(link: Link, now: RwSignal<WallTime>) -> impl IntoView {
    let state = app_state();
    let sharing = use_sharing();
    let asks_to_end = RwSignal::new(false);
    let share = sharing.shares.read_untracked().get(link).cloned()?;
    let status = Memo::new(move |_| sharing.shares.read().get(link).map(|share| share.status));
    let downloads = Memo::new(move |_| {
        let shares = sharing.shares.read();
        shares
            .get(link)
            .map_or_else(Vec::new, |share| share.downloads.clone())
    });
    let unreadable = Memo::new(move |_| {
        let shares = sharing.shares.read();
        shares
            .get(link)
            .map_or_else(BTreeSet::new, |share| share.unreadable.clone())
    });
    let is_over = Memo::new(move |_| matches!(status.get(), Some(Status::Over(_))));
    let is_expired = Memo::new(move |_| match status.get() {
        Some(Status::Shared { until }) => now.get() >= until,
        _ => false,
    });
    let is_open = Memo::new(move |_| !is_over.get() && !is_expired.get());

    let time = move || match status.get()? {
        Status::Offering { .. } => Some("Wird vorbereitet …".to_owned()),
        Status::Shared { .. } if is_expired.get() => Some(
            "Die Zeit ist um. Laufende Downloads werden noch fertig. Verlängerst du, gelten Link \
             und Passwort weiter."
                .to_owned(),
        ),
        Status::Shared { until } => local_time(until).map(|time| format!("Gilt bis {time}")),
        Status::Over(reason) => Some(reason.to_string()),
    };
    let end = move || {
        let was_over = is_over.get_untracked();
        sharing.remove(link);
        if !was_over {
            state.notify("Beendet. Der Link gilt nicht mehr.");
        }
    };
    let on_end = move |_| {
        let is_loading = sharing
            .shares
            .read_untracked()
            .get(link)
            .is_some_and(Share::is_loading);
        if is_loading {
            asks_to_end.set(true);
        } else {
            end();
        }
    };
    let names: Vec<_> = share.files.iter().map(|file| file.name.clone()).collect();
    let title = match names.as_slice() {
        [name] => name.clone(),
        names => count(
            i64::try_from(names.len()).unwrap_or(i64::MAX),
            "Datei",
            "Dateien",
        ),
    };
    let rows = share
        .files
        .iter()
        .map(|file| {
            view! { <li><b>{file.name.clone()}</b>" "<span class="soft">{file_size(file.size)}</span></li> }
        })
        .collect_view();
    let list = if let [file] = share.files.as_slice() {
        view! { <p class="soft">{file_size(file.size)}</p> }.into_any()
    } else if share.files.len() > 5 {
        view! {
            <details>
                <summary>"Alle Dateien zeigen"</summary>
                <ul class="share-files">{rows}</ul>
            </details>
        }
        .into_any()
    } else {
        view! { <ul class="share-files">{rows}</ul> }.into_any()
    };
    let unreadable_names = names.clone();
    let problems = move || {
        let is_shown = !is_over.get();
        unreadable
            .get()
            .into_iter()
            .filter(|_| is_shown)
            .filter_map(|file| unreadable_names.get(file).cloned())
            .map(|name| {
                view! {
                    <p class="warning" role="alert">
                        {format!(
                            "„{name}“ lässt sich nicht mehr laden. Die Datei wurde geändert, verschoben \
                             oder gelöscht. Wähl sie neu aus, dann entsteht ein neuer Link.",
                        )}
                    </p>
                }
            })
            .collect_view()
    };
    let end_label = format!("Beenden: {title}");
    let extend_label = format!("Um 1 Stunde verlängern: {title}");
    let remove_label = format!("Ausblenden: {title}");
    Some(view! {
        <li class="share">
            <div>
                <h2 id=heading_id(link) tabindex="-1">{title}</h2>
                <p role="status" class:problem=move || is_over.get()>{time}</p>
                {share.has_password.then(|| view! {
                    <p class="soft">"Mit Passwort geschützt. Gib es am besten getrennt vom Link weiter."</p>
                })}
            </div>
            {list}
            {problems}
            <Show when=move || is_open.get()>
                <Places link />
            </Show>
            {move || {
                let list = downloads.get();
                (!list.is_empty())
                    .then(|| {
                        let rows = list
                            .into_iter()
                            .map(|transfer| {
                                let name = names.get(transfer.file).cloned().unwrap_or_default();
                                view! { <TransferRow name transfer /> }
                            })
                            .collect_view();
                        view! {
                            <section>
                                <h3>"Downloads"</h3>
                                <ul class="rows">{rows}</ul>
                            </section>
                        }
                    })
            }}
            <div class="share-actions">
                {move || if is_over.get() {
                    view! {
                        <button class="button" aria-label=remove_label.clone() on:click=move |_| end()>
                            "Ausblenden"
                        </button>
                    }
                        .into_any()
                } else {
                    view! {
                        <button
                            class="button"
                            class:primary=is_expired
                            aria-label=extend_label.clone()
                            disabled=move || !sharing.is_connected.get()
                            on:click=move |_| sharing.extend(link, TempShare::DEFAULT_DURATION)
                        >
                            "Um 1 Stunde verlängern"
                        </button>
                        <button class="button danger" aria-label=end_label.clone() on:click=on_end>
                            "Beenden"
                        </button>
                    }
                        .into_any()
                }}
            </div>
            <Show when=move || asks_to_end.get()>
                <DialogFrame title="Jetzt beenden?" on_close=move |()| asks_to_end.set(false)>
                    <p>"Gerade lädt noch jemand. Der Download bricht dann ab."</p>
                    <div class="actions">
                        <button class="button" on:click=move |_| asks_to_end.set(false)>
                            "Weiter teilen"
                        </button>
                        <button class="button danger" on:click=move |_| end()>"Beenden"</button>
                    </div>
                </DialogFrame>
            </Show>
        </li>
    })
}

pub fn heading_id(link: Link) -> String {
    format!("share-{}", link.path().replace('/', ""))
}

/// Beide Wege zum Empfänger. Geht einer nicht, steht dort der Grund.
#[component]
fn Places(link: Link) -> impl IntoView {
    let session = use_session();
    let local_address = use_sharing().local_address;
    // Die Desktop-App nennt die Adresse des Servers erst nach dem Start.
    let ways = Memo::new(move |_| Ways::new(&session.server.read(), local_address.get()));
    let is_direct = Memo::new(move |_| is_desktop_app() && ways.read().need_direct());
    let local = move || {
        if is_direct.get() {
            return view! { <DirectCode link /> }.into_any();
        }
        match ways.get().local {
        Some(server) => view! { <Code server link /> }.into_any(),
        None => view! {
            <p class="soft">
                "Das geht noch nicht, weil für den Server keine Adresse im lokalen Netz eingetragen "
                "ist. "
                {move || if session.is_admin.get() {
                    "Weiter unten kannst du sie eintragen. "
                } else {
                    "Ein Admin kann sie eintragen. "
                }}
                "Mit Internet klappt der andere Code auch hier."
            </p>
        }
        .into_any(),
    }
    };
    let internet = move || match ways.get().internet {
        Some(server) => view! { <Code server link /> }.into_any(),
        None => only_local().into_any(),
    };
    view! {
        <div class="share-places">
            <section class:unavailable=move || !is_direct.get() && ways.read().local.is_none()>
                <h3>"Hier im Netz"</h3>
                {local}
                <Show when=move || local_address.read().is_some()>
                    <p class="soft">"Dieser Code geht nur im selben Netz wie der Server."</p>
                </Show>
            </section>
            <section class:unavailable=move || ways.read().internet.is_none()>
                <h3>"Über das Internet"</h3>
                {internet}
            </section>
        </div>
    }
}

/// Der Code zu einer der beiden Adressen des Servers.
#[component]
pub fn Code(server: String, link: Link) -> impl IntoView {
    let (place, is_readable) = Place::of_server(&server);
    let only_here = place == Place::ThisDevice;
    let address = format!("{server}{}", link.path());
    view! {
        <QrImage text=address.clone() />
        <dl class="copy-rows">
            <CopyRow name="Link" value=address />
        </dl>
        {is_readable
            .then(|| {
                view! {
                    <p class="warning">
                        "Diese Übertragung ist nicht verschlüsselt. Wer im selben Netz mitliest, "
                        "kann die Dateien sehen."
                    </p>
                }
            })}
        {only_here
            .then(|| {
                view! {
                    <p class="warning">
                        "Der Link gilt nur auf diesem Gerät. "
                        {if is_desktop_app() {
                            "Verbinde die App über die Adresse, unter der auch andere den Server \
                             erreichen."
                        } else {
                            "Öffne die Seite über die Adresse, unter der auch andere den Server \
                             erreichen."
                        }}
                    </p>
                }
            })}
    }
}

fn only_local() -> impl IntoView {
    view! {
        <p class="soft">
            {if is_desktop_app() {
                "Das geht gerade nicht, weil die App über eine lokale Adresse mit dem Server \
                 verbunden ist. Mit der Internetadresse des Servers steht der Code hier."
            } else {
                "Das geht gerade nicht, weil du die Seite über eine lokale Adresse geöffnet hast. \
                 Öffne sie über die Internetadresse des Servers, dann steht der Code hier."
            }}
        </p>
    }
}

#[component]
fn TransferRow(name: String, transfer: Transfer) -> impl IntoView {
    let percent = transfer.percent();
    let text = match transfer.state {
        TransferState::Running => format!(
            "{percent} %, {} von {}",
            file_size(transfer.position),
            file_size(transfer.end)
        ),
        TransferState::Interrupted => format!("Unterbrochen bei {percent} %"),
        TransferState::Done(result) => format!("{result}."),
    };
    let is_problem = matches!(
        transfer.state,
        TransferState::Done(
            DownloadResult::Unreadable | DownloadResult::FileChanged | DownloadResult::Failed
        )
    );
    let label = format!("Download von {name}");
    view! {
        <li class="row">
            <div class="row-text">
                <b>{name}</b>
                {(transfer.state == TransferState::Running)
                    .then(|| view! { <progress max="100" value=percent aria-label=label></progress> })}
                <span class:problem=is_problem>{text}</span>
            </div>
        </li>
    }
}
