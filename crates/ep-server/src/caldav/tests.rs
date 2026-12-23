use axum::{
    Router,
    body::to_bytes,
    http::{Request, header::AUTHORIZATION},
};
use base64::{Engine, prelude::BASE64_STANDARD};
use ep_core::{
    Accepted, Account, AccountName, Action, Entry, History, InitialSetup, Permission,
    PermissionSet, Person, Place, ProjectDraft, Signature, Term,
};
use ep_store::{AppPassword, FileLimits, FileStore, LocalLogin, TokenHash};
use tempfile::TempDir;
use tower::ServiceExt;

use super::*;
use crate::{Copier, OidcSettings, SetupCode, backup::BackupStatus, server::router};

const KIM: Id = Id::from_u128(0x10);
const ALEX: Id = Id::from_u128(0x20);
const FIRST: Id = Id::from_u128(0xa1);
const SECOND: Id = Id::from_u128(0xa2);
const PASSWORD: &str = "ABCDE-FGHJK-LMNPQ-RSTUV";
const WRONG_PASSWORD: &str = "ABCDE-FGHJK-LMNPQ-RSTUW";

struct Server {
    router: Router,
    store: Store,
    _directory: TempDir,
}

struct Answer {
    status: u16,
    headers: HeaderMap,
    body: String,
}

/// Tage seit 1970.
fn day(text: &str) -> ep_core::Day {
    ep_core::Date::from_iso(text).unwrap().to_day().unwrap()
}

impl Server {
    /// Zwei Konten mit je einem App-Passwort und zwei Projekte.
    async fn new() -> Self {
        let directory = TempDir::new().unwrap();
        let store = Store::open(directory.path().join("test.db")).await.unwrap();
        for (id, name) in [(KIM, "Kim & Co"), (ALEX, "Alex")] {
            let login = LocalLogin {
                id,
                name: AccountName::new(name).unwrap(),
                password_hash: "unbenutzt".to_owned(),
                is_temporary: false,
            };
            assert!(store.create_local_login(&login).await.unwrap());
        }
        let mut setup = InitialSetup::open();
        setup.complete(KIM).unwrap();
        let admin = Person::from_local_login(Account::new(KIM, PermissionSet::EMPTY), &setup);
        for id in [KIM, ALEX] {
            let read = Permission::ReadProjects;
            let time = WallTime::from_unix_millis(0);
            let changed = store.change_permission(admin, id, read, true, time);
            assert_eq!(changed.await.unwrap(), Ok(true));
        }
        let hash: TokenHash = Sha256::digest(PASSWORD.replace('-', "")).into();
        for (account, user) in [(KIM, "kalender-kim"), (ALEX, "kalender-alex")] {
            let password = AppPassword {
                user_name: user.to_owned(),
                label: "Test".to_owned(),
                created_at: WallTime::from_unix_millis(0),
            };
            store
                .create_app_password(account, &password, &hash)
                .await
                .unwrap();
        }
        let limits = FileLimits {
            max_file: 0,
            max_total: 0,
        };
        let files = FileStore::open(directory.path().join("files"), limits).unwrap();
        let oidc = OidcSettings::open(store.clone(), directory.path(), None)
            .await
            .unwrap();
        let copier = Copier::new(store.clone(), files, oidc.clone());
        let code = SetupCode::generate();
        let server = Self {
            router: router(
                store.clone(),
                code,
                oidc,
                copier,
                BackupStatus::not_configured().into(),
                crate::PushServices::default(),
            ),
            store,
            _directory: directory,
        };
        server
            .add_project(FIRST, "Ton <&> Licht", "2027-01-14", "2027-01-18")
            .await;
        server
            .add_project(SECOND, "Sommerfest", "2027-07-02", "2027-07-02")
            .await;
        server
    }

    async fn add_project(&self, id: Id, name: &str, first: &str, last: &str) {
        let draft = ProjectDraft {
            name: name.to_owned(),
            first: Some(day(first)),
            last: Some(day(last)),
            ..ProjectDraft::default()
        };
        for action in draft.check().unwrap().create() {
            self.accept(id, action).await;
        }
    }

    /// Bestätigt eine Änderung am Projekt, so wie der Abgleich.
    async fn accept(&self, project: Id, action: Action) {
        let history: History = self.store.load().await.unwrap();
        let number = history.iter().count() as u64 + 1;
        let content = history
            .next_change(
                Id::from_u128(number.into()),
                WallTime::from_unix_millis(number * 1000),
                Id::from_u128(1),
                KIM,
                Project::object(project),
                action,
            )
            .unwrap();
        let entry = Entry::Change(content);
        let term = Term {
            promotions: 0,
            revision: 0,
        };
        let outcomes = self
            .store
            .accept(
                &[(entry, Signature::from_bytes([1]))],
                term,
                &|entry, _| {
                    Ok(Accepted {
                        written_at: entry.timestamp(),
                        entry,
                        may_resolve: false,
                    })
                },
                &|_| false,
                &|_, _, _: Place| Signature::from_bytes([2]),
            )
            .await
            .unwrap();
        assert!(outcomes.iter().all(Result::is_ok));
    }

    async fn send(&self, request: axum::http::request::Builder, body: &str) -> Answer {
        let request = request.body(Body::from(body.to_owned())).unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let (parts, body) = response.into_parts();
        let bytes = to_bytes(body, usize::MAX).await.unwrap();
        Answer {
            status: parts.status.as_u16(),
            headers: parts.headers,
            body: String::from_utf8(bytes.to_vec()).unwrap(),
        }
    }

    /// Eine Anfrage von Kims Kalender-App.
    async fn kim(&self, method: &str, path: &str, depth: &str, body: &str) -> Answer {
        let request = local(method, path)
            .header(AUTHORIZATION, basic("kalender-kim", PASSWORD))
            .header("depth", depth);
        self.send(request, body).await
    }

    async fn report(&self, body: &str) -> Answer {
        self.kim("REPORT", &calendar_path(), "1", body).await
    }

    /// Welche Projekte ein Filter findet.
    async fn query(&self, filter: &str) -> Vec<Id> {
        let answer = self.report(&query(filter)).await;
        assert_eq!(answer.status, 207, "{filter}: {}", answer.body);
        [FIRST, SECOND]
            .into_iter()
            .filter(|id| answer.body.contains(&id.to_string()))
            .collect()
    }
}

fn query(filter: &str) -> String {
    format!(
        "<c:calendar-query xmlns:d='DAV:' xmlns:c='urn:ietf:params:xml:ns:caldav'>
         <d:prop><d:getetag/></d:prop><c:filter>{filter}</c:filter></c:calendar-query>"
    )
}

fn local(method: &str, path: &str) -> axum::http::request::Builder {
    Request::builder()
        .method(method)
        .uri(path)
        .header(HOST, "localhost:8080")
}

fn basic(user: &str, password: &str) -> String {
    let encoded = BASE64_STANDARD.encode(format!("{user}:{password}"));
    format!("Basic {encoded}")
}

fn calendar_path() -> String {
    format!("/caldav/{KIM}/projekte/")
}

/// Alle Angaben mit Status 200 aus einer Antwort, je Adresse.
fn found<'a>(document: &'a roxmltree::Document<'_>) -> Vec<(&'a str, Vec<&'a str>)> {
    let responses = document
        .descendants()
        .filter(|node| node.has_tag_name("response"));
    responses
        .map(|response| {
            let href = response
                .children()
                .find(|node| node.has_tag_name("href"))
                .and_then(|node| node.text())
                .unwrap();
            let names = response
                .children()
                .filter(|node| {
                    let status = node.children().find(|node| node.has_tag_name("status"));
                    status.and_then(|status| status.text()) == Some("HTTP/1.1 200 OK")
                })
                .flat_map(|group| group.first_element_child().unwrap().children())
                .map(|node| node.tag_name().name())
                .collect();
            (href, names)
        })
        .collect()
}

#[tokio::test]
async fn passwords_are_only_accepted_over_https_or_locally() {
    let server = Server::new().await;
    for (headers, is_allowed) in [
        (vec![("host", "localhost:8080")], true),
        (vec![("host", "127.0.0.1")], true),
        (vec![("host", "[::1]:8080")], true),
        (vec![("host", "plan.example.com")], false),
        (vec![("host", "192.0.2.7:8080")], false),
        (vec![("host", "localhost.example.com")], false),
        (vec![], false),
        (
            vec![("host", "plan.example.com"), ("x-forwarded-proto", "https")],
            true,
        ),
        (
            vec![("host", "plan.example.com"), ("x-forwarded-proto", "http")],
            false,
        ),
        (
            vec![
                ("host", "plan.example.com"),
                ("x-forwarded-proto", "https, http"),
            ],
            true,
        ),
        // Ein Proxy auf demselben Rechner, der unverschlüsselt annimmt.
        (
            vec![("host", "127.0.0.1:8080"), ("x-forwarded-proto", "http")],
            false,
        ),
        (
            vec![("host", "127.0.0.1:8080"), ("x-forwarded-for", "192.0.2.7")],
            false,
        ),
    ] {
        for (login, allowed_status) in [(None, 401), (Some(PASSWORD), 200)] {
            let mut request = Request::builder().method("OPTIONS").uri("/caldav/");
            for (name, value) in &headers {
                request = request.header(*name, *value);
            }
            if let Some(password) = login {
                request = request.header(AUTHORIZATION, basic("kalender-kim", password));
            }
            let answer = server.send(request, "").await;
            let status = if is_allowed { allowed_status } else { 403 };
            assert_eq!(answer.status, status, "{headers:?}");
            // Sonst schickte die App das Passwort im nächsten Versuch mit.
            let asks = answer.headers.contains_key(WWW_AUTHENTICATE);
            assert_eq!(asks, status == 401, "{headers:?}");
        }
    }
}

#[tokio::test]
async fn discovery_leads_to_the_calendar() {
    let server = Server::new().await;
    for path in ["/.well-known/caldav", "/caldav"] {
        for method in ["PROPFIND", "GET", "OPTIONS"] {
            let answer = server.send(local(method, path), "").await;
            assert_eq!(answer.status, 301);
            assert_eq!(answer.headers[LOCATION], "/caldav/");
        }
    }
    let answer = server.kim("OPTIONS", "/caldav/", "0", "").await;
    assert_eq!(answer.status, 200);
    let dav = answer.headers["dav"].to_str().unwrap();
    assert!(dav.contains("calendar-access"));
}

#[tokio::test]
async fn guessing_is_slowed_down_but_parallel_requests_are_not() {
    let server = Server::new().await;
    let request = async |user: &str, password: &str| {
        let request = local("OPTIONS", "/caldav/").header(AUTHORIZATION, basic(user, password));
        server.send(request, "").await
    };
    let many = (0..50).map(|_| request("Kalender-KIM", "abcde fghjk lmnpq rstuv"));
    for answer in futures_util::future::join_all(many).await {
        assert_eq!(answer.status, 200);
    }
    // Auch bei unbekannten Namen. Sonst verriete das, welche es gibt.
    for user in ["kalender-kim", "unbekannt"] {
        for _ in 0..5 {
            assert_eq!(request(user, WRONG_PASSWORD).await.status, 401);
        }
        let answer = request(user, PASSWORD).await;
        assert_eq!(answer.status, 429);
        assert!(answer.headers.contains_key("retry-after"));
    }
    assert_eq!(request("kalender-alex", PASSWORD).await.status, 200);
}

#[tokio::test]
async fn unreadable_logins_are_refused() {
    let server = Server::new().await;
    for value in [
        "Basic",
        "Basic ###",
        "Basic a2FsZW5kZXI=",
        "Basic /w==",
        "Bearer abc",
    ] {
        let request = local("OPTIONS", "/caldav/").header(AUTHORIZATION, value);
        assert_eq!(server.send(request, "").await.status, 401, "{value}");
    }
}

#[tokio::test]
async fn other_accounts_and_unknown_addresses_do_not_exist() {
    let server = Server::new().await;
    for path in [
        format!("/caldav/{ALEX}/"),
        format!("/caldav/{ALEX}/projekte/"),
        format!("/caldav/{ALEX}/projekte/{FIRST}.ics"),
        format!("/caldav/{KIM}/aufgaben/"),
        format!("/caldav/{KIM}/projekte/{FIRST}"),
        format!("/caldav/{KIM}/projekte/{FIRST}.ics/"),
        format!("/caldav/{KIM}/projekte/{}.ics", Id::from_u128(9)),
        "/caldav/quatsch".to_owned(),
    ] {
        for method in ["PROPFIND", "GET", "REPORT", "OPTIONS"] {
            let answer = server.kim(method, &path, "0", "").await;
            assert_eq!(answer.status, 404, "{method} {path}");
        }
    }
}

#[tokio::test]
async fn every_level_lists_the_next_one() {
    let server = Server::new().await;
    let home = format!("/caldav/{KIM}/");
    let calendar = calendar_path();
    let (first, second) = (
        format!("{calendar}{FIRST}.ics"),
        format!("{calendar}{SECOND}.ics"),
    );
    for (path, children) in [
        ("/caldav/", vec![&home]),
        (&home, vec![&calendar]),
        (&calendar, vec![&first, &second]),
        (&first, vec![]),
    ] {
        for depth in ["0", "1"] {
            let answer = server.kim("PROPFIND", path, depth, "").await;
            assert_eq!(answer.status, 207);
            let document = roxmltree::Document::parse(&answer.body).unwrap();
            let found = found(&document);
            let mut expected = vec![path];
            if depth == "1" {
                expected.extend(children.iter().map(|child| child.as_str()));
            }
            let paths: Vec<_> = found.iter().map(|(path, _)| *path).collect();
            assert_eq!(paths, expected);
            assert!(!found[0].1.contains(&"calendar-data"));
        }
    }
    // Auch ohne Schrägstrich am Ende.
    let answer = server
        .kim("PROPFIND", home.trim_end_matches('/'), "0", "")
        .await;
    assert_eq!(answer.status, 207);
    // Fehlt die Tiefe, heißt das „alles auf einmal“.
    for depth in ["infinity", ""] {
        let answer = server.kim("PROPFIND", "/caldav/", depth, "").await;
        assert_eq!(answer.status, 403);
        assert!(answer.body.contains("propfind-finite-depth"));
    }
}

#[tokio::test]
async fn known_and_unknown_properties_are_told_apart() {
    let server = Server::new().await;
    let body = "<propfind xmlns='DAV:' xmlns:x='urn:x:&quot;&lt;'><prop>
        <displayname/><resourcetype/><x:color/><none xmlns=''/>
        <c:calendar-home-set xmlns:c='urn:ietf:params:xml:ns:caldav'/>
        </prop></propfind>";
    let answer = server
        .kim("PROPFIND", &format!("/caldav/{KIM}/"), "0", body)
        .await;
    assert_eq!(answer.status, 207);
    let document = roxmltree::Document::parse(&answer.body).unwrap();
    let names = &found(&document)[0].1;
    assert_eq!(names, &["displayname", "resourcetype", "calendar-home-set"]);
    let text = |name: &str| {
        let node = document.descendants().find(|node| node.has_tag_name(name));
        node.unwrap().text().unwrap_or_default().to_owned()
    };
    assert_eq!(text("displayname"), "Kim & Co");
    let color = document
        .descendants()
        .find(|node| node.has_tag_name("color"))
        .unwrap();
    assert_eq!(color.tag_name().namespace(), Some("urn:x:\"<"));

    let names = "<propfind xmlns='DAV:'><propname/></propfind>";
    let answer = server.kim("PROPFIND", "/caldav/", "0", names).await;
    assert!(answer.body.contains("<D:displayname></D:displayname>"));
}

#[tokio::test]
async fn filters_find_the_right_events() {
    let server = Server::new().await;
    let events = |inside: &str| {
        format!(
            "<c:comp-filter name='VCALENDAR'><c:comp-filter name='VEVENT'>{inside}\
             </c:comp-filter></c:comp-filter>"
        )
    };
    let all = vec![FIRST, SECOND];
    let calendar = "<c:comp-filter name='VCALENDAR'/>";
    assert_eq!(server.query(calendar).await, all);
    assert_eq!(server.query(&events("")).await, all);
    assert_eq!(server.query(&events("<c:is-not-defined/>")).await, []);
    let todo = "<c:comp-filter name='VCALENDAR'><c:comp-filter name='VTODO'>";
    let end = "</c:comp-filter></c:comp-filter>";
    let filter = format!("{todo}<c:time-range start='20270101T000000Z'/>{end}");
    assert_eq!(server.query(&filter).await, []);
    let filter = format!("{todo}<c:is-not-defined/>{end}");
    assert_eq!(server.query(&filter).await, all);

    // Das erste Projekt dauert vom 14. bis einschließlich 18. Januar.
    for (range, expected) in [
        ("end='20270114T000000Z'", vec![]),
        ("end='20270114T000001Z'", vec![FIRST]),
        (
            "start='20270118T235959Z' end='20270201T000000Z'",
            vec![FIRST],
        ),
        ("start='20270119T000000Z'", vec![SECOND]),
        (
            "start='20270115T120000Z' end='20270115T130000Z'",
            vec![FIRST],
        ),
        ("start='20270702T235960Z'", vec![]),
        ("start='19000101T000000Z' end='99991231T000000Z'", all),
    ] {
        let filter = events(&format!("<c:time-range {range}/>"));
        assert_eq!(server.query(&filter).await, expected, "{range}");
    }
}

#[tokio::test]
async fn unsupported_requests_name_the_reason() {
    let server = Server::new().await;
    let events = |inside: &str| {
        format!(
            "<c:comp-filter name='VCALENDAR'><c:comp-filter name='VEVENT'>{inside}\
             </c:comp-filter></c:comp-filter>"
        )
    };
    for (filter, reason) in [
        (String::new(), "valid-filter"),
        ("<c:comp-filter/>".to_owned(), "valid-filter"),
        ("<c:comp-filter name='VEVENT'/>".to_owned(), "valid-filter"),
        (events("<c:time-range start='2027-01-01'/>"), "valid-filter"),
        (
            events("<c:time-range start='20270230T000000Z'/>"),
            "valid-filter",
        ),
        (
            events("<c:prop-filter name='SUMMARY'/>"),
            "supported-filter",
        ),
        (events("<c:comp-filter name='VALARM'/>"), "supported-filter"),
    ] {
        let answer = server.report(&query(&filter)).await;
        assert_eq!(answer.status, 403, "{filter}");
        assert!(answer.body.contains(reason), "{filter}: {}", answer.body);
    }
    let sync = "<sync-collection xmlns='DAV:'/>";
    let answer = server.report(sync).await;
    assert_eq!(answer.status, 403);
    assert!(answer.body.contains("supported-report"));

    // Viele Namen in einer kleinen Anfrage ergäben eine riesige Antwort.
    let names: String = (0..101).map(|number| format!("<x{number}/>")).collect();
    let deep = "<a>".repeat(100_000);
    for body in [
        String::new(),
        "kein XML".to_owned(),
        "<!DOCTYPE a [<!ENTITY b 'c'>]><a>&b;</a>".to_owned(),
        deep,
        format!("<propfind xmlns='DAV:'><prop>{names}</prop></propfind>"),
        "<propfind xmlns='DAV:'/>".to_owned(),
    ] {
        if !body.is_empty() {
            let answer = server.kim("PROPFIND", "/caldav/", "0", &body).await;
            assert_eq!(answer.status, 400);
        }
        assert!([400, 403].contains(&server.report(&body).await.status));
    }
}

#[tokio::test]
async fn deeply_nested_but_valid_xml_is_harmless() {
    let server = Server::new().await;
    let inside = format!("{}{}", "<a>".repeat(100_000), "</a>".repeat(100_000));
    let body = format!("<propfind xmlns='DAV:'><prop>{inside}</prop></propfind>");
    let answer = server.kim("PROPFIND", "/caldav/", "0", &body).await;
    assert_eq!(answer.status, 207);
}

#[tokio::test]
async fn single_events_are_found_by_address() {
    let server = Server::new().await;
    let first = format!("{}{FIRST}.ics", calendar_path());
    let missing = format!("{}{}.ics", calendar_path(), Id::from_u128(9));
    let foreign = format!("/caldav/{ALEX}/projekte/{FIRST}.ics");
    let body = format!(
        "<c:calendar-multiget xmlns:d='DAV:' xmlns:c='urn:ietf:params:xml:ns:caldav'>
         <d:prop><d:getetag/><c:calendar-data/></d:prop>
         <d:href>{first}</d:href><d:href> {first} </d:href>
         <d:href>http://localhost:8080{first}</d:href>
         <d:href>{missing}</d:href><d:href>{foreign}</d:href><d:href>&lt;&amp;</d:href>
         <d:href>{}</d:href></c:calendar-multiget>",
        calendar_path()
    );
    let answer = server.report(&body).await;
    assert_eq!(answer.status, 207);
    let document = roxmltree::Document::parse(&answer.body).unwrap();
    let responses = document
        .descendants()
        .filter(|node| node.has_tag_name("response"));
    // Jede Schreibweise einmal, aber keine Adresse doppelt.
    assert_eq!(responses.count(), 6);
    assert_eq!(answer.body.matches("404 Not Found").count(), 4);

    let file = server.kim("GET", &first, "0", "").await;
    assert_eq!(file.status, 200);
    assert!(file.body.contains("SUMMARY:Ton <&> Licht\r\n"));
    assert_eq!(file.headers[CONTENT_TYPE], ICAL_TYPE);
    let data: Vec<_> = document
        .descendants()
        .filter(|node| node.has_tag_name("calendar-data"))
        .filter_map(|node| node.text())
        .collect();
    assert_eq!(data, [&file.body, &file.body]);
    let etag = document
        .descendants()
        .find(|node| node.has_tag_name("getetag"))
        .unwrap();
    assert_eq!(etag.text().unwrap(), file.headers[ETAG]);

    assert_eq!(server.kim("GET", "/caldav/", "0", "").await.status, 405);
}

#[tokio::test]
async fn tags_change_only_with_the_events() {
    let server = Server::new().await;
    let tags = async || {
        let body = "<propfind xmlns='DAV:'><prop><getetag/>
            <getctag xmlns='http://calendarserver.org/ns/'/></prop></propfind>";
        let answer = server.kim("PROPFIND", &calendar_path(), "1", body).await;
        let document = roxmltree::Document::parse(&answer.body).unwrap();
        document
            .descendants()
            .filter(|node| node.has_tag_name("getctag") || node.has_tag_name("getetag"))
            .filter_map(|node| node.text().map(str::to_owned))
            .collect::<Vec<_>>()
    };
    let before = tags().await;
    assert_eq!(before.len(), 3);
    assert_eq!(tags().await, before);

    let rename = Action::Set {
        field: ep_core::ProjectField::Name.to_field(),
        value: ep_core::Value::Text("Winterklang".to_owned()),
    };
    server.accept(FIRST, rename).await;
    let renamed = tags().await;
    assert_ne!(renamed[0], before[0]);
    assert_ne!(renamed[1], before[1]);
    assert_eq!(renamed[2], before[2]);

    server.accept(SECOND, Action::Delete).await;
    let deleted = tags().await;
    assert_eq!(deleted.len(), 2);
    assert_ne!(deleted[0], renamed[0]);
}

#[tokio::test]
async fn projects_without_a_valid_period_are_left_out() {
    let server = Server::new().await;
    let set = |name: &str, value: &str| Action::Set {
        field: ep_core::Field::new(name),
        value: ep_core::Value::Text(value.to_owned()),
    };
    server
        .accept(Id::from_u128(0xa3), set("name", "Offen"))
        .await;
    // Der Tag danach hätte eine fünfstellige Jahreszahl.
    let last = Id::from_u128(0xa4);
    server.accept(last, set("name", "Ewig")).await;
    server
        .accept(last, set("period", "9999-12-31/9999-12-31"))
        .await;
    let answer = server.kim("PROPFIND", &calendar_path(), "1", "").await;
    assert_eq!(answer.body.matches(".ics").count(), 2);
}

#[tokio::test]
async fn writing_is_refused_with_a_clear_text() {
    let server = Server::new().await;
    let calendar = calendar_path();
    for path in [
        calendar.clone(),
        format!("{calendar}{FIRST}.ics"),
        format!("{calendar}neu.ics"),
    ] {
        for method in [
            "PUT",
            "DELETE",
            "POST",
            "PATCH",
            "PROPPATCH",
            "MKCALENDAR",
            "MKCOL",
            "MOVE",
            "COPY",
            "LOCK",
        ] {
            let answer = server.kim(method, &path, "0", "").await;
            assert_eq!(answer.status, 403, "{method} {path}");
            assert!(answer.body.contains("nur zum Lesen"));
        }
    }
}
