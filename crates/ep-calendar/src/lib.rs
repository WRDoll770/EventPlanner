//! Schreibt Projekte als ganztägige Kalendertermine nach RFC 5545 (iCalendar).
//!
//! Dieses Paket greift nicht auf Netz, Uhr oder Dateien zu. Es schreibt nur,
//! fremde Kalender liest es nicht.

mod date;
mod text;

use std::{error::Error, fmt};

use ep_core::{Id, WallTime};

use date::{Date, utc_time_to_ical};
use text::{push_line, push_text};

/// Die Angaben eines Projekts, die im Kalender stehen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Project<'a> {
    /// Kennung des Projekts. Sie darf sich nie ändern, sonst entsteht beim
    /// nächsten Import ein zweiter Termin.
    pub id: Id,
    pub name: &'a str,
    /// Leer, wenn es keine Location gibt.
    pub location: &'a str,
    /// Leer, wenn es keine Notiz gibt.
    pub note: &'a str,
    /// Erster Tag, gezählt in Tagen seit dem 1.1.1970.
    pub first_day: i32,
    /// Letzter Tag, gehört noch zum Projekt. Gezählt wie `first_day`.
    pub last_day: i32,
    pub last_changed: WallTime,
}

/// Ein geprüfter Termin, der sich immer schreiben lässt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    lines: String,
}

impl Event {
    pub fn new(project: &Project) -> Result<Self, EventError> {
        if project.last_day < project.first_day {
            return Err(EventError::ReversedPeriod);
        }
        let date = |days| Date::from_days_since_1970(days).ok_or(EventError::DateOutOfRange);
        let start = date(i64::from(project.first_day))?;
        // DTEND ist der erste Tag, der nicht mehr zum Termin gehört.
        let end = date(i64::from(project.last_day) + 1)?;
        let changed = utc_time_to_ical(project.last_changed).ok_or(EventError::DateOutOfRange)?;

        let mut lines = String::new();
        push_line(&mut lines, "BEGIN:VEVENT");
        push_line(&mut lines, &format!("UID:{}", project.id));
        push_line(&mut lines, &format!("DTSTAMP:{changed}"));
        push_line(&mut lines, &format!("LAST-MODIFIED:{changed}"));
        push_line(
            &mut lines,
            &format!("DTSTART;VALUE=DATE:{}", start.to_ical()),
        );
        push_line(&mut lines, &format!("DTEND;VALUE=DATE:{}", end.to_ical()));
        push_text(&mut lines, "SUMMARY", project.name);
        if !project.location.is_empty() {
            push_text(&mut lines, "LOCATION", project.location);
        }
        if !project.note.is_empty() {
            push_text(&mut lines, "DESCRIPTION", project.note);
        }
        push_line(&mut lines, "END:VEVENT");
        Ok(Self { lines })
    }
}

/// Schreibt alle Termine in eine iCalendar-Datei.
///
/// Dieselben Termine ergeben immer denselben Text. Ohne Termine entsteht ein
/// leerer Kalender. RFC 5545 verlangt eigentlich mindestens einen Eintrag, wer
/// eine Datei zum Herunterladen anbietet, sollte den Fall also vorher abfangen.
pub fn write_calendar<'a>(events: impl IntoIterator<Item = &'a Event>) -> String {
    write("", events)
}

/// Wie [`write_calendar`], für einen Kalender, den eine App unter einer Adresse
/// abonniert und immer wieder neu lädt.
///
/// `name` schlägt die App als Namen des Kalenders vor.
pub fn write_subscription<'a>(name: &str, events: impl IntoIterator<Item = &'a Event>) -> String {
    let mut header = String::new();
    // Die erste Angabe steht jeweils in RFC 7986. Ältere Apps und Outlook kennen
    // nur die zweite.
    push_text(&mut header, "NAME", name);
    push_text(&mut header, "X-WR-CALNAME", name);
    push_line(&mut header, "REFRESH-INTERVAL;VALUE=DURATION:PT1H");
    push_line(&mut header, "X-PUBLISHED-TTL:PT1H");
    write(&header, events)
}

/// `header` besteht aus fertigen Zeilen.
fn write<'a>(header: &str, events: impl IntoIterator<Item = &'a Event>) -> String {
    let mut calendar = String::new();
    push_line(&mut calendar, "BEGIN:VCALENDAR");
    push_line(&mut calendar, "VERSION:2.0");
    push_line(&mut calendar, "PRODID:-//Event Planner//Event Planner//DE");
    calendar.push_str(header);
    for event in events {
        calendar.push_str(&event.lines);
    }
    push_line(&mut calendar, "END:VCALENDAR");
    calendar
}

/// Warum aus einem Projekt kein Termin wird.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventError {
    ReversedPeriod,
    DateOutOfRange,
}

impl fmt::Display for EventError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::ReversedPeriod => "Der letzte Tag darf nicht vor dem ersten liegen",
            Self::DateOutOfRange => "Kalender können nur die Jahre 1 bis 9999 darstellen",
        })
    }
}

impl Error for EventError {}
