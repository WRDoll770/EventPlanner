use std::collections::BTreeSet;

use ep_core::{TempShare, WallTime};
use ep_sync::temp_share::{
    AtTempServer, DownloadResult, Link, Online, Over, Place, Share, Status, TempServerAccess,
    Transfer, TransferState, Ways,
};
use ep_web_store::{app as desktop_app, is_desktop_app};
use leptos::{prelude::*, task::spawn_local};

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
    let status = Memo::new(move |_| sharing.shares.read().get(link).map(Share::state));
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
                <Places link now />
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
                            disabled=move || !sharing.has_server()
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

/// Was unter „Hier im Netz“ steht.
#[derive(Clone, PartialEq)]
enum LocalWay {
    /// Dieser Rechner reicht die Dateien selbst weiter.
    Direct,
    MainServer(String),
    /// Ohne Adresse, solange er seinen Zugang noch öffnet.
    TempServer(Option<String>),
    /// Am temporären Server geht es nicht.
    Refused(Over),
    NoAddress,
    NoServer,
}

/// Beide Wege zum Empfänger. Geht einer nicht, steht dort der Grund.
#[component]
fn Places(link: Link, now: RwSignal<WallTime>) -> impl IntoView {
    let session = use_session();
    let sharing = use_sharing();
    let local_address = sharing.local_address;
    // Die Desktop-App nennt die Adresse des Servers erst nach dem Start.
    let ways = Memo::new(move |_| Ways::new(&session.server.read(), local_address.get()));
    // Hat der Hauptserver zugestimmt? Am temporären Server kann die Person inzwischen
    // verlängert haben, ohne dass er davon weiß.
    let is_at_main_server = Memo::new(move |_| {
        let status = sharing.shares.read().get(link).map(|share| share.status);
        matches!(status, Some(Status::Shared { until }) if now.get() < until)
    });
    let at_temp_server = Memo::new(move |_| {
        sharing
            .shares
            .read()
            .get(link)
            .and_then(|share| share.temp_server)
    });
    let local_way = Memo::new(move |_| {
        let ways = ways.get();
        let is_direct = is_desktop_app() && ways.need_direct();
        let of_main_server = if !is_at_main_server.get() {
            LocalWay::NoServer
        } else if is_direct {
            LocalWay::Direct
        } else {
            ways.local.map_or(LocalWay::NoAddress, LocalWay::MainServer)
        };
        // Über ein anderes Gerät ist er zu erreichen, steht aber nicht in diesem Netz.
        let is_direct = sharing.is_connected.get() && !sharing.is_detour.get();
        let is_reachable = is_direct && matches!(of_main_server, LocalWay::MainServer(_));
        match (sharing.temp_server.get(), at_temp_server.get()) {
            (Some(TempServerAccess::Here), _) => LocalWay::Direct,
            // Steht der Hauptserver selbst im Netz und ist zurück, gilt sein Code.
            (Some(TempServerAccess::Connected { .. }), _) if is_reachable => of_main_server,
            (Some(TempServerAccess::Connected { .. }), Some(AtTempServer::Over(reason))) => {
                // Den eigenen Zugang betrifft das nicht.
                match of_main_server {
                    LocalWay::Direct => LocalWay::Direct,
                    _ => LocalWay::Refused(reason),
                }
            }
            (Some(TempServerAccess::Connected { address }), at) => {
                LocalWay::TempServer(address.filter(|_| at.is_some()))
            }
            (None, _) => of_main_server,
        }
    });
    let local = move || {
        match local_way.get() {
        LocalWay::Direct => view! { <DirectCode link /> }.into_any(),
        LocalWay::MainServer(server) => view! {
            <Code server link />
            <Show when=move || local_address.read().is_some()>
                <p class="soft">"Dieser Code geht nur im selben Netz wie der Server."</p>
            </Show>
        }
        .into_any(),
        LocalWay::TempServer(Some(server)) => view! {
            <Code server link />
            <p class="soft">
                "Die Dateien laufen über den temporären Server. Das andere Gerät muss im selben Netz "
                "sein."
            </p>
        }
        .into_any(),
        LocalWay::TempServer(None) => {
            view! { <p class="soft">"Der Code wird gerade vorbereitet …"</p> }.into_any()
        }
        LocalWay::Refused(reason) => view! { <p class="soft">{reason.to_string()}</p> }.into_any(),
        LocalWay::NoServer => view! {
            <p class="soft">
                "Das geht gerade nicht, weil weder der Hauptserver noch ein temporärer Server "
                "erreichbar ist. Sobald einer wieder da ist, steht der Code hier."
            </p>
        }
        .into_any(),
        LocalWay::NoAddress => view! {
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
    let online = Memo::new(move |_| {
        let shares = sharing.shares.read();
        shares.get(link).and_then(|share| share.online)
    });
    // Kurze Aussetzer ohne temporären Server ändern nichts, dann meldet sie die Seite.
    let is_main_server_gone = Memo::new(move |_| {
        !is_at_main_server.get()
            || (sharing.temp_server.read().is_some() && !sharing.is_connected.get())
            || (sharing.is_detour.get() && online.get() != Some(Online::Allowed))
    });
    let helper = move || {
        let name = sharing.online_through.get();
        name.filter(|_| ways.read().internet.is_some())
    };
    let internet = move || {
        if is_main_server_gone.get()
            && let Some(name) = helper()
        {
            return view! { <OnlineOffer link name online /> }.into_any();
        }
        match ways.get().internet {
        Some(_) if is_main_server_gone.get() => view! {
            <p class="soft">
                "Das geht gerade nicht, weil der Hauptserver nicht erreichbar ist. Sobald er wieder da "
                "ist, steht der Code hier."
            </p>
        }
        .into_any(),
        Some(server) => view! {
            <Code server link />
            {move || {
                let name = sharing.online_through.get().filter(|_| sharing.is_detour.get());
                name.map(|name| view! {
                    <p class="soft">
                        "Die Dateien laufen über das Gerät von " {name} ". Lesen kann es sie nicht."
                    </p>
                })
            }}
        }
        .into_any(),
        None => only_local().into_any(),
    }
    };
    let has_local = move || {
        matches!(
            *local_way.read(),
            LocalWay::Direct | LocalWay::MainServer(_) | LocalWay::TempServer(_)
        )
    };
    view! {
        <div class="share-places">
            <section class:unavailable=move || !has_local()>
                <h3>"Hier im Netz"</h3>
                {local}
            </section>
            <section class:unavailable=move || {
                ways.read().internet.is_none() || is_main_server_gone.get()
            }>
                <h3>"Über das Internet"</h3>
                {internet}
            </section>
        </div>
    }
}

/// Dieses Gerät hat kein Internet, das von `name` schon. Dort entscheidet die Person, denn
/// es kostet ihr Datenvolumen.
#[component]
fn OnlineOffer(link: Link, name: String, online: Memo<Option<Online>>) -> impl IntoView {
    let state = app_state();
    let ask = move |_| {
        spawn_local(async move {
            if let Err(error) = desktop_app::offer_online(link).await {
                state.alert.set(Some(format!("Nicht gefragt. {error}")));
            }
        });
    };
    move || {
        let name = name.clone();
        match online.get() {
        None => view! {
            <p class="soft">
                "Dieses Gerät erreicht den Hauptserver gerade nicht, das von " {name.clone()}
                " schon. Darüber kannst du die Dateien online anbieten. " {name}
                " muss vorher zustimmen."
            </p>
            <div>
                <button class="button" on:click=ask>"Online anbieten"</button>
            </div>
        }
        .into_any(),
        Some(Online::Asked) => view! {
            <p class="soft" role="status">
                "Am Gerät von " {name} " muss noch jemand zustimmen. Danach steht der Code hier."
            </p>
        }
        .into_any(),
        Some(Online::Allowed) => {
            view! { <p class="soft">"Der Code wird gerade vorbereitet …"</p> }.into_any()
        }
        Some(Online::Declined) => view! {
            <p class="soft" role="status">
                "Am Gerät von " {name} " hat jemand abgelehnt."
            </p>
            <div>
                <button class="button" on:click=ask>"Noch einmal fragen"</button>
            </div>
        }
        .into_any(),
    }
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
