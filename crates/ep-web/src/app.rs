use ep_core::FileNode;
use ep_web_store::is_desktop_app;
use leptos::{ev, html, prelude::*};

use crate::{
    access::{ChooseServer, ConnectionHint},
    account_page::AccountPage,
    app_update::{AppUpdateDialog, AppUpdateHint},
    backup_hint::{self, BackupHint},
    backups_page::BackupsPage,
    browser::current_route,
    chat_page::{ChatList, DirectChatPage},
    conflict_page::ConflictPage,
    delete_dialog::DeleteDialog,
    deleted_list::DeletedList,
    deleted_meanwhile::DeletedMeanwhileHint,
    dmx::DmxDialogs,
    field_history::HistoryDialog,
    file_conflict::FileConflictPage,
    file_view::FileView,
    files::{AccessDialog, EntryDialog, FileDialog, FolderDialog},
    format::count,
    gdtf_page::GdtfPage,
    hand_over::HandOverDialog,
    late_hint::{LateHint, LatePlace},
    login_service_page::LoginServicePage,
    main_servers_page::MainServersPage,
    people_page::PeoplePage,
    plan_dialog::PlanDialog,
    plugin_dialog::PluginDialog,
    plugin_list::PluginList,
    plugin_page::PluginPage,
    plugin_version_dialog::PluginVersionDialog,
    power::PowerDialogs,
    project_dialog::ProjectDialog,
    project_list::ProjectList,
    project_page::{ProjectPage, Tab},
    protection::{self, ProtectionHint},
    quantity_dialog::QuantityDialog,
    receive::{DeleteChangedQuestion, ReceivePage, Receiving},
    refused::RefusedHint,
    route::Route,
    session::{Connection, Session, use_session},
    sign_out_dialog::SignOutDialog,
    state::{AppState, Data, Dialog, app_state},
    stock_dialog::StockDialog,
    stock_list::StockList,
    stock_page::StockPage,
    task_dialog::TaskDialog,
    temp_server::{
        BridgeHint, TempServerHint, TempServerPage, is_in_menu, open_requests, place_text,
    },
    temp_share::{CloseQuestion, SharePage, Sharing, use_sharing},
    theme::ThemeChoice,
    unit_dialog::UnitDialog,
    version_page::{VersionLink, VersionPage},
    wiki_dialog::WikiDialog,
    wiki_history::WikiHistory,
    wiki_list::WikiList,
    wiki_page::WikiPageView,
};

#[component]
pub fn App() -> impl IntoView {
    let state = AppState::start(use_session());
    provide_context(state);
    provide_context(Sharing::start(use_session()));
    provide_context(Receiving::start(state));
    let route = RwSignal::new(current_route());
    let listener = window_event_listener(ev::hashchange, move |_| route.set(current_route()));
    on_cleanup(move || listener.remove());

    // Nach einem Seitenwechsel beginnt auch der Screenreader oben. Beim ersten
    // Laden macht er das von selbst.
    let main = NodeRef::<html::Main>::new();
    Effect::new(move |previous: Option<Route>| {
        let route = route.get();
        if previous.is_some_and(|previous| previous != route) {
            if let Some(main) = main.get_untracked() {
                let _ = main.focus();
            }
            window().scroll_to_with_x_and_y(0.0, 0.0);
        }
        route
    });

    // Eigener Zwischenwert, damit neue Daten nicht die ganze Seite neu aufbauen.
    let shown = Memo::new(move |_| {
        state.data.with(|data| match data {
            Data::Loading => Shown::Loading,
            Data::Ready(_) => Shown::Page,
            Data::Failed(error) => Shown::Failure(error.to_string()),
        })
    });

    let protection_place = LatePlace::new(route, protection::is_needed(state));
    let backup_place = LatePlace::new(route, backup_hint::is_needed());

    view! {
        <div class="shell">
            <SideBar route />
            <main node_ref=main tabindex="-1">
                {move || state.alert.get().map(|text| view! {
                    <div class="alert" role="alert">
                        <p>{text}</p>
                        <button class="button" on:click=move |_| state.alert.set(None)>"Schließen"</button>
                    </div>
                })}
                <ConnectionHint />
                <TempServerHint route />
                <BridgeHint />
                <RefusedHint />
                <DeletedMeanwhileHint />
                <LateHint place=protection_place is_top=true><ProtectionHint /></LateHint>
                <LateHint place=backup_place is_top=true><BackupHint /></LateHint>
                {move || match shown.get() {
                    Shown::Loading => view! { <p class="empty">"Wird geladen …"</p> }.into_any(),
                    Shown::Failure(text) => view! { <Failure text /> }.into_any(),
                    Shown::Page => match route.get() {
                        Route::Projects => view! { <ProjectList /> }.into_any(),
                        Route::Project(id) => {
                            view! { <ProjectPage id tab=Tab::Overview /> }.into_any()
                        }
                        Route::PackingList(id) => {
                            view! { <ProjectPage id tab=Tab::PackingList /> }.into_any()
                        }
                        Route::Power(id) => {
                            view! { <ProjectPage id tab=Tab::Power /> }.into_any()
                        }
                        Route::Dmx(id) => {
                            view! { <ProjectPage id tab=Tab::Dmx /> }.into_any()
                        }
                        Route::Model(id) => {
                            view! { <ProjectPage id tab=Tab::Model /> }.into_any()
                        }
                        Route::ProjectChat(id) => {
                            view! { <ProjectPage id tab=Tab::Chat /> }.into_any()
                        }
                        Route::Access(id) => {
                            view! { <ProjectPage id tab=Tab::Access /> }.into_any()
                        }
                        Route::Files(id, folder) => {
                            view! { <ProjectPage id tab=Tab::Files(folder) /> }.into_any()
                        }
                        Route::Chat => view! { <ChatList /> }.into_any(),
                        Route::DirectChat(id) => {
                            view! { <DirectChatPage person=id /> }.into_any()
                        }
                        Route::Stock => view! { <StockList /> }.into_any(),
                        Route::StockItem(id) => view! { <StockPage id /> }.into_any(),
                        Route::Wiki => view! { <WikiList /> }.into_any(),
                        Route::WikiPage(id) => view! { <WikiPageView id /> }.into_any(),
                        Route::WikiHistory(id) => view! { <WikiHistory id /> }.into_any(),
                        Route::Gdtf => view! { <GdtfPage /> }.into_any(),
                        Route::Plugins => view! { <PluginList /> }.into_any(),
                        Route::Plugin(id) => view! { <PluginPage id /> }.into_any(),
                        Route::Conflicts => view! { <ConflictPage /> }.into_any(),
                        Route::FileConflict(project, file) => {
                            view! { <FileConflictPage file=FileNode::object(project, file) /> }.into_any()
                        }
                        Route::Deleted => view! { <DeletedList /> }.into_any(),
                        Route::Share => view! { <SharePage /> }.into_any(),
                        Route::Receive => view! { <ReceivePage /> }.into_any(),
                        Route::People => view! { <PeoplePage /> }.into_any(),
                        Route::LoginService => view! { <LoginServicePage /> }.into_any(),
                        Route::Backups => view! { <BackupsPage /> }.into_any(),
                        Route::MainServers => view! { <MainServersPage /> }.into_any(),
                        Route::TempServer => view! { <TempServerPage /> }.into_any(),
                        Route::Account => view! { <AccountPage /> }.into_any(),
                        Route::Version => view! { <VersionPage /> }.into_any(),
                        Route::Unknown => view! { <UnknownPage /> }.into_any(),
                    },
                }}
            </main>
            <div class="late-hints" role="group" aria-label="Hinweise">
                <LateHint place=protection_place is_top=false><ProtectionHint /></LateHint>
                <LateHint place=backup_place is_top=false><BackupHint /></LateHint>
            </div>
        </div>
        {move || state.dialog.get().map(|dialog| match dialog {
            Dialog::CreateProject => view! { <ProjectDialog project=None /> }.into_any(),
            Dialog::EditProject(project) => {
                view! { <ProjectDialog project=Some(project) /> }.into_any()
            }
            Dialog::CreateStock => view! { <StockDialog item=None /> }.into_any(),
            Dialog::EditStock(item) => view! { <StockDialog item=Some(item) /> }.into_any(),
            Dialog::CreateUnit(material) => {
                view! { <UnitDialog material unit=None /> }.into_any()
            }
            Dialog::EditUnit(unit) => {
                view! { <UnitDialog material=unit.material unit=Some(unit) /> }.into_any()
            }
            Dialog::Plan(project) => view! { <PlanDialog project /> }.into_any(),
            Dialog::Quantity(entry) => view! { <QuantityDialog entry /> }.into_any(),
            Dialog::EditTask(project, task) => view! { <TaskDialog project task /> }.into_any(),
            Dialog::Power(project, dialog) => {
                view! { <PowerDialogs project dialog /> }.into_any()
            }
            Dialog::CreateWikiPage => view! { <WikiDialog page=None /> }.into_any(),
            Dialog::CreatePlugin => view! { <PluginDialog plugin=None /> }.into_any(),
            Dialog::EditPlugin(plugin) => {
                view! { <PluginDialog plugin=Some(plugin) /> }.into_any()
            }
            Dialog::AddPluginVersion(plugin) => {
                view! { <PluginVersionDialog plugin /> }.into_any()
            }
            Dialog::EditWikiPage(page) => view! { <WikiDialog page=Some(page) /> }.into_any(),
            Dialog::Dmx(project, dialog) => view! { <DmxDialogs project dialog /> }.into_any(),
            Dialog::Files(project, FileDialog::CreateFolder(folder)) => {
                view! { <FolderDialog project folder /> }.into_any()
            }
            Dialog::Files(_, FileDialog::Access(node)) => {
                view! { <AccessDialog node /> }.into_any()
            }
            Dialog::Files(_, FileDialog::Edit(node)) => view! { <EntryDialog node /> }.into_any(),
            Dialog::Files(_, FileDialog::View(node)) => view! { <FileView node /> }.into_any(),
            Dialog::History(object, fields) => {
                view! { <HistoryDialog object fields /> }.into_any()
            }
            Dialog::SignOut => view! { <SignOutDialog /> }.into_any(),
            Dialog::HandOver => view! { <HandOverDialog /> }.into_any(),
            Dialog::AppUpdate => view! { <AppUpdateDialog /> }.into_any(),
            Dialog::Delete(deletion) => view! { <DeleteDialog deletion /> }.into_any(),
        })}
        <DeleteChangedQuestion />
        <CloseQuestion />
        <div class="notice" role="status">{move || state.notice.get()}</div>
    }
}

#[derive(Clone, PartialEq)]
enum Shown {
    Loading,
    Failure(String),
    Page,
}

#[component]
fn SideBar(route: RwSignal<Route>) -> impl IntoView {
    let state = app_state();
    let on_conflicts = move || matches!(route.get(), Route::Conflicts | Route::FileConflict(..));
    let open = Memo::new(move |_| state.conflicts.read().len() + state.refusals.read().len());
    // Meistens gibt es nichts zu klären, dann fehlt auch der Menüpunkt.
    let shows_conflicts = Memo::new(move |_| open.get() > 0 || on_conflicts());
    let on_projects = move || {
        matches!(
            route.get(),
            Route::Projects
                | Route::Project(_)
                | Route::PackingList(_)
                | Route::Power(_)
                | Route::Dmx(_)
                | Route::Files(..)
        )
    };
    let session = use_session();
    let Session {
        is_admin,
        temp_server,
        ..
    } = session;
    let sharing = use_sharing();
    let on_share = move || route.get() == Route::Share;
    let on_receive = move || route.get() == Route::Receive;
    // Was gerade läuft, bleibt erreichbar, auch wenn das Recht inzwischen fehlt.
    let shows_share = Memo::new(move |_| session.may_share() || !sharing.shares.read().is_empty());
    // Am eigenen PC ist das der Weg zu den Geräten, auch ohne Admin-Rechte. Sonst
    // gehört die Seite zu „Personen“.
    let shows_temp_server = Memo::new(move |_| temp_server.with(is_in_menu));
    let on_temp_server = move || route.get() == Route::TempServer;
    let on_people = move || match route.get() {
        Route::People | Route::LoginService | Route::Backups | Route::MainServers => true,
        Route::TempServer => !shows_temp_server.get(),
        _ => false,
    };
    let on_deleted = move || route.get() == Route::Deleted;
    let on_stock = move || matches!(route.get(), Route::Stock | Route::StockItem(_));
    let on_chat = move || {
        matches!(
            route.get(),
            Route::Chat | Route::ProjectChat(_) | Route::DirectChat(_)
        )
    };
    let on_gdtf = move || route.get() == Route::Gdtf;
    let on_plugins = move || matches!(route.get(), Route::Plugins | Route::Plugin(_));
    let on_wiki = move || {
        matches!(
            route.get(),
            Route::Wiki | Route::WikiPage(_) | Route::WikiHistory(_)
        )
    };
    view! {
        <header class="side">
            <a class="brand" href=Route::Projects.to_string()>"Event Planner"</a>
            <nav aria-label="Hauptmenü">
                <a
                    href=Route::Projects.to_string()
                    class:on=on_projects
                    aria-current=move || on_projects().then_some("page")
                >
                    "Projekte"
                </a>
                <a
                    href=Route::Stock.to_string()
                    class:on=on_stock
                    aria-current=move || on_stock().then_some("page")
                >
                    "Material"
                </a>
                <a
                    href=Route::Wiki.to_string()
                    class:on=on_wiki
                    aria-current=move || on_wiki().then_some("page")
                >
                    "Wiki"
                </a>
                <a
                    href=Route::Gdtf.to_string()
                    class:on=on_gdtf
                    aria-current=move || on_gdtf().then_some("page")
                >
                    "GDTF"
                </a>
                <a
                    href=Route::Plugins.to_string()
                    class:on=on_plugins
                    aria-current=move || on_plugins().then_some("page")
                >
                    "Plugins"
                </a>
                <Show when=move || shows_share.get()>
                    <a
                        href=Route::Share.to_string()
                        class:on=on_share
                        aria-current=move || on_share().then_some("page")
                    >
                        "Kurz teilen"
                    </a>
                </Show>
                {is_desktop_app()
                    .then(|| {
                        view! {
                            <a
                                href=Route::Receive.to_string()
                                class:on=on_receive
                                aria-current=move || on_receive().then_some("page")
                            >
                                "Empfangen"
                            </a>
                        }
                    })}
                {state
                    .chat
                    .me()
                    .map(|_| {
                        view! {
                            <a
                                href=Route::Chat.to_string()
                                class:on=on_chat
                                aria-current=move || on_chat().then_some("page")
                            >
                                {move || match state.chat.unread_count() {
                                    0 => "Chat".to_owned(),
                                    unread => format!("Chat ({unread})"),
                                }}
                            </a>
                        }
                    })}
                <Show when=move || shows_temp_server.get()>
                    <a
                        href=Route::TempServer.to_string()
                        class:on=on_temp_server
                        aria-current=move || on_temp_server().then_some("page")
                    >
                        {move || match temp_server.with(open_requests) {
                            0 => "Temporärer Server".to_owned(),
                            open => format!("Temporärer Server ({open})"),
                        }}
                    </a>
                </Show>
                <Show when=move || shows_conflicts.get()>
                    <a
                        href=Route::Conflicts.to_string()
                        class:on=on_conflicts
                        aria-current=move || on_conflicts().then_some("page")
                    >
                        {move || match open.get() {
                            0 => "Konflikte".to_owned(),
                            open => format!("Konflikte ({open})"),
                        }}
                    </a>
                </Show>
                <a
                    href=Route::Deleted.to_string()
                    class:on=on_deleted
                    aria-current=move || on_deleted().then_some("page")
                >
                    "Gelöschtes"
                </a>
                <Show when=move || is_admin.get()>
                    <a
                        href=Route::People.to_string()
                        class:on=on_people
                        aria-current=move || on_people().then_some("page")
                    >
                        "Personen"
                    </a>
                </Show>
            </nav>
            <StorageStatus />
            <ThemeChoice />
            <AppUpdateHint />
            <VersionLink route />
        </header>
    }
}

/// Sagt, wo die Daten gerade liegen und wer angemeldet ist.
#[component]
fn StorageStatus() -> impl IntoView {
    let state = app_state();
    let session = use_session();
    let choose_server = use_context::<ChooseServer>();
    let temp_place = move || place_text(session.connection.get(), &session.temp_server.read());
    let place = move || match session.connection.get() {
        Connection::NoServer if is_desktop_app() => "Nur auf diesem Rechner",
        Connection::NoServer => "Nur in diesem Browser",
        Connection::Connecting => "Verbindet sich",
        Connection::Online if session.is_provisional.get() => "Verbunden mit Server 2",
        Connection::Online => "Verbunden",
        Connection::Offline => "Offline",
        Connection::Expired => "Nicht angemeldet",
        Connection::OtherServer | Connection::Failing => "Abgleich gestört",
    };
    let entries = move || {
        let (all, on_second) = (state.waiting.get(), state.on_second.get());
        // Bis die Daten neu geladen sind, passen beide Zahlen nicht immer zusammen.
        let waiting = all.saturating_sub(on_second);
        if waiting == 0 && on_second > 0 {
            return String::new();
        }
        let text = count(
            i64::try_from(waiting).unwrap_or(i64::MAX),
            "Eintrag wartet",
            "Einträge warten",
        );
        match (waiting, session.connection.get()) {
            (0, Connection::NoServer) => "Noch kein Server verbunden".to_owned(),
            (0, _) => "Alles ist auf dem Server".to_owned(),
            (_, Connection::NoServer) => format!("{text} auf einen Server"),
            _ => format!("{text} auf den Server"),
        }
    };
    let on_second = move || {
        let on_second = state.on_second.get();
        (on_second > 0).then(|| {
            let on_second = i64::try_from(on_second).unwrap_or(i64::MAX);
            let entries = count(on_second, "Eintrag ist", "Einträge sind");
            format!("{entries} auf Server 2 gesichert, aber noch nicht endgültig")
        })
    };
    view! {
        <p class="storage">
            <b>{move || temp_place().unwrap_or_else(place)}</b>
            <span>{entries}</span>
            <span>{on_second}</span>
        </p>
        {choose_server
            .filter(|_| is_desktop_app() && session.account().is_none())
            .map(|ChooseServer(choose)| {
                view! {
                    <div class="account">
                        <button on:click=move |_| choose.run(())>"Mit Server verbinden"</button>
                    </div>
                }
            })}
        {session
            .account()
            .map(|account| {
                let label = format!("Mein Konto: {}", account.name);
                view! {
                    <div class="account">
                        <a href=Route::Account.to_string() aria-label=label>
                            {account.name}
                        </a>
                        <button on:click=move |_| state.dialog.set(Some(Dialog::SignOut))>
                            "Abmelden"
                        </button>
                    </div>
                }
            })}
    }
}

#[component]
fn Failure(text: String) -> impl IntoView {
    view! {
        <div role="alert" class="failure">
            <h1>"Deine Daten lassen sich nicht öffnen"</h1>
            <p>{text}</p>
            <p>"Es wurde nichts gelöscht."</p>
        </div>
    }
}

#[component]
fn UnknownPage() -> impl IntoView {
    view! {
        <h1>"Diese Seite gibt es nicht"</h1>
        <p><a class="button" href=Route::Projects.to_string()>"Zu den Projekten"</a></p>
    }
}
