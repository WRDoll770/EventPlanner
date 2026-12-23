//! Prüft den Kalender mit `libdav`, dem CalDAV-Client hinter `pimsync`.
//!
//! Projekte entstehen wie im Betrieb auf einem Gerät und kommen über den
//! Abgleich auf den Server.

mod common;

use std::collections::BTreeMap;

use axum::http::{HeaderMap, Method, Request, StatusCode, Uri, header};
use base64::{Engine, prelude::BASE64_STANDARD};
use common::{ALEX, Device, KIM, Server, eventually};
use ep_core::{Action, Id, ObjectRef, Permission, Project};
use hyper_util::{client::legacy::Client, rt::TokioExecutor};
use libdav::{
    CalDavClient,
    caldav::{
        CalendarComponent, FindCalendarHomeSet, FindCalendars, GetCalendarResources,
        ListCalendarResources, TimeRange,
    },
    dav::{Delete, GetProperty, ListResources, PutResource, WebDavClient, WebDavError},
    names,
    sd::DiscoverableService,
};
use serde_json::{Value, json};
use tower::{ServiceBuilder, ServiceExt};

fn http() -> Client<hyper_util::client::legacy::connect::HttpConnector, String> {
    Client::builder(TokioExecutor::new()).build_http()
}

/// Ruft die Schnittstelle der App auf.
async fn api(
    server: &Server,
    person: Id,
    method: Method,
    path: &str,
    body: &Value,
) -> (StatusCode, Value) {
    let request = Request::builder()
        .method(method)
        .uri(format!("{}{path}", server.address()))
        .header(header::COOKIE, server.cookie(person).await)
        .header(header::CONTENT_TYPE, "application/json")
        .body(body.to_string())
        .unwrap();
    let (parts, body) = http().request(request).await.unwrap().into_parts();
    let bytes = axum::body::to_bytes(axum::body::Body::new(body), usize::MAX)
        .await
        .unwrap();
    (
        parts.status,
        serde_json::from_slice(&bytes).unwrap_or_default(),
    )
}

/// Legt ein App-Passwort an und liefert Benutzername und Passwort.
async fn app_password(server: &Server, person: Id, label: &str) -> (String, String) {
    let body = json!({ "label": label });
    let (status, answer) = api(server, person, Method::POST, "/api/app-passwords", &body).await;
    assert_eq!(status, StatusCode::CREATED);
    let text = |key: &str| answer[key].as_str().unwrap().to_owned();
    (text("user"), text("password"))
}

/// Ein CalDAV-Client, der nur Server, Benutzername und Passwort kennt, wie nach
/// dem Eintippen in eine Kalender-App.
macro_rules! client {
    ($server:expr, $login:expr) => {{
        let (user, password) = $login;
        let encoded = BASE64_STANDARD.encode(format!("{user}:{password}"));
        let service = ServiceBuilder::new()
            .map_request(move |mut request: Request<String>| {
                let value = format!("Basic {encoded}").parse().unwrap();
                request.headers_mut().insert(header::AUTHORIZATION, value);
                request
            })
            .service(http());
        WebDavClient::new($server.address().parse::<Uri>().unwrap(), service)
    }};
}

/// Findet den Kalender so wie eine Kalender-App und liefert Client und Adresse.
macro_rules! open_calendar {
    ($server:expr, $login:expr) => {{
        let mut dav = client!($server, $login);
        let address = $server.socket_address();
        let root = dav
            .find_context_path(
                DiscoverableService::CalDav,
                &address.ip().to_string(),
                address.port(),
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(root.path(), "/caldav/");
        dav.base_url = root;
        let client = CalDavClient::new(dav);
        let principal = client.find_current_user_principal().await.unwrap().unwrap();
        let homes = client
            .request(FindCalendarHomeSet::new(principal.path()))
            .await
            .unwrap()
            .home_sets;
        assert_eq!(homes.len(), 1);
        let calendars = client
            .request(FindCalendars::new(homes[0].path()))
            .await
            .unwrap()
            .calendars;
        assert_eq!(calendars.len(), 1);
        (client, calendars[0].href.clone())
    }};
}

const FIRST: Id = Id::from_u128(0xa1);
const SECOND: Id = Id::from_u128(0xa2);

async fn create_project(device: &Device, id: Id, name: &str, period: &str) {
    device.write(Project::object(id), "name", name).await;
    device.write(Project::object(id), "period", period).await;
}

/// Wartet, bis der Server alles bestätigt hat.
async fn delivered(device: &Device) {
    eventually("alles bestätigt", async || {
        device.waiting().await.is_empty().then_some(())
    })
    .await;
}

#[tokio::test]
async fn calendar_app_finds_loads_and_follows_projects() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let mut device = Device::new(&server, ALEX).await;
    device.connect(&server.address()).await;
    create_project(&device, FIRST, "Ton & <Licht>", "2027-01-14/2027-01-18").await;
    create_project(&device, SECOND, "Sommerfest", "2027-07-02/2027-07-02").await;
    // Andere Objekte eines Projekts sind keine Termine.
    let item = ObjectRef {
        project: FIRST,
        object: Id::from_u128(0xb1),
    };
    device.write(item, "name", "Kabel").await;
    delivered(&device).await;

    // Zum Ansehen genügt das Recht zu lesen.
    server.allow(&[Permission::ReadProjects]).await;
    let (client, calendar) = open_calendar!(server, app_password(&server, ALEX, "Handy").await);
    let name = GetProperty::new(&calendar, &names::DISPLAY_NAME);
    let name = client.request(name).await.unwrap().value;
    assert_eq!(name.as_deref(), Some("Event Planner"));

    let load = async || {
        let list = client.request(ListResources::new(&calendar)).await.unwrap();
        let listed: BTreeMap<_, _> = list
            .resources
            .into_iter()
            .filter(|resource| !resource.resource_type.is_collection)
            .map(|resource| (resource.href, resource.etag.unwrap()))
            .collect();
        let get = GetCalendarResources::new(&calendar).with_hrefs(listed.keys());
        let fetched: BTreeMap<_, _> = client
            .request(get)
            .await
            .unwrap()
            .resources
            .into_iter()
            .map(|resource| {
                let content = resource.content.unwrap();
                assert_eq!(content.etag, listed[&resource.href]);
                (resource.href, content.data)
            })
            .collect();
        (listed, fetched)
    };
    let (before, fetched) = load().await;
    let href = |id: Id| format!("{calendar}{id}.ics");
    assert_eq!(
        before.keys().collect::<Vec<_>>(),
        [&href(FIRST), &href(SECOND)]
    );
    let first = &fetched[&href(FIRST)];
    for line in [
        "SUMMARY:Ton & <Licht>",
        "DTSTART;VALUE=DATE:20270114",
        "DTEND;VALUE=DATE:20270119",
    ] {
        assert!(first.contains(&format!("{line}\r\n")), "{first}");
    }

    // Nur der Zeitraum, den die App gerade zeigt.
    let range = TimeRange::Between(
        "20270701T000000Z".parse().unwrap(),
        "20270801T000000Z".parse().unwrap(),
    );
    let july = ListCalendarResources::new(&calendar)
        .with_component_and_time_range(CalendarComponent::VEvent, range);
    let july = client.request(july).await.unwrap().resources;
    let july: Vec<_> = july.into_iter().map(|resource| resource.href).collect();
    assert_eq!(july, [href(SECOND)]);

    // Umbenennen und verschieben, ein anderes löschen.
    server
        .allow(&[Permission::ReadProjects, Permission::EditProjects])
        .await;
    let object = Project::object(FIRST);
    device.write(object, "name", "Winterklang").await;
    device
        .write(object, "period", "2027-01-15/2027-01-18")
        .await;
    device.change(Project::object(SECOND), Action::Delete).await;
    delivered(&device).await;

    let (after, fetched) = load().await;
    assert_eq!(after.keys().collect::<Vec<_>>(), [&href(FIRST)]);
    assert_ne!(after[&href(FIRST)], before[&href(FIRST)]);
    let first = &fetched[&href(FIRST)];
    assert!(first.contains("SUMMARY:Winterklang\r\n"), "{first}");
    assert!(first.contains("DTSTART;VALUE=DATE:20270115\r\n"), "{first}");
    let get = GetCalendarResources::new(&calendar).with_hrefs([href(SECOND)]);
    let deleted = client.request(get).await.unwrap().resources;
    assert_eq!(deleted[0].content, Err(StatusCode::NOT_FOUND));
}

#[tokio::test]
async fn calendar_shows_the_same_projects_as_the_app() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let mut writer = Device::new(&server, KIM).await;
    writer.connect(&server.address()).await;
    create_project(&writer, FIRST, "Winterklang", "2027-01-14/2027-01-18").await;
    create_project(&writer, SECOND, "Sommerfest", "2027-07-02/2027-07-02").await;
    delivered(&writer).await;

    for person in [KIM, ALEX] {
        let mut app = Device::new(&server, person).await;
        app.connect(&server.address()).await;
        let in_app: Vec<_> = eventually("die App kennt die Projekte", async || {
            let snapshot = app.store.snapshot().await.unwrap();
            let projects = Project::all(&snapshot.history);
            (projects.len() == 2 && projects.iter().all(|p| p.period.is_some())).then_some(projects)
        })
        .await;
        let (client, calendar) = open_calendar!(server, app_password(&server, person, "PC").await);
        let events = client
            .request(ListCalendarResources::new(&calendar))
            .await
            .unwrap()
            .resources;
        let events: Vec<_> = events.into_iter().map(|event| event.href).collect();
        let expected: Vec<_> = in_app
            .iter()
            .map(|project| format!("{calendar}{}.ics", project.id))
            .collect();
        assert_eq!(events, expected);
    }
}

#[tokio::test]
async fn calendar_app_cannot_change_anything() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let mut device = Device::new(&server, KIM).await;
    device.connect(&server.address()).await;
    create_project(&device, FIRST, "Winterklang", "2027-01-14/2027-01-18").await;
    delivered(&device).await;

    let (client, calendar) = open_calendar!(server, app_password(&server, KIM, "PC").await);
    let (existing, new) = (
        format!("{calendar}{FIRST}.ics"),
        format!("{calendar}neu.ics"),
    );
    let ical = "BEGIN:VCALENDAR\r\nEND:VCALENDAR\r\n";
    let put = PutResource::new(&new).create(ical, "text/calendar");
    let error = client.request(put).await.unwrap_err();
    assert!(matches!(
        error,
        WebDavError::BadStatusCode(StatusCode::FORBIDDEN) | WebDavError::PreconditionFailed(_)
    ));
    let delete = Delete::new(&existing).force();
    assert!(client.request(delete).await.is_err());

    let events = client.request(ListCalendarResources::new(&calendar)).await;
    assert_eq!(events.unwrap().resources.len(), 1);
}

#[tokio::test]
async fn revoked_app_password_stops_working_at_once() {
    let server = Server::start(&[]).await;
    let (phone, laptop) = (
        app_password(&server, ALEX, "Handy").await,
        app_password(&server, ALEX, "Laptop").await,
    );
    let (on_phone, calendar) = open_calendar!(server, phone.clone());
    let (on_laptop, _) = open_calendar!(server, laptop);

    // Fremde App-Passwörter lassen sich nicht widerrufen.
    let path = format!("/api/app-passwords/{}", phone.0);
    let revoke = async |person| api(&server, person, Method::DELETE, &path, &Value::Null).await;
    assert_eq!(revoke(KIM).await.0, StatusCode::NOT_FOUND);
    let list = || ListResources::new(&calendar);
    on_phone.request(list()).await.unwrap();

    assert_eq!(revoke(ALEX).await.0, StatusCode::NO_CONTENT);
    let error = on_phone.request(list()).await.unwrap_err();
    assert!(
        matches!(error, WebDavError::BadStatusCode(StatusCode::UNAUTHORIZED)),
        "{error}"
    );
    on_laptop.request(list()).await.unwrap();
}

/// Ein App-Passwort darf weder als Passwort noch als Sitzung gelten.
#[tokio::test]
async fn app_password_opens_only_the_calendar() {
    let server = Server::start(&[]).await;
    let (user, password) = app_password(&server, KIM, "Handy").await;
    let basic = BASE64_STANDARD.encode(format!("{user}:{password}"));
    let send = async |method: Method, path: &str, headers: HeaderMap, body: Value| {
        let mut request = Request::builder()
            .method(method)
            .uri(format!("{}{path}", server.address()))
            .body(body.to_string())
            .unwrap();
        *request.headers_mut() = headers;
        let content_type = "application/json".parse().unwrap();
        request
            .headers_mut()
            .insert(header::CONTENT_TYPE, content_type);
        http().oneshot(request).await.unwrap().status()
    };
    let with_basic = || {
        let value = format!("Basic {basic}").parse().unwrap();
        HeaderMap::from_iter([(header::AUTHORIZATION, value)])
    };
    // Zum Vergleich: Im Kalender gilt es.
    let status = send(Method::OPTIONS, "/caldav/", with_basic(), Value::Null).await;
    assert_eq!(status, StatusCode::OK);

    for (method, path) in [
        (Method::GET, "/api/session"),
        (Method::GET, "/api/app-passwords"),
        (Method::POST, "/api/app-passwords"),
        (Method::POST, "/api/accounts"),
        (Method::PUT, "/api/password"),
        (Method::GET, "/api/sync"),
    ] {
        let status = send(method, path, with_basic(), Value::Null).await;
        assert!(
            [StatusCode::UNAUTHORIZED, StatusCode::UPGRADE_REQUIRED].contains(&status),
            "{path}: {status}"
        );
    }
    let cookie = format!("__Host-ep_session={password}").parse().unwrap();
    let headers = HeaderMap::from_iter([(header::COOKIE, cookie)]);
    let status = send(Method::GET, "/api/session", headers, Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let login = json!({ "name": user, "password": password });
    let status = send(Method::POST, "/api/session", HeaderMap::new(), login).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn calendar_is_empty_without_the_right_to_read_projects() {
    let server = Server::start(&[Permission::EditProjects]).await;
    let mut writer = Device::new(&server, ALEX).await;
    writer.connect(&server.address()).await;
    create_project(&writer, FIRST, "Winterklang", "2027-01-14/2027-01-18").await;
    delivered(&writer).await;

    let events = async |person| {
        let password = app_password(&server, person, "PC").await;
        let (client, calendar) = open_calendar!(server, password);
        let answer = client.request(ListCalendarResources::new(&calendar)).await;
        answer.unwrap().resources.len()
    };
    // Wer nur schreiben darf, findet auch das eigene Projekt nicht.
    assert_eq!(events(ALEX).await, 0);
    assert_eq!(events(KIM).await, 1);
    server.allow(&[Permission::ReadProjects]).await;
    assert_eq!(events(ALEX).await, 1);
}

/// Ruft den Link ab wie eine Kalender-App, also ohne Anmeldung.
async fn fetch(server: &Server, path: &str, extra: &[(&str, &str)]) -> (u16, HeaderMap, String) {
    let mut request = Request::get(format!("{}{path}", server.address()));
    for (name, value) in extra {
        request = request.header(*name, *value);
    }
    let request = request.body(String::new()).unwrap();
    let (parts, body) = http().request(request).await.unwrap().into_parts();
    let bytes = axum::body::to_bytes(axum::body::Body::new(body), usize::MAX);
    let text = String::from_utf8(bytes.await.unwrap().to_vec()).unwrap();
    (parts.status.as_u16(), parts.headers, text)
}

const LINK: &str = "/api/calendar-link";

async fn calendar_link(server: &Server, person: Id) -> String {
    let (status, answer) = api(server, person, Method::POST, LINK, &Value::Null).await;
    assert_eq!(status, StatusCode::CREATED);
    answer["path"].as_str().unwrap().to_owned()
}

#[tokio::test]
async fn link_shows_the_same_projects_and_follows_changes() {
    let server = Server::start(&[Permission::ReadProjects, Permission::EditProjects]).await;
    let mut device = Device::new(&server, ALEX).await;
    device.connect(&server.address()).await;
    create_project(&device, FIRST, "Winterklang", "2027-01-14/2027-01-18").await;
    create_project(&device, SECOND, "Sommerfest", "2027-07-02/2027-07-02").await;
    delivered(&device).await;

    let link = calendar_link(&server, ALEX).await;
    let (status, headers, before) = fetch(&server, &link, &[]).await;
    assert_eq!(status, 200);
    let kind = headers["content-type"].to_str().unwrap();
    assert!(kind.starts_with("text/calendar"), "{kind}");
    assert_eq!(before.matches("BEGIN:VCALENDAR").count(), 1);
    assert!(before.contains("X-WR-CALNAME:Event Planner\r\n"));
    for name in ["Winterklang", "Sommerfest"] {
        assert!(before.contains(&format!("SUMMARY:{name}\r\n")), "{before}");
    }

    // Unverändert überträgt der Server nichts.
    let etag = headers["etag"].to_str().unwrap();
    for known in [etag, &format!("\"x\", W/{etag}")] {
        let (status, _, body) = fetch(&server, &link, &[("if-none-match", known)]).await;
        assert_eq!((status, body.as_str()), (304, ""));
    }
    device.change(Project::object(SECOND), Action::Delete).await;
    delivered(&device).await;
    let (status, _, after) = fetch(&server, &link, &[("if-none-match", etag)]).await;
    assert_eq!(status, 200);
    assert!(after.contains("SUMMARY:Winterklang\r\n") && !after.contains("Sommerfest"));
}

#[tokio::test]
async fn link_is_empty_without_the_right_to_read_projects() {
    let reading = [Permission::ReadProjects, Permission::EditProjects];
    let server = Server::start(&reading).await;
    // Sonst wäre Alex Owner und dürfte es immer lesen.
    let mut writer = Device::new(&server, KIM).await;
    writer.connect(&server.address()).await;
    create_project(&writer, FIRST, "Winterklang", "2027-01-14/2027-01-18").await;
    delivered(&writer).await;

    let (alex, kim) = (
        calendar_link(&server, ALEX).await,
        calendar_link(&server, KIM).await,
    );
    let (_, headers, _) = fetch(&server, &alex, &[]).await;
    let known = [("if-none-match", headers["etag"].to_str().unwrap())];
    // Auch wer den Kalender schon kennt, bekommt nach dem Entziehen den leeren.
    for (permissions, expected) in [
        (&reading[1..], [0, 1]),
        (&[][..], [0, 1]),
        (&reading[..1], [1, 1]),
    ] {
        server.allow(permissions).await;
        for (link, count) in [&alex, &kim].into_iter().zip(expected) {
            let (status, _, body) = fetch(&server, link, &[]).await;
            assert_eq!(status, 200);
            assert_eq!(body.matches("SUMMARY:Winterklang").count(), count);
            assert_eq!(body.matches("BEGIN:VEVENT").count(), count);
        }
        let status = fetch(&server, &alex, &known).await.0;
        assert_eq!(status, if expected[0] == 0 { 200 } else { 304 });
    }
}

#[tokio::test]
async fn link_ends_when_renewed_switched_off_or_blocked() {
    let server = Server::start(&[]).await;
    let status = async |link: &str| fetch(&server, link, &[]).await.0;
    let created_at = async |person| {
        let (_, answer) = api(&server, person, Method::GET, LINK, &Value::Null).await;
        // Der Link selbst steht nie in der Antwort.
        assert_eq!(answer.as_object().unwrap().len(), 1);
        answer["created_at"].as_u64()
    };
    assert_eq!(created_at(ALEX).await, None);

    let (old, kims) = (
        calendar_link(&server, ALEX).await,
        calendar_link(&server, KIM).await,
    );
    assert!(created_at(ALEX).await.is_some());
    assert_eq!(status(&old).await, 200);
    let new = calendar_link(&server, ALEX).await;
    assert_ne!(old, new);
    assert_eq!((status(&old).await, status(&new).await), (404, 200));

    for (is_blocked, expected) in [(true, 404), (false, 200)] {
        assert!(server.store.set_blocked(ALEX, is_blocked).await.unwrap());
        assert_eq!(status(&new).await, expected);
    }
    let (removed, _) = api(&server, ALEX, Method::DELETE, LINK, &Value::Null).await;
    assert_eq!(removed, StatusCode::NO_CONTENT);
    assert_eq!(created_at(ALEX).await, None);
    assert_eq!((status(&new).await, status(&kims).await), (404, 200));

    assert_eq!(status(kims.trim_end_matches(".ics")).await, 404);
    assert_eq!(status("/calendar/.ics").await, 404);
}

#[tokio::test]
async fn link_opens_only_the_calendar_and_only_over_https() {
    let server = Server::start(&[]).await;
    let link = calendar_link(&server, KIM).await;
    for (extra, expected) in [
        ([("host", "plan.example.com"), ("accept", "*/*")], 403),
        (
            [("host", "plan.example.com"), ("x-forwarded-proto", "https")],
            200,
        ),
        (
            [("host", "plan.example.com"), ("x-forwarded-proto", "http")],
            403,
        ),
    ] {
        assert_eq!(fetch(&server, &link, &extra).await.0, expected);
    }
    // Das Geheimnis gilt nicht als Sitzung, und ändern lässt sich nichts.
    let secret = link
        .trim_start_matches("/calendar/")
        .trim_end_matches(".ics");
    let cookie = format!("__Host-ep_session={secret}");
    let session = fetch(&server, "/api/session", &[("cookie", &cookie)]).await;
    assert_eq!(session.0, 401);
    for method in [Method::PUT, Method::DELETE, Method::POST] {
        let (status, _) = api(&server, KIM, method, &link, &Value::Null).await;
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    }
}
