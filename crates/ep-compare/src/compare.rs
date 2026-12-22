//! Vergleicht zwei Texte Zeile für Zeile.

use std::ops::Range;

use crate::{
    Line, Text,
    matches::{Budget, differences},
};

/// Das Ergebnis eines Vergleichs, zum Anzeigen nebeneinander.
///
/// Zeilen gelten als gleich, wenn sie sich höchstens im Zeilenende
/// unterscheiden. Sonst wäre eine Datei, die einmal unter Windows gespeichert
/// wurde, von oben bis unten geändert.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Comparison<'a> {
    rows: Vec<Row<'a>>,
}

/// Eine Zeile der Anzeige, links die alte Fassung, rechts die neue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row<'a> {
    Same { old: Line<'a>, new: Line<'a> },
    Changed { old: Side<'a>, new: Side<'a> },
    Removed(Line<'a>),
    Added(Line<'a>),
}

/// Eine Seite einer geänderten Zeile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Side<'a> {
    pub line: Line<'a>,
    /// Geänderte Stellen in [`Line::text`], der Reihe nach, in Bytes. Leer,
    /// wenn nur auf der anderen Seite etwas steht, was hier fehlt.
    pub changed: Vec<Range<usize>>,
}

/// Ein Stück des Vergleichs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section<'c, 'a> {
    /// Änderungen und einige gleiche Zeilen darum herum.
    Shown(&'c [Row<'a>]),
    /// Ein langer gleicher Abschnitt, den man zusammenklappen kann.
    Folded(&'c [Row<'a>]),
}

impl<'a> Row<'a> {
    pub const fn old_line(&self) -> Option<Line<'a>> {
        match self {
            Self::Same { old, .. } | Self::Removed(old) => Some(*old),
            Self::Changed { old, .. } => Some(old.line),
            Self::Added(_) => None,
        }
    }

    pub const fn new_line(&self) -> Option<Line<'a>> {
        match self {
            Self::Same { new, .. } | Self::Added(new) => Some(*new),
            Self::Changed { new, .. } => Some(new.line),
            Self::Removed(_) => None,
        }
    }

    pub const fn is_same(&self) -> bool {
        matches!(self, Self::Same { .. })
    }
}

impl<'a> Comparison<'a> {
    pub fn new(old: &'a Text, new: &'a Text) -> Self {
        let old: Vec<Line<'a>> = old.lines().collect();
        let new: Vec<Line<'a>> = new.lines().collect();
        let texts = |lines: &[Line<'a>]| lines.iter().map(|line| line.text).collect::<Vec<_>>();
        let found = differences(&texts(&old), &texts(&new), &mut Budget::new());

        // Alle Zeilen teilen sich ein Budget, sonst wären viele schwierige
        // Zeilen zusammen doch wieder zu langsam.
        let mut budget = Budget::new();
        let mut rows = Vec::with_capacity(old.len().max(new.len()));
        let mut position = (0, 0);
        for (removed, added) in found {
            push_same(
                &mut rows,
                &old[position.0..removed.start],
                &new[position.1..added.start],
            );
            position = (removed.end, added.end);
            push_different(&mut rows, &old[removed], &new[added], &mut budget);
        }
        push_same(&mut rows, &old[position.0..], &new[position.1..]);
        Self { rows }
    }

    /// Alle Zeilen. Darin stehen beide Fassungen vollständig.
    pub fn rows(&self) -> &[Row<'a>] {
        &self.rows
    }

    /// Stimmen alle Zeilen überein, abgesehen vom Zeilenende?
    pub fn is_same(&self) -> bool {
        self.rows.iter().all(Row::is_same)
    }

    /// Unterscheidet sich bei gleichen Zeilen das Zeilenende? Dazu zählt auch
    /// ein fehlendes am Ende der Datei. Die Anzeige sollte das einmal sagen,
    /// denn an den Zeilen selbst sieht man es nicht.
    pub fn line_endings_differ(&self) -> bool {
        self.rows
            .iter()
            .any(|row| matches!(row, Row::Same { old, new } if old.ending != new.ending))
    }

    /// Teilt den Vergleich so auf, dass um jede Änderung höchstens `context`
    /// gleiche Zeilen stehen bleiben. Zusammen ergeben die Stücke wieder
    /// alle Zeilen.
    pub fn sections(&self, context: usize) -> Vec<Section<'_, 'a>> {
        let mut sections = Vec::new();
        let mut shown_from = 0;
        let mut start = 0;
        for block in self.rows.chunk_by(|a, b| a.is_same() == b.is_same()) {
            let end = start + block.len();
            if block[0].is_same() {
                // Am Anfang und am Ende der Datei grenzt nur eine Seite an
                // eine Änderung.
                let before = if start == 0 { 0 } else { context };
                let after = if end == self.rows.len() { 0 } else { context };
                let from = start.saturating_add(before).min(end);
                let to = end.saturating_sub(after).max(start);
                // Eine einzelne Zeile zu verstecken spart keinen Platz.
                if from.saturating_add(1) < to {
                    if shown_from < from {
                        sections.push(Section::Shown(&self.rows[shown_from..from]));
                    }
                    sections.push(Section::Folded(&self.rows[from..to]));
                    shown_from = to;
                }
            }
            start = end;
        }
        if shown_from < self.rows.len() {
            sections.push(Section::Shown(&self.rows[shown_from..]));
        }
        sections
    }
}

fn push_same<'a>(rows: &mut Vec<Row<'a>>, old: &[Line<'a>], new: &[Line<'a>]) {
    debug_assert_eq!(old.len(), new.len());
    rows.extend(old.iter().zip(new).map(|(old, new)| Row::Same {
        old: *old,
        new: *new,
    }));
}

/// Stellt ersetzte Zeilen der Reihe nach nebeneinander. Was übrig bleibt, ist
/// entfernt oder neu.
fn push_different<'a>(
    rows: &mut Vec<Row<'a>>,
    old: &[Line<'a>],
    new: &[Line<'a>],
    budget: &mut Budget,
) {
    let pairs = old.len().min(new.len());
    rows.extend(old.iter().zip(new).map(|(old, new)| {
        let (old_changed, new_changed) = changed_parts(old.text, new.text, budget);
        Row::Changed {
            old: Side {
                line: *old,
                changed: old_changed,
            },
            new: Side {
                line: *new,
                changed: new_changed,
            },
        }
    }));
    rows.extend(old[pairs..].iter().copied().map(Row::Removed));
    rows.extend(new[pairs..].iter().copied().map(Row::Added));
}

/// Die geänderten Stellen zweier Zeilen, auf ganze Wörter gerundet.
fn changed_parts(
    old: &str,
    new: &str,
    budget: &mut Budget,
) -> (Vec<Range<usize>>, Vec<Range<usize>>) {
    let (old_words, new_words) = (words(old), words(new));
    let old_texts: Vec<_> = old_words.iter().map(|word| &old[word.clone()]).collect();
    let new_texts: Vec<_> = new_words.iter().map(|word| &new[word.clone()]).collect();

    let bytes = |words: &[Range<usize>], range: Range<usize>| {
        let words = &words[range];
        Some(words.first()?.start..words.last()?.end)
    };
    let (mut old_changed, mut new_changed) = (Vec::new(), Vec::new());
    for (removed, added) in differences(&old_texts, &new_texts, budget) {
        old_changed.extend(bytes(&old_words, removed));
        new_changed.extend(bytes(&new_words, added));
    }

    // Haben die Zeilen kaum etwas gemeinsam, verwirren einzelne Stellen nur.
    let changed: usize = old_changed.iter().map(ExactSizeIterator::len).sum();
    let common = old.len() - changed;
    if common * 3 < old.len().max(new.len()) {
        let whole = |text: &str| (!text.is_empty()).then_some(0..text.len());
        old_changed = whole(old).into_iter().collect();
        new_changed = whole(new).into_iter().collect();
    }
    (old_changed, new_changed)
}

/// Zerlegt eine Zeile in Wörter und einzelne Satzzeichen.
///
/// Alles außerhalb von ASCII zählt zum Wort. So bleiben Umlaute und
/// zusammengesetzte Emojis ganz.
fn words(text: &str) -> Vec<Range<usize>> {
    let is_word = |byte: u8| byte.is_ascii_alphanumeric() || byte == b'_' || !byte.is_ascii();
    let mut start = 0;
    text.as_bytes()
        .chunk_by(|a, b| is_word(*a) && is_word(*b))
        .map(|word| {
            let range = start..start + word.len();
            start = range.end;
            range
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use proptest::prelude::*;

    use super::*;

    fn text(content: &str) -> Text {
        Text::read(content.as_bytes()).unwrap()
    }

    /// Kurzschrift: `=` gleich, `~` geändert mit den Stellen in Klammern,
    /// `-` entfernt, `+` neu.
    fn show(old: &str, new: &str) -> Vec<String> {
        let mark = |side: &Side<'_>| {
            let mut marked = side.line.text.to_owned();
            for part in side.changed.iter().rev() {
                marked.insert(part.end, ']');
                marked.insert(part.start, '[');
            }
            marked
        };
        let (old, new) = (text(old), text(new));
        Comparison::new(&old, &new)
            .rows()
            .iter()
            .map(|row| match row {
                Row::Same { old, .. } => format!("={}", old.text),
                Row::Changed { old, new } => format!("~{}|{}", mark(old), mark(new)),
                Row::Removed(line) => format!("-{}", line.text),
                Row::Added(line) => format!("+{}", line.text),
            })
            .collect()
    }

    fn versions(comparison: &Comparison<'_>) -> (String, String) {
        let join = |line: fn(&Row<'_>) -> Option<(String, &'static str)>| -> String {
            let lines = comparison.rows().iter().filter_map(line);
            lines.map(|(text, ending)| text + ending).collect()
        };
        (
            join(|row| {
                row.old_line()
                    .map(|l| (l.text.to_owned(), l.ending.as_str()))
            }),
            join(|row| {
                row.new_line()
                    .map(|l| (l.text.to_owned(), l.ending.as_str()))
            }),
        )
    }

    #[test]
    fn changes_are_marked_inside_the_line() {
        assert_eq!(
            show(
                "<a>\n  <Fixture name=\"Spot 1\" mode=\"16\"/>\n</a>\n",
                "<a>\n  <Fixture name=\"Spot 2\" mode=\"16\"/>\n  <Neu/>\n</a>\n",
            ),
            [
                "=<a>",
                "~  <Fixture name=\"Spot [1]\" mode=\"16\"/>|  <Fixture name=\"Spot [2]\" mode=\"16\"/>",
                "+  <Neu/>",
                "=</a>",
            ]
        );
        assert_eq!(show("a\nb\nc\n", "a\nc\n"), ["=a", "-b", "=c"]);
        assert_eq!(
            show("Bühne groß", "Bühne sehr groß"),
            ["~Bühne groß|Bühne [sehr ]groß"]
        );
    }

    #[test]
    fn very_different_lines_are_marked_as_a_whole() {
        assert_eq!(show("alpha beta", "x y z"), ["~[alpha beta]|[x y z]"]);
        assert_eq!(show("a\n\nb", "a\nneu\nb"), ["=a", "~|[neu]", "=b"]);
    }

    #[test]
    fn marks_never_split_a_character() {
        assert_eq!(
            show("Farbe ä1 ok ja", "Farbe ö1 ok ja"),
            ["~Farbe [ä1] ok ja|Farbe [ö1] ok ja"]
        );
        assert_eq!(
            show("Team 👩‍🚀 da", "Team 👩‍🔧 da"),
            ["~Team [👩‍🚀] da|Team [👩‍🔧] da"]
        );
    }

    #[test]
    fn empty_files_work() {
        assert_eq!(show("", ""), [""; 0]);
        assert_eq!(show("", "a\n"), ["+a"]);
        assert_eq!(show("a\n", ""), ["-a"]);
        let empty = text("");
        let comparison = Comparison::new(&empty, &empty);
        assert!(comparison.is_same());
        assert_eq!(comparison.sections(3), []);
    }

    #[test]
    fn other_line_endings_are_no_change_but_are_reported() {
        let (unix, windows) = (text("a\nb\n"), text("a\r\nb\r\n"));
        let comparison = Comparison::new(&unix, &windows);
        assert!(comparison.is_same());
        assert!(comparison.line_endings_differ());
        assert_eq!(
            versions(&comparison),
            ("a\nb\n".to_owned(), "a\r\nb\r\n".to_owned())
        );
        assert!(!Comparison::new(&unix, &unix).line_endings_differ());

        let open_end = text("a\nb");
        let comparison = Comparison::new(&unix, &open_end);
        assert!(comparison.is_same() && comparison.line_endings_differ());
    }

    #[test]
    fn long_equal_parts_are_folded() {
        let lines = |changed: &[usize]| -> Text {
            let line = |n| {
                if changed.contains(&n) {
                    format!("neu {n}\n")
                } else {
                    format!("{n}\n")
                }
            };
            text(&(0..30).map(line).collect::<String>())
        };
        let shape = |changed: &[usize], context| -> Vec<(bool, usize)> {
            let (old, new) = (lines(&[]), lines(changed));
            Comparison::new(&old, &new)
                .sections(context)
                .iter()
                .map(|section| match section {
                    Section::Shown(rows) => (true, rows.len()),
                    Section::Folded(rows) => (false, rows.len()),
                })
                .collect()
        };
        assert_eq!(shape(&[], 3), [(false, 30)]);
        assert_eq!(shape(&[10], 3), [(false, 7), (true, 7), (false, 16)]);
        assert_eq!(shape(&[0, 29], 3), [(true, 4), (false, 22), (true, 4)]);
        // Zwischen den Änderungen lägen genau zwei Zeilen, dann nur noch eine.
        assert_eq!(
            shape(&[4, 13], 3),
            [(true, 8), (false, 2), (true, 7), (false, 13)]
        );
        assert_eq!(shape(&[4, 12], 3), [(true, 16), (false, 14)]);
        assert_eq!(shape(&[10], 0), [(false, 10), (true, 1), (false, 19)]);
        assert_eq!(shape(&[10], usize::MAX), [(true, 30)]);
    }

    /// Eingaben an den Grenzen, bei denen einfache Verfahren Stunden bräuchten.
    /// Der Spielraum ist groß, damit langsame Rechner nicht stören.
    #[test]
    fn worst_cases_at_the_limits_finish() {
        let numbers = |factor: u64, modulo: u64, separator: &str, count: u64| -> String {
            (0..count)
                .map(|n| format!("{}{separator}", (n * n % 1_000_003) * factor % modulo))
                .collect()
        };
        let lines = Text::MAX_LINES as u64;
        for (old, new) in [
            // Kaum etwas gemeinsam
            (
                numbers(1, u64::MAX, "\n", lines),
                numbers(7, u64::MAX, "\n", lines),
            ),
            // Wenige verschiedene Zeilen, ständig wiederholt
            (numbers(1, 13, "\n", lines), numbers(7, 11, "\n", lines)),
            // Dasselbe innerhalb einer langen Zeile
            (numbers(1, 7, ",", 50_000), numbers(3, 5, ",", 50_000)),
            // Viele lange Zeilen, die alle schwierig sind
            (
                format!("{}\n", numbers(1, 7, ",", 40_000)).repeat(20),
                format!("{}\n", numbers(3, 5, ",", 40_000)).repeat(20),
            ),
        ] {
            let (old, new) = (text(&old), text(&new));
            let start = Instant::now();
            let comparison = Comparison::new(&old, &new);
            let duration = start.elapsed();
            assert!(!comparison.is_same());
            assert!(duration < Duration::from_secs(60), "{duration:?}");
        }
    }

    proptest! {
        #[test]
        fn both_versions_can_be_restored(
            old in "([ab\u{e4}]{0,3}[ ,]?[ab]{0,2}(\n|\r\n|\r)){0,12}[ab]{0,2}",
            new in "([ab\u{e4}]{0,3}[ ,]?[ab]{0,2}(\n|\r\n|\r)){0,12}[ab]{0,2}",
            context in 0usize..4,
        ) {
            let (old_text, new_text) = (text(&old), text(&new));
            let comparison = Comparison::new(&old_text, &new_text);
            prop_assert_eq!(versions(&comparison), (old, new));

            for row in comparison.rows() {
                match row {
                    Row::Same { old, new } => prop_assert_eq!(old.text, new.text),
                    Row::Changed { old, new } => {
                        prop_assert_ne!(old.line.text, new.line.text);
                        // Außerhalb der markierten Stellen sind beide gleich.
                        prop_assert_eq!(unmarked(old), unmarked(new));
                    }
                    Row::Removed(_) | Row::Added(_) => {}
                }
            }

            let mut rows = Vec::new();
            for section in comparison.sections(context) {
                match section {
                    Section::Shown(part) => rows.extend_from_slice(part),
                    Section::Folded(part) => {
                        prop_assert!(part.len() > 1 && part.iter().all(Row::is_same));
                        rows.extend_from_slice(part);
                    }
                }
            }
            prop_assert_eq!(rows, comparison.rows());
        }
    }

    fn unmarked(side: &Side<'_>) -> String {
        let mut rest = side.line.text.to_owned();
        for part in side.changed.iter().rev() {
            assert!(!part.is_empty());
            rest.replace_range(part.clone(), "");
        }
        rest
    }
}
