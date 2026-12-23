//! Formatiert den markierten Text in einem Eingabefeld mit Markdown.

use std::ops::Range;

/// Was die Knöpfe über dem Eingabefeld können.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Format {
    Bold,
    Italic,
    Strikethrough,
    Heading,
    Link,
    /// Bei mehreren Zeilen ein eigener Block.
    Code,
    Quote,
    Bullets,
    Numbers,
}

/// Der neue Text und was darin markiert ist. Der Browser zählt Stellen in Einheiten
/// von UTF-16, also zählt ein Emoji doppelt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Edited {
    pub text: String,
    pub selection: Range<u32>,
}

const ADDRESS: &str = "https://";

impl Format {
    /// Schaltet die Formatierung ein oder, wenn sie schon da ist, wieder aus.
    pub fn apply(self, text: &str, selection: Range<u32>) -> Edited {
        let range = byte_range(text, selection);
        match self {
            Self::Bold => wrap(text, range, "**"),
            Self::Italic => wrap(text, range, "*"),
            Self::Strikethrough => wrap(text, range, "~~"),
            Self::Code if text[range.clone()].contains('\n') => code_block(text, range),
            Self::Code => wrap(text, range, "`"),
            Self::Link => link(text, range),
            Self::Heading => prefix(text, range, |_| "## ".to_owned()),
            Self::Quote => prefix(text, range, |_| "> ".to_owned()),
            Self::Bullets => prefix(text, range, |_| "- ".to_owned()),
            Self::Numbers => prefix(text, range, |number| format!("{number}. ")),
        }
    }
}

/// Ersetzt das Markierte. Danach steht die Schreibmarke dahinter.
pub fn insert(text: &str, selection: Range<u32>, new: &str) -> Edited {
    let range = byte_range(text, selection);
    let end = range.start + new.len();
    replace(text, range, new, end..end)
}

fn wrap(text: &str, range: Range<usize>, marker: &str) -> Edited {
    // Direkt an einem Leerzeichen gilt die Formatierung in Markdown nicht.
    let chosen = &text[range.clone()];
    let start = range.start + (chosen.len() - chosen.trim_start().len());
    let range = start..start + chosen.trim().len();
    let (before, chosen, after) = (
        &text[..range.start],
        &text[range.clone()],
        &text[range.end..],
    );
    if is_wrapped(before, after, marker) {
        let start = range.start - marker.len();
        let outer = start..range.end + marker.len();
        return replace(text, outer, chosen, start..start + chosen.len());
    }
    let start = range.start + marker.len();
    let new = format!("{marker}{chosen}{marker}");
    replace(text, range.clone(), &new, start..start + chosen.len())
}

fn is_wrapped(before: &str, after: &str, marker: &str) -> bool {
    if !before.ends_with(marker) || !after.starts_with(marker) {
        return false;
    }
    // Ein Stern ist kursiv, zwei sind fett, drei beides.
    let stars = before.len() - before.trim_end_matches('*').len();
    marker != "*" || stars % 2 == 1
}

fn code_block(text: &str, range: Range<usize>) -> Edited {
    let mut fence = "```".to_owned();
    // Der Zaun muss länger sein als jeder im Text.
    while text[range.clone()].contains(&fence) {
        fence.push('`');
    }
    let chosen = text[range.clone()].trim_matches('\n');
    let is_line_start = range.start == 0 || text[..range.start].ends_with('\n');
    let is_line_end = range.end == text.len() || text[range.end..].starts_with('\n');
    let before = format!("{}{fence}\n", if is_line_start { "" } else { "\n" });
    let after = format!("\n{fence}{}", if is_line_end { "" } else { "\n" });
    let start = range.start + before.len();
    let new = format!("{before}{chosen}{after}");
    replace(text, range, &new, start..start + chosen.len())
}

/// Markiert danach, was noch fehlt: die Adresse oder den Text.
fn link(text: &str, range: Range<usize>) -> Edited {
    let chosen = text[range.clone()].trim();
    let is_address = chosen.starts_with(ADDRESS) || chosen.starts_with("http://");
    if is_address && !chosen.contains(char::is_whitespace) {
        let start = range.start + 1;
        let new = format!("[]({chosen})");
        return replace(text, range, &new, start..start);
    }
    let start = range.start + chosen.len() + "[](".len();
    let new = format!("[{chosen}]({ADDRESS})");
    replace(text, range, &new, start..start + ADDRESS.len())
}

/// Setzt etwas vor jede markierte Zeile, von 1 an gezählt.
fn prefix(text: &str, range: Range<usize>, mark: impl Fn(usize) -> String) -> Edited {
    let start = text[..range.start].rfind('\n').map_or(0, |end| end + 1);
    // Endet die Markierung hinter einem Umbruch, gehört die nächste Zeile nicht dazu.
    let last = range.end - usize::from(!range.is_empty() && text[..range.end].ends_with('\n'));
    let end = text[last..].find('\n').map_or(text.len(), |end| last + end);
    let lines = || (1..).zip(text[start..end].split('\n'));
    let has_all = lines().all(|(number, line)| line.starts_with(&mark(number)));
    let new: Vec<String> = lines()
        .map(|(number, line)| {
            let mark = mark(number);
            match line.strip_prefix(&mark) {
                Some(line) if has_all => line.to_owned(),
                _ => format!("{mark}{line}"),
            }
        })
        .collect();
    let new = new.join("\n");
    let new_end = start + new.len();
    // Ohne Markierung soll es am Ende der Zeile weitergehen.
    let selection = if range.is_empty() { new_end } else { start }..new_end;
    replace(text, start..end, &new, selection)
}

fn replace(text: &str, range: Range<usize>, new: &str, selection: Range<usize>) -> Edited {
    let text = format!("{}{new}{}", &text[..range.start], &text[range.end..]);
    let units = |end: usize| text[..end].encode_utf16().count() as u32;
    let selection = units(selection.start)..units(selection.end);
    Edited { text, selection }
}

fn byte_range(text: &str, selection: Range<u32>) -> Range<usize> {
    let byte = |wanted: u32| {
        let mut units = 0;
        for (index, character) in text.char_indices() {
            if units >= wanted {
                return index;
            }
            units += character.len_utf16() as u32;
        }
        text.len()
    };
    let start = byte(selection.start);
    start..byte(selection.end).max(start)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// `[` und `]` zeigen, was markiert ist.
    fn check(format: Format, before: &str, after: &str) {
        let (start, end) = (before.find('⟦').unwrap(), before.find('⟧').unwrap());
        let text = before.replace(['⟦', '⟧'], "");
        let units = |text: &str| text.encode_utf16().count() as u32;
        let start_units = units(&before[..start]);
        let selection = start_units..start_units + units(&before[start + '⟦'.len_utf8()..end]);
        let edited = format.apply(&text, selection);
        let range = byte_range(&edited.text, edited.selection.clone());
        let (head, rest) = edited.text.split_at(range.start);
        let (chosen, tail) = rest.split_at(range.len());
        assert_eq!(format!("{head}⟦{chosen}⟧{tail}"), after);
    }

    #[test]
    fn words_get_their_marks_and_lose_them_again() {
        for (format, mark) in [
            (Format::Bold, "**"),
            (Format::Italic, "*"),
            (Format::Strikethrough, "~~"),
            (Format::Code, "`"),
        ] {
            let (plain, marked) = ("🎤 am ⟦Tor⟧ 3", format!("🎤 am {mark}⟦Tor⟧{mark} 3"));
            check(format, plain, &marked);
            check(format, &marked, plain);
            check(format, "⟦⟧", &format!("{mark}⟦⟧{mark}"));
        }
        check(Format::Bold, "⟦ Tor ⟧3", " **⟦Tor⟧** 3");
        check(Format::Italic, "**⟦Tor⟧**", "***⟦Tor⟧***");
        check(Format::Italic, "***⟦Tor⟧***", "**⟦Tor⟧**");
        check(Format::Bold, "***⟦Tor⟧***", "*⟦Tor⟧*");
    }

    #[test]
    fn lines_get_their_marks_and_lose_them_again() {
        check(
            Format::Bullets,
            "x\ne⟦ins\nzw⟧ei\ny",
            "x\n⟦- eins\n- zwei⟧\ny",
        );
        check(Format::Bullets, "⟦- eins\n- zwei⟧", "⟦eins\nzwei⟧");
        check(
            Format::Numbers,
            "⟦eins\nzwei\n⟧drei",
            "⟦1. eins\n2. zwei⟧\ndrei",
        );
        check(Format::Quote, "ei⟦⟧ns", "> eins⟦⟧");
        check(Format::Heading, "⟦⟧", "## ⟦⟧");
    }

    #[test]
    fn code_over_several_lines_becomes_a_block() {
        check(Format::Code, "⟦a\nb⟧", "```\n⟦a\nb⟧\n```");
        check(Format::Code, "x ⟦a\nb⟧ y", "x \n```\n⟦a\nb⟧\n```\n y");
        check(Format::Code, "⟦```\nb⟧", "````\n⟦```\nb⟧\n````");
    }

    #[test]
    fn links_ask_for_the_missing_part() {
        check(Format::Link, "der ⟦Plan⟧", "der [Plan](⟦https://⟧)");
        check(
            Format::Link,
            "⟦https://example.com⟧",
            "[⟦⟧](https://example.com)",
        );
    }

    #[test]
    fn inserting_replaces_the_selection() {
        let edited = insert("a🎤b", 1..3, "👍");
        assert_eq!((edited.text.as_str(), edited.selection), ("a👍b", 3..3));
    }

    proptest! {
        /// Auch bei unsinnigen Stellen gibt es keinen Absturz, und nichts geht verloren.
        #[test]
        fn nothing_gets_lost(text in "[a 🎤ä*`\n>-]{0,20}", start in 0u32..30, end in 0u32..30) {
            for format in [
                Format::Bold, Format::Italic, Format::Strikethrough, Format::Heading, Format::Link,
                Format::Code, Format::Quote, Format::Bullets, Format::Numbers,
            ] {
                let edited = format.apply(&text, start..end);
                let letters = |text: &str| text.chars().filter(|one| "🎤äa".contains(*one)).count();
                prop_assert_eq!(letters(&edited.text), letters(&text));
                prop_assert!(edited.selection.end <= edited.text.encode_utf16().count() as u32);
            }
        }
    }
}
