//! Zeigt zwei Texte nebeneinander, mit markierten Unterschieden.

use std::{collections::BTreeSet, ops::Range, sync::Arc};

use ep_compare::{Comparison, Encoding, Line, Row, Section, Text};
use leptos::prelude::*;

use crate::format::count;

/// So viele gleiche Zeilen stehen um jede Änderung.
const CONTEXT: usize = 3;
/// So viele Zeilen kommen auf einmal auf die Seite. Mehr macht sie langsam.
const STEP: usize = 1_000;

/// Der fertige Vergleich, unabhängig von den Texten, aus denen er stammt.
#[derive(Debug, PartialEq, Eq)]
pub struct Difference {
    blocks: Vec<Block>,
    /// Was man an den Zeilen selbst nicht sieht.
    notes: Vec<String>,
}

#[derive(Debug, PartialEq, Eq)]
struct Block {
    /// Zugeklappt, bis jemand die gleichen Zeilen sehen will.
    is_folded: bool,
    rows: Vec<ShownRow>,
}

/// Eine Zeile der Anzeige. Eine Seite fehlt, wenn es die Zeile dort nicht gibt.
#[derive(Clone, Debug, PartialEq, Eq)]
struct ShownRow {
    is_same: bool,
    old: Option<ShownLine>,
    new: Option<ShownLine>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ShownLine {
    number: usize,
    /// Text, und ob er sich von der anderen Seite unterscheidet.
    parts: Vec<(bool, String)>,
}

impl ShownLine {
    fn plain(line: Line<'_>) -> Self {
        Self::new(line, &[])
    }

    fn new(line: Line<'_>, changed: &[Range<usize>]) -> Self {
        let mut parts = Vec::new();
        let mut push = |is_changed, text: &str| {
            if !text.is_empty() {
                parts.push((is_changed, text.to_owned()));
            }
        };
        let mut position = 0;
        for range in changed {
            push(false, &line.text[position..range.start]);
            push(true, &line.text[range.clone()]);
            position = range.end;
        }
        push(false, &line.text[position..]);
        Self {
            number: line.number,
            parts,
        }
    }
}

impl From<&Row<'_>> for ShownRow {
    fn from(row: &Row<'_>) -> Self {
        let (old, new) = match row {
            Row::Changed { old, new } => (
                Some(ShownLine::new(old.line, &old.changed)),
                Some(ShownLine::new(new.line, &new.changed)),
            ),
            row => (
                row.old_line().map(ShownLine::plain),
                row.new_line().map(ShownLine::plain),
            ),
        };
        Self {
            is_same: row.is_same(),
            old,
            new,
        }
    }
}

impl Difference {
    pub fn new(old: &Text, new: &Text) -> Self {
        let comparison = Comparison::new(old, new);
        let mut notes = Vec::new();
        if comparison.is_same() {
            notes.push("Der Text ist in beiden Fassungen gleich.".to_owned());
        }
        if comparison.line_endings_differ() {
            notes.push("Die Zeilenenden sind verschieden gespeichert.".to_owned());
        }
        if old.encoding() != new.encoding() {
            notes.push(format!(
                "Die Zeichen sind verschieden gespeichert: links {}, rechts {}.",
                encoding_name(old.encoding()),
                encoding_name(new.encoding())
            ));
        }
        let blocks = comparison
            .sections(CONTEXT)
            .into_iter()
            .map(|section| {
                let (is_folded, rows) = match section {
                    Section::Shown(rows) => (false, rows),
                    Section::Folded(rows) => (true, rows),
                };
                Block {
                    is_folded,
                    rows: rows.iter().map(ShownRow::from).collect(),
                }
            })
            .collect();
        Self { blocks, notes }
    }

    /// Was bei `limit` Zeilen zu sehen ist, und ob danach noch etwas kommt.
    fn items(&self, opened: &BTreeSet<usize>, limit: usize) -> (Vec<Item>, bool) {
        let mut items = Vec::new();
        let mut room = limit;
        for (index, block) in self.blocks.iter().enumerate() {
            if room == 0 {
                return (items, true);
            }
            if block.is_folded && !opened.contains(&index) {
                items.push(Item::Folded {
                    block: index,
                    lines: block.rows.len(),
                });
                room -= 1;
                continue;
            }
            let shown = room.min(block.rows.len());
            items.extend(block.rows[..shown].iter().cloned().map(Item::Row));
            room -= shown;
            if shown < block.rows.len() {
                return (items, true);
            }
        }
        (items, false)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Item {
    Row(ShownRow),
    Folded { block: usize, lines: usize },
}

const fn encoding_name(encoding: Encoding) -> &'static str {
    match encoding {
        Encoding::Utf8 => "UTF-8",
        Encoding::Utf8Bom => "UTF-8 mit Kennzeichen",
        Encoding::Utf16Le | Encoding::Utf16Be => "UTF-16",
        Encoding::Windows1252 => "Windows-1252",
    }
}

#[component]
pub fn TextView(difference: Arc<Difference>) -> impl IntoView {
    let opened = RwSignal::new(BTreeSet::new());
    let limit = RwSignal::new(STEP);
    let notes = difference
        .notes
        .iter()
        .map(|note| view! { <p>{note.clone()}</p> })
        .collect_view();
    view! {
        {notes}
        {move || {
            let (items, has_more) = difference.items(&opened.read(), limit.get());
            let items = items
                .into_iter()
                .map(|item| match item {
                    Item::Row(row) => row_view(row).into_any(),
                    Item::Folded { block, lines } => {
                        let open = move |_| {
                            opened.update(|opened| { opened.insert(block); });
                        };
                        view! {
                            <button type="button" class="diff-fold" on:click=open>
                                {format!(
                                    "{} zeigen",
                                    count(lines as i64, "gleiche Zeile", "gleiche Zeilen"),
                                )}
                            </button>
                        }
                            .into_any()
                    }
                })
                .collect_view();
            view! {
                <div class="diff">{items}</div>
                {has_more
                    .then(|| {
                        view! {
                            <button
                                type="button"
                                class="button"
                                on:click=move |_| limit.update(|limit| *limit += STEP)
                            >
                                "Mehr zeigen"
                            </button>
                        }
                    })}
            }
        }}
    }
}

fn row_view(row: ShownRow) -> impl IntoView {
    let is_same = row.is_same;
    // Farbe allein reicht nicht, deshalb steht davor ein Zeichen.
    let side = move |line: Option<ShownLine>, is_new: bool| {
        let Some(line) = line else {
            return view! { <div class="diff-line missing"></div> }.into_any();
        };
        let (sign, label) = match (is_same, is_new) {
            (true, _) => ("", ""),
            (false, false) => ("−", "Nur links: "),
            (false, true) => ("+", "Nur rechts: "),
        };
        let parts = line
            .parts
            .into_iter()
            .map(|(is_changed, text)| match (is_changed, is_new) {
                (false, _) => text.into_any(),
                (true, false) => view! { <del>{text}</del> }.into_any(),
                (true, true) => view! { <ins>{text}</ins> }.into_any(),
            })
            .collect_view();
        view! {
            <div class="diff-line">
                <span class="diff-number" aria-hidden="true">{line.number}</span>
                <span class="diff-sign" aria-hidden="true">{sign}</span>
                <code><span class="visually-hidden">{label}</span>{parts}</code>
            </div>
        }
        .into_any()
    };
    view! {
        <div class="diff-row" class:same=is_same>
            {side(row.old, false)}
            {side(row.new, true)}
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn difference(old: &str, new: &str) -> Difference {
        let read = |text: &str| Text::read(text.as_bytes()).unwrap();
        Difference::new(&read(old), &read(new))
    }

    fn lines(range: Range<usize>) -> String {
        range.map(|number| format!("Zeile {number}\n")).collect()
    }

    fn rows(items: &[Item]) -> usize {
        let is_row = |item: &&Item| matches!(item, Item::Row(_));
        items.iter().filter(is_row).count()
    }

    #[test]
    fn changed_parts_are_marked_on_both_sides() {
        let shown = difference("Kanal 12 rot\n", "Kanal 14 rot\n");
        let (items, _) = shown.items(&BTreeSet::new(), STEP);
        let [Item::Row(row)] = &items[..] else {
            panic!("{items:?}");
        };
        assert!(!row.is_same);
        for (line, changed) in [(&row.old, "2"), (&row.new, "4")] {
            let parts = &line.as_ref().unwrap().parts;
            let marked: String = (parts.iter().filter(|(is_changed, _)| *is_changed))
                .map(|(_, text)| text.as_str())
                .collect();
            let whole: String = parts.iter().map(|(_, text)| text.as_str()).collect();
            assert!(marked.contains(changed), "{parts:?}");
            assert_eq!(whole, format!("Kanal 1{changed} rot"));
        }
    }

    #[test]
    fn long_same_parts_are_folded_until_opened() {
        let old = lines(0..100);
        let shown = difference(&old, &old.replace("Zeile 50\n", "Anders\n"));
        let (items, has_more) = shown.items(&BTreeSet::new(), STEP);
        assert!(!has_more);
        assert_eq!(rows(&items), 1 + 2 * CONTEXT);
        let folded = Item::Folded {
            block: 0,
            lines: 50 - CONTEXT,
        };
        assert_eq!(items[0], folded);

        let (items, _) = shown.items(&BTreeSet::from([0]), STEP);
        assert_eq!(rows(&items), 50 + 1 + CONTEXT);
    }

    #[test]
    fn huge_differences_come_in_steps_and_nothing_is_left_out() {
        let shown = difference(&lines(0..2_500), &lines(5_000..7_500));
        let none = BTreeSet::new();
        let all = shown.items(&none, usize::MAX).0;
        for (limit, more) in [
            (1, true),
            (STEP, true),
            (all.len() - 1, true),
            (all.len(), false),
        ] {
            let (items, has_more) = shown.items(&none, limit);
            assert_eq!((items.len(), has_more), (limit, more));
            assert_eq!(items, all[..limit]);
        }
    }

    #[test]
    fn what_the_lines_do_not_show_is_said() {
        assert_eq!(difference("a\nb\n", "a\nc\n").notes, [""; 0]);
        let notes = difference("a\nb\n", "a\r\nb\r\n").notes;
        assert_eq!(notes.len(), 2, "{notes:?}");
        assert!(notes[1].contains("Zeilenenden"));
        let notes = difference("a\n", "\u{feff}a\n").notes;
        assert!(
            notes[1].contains("links UTF-8, rechts UTF-8 mit"),
            "{notes:?}"
        );
    }
}
