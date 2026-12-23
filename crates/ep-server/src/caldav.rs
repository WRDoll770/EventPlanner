//! Projekte als Kalender nach RFC 4791 (CalDAV), nur zum Lesen.
//!
//! Jede Person hat einen Kalender mit allen Projekten, die sie sehen darf:
//!
//! - `/caldav/` ist der Einstieg.
//! - `/caldav/<Konto>/` steht für die Person und enthält ihre Kalender.
//! - `/caldav/<Konto>/projekte/` ist der Kalender.
//! - `/caldav/<Konto>/projekte/<Projekt>.ics` ist ein Termin.

mod query;
mod response;

use axum::{
    body::{Body, Bytes},
    extract::State,
    http::{
        HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri,
        header::{ALLOW, CONTENT_TYPE, ETAG, HOST, LOCATION, WWW_AUTHENTICATE},
        uri::Authority,
    },
    response::{IntoResponse, Response},
};
use ep_calendar::{Event, write_calendar, write_subscription};
use ep_core::{Area, ConflictView, Id, Project, WallTime};
pub use ep_share_relay::link_page::escape;
use ep_store::{Snapshot, Store};
use sha2::{Digest, Sha256};
use tracing::debug;

use crate::{
    auth::CalendarLogin,
    error::ApiError,
    server::{AppState, Endpoint},
};
use query::{BadQuery, PropertyRequest, Report};
use response::{Collection, Multistatus, Resource};

const ROOT: &str = "/caldav/";
const CALENDAR: &str = "projekte";
pub const ICAL_TYPE: &str = "text/calendar; charset=utf-8; component=VEVENT";
const READING: [&str; 5] = ["OPTIONS", "GET", "HEAD", "PROPFIND", "REPORT"];

pub fn endpoints() -> [Endpoint; 4] {
    [
        Endpoint::any("/.well-known/caldav", redirect),
        Endpoint::any("/caldav", redirect),
        Endpoint::any("/caldav/", answer),
        Endpoint::any("/caldav/{*path}", answer),
    ]
}

/// Zeigt Kalender-Apps nach RFC 6764 den Einstieg.
async fn redirect() -> impl IntoResponse {
    (StatusCode::MOVED_PERMANENTLY, [(LOCATION, ROOT)])
}

/// Ein Projekt, so wie es im Kalender steht.
struct CalendarEvent {
    project: Id,
    /// Tage seit 1970, beide gehören dazu.
    first_day: i32,
    last_day: i32,
    event: Event,
    ical: String,
    /// Ändert sich mit jedem Zeichen von `ical`.
    etag: String,
}

/// Der Kalender einer Person.
struct Calendar {
    account: Id,
    owner: String,
    /// Sortiert nach Beginn.
    events: Vec<CalendarEvent>,
}

impl Calendar {
    /// Hier ist die einzige Stelle, an der sich entscheidet, welche Projekte im
    /// Kalender stehen.
    ///
    /// Es sind dieselben wie beim Abgleich: alle, in denen die Person das Recht
    /// „Projekte lesen“ hat.
    async fn load(store: &Store, login: CalendarLogin) -> Result<Self, ApiError> {
        let CalendarLogin { person, name } = login;
        let account = person.account().id();
        let accesses = store.project_accesses(account).await?;
        let mut events = events(&store.projects().await?);
        events.retain(|event| {
            let project = Project::object(event.project);
            let person = accesses.person(person, Some(event.project));
            person.check_reading(Area::Projects, project).is_ok()
        });
        Ok(Self {
            account,
            owner: name.as_str().to_owned(),
            events,
        })
    }

    fn event(&self, project: Id) -> Option<&CalendarEvent> {
        self.events.iter().find(|event| event.project == project)
    }

    /// Ändert sich, sobald ein Termin dazukommt, sich ändert oder wegfällt.
    fn tag(&self) -> String {
        let mut tags = String::new();
        for event in &self.events {
            tags.push_str(&event.project.to_string());
            tags.push_str(&event.etag);
        }
        checksum(&tags)
    }

    fn home_path(&self) -> String {
        format!("{ROOT}{}/", self.account)
    }

    fn calendar_path(&self) -> String {
        format!("{}{CALENDAR}/", self.home_path())
    }

    fn event_path(&self, event: &CalendarEvent) -> String {
        format!("{}{}.ics", self.calendar_path(), event.project)
    }

    /// Was unter einer Adresse liegt. Fremde Konten gibt es hier nicht.
    fn find(&self, path: &str) -> Option<Resource<'_>> {
        let path = path.strip_prefix(ROOT)?;
        if path.is_empty() {
            return Some(Resource::Collection(Collection::Root));
        }
        let (account, path) = path.split_once('/').unwrap_or((path, ""));
        if account.parse() != Ok(self.account) {
            return None;
        }
        if path.is_empty() {
            return Some(Resource::Collection(Collection::Home));
        }
        let (calendar, file) = path.split_once('/').unwrap_or((path, ""));
        if calendar != CALENDAR {
            return None;
        }
        if file.is_empty() {
            return Some(Resource::Collection(Collection::Calendar));
        }
        let project = file.strip_suffix(".ics")?.parse().ok()?;
        self.event(project).map(Resource::Event)
    }

    fn children(&self, resource: Resource<'_>) -> Vec<Resource<'_>> {
        match resource {
            Resource::Collection(Collection::Root) => {
                vec![Resource::Collection(Collection::Home)]
            }
            Resource::Collection(Collection::Home) => {
                vec![Resource::Collection(Collection::Calendar)]
            }
            Resource::Collection(Collection::Calendar) => {
                self.events.iter().map(Resource::Event).collect()
            }
            Resource::Event(_) => Vec::new(),
        }
    }
}

/// Derselbe Kalender in einer einzigen Datei, für Apps, die ihn über einen Link
/// abonnieren.
pub async fn subscription(store: &Store, login: CalendarLogin) -> Result<String, ApiError> {
    let calendar = Calendar::load(store, login).await?;
    let events = calendar.events.iter().map(|event| &event.event);
    Ok(write_subscription("Event Planner", events))
}

fn events(snapshot: &Snapshot) -> Vec<CalendarEvent> {
    let may_resolve = |change: &ep_core::ChangeContent| snapshot.may_resolve.contains(&change.id);
    let view = ConflictView::new(&snapshot.history, &snapshot.decisions, &may_resolve);
    Project::all(&view.current())
        .iter()
        .filter_map(|project| {
            // Ohne Dauer gibt es keinen Termin.
            let period = project.period?;
            let (first_day, last_day) = (
                period.first().days_since_1970(),
                period.last().days_since_1970(),
            );
            let event = Event::new(&ep_calendar::Project {
                id: project.id,
                name: &project.name,
                location: &project.location,
                note: &project.note,
                first_day,
                last_day,
                last_changed: last_changed(snapshot, project.id),
            });
            let event = match event {
                Ok(event) => event,
                Err(error) => {
                    debug!(project = %project.id, %error, "Projekt fehlt im Kalender");
                    return None;
                }
            };
            let ical = write_calendar([&event]);
            Some(CalendarEvent {
                project: project.id,
                first_day,
                last_day,
                etag: format!("\"{}\"", checksum(&ical)),
                event,
                ical,
            })
        })
        .collect()
}

fn last_changed(snapshot: &Snapshot, project: Id) -> WallTime {
    let object = Project::object(project);
    let changes = snapshot
        .history
        .object_changes(object)
        .map(|change| change.timestamp);
    let decisions = snapshot
        .decisions
        .of_object(object)
        .map(|decision| decision.timestamp);
    changes
        .chain(decisions)
        .max()
        .map_or(WallTime::from_unix_millis(0), |latest| latest.time())
}

pub fn checksum(text: &str) -> String {
    let hash: [u8; 32] = Sha256::digest(text).into();
    let (half, _) = hash.split_at(16);
    half.iter().map(|byte| format!("{byte:02x}")).collect()
}

async fn answer(
    State(state): State<AppState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    match try_answer(&state, &method, &uri, &headers, &body).await {
        Ok(response) => response,
        Err(error) => error.into_response(),
    }
}

async fn try_answer(
    state: &AppState,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Response, Refused> {
    // Zuerst, damit niemand nach einem Passwort gefragt wird, das dann
    // unverschlüsselt durchs Netz ginge.
    if !is_protected(headers) {
        return Err(Refused::NeedsHttps);
    }
    let login = CalendarLogin::check(state, headers).await?;
    // Vor der Suche, denn neue Termine legen Apps unter neuen Adressen an.
    if !READING.contains(&method.as_str()) {
        return Err(Refused::ReadOnly);
    }
    let calendar = Calendar::load(&state.store, login).await?;
    let resource = calendar.find(uri.path()).ok_or(Refused::NotFound)?;
    match (method.as_str(), resource) {
        ("OPTIONS", _) => Ok(options()),
        ("PROPFIND", _) => {
            let properties = PropertyRequest::parse_propfind(body)?;
            let mut resources = vec![resource];
            match headers.get("depth").map(|depth| depth.as_bytes()) {
                Some(b"0") => {}
                Some(b"1") => resources.extend(calendar.children(resource)),
                // Ohne Angabe gilt „infinity“.
                _ => return Err(BadQuery::InfiniteDepth.into()),
            }
            let mut answer = Multistatus::new(&calendar);
            for resource in resources {
                answer.add(resource, &properties);
            }
            Ok(answer.into_response())
        }
        ("REPORT", Resource::Collection(Collection::Calendar)) => {
            Ok(report(&calendar, &Report::parse(body)?))
        }
        ("REPORT", _) => Err(BadQuery::UnsupportedReport.into()),
        ("GET" | "HEAD", Resource::Event(event)) => Ok((
            [
                (CONTENT_TYPE, ICAL_TYPE.to_owned()),
                (ETAG, event.etag.clone()),
            ],
            event.ical.clone(),
        )
            .into_response()),
        _ => Err(Refused::NothingToRead),
    }
}

fn options() -> Response {
    const DAV: HeaderName = HeaderName::from_static("dav");
    let headers = [
        (DAV, "1, 3, calendar-access".to_owned()),
        (ALLOW, READING.join(", ")),
    ];
    (headers, Body::empty()).into_response()
}

fn report(calendar: &Calendar, report: &Report) -> Response {
    let mut answer = Multistatus::new(calendar);
    match report {
        Report::Multiget { properties, hrefs } => {
            for href in hrefs {
                // Manche Apps schicken die ganze Adresse mit Servernamen.
                let uri = href.parse::<Uri>().ok();
                match uri.and_then(|uri| calendar.find(uri.path())) {
                    Some(event @ Resource::Event(_)) => answer.add(event, properties),
                    _ => answer.add_missing(href),
                }
            }
        }
        Report::Query { properties, filter } => {
            for event in &calendar.events {
                if filter.matches(event) {
                    answer.add(Resource::Event(event), properties);
                }
            }
        }
    }
    answer.into_response()
}

/// Kam die Anfrage verschlüsselt an, oder bleibt sie auf diesem Rechner?
///
/// Der Server verschlüsselt nicht selbst, das macht ein Proxy davor. Nur er weiß
/// es und sagt es mit `X-Forwarded-Proto`. Das schützt Personen vor falsch
/// eingerichteten Servern. Gegen jemanden, der die Angabe selbst fälscht, hilft
/// es nicht, der verrät aber nur sein eigenes Passwort.
pub fn is_protected(headers: &HeaderMap) -> bool {
    if let Some(protocol) = headers.get("x-forwarded-proto") {
        // Bei mehreren Proxys steht der vorne, mit dem die App spricht.
        let first = protocol.to_str().unwrap_or_default().split(',').next();
        return first.is_some_and(|first| first.trim().eq_ignore_ascii_case("https"));
    }
    let has_proxy = ["forwarded", "via", "x-forwarded-for", "x-real-ip"]
        .iter()
        .any(|name| headers.contains_key(*name));
    let host = headers
        .get(HOST)
        .and_then(|host| host.to_str().ok()?.parse::<Authority>().ok());
    let is_local =
        host.is_some_and(|host| matches!(host.host(), "localhost" | "127.0.0.1" | "[::1]"));
    is_local && !has_proxy
}

/// Geht diese Anfrage an den Kalender, aber ungeschützt? Dann wird sie abgelehnt.
pub fn needs_https(request: &axum::extract::Request) -> bool {
    let path = request.uri().path();
    let is_calendar = path.starts_with("/caldav") || path == "/.well-known/caldav";
    (is_calendar || path.starts_with("/calendar/")) && !is_protected(request.headers())
}

/// Warum der Kalender eine Anfrage ablehnt.
enum Refused {
    NeedsHttps,
    NotFound,
    ReadOnly,
    /// Hier liegt nur eine Sammlung, keine Datei.
    NothingToRead,
    Query(BadQuery),
    Api(ApiError),
}

impl From<BadQuery> for Refused {
    fn from(error: BadQuery) -> Self {
        Self::Query(error)
    }
}

impl From<ApiError> for Refused {
    fn from(error: ApiError) -> Self {
        Self::Api(error)
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        match self {
            Self::NeedsHttps => (
                StatusCode::FORBIDDEN,
                "Den Kalender gibt es nur über HTTPS. Läuft ein Proxy vor dem Server, muss er \
                 X-Forwarded-Proto mitschicken\n",
            )
                .into_response(),
            Self::NotFound => {
                (StatusCode::NOT_FOUND, "Diesen Eintrag gibt es nicht\n").into_response()
            }
            Self::ReadOnly => (
                StatusCode::FORBIDDEN,
                "Dieser Kalender ist nur zum Lesen. Projekte änderst du im Event Planner\n",
            )
                .into_response(),
            Self::NothingToRead => (
                StatusCode::METHOD_NOT_ALLOWED,
                [(ALLOW, "OPTIONS, PROPFIND, REPORT")],
                "Diese Adresse ist für Kalender-Apps gedacht\n",
            )
                .into_response(),
            Self::Query(error) => error.into_response(),
            Self::Api(error) => {
                let mut response = error.into_response();
                if response.status() == StatusCode::UNAUTHORIZED {
                    response.headers_mut().insert(
                        WWW_AUTHENTICATE,
                        HeaderValue::from_static(
                            "Basic realm=\"Event Planner\", charset=\"UTF-8\"",
                        ),
                    );
                }
                response
            }
        }
    }
}

#[cfg(test)]
mod tests;
