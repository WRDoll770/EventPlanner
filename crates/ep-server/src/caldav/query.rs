//! Liest, was Kalender-Apps wissen wollen.

use std::collections::BTreeSet;

use axum::{
    http::StatusCode,
    response::{IntoResponse, Response},
};
use ep_core::Date;
use roxmltree::{Document, Node};

use super::CalendarEvent;
use super::response::{CALDAV, DAV, Property, xml_response};

/// Mehr verschiedene Angaben fragt keine App ab. Ohne Grenze könnte eine kleine
/// Anfrage eine riesige Antwort auslösen.
const MAX_PROPERTIES: usize = 100;
const SECONDS_PER_DAY: i64 = 24 * 60 * 60;

/// Welche Angaben eine Antwort enthalten soll.
#[derive(Debug, PartialEq, Eq)]
pub enum PropertyRequest {
    All,
    /// Nur die Namen, ohne Werte.
    Names,
    Some(BTreeSet<Property>),
}

impl PropertyRequest {
    /// Liest den Inhalt von `PROPFIND`. Ein leerer verlangt alles.
    pub fn parse_propfind(body: &[u8]) -> Result<Self, BadQuery> {
        if body.trim_ascii().is_empty() {
            return Ok(Self::All);
        }
        let text = str::from_utf8(body).map_err(|_| BadQuery::Unreadable)?;
        let document = Document::parse(text).map_err(|_| BadQuery::Unreadable)?;
        let root = document.root_element();
        if !root.has_tag_name((DAV, "propfind")) {
            return Err(BadQuery::Unreadable);
        }
        Self::parse(root)
    }

    /// Sucht `allprop`, `propname` oder `prop` direkt in `node`.
    fn parse(node: Node) -> Result<Self, BadQuery> {
        if child(node, DAV, "allprop").is_some() {
            return Ok(Self::All);
        }
        if child(node, DAV, "propname").is_some() {
            return Ok(Self::Names);
        }
        let list = child(node, DAV, "prop").ok_or(BadQuery::Unreadable)?;
        let mut names = BTreeSet::new();
        for element in list.children().filter(Node::is_element) {
            let tag = element.tag_name();
            names.insert(Property::new(tag.namespace().unwrap_or(""), tag.name()));
            if names.len() > MAX_PROPERTIES {
                return Err(BadQuery::Unreadable);
            }
        }
        Ok(Self::Some(names))
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Report {
    /// Bestimmte Termine.
    Multiget {
        properties: PropertyRequest,
        /// Jede Adresse nur einmal.
        hrefs: BTreeSet<String>,
    },
    /// Alle Termine, auf die der Filter passt.
    Query {
        properties: PropertyRequest,
        filter: Filter,
    },
}

impl Report {
    pub fn parse(body: &[u8]) -> Result<Self, BadQuery> {
        let text = str::from_utf8(body).map_err(|_| BadQuery::Unreadable)?;
        let document = Document::parse(text).map_err(|_| BadQuery::Unreadable)?;
        let root = document.root_element();
        if root.has_tag_name((CALDAV, "calendar-multiget")) {
            let hrefs = root
                .children()
                .filter(|node| node.has_tag_name((DAV, "href")))
                .map(|node| node.text().unwrap_or_default().trim().to_owned());
            return Ok(Self::Multiget {
                properties: PropertyRequest::parse(root)?,
                hrefs: hrefs.collect(),
            });
        }
        if root.has_tag_name((CALDAV, "calendar-query")) {
            let filter = child(root, CALDAV, "filter").ok_or(BadQuery::InvalidFilter)?;
            return Ok(Self::Query {
                properties: PropertyRequest::parse(root)?,
                filter: Filter::parse(filter)?,
            });
        }
        Err(BadQuery::UnsupportedReport)
    }
}

/// Auf welche Termine eine Anfrage passt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Filter {
    /// Die App sucht etwas, das es hier nicht gibt, zum Beispiel Aufgaben.
    Nothing,
    /// Termine, die in diesen Zeitraum hineinragen. Sekunden seit 1970, das Ende
    /// gehört nicht mehr dazu.
    During { start: i64, end: i64 },
}

impl Filter {
    const ALL: Self = Self::During {
        start: i64::MIN,
        end: i64::MAX,
    };

    fn parse(filter: Node) -> Result<Self, BadQuery> {
        let mut parts = filter.children().filter(Node::is_element);
        let (Some(calendar), None) = (parts.next(), parts.next()) else {
            return Err(BadQuery::InvalidFilter);
        };
        if component(calendar)? != "VCALENDAR" {
            return Err(BadQuery::InvalidFilter);
        }
        let mut result = Self::ALL;
        for part in calendar.children().filter(Node::is_element) {
            let filter = if part.has_tag_name((CALDAV, "is-not-defined")) {
                Self::Nothing
            } else {
                Self::parse_component(part)?
            };
            result = result.and(filter);
        }
        Ok(result)
    }

    fn parse_component(node: Node) -> Result<Self, BadQuery> {
        let is_event = component(node)? == "VEVENT";
        let mut must_exist = true;
        let mut period = Self::ALL;
        for part in node.children().filter(Node::is_element) {
            if part.has_tag_name((CALDAV, "is-not-defined")) {
                must_exist = false;
            } else if part.has_tag_name((CALDAV, "time-range")) {
                period = Self::parse_time_range(part)?;
            } else if is_event {
                return Err(BadQuery::UnsupportedFilter);
            }
        }
        // Jeder Eintrag ist genau ein Termin und enthält nichts anderes.
        Ok(match (is_event, must_exist) {
            (true, true) => period,
            (false, false) => Self::ALL,
            _ => Self::Nothing,
        })
    }

    fn parse_time_range(node: Node) -> Result<Self, BadQuery> {
        let time = |name, open| match node.attribute(name) {
            Some(text) => parse_utc(text).ok_or(BadQuery::InvalidFilter),
            None => Ok(open),
        };
        Ok(Self::During {
            start: time("start", i64::MIN)?,
            end: time("end", i64::MAX)?,
        })
    }

    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::During { start, end }, Self::During { start: s, end: e }) => Self::During {
                start: start.max(s),
                end: end.min(e),
            },
            _ => Self::Nothing,
        }
    }

    /// Ganztägige Termine haben keine Zeitzone. Wie in RFC 4791 erlaubt, zählt
    /// hier UTC. Apps filtern danach selbst noch einmal.
    pub fn matches(self, event: &CalendarEvent) -> bool {
        let Self::During { start, end } = self else {
            return false;
        };
        let first = i64::from(event.first_day) * SECONDS_PER_DAY;
        let after = (i64::from(event.last_day) + 1) * SECONDS_PER_DAY;
        start < after && first < end
    }
}

fn component<'a>(node: Node<'a, '_>) -> Result<&'a str, BadQuery> {
    if !node.has_tag_name((CALDAV, "comp-filter")) {
        return Err(BadQuery::UnsupportedFilter);
    }
    node.attribute("name").ok_or(BadQuery::InvalidFilter)
}

/// Liest genau die Form `20270114T000000Z`.
fn parse_utc(text: &str) -> Option<i64> {
    let is_utc = text.len() == 16
        && text.bytes().enumerate().all(|(index, byte)| match index {
            8 => byte == b'T',
            15 => byte == b'Z',
            _ => byte.is_ascii_digit(),
        });
    if !is_utc {
        return None;
    }
    let number = |from: usize, to: usize| text.get(from..to)?.parse::<u32>().ok();
    let date = Date {
        year: number(0, 4)?.try_into().ok()?,
        month: number(4, 6)?.try_into().ok()?,
        day: number(6, 8)?.try_into().ok()?,
    };
    let (hour, minute, second) = (number(9, 11)?, number(11, 13)?, number(13, 15)?);
    // 60 kommt bei Schaltsekunden vor.
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let days = i64::from(date.to_day()?.days_since_1970());
    Some(days * SECONDS_PER_DAY + i64::from(hour * 3600 + minute * 60 + second))
}

fn child<'a, 'input>(node: Node<'a, 'input>, space: &str, name: &str) -> Option<Node<'a, 'input>> {
    node.children()
        .find(|node| node.tag_name().name() == name && node.tag_name().namespace() == Some(space))
}

/// Warum sich eine Anfrage nicht beantworten lässt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BadQuery {
    /// Kein XML in der erwarteten Form.
    Unreadable,
    /// Alles auf einmal gibt es nicht, nur Ebene für Ebene.
    InfiniteDepth,
    InvalidFilter,
    /// Gültig, aber dieser Server kann danach nicht suchen.
    UnsupportedFilter,
    UnsupportedReport,
}

impl IntoResponse for BadQuery {
    fn into_response(self) -> Response {
        // Diese Namen legen RFC 4918, 3253 und 4791 fest.
        let reason = match self {
            Self::Unreadable => {
                return (
                    StatusCode::BAD_REQUEST,
                    "Die Anfrage ist nicht lesbar oder zu groß\n",
                )
                    .into_response();
            }
            Self::InfiniteDepth => "D:propfind-finite-depth",
            Self::InvalidFilter => "C:valid-filter",
            Self::UnsupportedFilter => "C:supported-filter",
            Self::UnsupportedReport => "D:supported-report",
        };
        let body = format!("<D:error xmlns:D=\"{DAV}\" xmlns:C=\"{CALDAV}\"><{reason}/></D:error>");
        xml_response(StatusCode::FORBIDDEN, &body)
    }
}
