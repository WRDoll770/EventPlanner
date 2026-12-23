use proptest::prelude::*;

use super::*;
use crate::chat::tests::{ALEX, GALA, KIM, ZOE, at, message};

const DIRECT: ChatTarget = ChatTarget::Person(KIM);

fn time(millis: u64) -> WallTime {
    WallTime::from_unix_millis(millis)
}

#[test]
fn late_messages_are_still_unread() {
    let mut marks = ReadMarks::new(WallTime::from_unix_millis(10));
    let old = message(GALA, KIM, at(10, KIM));
    let new = message(GALA, KIM, at(50, KIM));
    // Alex schrieb ohne Netz, die Nachricht kam erst nach der von Kim an.
    let late = message(GALA, ALEX, at(40, ALEX));
    assert!(!marks.is_unread(&old, ZOE));
    assert!(marks.mark(&new, ZOE));
    assert!(!marks.mark(&new, ZOE));
    assert!(!marks.is_unread(&new, ZOE));
    assert!(marks.is_unread(&late, ZOE));
    // Eigene Nachrichten sind nie ungelesen.
    assert!(!marks.is_unread(&late, ALEX));
    // Andere Chats bleiben ungelesen.
    let direct = message(ChatTarget::Person(ZOE), KIM, at(45, KIM));
    assert!(marks.is_unread(&direct, ZOE));
}

/// Bis das erste Gerät einer Person etwas festgelegt hat, ist nichts ungelesen.
#[test]
fn without_a_beginning_nothing_is_unread() {
    let mut marks = ReadMarks::default();
    let news = message(GALA, KIM, at(50, KIM));
    assert!(!marks.is_unread(&news, ZOE));
    assert!(!marks.mark(&news, ZOE));
    marks.merge(&ReadMarks::new(time(10)));
    assert!(marks.is_unread(&news, ZOE));
}

#[test]
fn the_last_switch_decides_who_is_muted() {
    let mut phone = Mutes::default();
    phone.set(GALA, true, time(10));
    let mut laptop = phone.clone();
    laptop.set(GALA, false, time(20));
    phone.set(DIRECT, true, time(30));
    for (mut one, other) in [(phone.clone(), &laptop), (laptop.clone(), &phone)] {
        one.merge(other);
        assert!(!one.contains(GALA));
        assert!(one.contains(DIRECT));
    }
    // Auch wenn die Uhr des anderen Geräts vorging.
    laptop.set(GALA, true, time(5));
    assert!(laptop.contains(GALA));
    phone.merge(&laptop);
    assert!(phone.contains(GALA));
}

#[test]
fn times_in_the_future_end_now() {
    let mut state = ChatState {
        read: ReadMarks::new(time(500)),
        muted: Mutes::default(),
    };
    state.muted.set(GALA, true, time(900));
    state.muted.set(DIRECT, false, time(20));
    state.limit_to(time(100));
    assert_eq!(state.read.since, Some(time(100)));
    assert_eq!(state.muted.changes[&GALA], (time(100), true));
    assert_eq!(state.muted.changes[&DIRECT], (time(20), false));

    let mut empty = ChatState::default();
    empty.limit_to(time(100));
    assert_eq!(empty, ChatState::default());
}

/// Wird es zu viel, zählt Altes als gelesen, aber nie etwas Neueres.
#[test]
fn only_the_newest_entries_are_kept() {
    let mut state = ChatState {
        read: ReadMarks::new(time(0)),
        muted: Mutes::default(),
    };
    for number in 1..=LIMIT as u64 + 10 {
        let device = Id::from_u128(number.into());
        state.read.seen.insert((GALA, device), at(number, device));
        let chat = ChatTarget::Project(device);
        state.muted.changes.insert(chat, (time(number), true));
    }
    state.merge(&ChatState::default());
    assert_eq!(state.read.since, Some(time(10)));
    assert_eq!(state.read.seen.len(), LIMIT);
    assert_eq!(state.muted.changes.len(), LIMIT);
    let project = |number| ChatTarget::Project(Id::from_u128(number));
    assert!(!state.muted.contains(project(10)));
    assert!(state.muted.contains(project(11)));
}

#[test]
fn damaged_text_is_refused() {
    for text in ["x", "5\n7", "5\n7 1 2 team 3", "5\n", "-1"] {
        assert_eq!(
            text.parse::<ReadMarks>(),
            Err(ParseChatStateError),
            "{text}"
        );
    }
    let id = KIM;
    for text in ["x", "team 7", &format!("5 maybe person {id}"), "5 muted"] {
        assert_eq!(text.parse::<Mutes>(), Err(ParseChatStateError), "{text}");
    }
}

/// So stand es im Browser, bevor es den Abgleich gab.
#[test]
fn older_text_stays_readable() {
    let text = format!("5\n77 3 {KIM} project {ALEX}\n78 0 {ZOE} person {ALEX}");
    let marks: ReadMarks = text.parse().unwrap();
    assert_eq!((marks.since, marks.seen.len()), (Some(time(5)), 2));
    assert_eq!(marks.to_string(), text);

    let mut mutes: Mutes = format!("project {KIM}\nperson {KIM}").parse().unwrap();
    assert!(mutes.contains(ChatTarget::Project(KIM)));
    assert!(mutes.contains(DIRECT));
    mutes.set(DIRECT, false, time(1));
    assert!(!mutes.contains(DIRECT));
}

fn any_message() -> impl Strategy<Value = ChatMessage> {
    let author = prop::sample::select(vec![KIM, ALEX]);
    let target = prop::sample::select(vec![GALA, ChatTarget::Person(ZOE)]);
    (author, target, 0..100u64)
        .prop_map(|(author, target, time)| message(target, author, at(time, author)))
}

fn any_state() -> impl Strategy<Value = ChatState> {
    let read = prop::collection::vec(any_message(), 0..8);
    let switch = (any::<bool>(), any::<bool>(), 0..20u64);
    let switches = prop::collection::vec(switch, 0..5);
    (prop::option::of(0..50u64), read, switches).prop_map(|(since, read, switches)| {
        let mut state = ChatState::default();
        state.read.since = since.map(time);
        for message in &read {
            state.read.mark(message, ZOE);
        }
        for (is_direct, muted, now) in switches {
            let chat = if is_direct { DIRECT } else { GALA };
            state.muted.set(chat, muted, time(now));
        }
        state
    })
}

proptest! {
    /// Zwei Geräte merken sich zusammen genau das, was in einem von beiden
    /// gelesen wurde, egal in welcher Reihenfolge.
    #[test]
    fn devices_agree_on_what_was_read(
        first in prop::collection::vec(any_message(), 0..12),
        second in prop::collection::vec(any_message(), 0..12),
        asked in any_message(),
    ) {
        let read = |messages: &[ChatMessage]| {
            let mut marks = ReadMarks::new(WallTime::from_unix_millis(5));
            for message in messages {
                marks.mark(message, ZOE);
            }
            marks
        };
        let (a, b) = (read(&first), read(&second));
        let (mut ab, mut ba) = (a.clone(), b.clone());
        ab.merge(&b);
        ba.merge(&a);
        prop_assert_eq!(&ab, &ba);
        prop_assert_eq!(
            ab.is_unread(&asked, ZOE),
            a.is_unread(&asked, ZOE) && b.is_unread(&asked, ZOE)
        );
    }

    /// Egal, in welcher Reihenfolge und wie oft Geräte abgleichen, am Ende wissen
    /// alle dasselbe.
    #[test]
    fn the_order_does_not_matter(a in any_state(), b in any_state(), c in any_state()) {
        let merged = |states: [&ChatState; 4]| {
            let mut all = ChatState::default();
            for state in states {
                all.merge(state);
            }
            all
        };
        let all = merged([&a, &b, &c, &a]);
        prop_assert_eq!(&all, &merged([&c, &b, &b, &a]));
        let mut nested = merged([&b, &c, &c, &b]);
        nested.merge(&a);
        prop_assert_eq!(&all, &nested);
    }

    #[test]
    fn text_comes_back_unchanged(state in any_state()) {
        prop_assert_eq!(state.read.to_string().parse(), Ok(state.read));
        prop_assert_eq!(state.muted.to_string().parse(), Ok(state.muted));
    }
}
