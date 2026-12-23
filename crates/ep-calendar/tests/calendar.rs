//! Liest die Ausgabe mit `calcard`, einem Parser, der nichts mit diesem Paket
//! zu tun hat.

use calcard::{
    Entry, Parser,
    icalendar::{
        ICalendar, ICalendarComponent, ICalendarComponentType, ICalendarProperty, ICalendarValue,
    },
};
use chrono::NaiveDate;
use ep_calendar::{Event, EventError, Project, write_calendar, write_subscription};
use ep_core::{Id, WallTime};
use proptest::prelude::*;

fn day(year: i32, month: u32, day: u32) -> i32 {
    let date = NaiveDate::from_ymd_opt(year, month, day).unwrap();
    let epoch = NaiveDate::from_ymd_opt(1970, 1, 1).unwrap();
    date.signed_duration_since(epoch)
        .num_days()
        .try_into()
        .unwrap()
}

fn project() -> Project<'static> {
    Project {
        id: Id::from_u128(0xab),
        name: "Sommerfest",
        location: "Stadthalle",
        note: "Aufbau ab 8 Uhr",
        first_day: day(2027, 6, 4),
        last_day: day(2027, 6, 6),
        last_changed: WallTime::from_unix_millis(951_827_696_000),
    }
}

fn write(project: &Project) -> String {
    write_calendar([&Event::new(project).unwrap()])
}

/// Schlägt fehl, wenn der Parser etwas nicht versteht oder weglässt.
///
/// Der strenge Modus von `calcard` 0.3 lehnt jeden Kalender mit Terminen ab.
/// Der normale überspringt Unverständliches, darum wird hier nachgezählt.
fn parse(text: &str) -> ICalendar {
    let mut parser = Parser::new(text);
    let Entry::ICalendar(calendar) = parser.entry() else {
        panic!("Kein gültiger Kalender: {text}");
    };
    assert!(matches!(parser.entry(), Entry::Eof), "Reste nach dem Ende");

    let lines = text.replace("\r\n ", "").matches("\r\n").count();
    let understood: usize = calendar
        .components
        .iter()
        // Dazu kommen die Zeilen BEGIN und END.
        .map(|component| component.entries.len() + 2)
        .sum();
    assert_eq!(understood, lines, "Zeilen fehlen: {text}");
    for entry in calendar.components.iter().flat_map(|c| &c.entries) {
        assert!(!matches!(entry.name, ICalendarProperty::Other(_)));
    }
    calendar
}

fn events(calendar: &ICalendar) -> Vec<&ICalendarComponent> {
    calendar
        .components
        .iter()
        .filter(|component| component.component_type == ICalendarComponentType::VEvent)
        .collect()
}

/// Der Text einer Eigenschaft, die höchstens einmal vorkommen darf.
fn text(event: &ICalendarComponent, property: ICalendarProperty) -> Option<String> {
    let mut found = event.entries.iter().filter(|entry| entry.name == property);
    let entry = found.next()?;
    assert!(found.next().is_none(), "{property:?} steht doppelt da");
    match entry.values.as_slice() {
        [ICalendarValue::Text(text)] => Some(text.clone()),
        [] => Some(String::new()),
        other => panic!("Kein einzelner Text: {other:?}"),
    }
}

/// Jahr, Monat und Tag einer Eigenschaft ohne Uhrzeit.
fn date(event: &ICalendarComponent, property: ICalendarProperty) -> (u16, u8, u8) {
    let entry = event
        .entries
        .iter()
        .find(|entry| entry.name == property)
        .unwrap();
    let [ICalendarValue::PartialDateTime(date)] = entry.values.as_slice() else {
        panic!("Kein Datum: {entry:?}");
    };
    assert_eq!(date.hour, None);
    (date.year.unwrap(), date.month.unwrap(), date.day.unwrap())
}

#[test]
fn whole_file_looks_as_expected() {
    let expected = [
        "BEGIN:VCALENDAR",
        "VERSION:2.0",
        "PRODID:-//Event Planner//Event Planner//DE",
        "BEGIN:VEVENT",
        "UID:000000000000000000000000000000ab",
        "DTSTAMP:20000229T123456Z",
        "LAST-MODIFIED:20000229T123456Z",
        "DTSTART;VALUE=DATE:20270604",
        "DTEND;VALUE=DATE:20270607",
        "SUMMARY:Sommerfest",
        "LOCATION:Stadthalle",
        "DESCRIPTION:Aufbau ab 8 Uhr",
        "END:VEVENT",
        "END:VCALENDAR",
        "",
    ]
    .join("\r\n");
    assert_eq!(write(&project()), expected);
}

#[test]
fn subscription_adds_only_name_and_interval() {
    let event = Event::new(&project()).unwrap();
    let text = write_subscription("Ton, Licht", [&event]);
    let added = [
        "NAME:Ton\\, Licht",
        "X-WR-CALNAME:Ton\\, Licht",
        "REFRESH-INTERVAL;VALUE=DURATION:PT1H",
        "X-PUBLISHED-TTL:PT1H",
        "BEGIN:VEVENT",
    ];
    assert!(text.contains(&added.join("\r\n")), "{text}");
    let without: String = text
        .split_inclusive("\r\n")
        .filter(|line| !added[..4].contains(&line.trim_end()))
        .collect();
    assert_eq!(without, write(&project()));

    let Entry::ICalendar(calendar) = Parser::new(&text).entry() else {
        panic!("Kein gültiger Kalender: {text}");
    };
    assert_eq!(events(&calendar).len(), 1);
    assert_eq!(calendar.components[0].entries.len(), 6);
}

#[test]
fn end_is_the_day_after_the_last_day() {
    let cases = [
        // Ein einziger Tag
        ((2027, 6, 4), (2027, 6, 4), (2027, 6, 5)),
        // Monatswechsel
        ((2027, 4, 29), (2027, 4, 30), (2027, 5, 1)),
        // Jahreswechsel
        ((2026, 12, 30), (2026, 12, 31), (2027, 1, 1)),
        // Schaltjahr, kein Schaltjahr und die beiden Jahrhundertregeln
        ((2028, 2, 28), (2028, 2, 28), (2028, 2, 29)),
        ((2028, 2, 28), (2028, 2, 29), (2028, 3, 1)),
        ((2027, 2, 28), (2027, 2, 28), (2027, 3, 1)),
        ((2100, 2, 28), (2100, 2, 28), (2100, 3, 1)),
        ((2000, 2, 28), (2000, 2, 28), (2000, 2, 29)),
    ];
    for (first, last, end) in cases {
        let text = write(&Project {
            first_day: day(first.0, first.1, first.2),
            last_day: day(last.0, last.1, last.2),
            ..project()
        });
        let calendar = parse(&text);
        let event = events(&calendar)[0];
        let start = (first.0 as u16, first.1 as u8, first.2 as u8);
        assert_eq!(date(event, ICalendarProperty::Dtstart), start);
        assert_eq!(date(event, ICalendarProperty::Dtend), end);
    }
}

#[test]
fn impossible_dates_are_rejected() {
    let new = |first_day, last_day| {
        Event::new(&Project {
            first_day,
            last_day,
            ..project()
        })
    };
    assert_eq!(new(2, 1), Err(EventError::ReversedPeriod));
    assert_eq!(new(i32::MIN, 0), Err(EventError::DateOutOfRange));
    assert_eq!(new(0, i32::MAX), Err(EventError::DateOutOfRange));
    // Der Tag nach dem 31.12.9999 lässt sich nicht mehr schreiben.
    let last_possible = day(9999, 12, 30);
    assert!(new(last_possible, last_possible).is_ok());
    assert_eq!(new(0, last_possible + 1), Err(EventError::DateOutOfRange));

    let too_late = Project {
        last_changed: WallTime::from_unix_millis(u64::MAX),
        ..project()
    };
    assert_eq!(Event::new(&too_late), Err(EventError::DateOutOfRange));
}

#[test]
fn uid_depends_only_on_the_project_id() {
    let uid = |project: &Project| {
        text(events(&parse(&write(project)))[0], ICalendarProperty::Uid).unwrap()
    };
    let changed = Project {
        name: "Winterfest",
        location: "",
        note: "",
        first_day: 0,
        last_day: 9,
        last_changed: WallTime::from_unix_millis(1),
        ..project()
    };
    assert_eq!(uid(&project()), uid(&changed));

    let other = Project {
        id: Id::from_u128(0xac),
        ..project()
    };
    assert_ne!(uid(&project()), uid(&other));
}

#[test]
fn several_projects_share_one_file() {
    let names = ["Eins", "Zwei", "Drei"];
    let list: Vec<Event> = (0..)
        .zip(names)
        .map(|(id, name)| {
            Event::new(&Project {
                id: Id::from_u128(id),
                name,
                ..project()
            })
            .unwrap()
        })
        .collect();
    let calendar = parse(&write_calendar(&list));
    let found: Vec<_> = events(&calendar)
        .into_iter()
        .map(|event| text(event, ICalendarProperty::Summary).unwrap())
        .collect();
    assert_eq!(found, names);
}

#[test]
fn calendar_without_projects_is_readable() {
    assert!(events(&parse(&write_calendar([]))).is_empty());
}

#[test]
fn missing_location_and_note_are_left_out() {
    let text = write(&Project {
        location: "",
        note: "",
        ..project()
    });
    assert!(!text.contains("LOCATION"));
    assert!(!text.contains("DESCRIPTION"));
}

/// Gleicher Inhalt in Name, Location und Notiz kommt genau so wieder heraus.
fn assert_text_survives(input: &str, expected: &str) {
    let text_out = write(&Project {
        name: input,
        location: input,
        note: input,
        ..project()
    });
    // Außer den echten Zeilenenden darf nichts wie ein Zeilenende aussehen.
    for line in text_out.split_terminator("\r\n") {
        assert!(line.len() <= 75, "Zeile ist zu lang: {line}");
        assert!(
            !line.contains([
                '\r', '\n', '\u{b}', '\u{c}', '\u{85}', '\u{2028}', '\u{2029}'
            ]),
            "Zeilenumbruch in {line:?}"
        );
    }
    let calendar = parse(&text_out);
    assert_eq!(calendar.components.len(), 2, "Kalender und ein Termin");
    let events = events(&calendar);
    for property in [
        ICalendarProperty::Summary,
        ICalendarProperty::Location,
        ICalendarProperty::Description,
    ] {
        assert_eq!(text(events[0], property).as_deref(), Some(expected));
    }
}

#[test]
fn unusual_texts_survive() {
    let long = "Sehr langer Name mit Ümläuten 🎛️, ".repeat(200);
    for text in [
        "Bühne Süd: Größe ß",
        "Party 🎉👩‍🎤",
        "Licht, Ton; Video \\ Rigging",
        r"Schon \n vorher; \, maskiert",
        "Zeile 1\nZeile 2\n\nZeile 4",
        "\"Zitat\" und : Doppelpunkt",
        long.trim_end(),
    ] {
        assert_text_survives(text, text);
    }
}

#[test]
fn text_cannot_add_lines_to_the_file() {
    let attack = "Fest\r\nEND:VEVENT\r\nBEGIN:VEVENT\r\nUID:fremd\r\nATTACH:https://example.com";
    assert_text_survives(attack, &attack.replace("\r\n", "\n"));
}

proptest! {
    #[test]
    fn any_text_survives(input in "[ -~äöüß€🎤,;:\\\\\r\n\t\u{85}\u{2028}]{1,300}") {
        // Leerraum am Rand lässt der Parser weg, darum steht er hier nie außen.
        let input = format!("a{input}z");
        let expected = input
            .replace("\r\n", "\n")
            .replace(['\r', '\u{85}', '\u{2028}'], "\n");
        assert_text_survives(&input, &expected);
    }
}
