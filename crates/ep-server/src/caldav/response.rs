//! Schreibt die Antworten für Kalender-Apps.

use std::fmt::Write;

use axum::{
    http::{StatusCode, header::CONTENT_TYPE},
    response::{IntoResponse, Response},
};

use super::{Calendar, CalendarEvent, ICAL_TYPE, query::PropertyRequest};

pub const DAV: &str = "DAV:";
pub const CALDAV: &str = "urn:ietf:params:xml:ns:caldav";
/// Erweiterung von Apple, die fast alle Apps nutzen.
const CALENDAR_SERVER: &str = "http://calendarserver.org/ns/";

/// So heißen Einstieg und Kalender in der Kalender-App.
const TITLE: &str = "Event Planner";

/// Name einer Angabe mit ihrem Namensraum.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Property {
    space: String,
    name: String,
}

impl Property {
    pub fn new(space: &str, name: &str) -> Self {
        Self {
            space: space.to_owned(),
            name: name.to_owned(),
        }
    }

    fn write(&self, xml: &mut String, value: &str) {
        let (space, name) = (escape(&self.space), &self.name);
        let prefix = match self.space.as_str() {
            DAV => "D:",
            CALDAV => "C:",
            CALENDAR_SERVER => "CS:",
            _ => {
                push(xml, format_args!("<{name} xmlns=\"{space}\"/>"));
                return;
            }
        };
        push(
            xml,
            format_args!("<{prefix}{name}>{value}</{prefix}{name}>"),
        );
    }
}

#[derive(Clone, Copy)]
pub enum Collection {
    Root,
    /// Steht für die Person und enthält zugleich ihre Kalender.
    Home,
    Calendar,
}

#[derive(Clone, Copy)]
pub enum Resource<'a> {
    Collection(Collection),
    Event(&'a CalendarEvent),
}

/// Alles, was `allprop` liefert. `calendar-data` gehört laut RFC 4791 nicht dazu.
const ALL: [(&str, &str); 13] = [
    (DAV, "resourcetype"),
    (DAV, "displayname"),
    (DAV, "current-user-principal"),
    (DAV, "principal-URL"),
    (DAV, "owner"),
    (DAV, "current-user-privilege-set"),
    (DAV, "supported-report-set"),
    (DAV, "getetag"),
    (DAV, "getcontenttype"),
    (CALDAV, "calendar-home-set"),
    (CALDAV, "supported-calendar-component-set"),
    (CALDAV, "supported-calendar-data"),
    (CALENDAR_SERVER, "getctag"),
];

/// Eine Antwort mit Angaben zu mehreren Adressen.
pub struct Multistatus<'a> {
    calendar: &'a Calendar,
    tag: String,
    xml: String,
}

impl<'a> Multistatus<'a> {
    pub fn new(calendar: &'a Calendar) -> Self {
        Self {
            calendar,
            tag: calendar.tag(),
            xml: format!(
                "<D:multistatus xmlns:D=\"{DAV}\" xmlns:C=\"{CALDAV}\" \
                 xmlns:CS=\"{CALENDAR_SERVER}\">"
            ),
        }
    }

    pub fn add(&mut self, resource: Resource<'_>, request: &PropertyRequest) {
        let (mut found, mut missing) = (String::new(), String::new());
        match request {
            PropertyRequest::Some(properties) => {
                for property in properties {
                    match self.value(resource, &property.space, &property.name) {
                        Some(value) => property.write(&mut found, &value),
                        None => property.write(&mut missing, ""),
                    }
                }
            }
            PropertyRequest::All | PropertyRequest::Names => {
                for (space, name) in ALL {
                    if let Some(value) = self.value(resource, space, name) {
                        let has_value = *request == PropertyRequest::All;
                        let value = if has_value { &value } else { "" };
                        Property::new(space, name).write(&mut found, value);
                    }
                }
            }
        }
        let path = self.path(resource);
        push(
            &mut self.xml,
            format_args!("<D:response><D:href>{path}</D:href>"),
        );
        // Eine Antwort braucht mindestens einen dieser Blöcke.
        if !found.is_empty() || missing.is_empty() {
            self.add_group(&found, "200 OK");
        }
        if !missing.is_empty() {
            self.add_group(&missing, "404 Not Found");
        }
        self.xml.push_str("</D:response>");
    }

    /// Meldet, dass es unter dieser Adresse keinen Termin (mehr) gibt.
    pub fn add_missing(&mut self, href: &str) {
        let href = escape(href);
        push(
            &mut self.xml,
            format_args!(
                "<D:response><D:href>{href}</D:href>\
                 <D:status>HTTP/1.1 404 Not Found</D:status></D:response>"
            ),
        );
    }

    fn add_group(&mut self, properties: &str, status: &str) {
        push(
            &mut self.xml,
            format_args!(
                "<D:propstat><D:prop>{properties}</D:prop>\
                 <D:status>HTTP/1.1 {status}</D:status></D:propstat>"
            ),
        );
    }

    fn path(&self, resource: Resource<'_>) -> String {
        match resource {
            Resource::Collection(Collection::Root) => super::ROOT.to_owned(),
            Resource::Collection(Collection::Home) => self.calendar.home_path(),
            Resource::Collection(Collection::Calendar) => self.calendar.calendar_path(),
            Resource::Event(event) => self.calendar.event_path(event),
        }
    }

    /// Der Wert als XML. `None`, wenn es die Angabe hier nicht gibt.
    fn value(&self, resource: Resource<'_>, space: &str, name: &str) -> Option<String> {
        use Collection::{Calendar, Home, Root};
        use Resource::{Collection as In, Event};

        let home = || format!("<D:href>{}</D:href>", self.calendar.home_path());
        let value = match (space, name, resource) {
            (DAV, "resourcetype", In(Root)) => "<D:collection/>".to_owned(),
            (DAV, "resourcetype", In(Home)) => "<D:collection/><D:principal/>".to_owned(),
            (DAV, "resourcetype", In(Calendar)) => "<D:collection/><C:calendar/>".to_owned(),
            (DAV, "resourcetype", Event(_)) => String::new(),
            (DAV, "displayname", In(Home)) => escape(&self.calendar.owner),
            (DAV, "displayname", In(_)) => TITLE.to_owned(),
            (DAV, "current-user-principal", _) => home(),
            (DAV, "principal-URL", In(Home)) => home(),
            (CALDAV, "calendar-home-set", In(Home)) => home(),
            (DAV, "owner", In(Home | Calendar) | Event(_)) => home(),
            // Daran erkennen Apps, dass sie nichts ändern dürfen.
            (DAV, "current-user-privilege-set", _) => "<D:privilege><D:read/></D:privilege>\
                 <D:privilege><D:read-current-user-privilege-set/></D:privilege>"
                .to_owned(),
            (DAV, "supported-report-set", In(Calendar)) => ["calendar-query", "calendar-multiget"]
                .map(|report| {
                    format!(
                        "<D:supported-report><D:report><C:{report}/></D:report>\
                             </D:supported-report>"
                    )
                })
                .concat(),
            (CALDAV, "supported-calendar-component-set", In(Calendar)) => {
                "<C:comp name=\"VEVENT\"/>".to_owned()
            }
            (CALDAV, "supported-calendar-data", In(Calendar)) => {
                "<C:calendar-data content-type=\"text/calendar\" version=\"2.0\"/>".to_owned()
            }
            (CALENDAR_SERVER, "getctag", In(Calendar)) => self.tag.clone(),
            (DAV, "getetag", Event(event)) => escape(&event.etag),
            (DAV, "getcontenttype", Event(_)) => ICAL_TYPE.to_owned(),
            (CALDAV, "calendar-data", Event(event)) => escape(&event.ical),
            _ => return None,
        };
        Some(value)
    }
}

impl IntoResponse for Multistatus<'_> {
    fn into_response(self) -> Response {
        let body = self.xml + "</D:multistatus>";
        xml_response(StatusCode::MULTI_STATUS, &body)
    }
}

pub fn xml_response(status: StatusCode, body: &str) -> Response {
    let body = format!("<?xml version=\"1.0\" encoding=\"utf-8\"?>\n{body}\n");
    let headers = [(CONTENT_TYPE, "application/xml; charset=utf-8")];
    (status, headers, body).into_response()
}

fn push(xml: &mut String, text: std::fmt::Arguments<'_>) {
    xml.write_fmt(text)
        .expect("Schreiben in einen String gelingt immer");
}

/// Macht aus beliebigem Text gültigen Inhalt für XML und HTML.
///
/// `\r` muss maskiert sein, sonst macht der Leser aus dem Zeilenende von
/// iCalendar ein einfaches `\n`. Andere Steuerzeichen verbietet XML ganz.
pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\r' => escaped.push_str("&#13;"),
            '\n' | '\t' => escaped.push(character),
            '\u{0}'..='\u{1f}' | '\u{fffe}' | '\u{ffff}' => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_text_survives_as_xml() {
        let text = "BEGIN:VEVENT\r\nSUMMARY:<Ton & \"Licht\"> ]]>\r\n\tä🎪";
        let xml = format!("<a b=\"{0}\">{0}</a>", escape(text));
        let document = roxmltree::Document::parse(&xml).unwrap();
        assert_eq!(document.root_element().text(), Some(text));

        // Was XML nicht darstellen kann, fällt weg, statt die Antwort für alle
        // anderen Termine unlesbar zu machen.
        assert_eq!(escape("a\u{0}\u{b}\u{1f}\u{ffff}b"), "ab");
    }
}
