//! Findet gleiche Einträge in zwei Folgen, mit begrenztem Aufwand.
//!
//! Das kürzeste Ergebnis zu finden kann bei großen, sehr verschiedenen Dateien
//! Stunden dauern. Deshalb zählt [`Budget`] die Rechenschritte mit. Ist es
//! aufgebraucht, gilt ein Abschnitt als ganz geändert. Das Ergebnis ist dann
//! gröber, aber nie falsch, und auf jedem Gerät gleich, weil keine Uhr
//! mitspielt.

use std::{collections::HashMap, ops::Range};

/// Wie viele Schritte die Suche noch machen darf.
pub struct Budget {
    left: usize,
}

impl Budget {
    /// Reicht für Zehntausende verstreute Änderungen und dauert auf einem
    /// üblichen Rechner deutlich unter einer Sekunde.
    const TOTAL: usize = 20_000_000;
    /// Ein einzelner schwieriger Abschnitt darf nicht alles aufbrauchen.
    /// Zugleich begrenzt das den Speicher, denn je Schritt wird höchstens eine
    /// Zahl gemerkt.
    const PER_GAP: usize = 2_000_000;

    pub const fn new() -> Self {
        Self { left: Self::TOTAL }
    }
}

/// Die Abschnitte, in denen sich beide Folgen unterscheiden, der Reihe nach.
/// Dazwischen sind sie gleich.
pub fn differences(
    old: &[&str],
    new: &[&str],
    budget: &mut Budget,
) -> Vec<(Range<usize>, Range<usize>)> {
    let mut found = Vec::new();
    let mut position = (0, 0);
    let end = (old.len(), new.len());
    for (i, j) in matches(old, new, budget).into_iter().chain([end]) {
        if (i, j) != position {
            found.push((position.0..i, position.1..j));
        }
        position = (i + 1, j + 1);
    }
    found
}

/// Paare gleicher Einträge, auf beiden Seiten aufsteigend.
fn matches(old: &[&str], new: &[&str], budget: &mut Budget) -> Vec<(usize, usize)> {
    let (start, end) = common_ends(old, new);
    let mut found: Vec<_> = (0..start).map(|i| (i, i)).collect();

    let (old_middle, new_middle) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    let mut entries: HashMap<&str, Entry> = HashMap::new();
    for text in old_middle {
        let id = entries.len();
        entries.entry(text).or_insert(Entry::new(id)).in_old += 1;
    }
    for text in new_middle {
        let id = entries.len();
        entries.entry(text).or_insert(Entry::new(id)).in_new += 1;
    }
    // Was auf der anderen Seite gar nicht vorkommt, ist sicher geändert und
    // würde die Suche nur aufhalten.
    let shared = |side: &[&str]| -> Vec<Item> {
        side.iter()
            .enumerate()
            .filter_map(|(index, text)| {
                let entry = entries.get(text)?;
                (entry.in_old > 0 && entry.in_new > 0).then_some(Item {
                    index: start + index,
                    id: entry.id,
                    unique: entry.in_old == 1 && entry.in_new == 1,
                })
            })
            .collect()
    };
    let (old_items, new_items) = (shared(old_middle), shared(new_middle));

    // Einträge, die es auf beiden Seiten genau einmal gibt, sind gute
    // Festpunkte. Gesucht wird nur noch dazwischen.
    let mut position = (0, 0);
    let last = (old_items.len(), new_items.len());
    for (i, j) in anchors(&old_items, &new_items).into_iter().chain([last]) {
        let (old_gap, new_gap) = (&old_items[position.0..i], &new_items[position.1..j]);
        found.extend(
            gap_matches(old_gap, new_gap, budget)
                .into_iter()
                .map(|(a, b)| (old_gap[a].index, new_gap[b].index)),
        );
        if (i, j) != last {
            found.push((old_items[i].index, new_items[j].index));
        }
        position = (i + 1, j + 1);
    }

    found.extend(
        (0..end)
            .rev()
            .map(|i| (old.len() - 1 - i, new.len() - 1 - i)),
    );
    found
}

struct Entry {
    id: usize,
    in_old: usize,
    in_new: usize,
}

impl Entry {
    const fn new(id: usize) -> Self {
        Self {
            id,
            in_old: 0,
            in_new: 0,
        }
    }
}

/// Ein Eintrag, der auf beiden Seiten vorkommt.
#[derive(Clone, Copy)]
struct Item {
    /// Stelle in der ganzen Folge
    index: usize,
    id: usize,
    unique: bool,
}

impl PartialEq for Item {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

/// Wie viele Einträge am Anfang und danach am Ende gleich sind.
fn common_ends<T: PartialEq>(old: &[T], new: &[T]) -> (usize, usize) {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let end = old[start..]
        .iter()
        .rev()
        .zip(new[start..].iter().rev())
        .take_while(|(a, b)| a == b)
        .count();
    (start, end)
}

/// Die längste Auswahl einmaliger Einträge, die auf beiden Seiten in
/// derselben Reihenfolge stehen.
fn anchors(old: &[Item], new: &[Item]) -> Vec<(usize, usize)> {
    let positions: HashMap<usize, usize> = new
        .iter()
        .enumerate()
        .filter(|(_, item)| item.unique)
        .map(|(j, item)| (item.id, j))
        .collect();
    let pairs: Vec<(usize, usize)> = old
        .iter()
        .enumerate()
        .filter_map(|(i, item)| Some((i, *positions.get(&item.id)?)))
        .collect();

    // `ends[n]` ist das Paar, mit dem eine Auswahl der Länge n + 1 am
    // frühesten endet. `before` führt jeweils zum Paar davor.
    let mut ends: Vec<usize> = Vec::new();
    let mut before: Vec<Option<usize>> = Vec::with_capacity(pairs.len());
    for (index, (_, j)) in pairs.iter().enumerate() {
        let length = ends.partition_point(|end| pairs[*end].1 < *j);
        before.push(length.checked_sub(1).map(|n| ends[n]));
        if length == ends.len() {
            ends.push(index);
        } else {
            ends[length] = index;
        }
    }
    let mut chosen: Vec<_> = std::iter::successors(ends.last().copied(), |i| before[*i])
        .map(|i| pairs[i])
        .collect();
    chosen.reverse();
    chosen
}

fn gap_matches(old: &[Item], new: &[Item], budget: &mut Budget) -> Vec<(usize, usize)> {
    let (start, end) = common_ends(old, new);
    let mut found: Vec<_> = (0..start).map(|i| (i, i)).collect();
    let (old_middle, new_middle) = (&old[start..old.len() - end], &new[start..new.len() - end]);
    if !old_middle.is_empty() && !new_middle.is_empty() {
        let middle = longest_matches(old_middle, new_middle, budget).unwrap_or_default();
        found.extend(middle.into_iter().map(|(i, j)| (start + i, start + j)));
    }
    found.extend(
        (0..end)
            .rev()
            .map(|i| (old.len() - 1 - i, new.len() - 1 - i)),
    );
    found
}

/// Möglichst viele Paare, nach dem Verfahren von Myers („An O(ND) Difference
/// Algorithm“, 1986). `None`, wenn das Budget nicht reicht.
///
/// `rows[d][s]` sagt, wie weit man in `old` kommt, wenn genau `s` Einträge
/// entfernt und `d - s` neu sind. In `new` ist man dann `d - 2s` weiter.
fn longest_matches(old: &[Item], new: &[Item], budget: &mut Budget) -> Option<Vec<(usize, usize)>> {
    let allowed = budget.left.min(Budget::PER_GAP);
    let lengths = (old.len(), new.len());
    let mut steps = 0;
    let mut rows: Vec<Row> = Vec::new();
    let mut done = false;
    while !done && steps <= allowed {
        let d = rows.len();
        let mut row = Row::with_capacity(d + 1);
        for s in 0..=d {
            steps += 1;
            row.push(step(&rows, d, s, lengths).map(|step| {
                let (i, j) = step.start;
                let equal = old[i..].iter().zip(&new[j..]);
                let length = equal.take_while(|(a, b)| a == b).count();
                steps += length;
                done = (i + length, j + length) == lengths;
                i + length
            }));
            if done {
                break;
            }
        }
        rows.push(row);
    }
    budget.left = budget.left.saturating_sub(steps);
    done.then(|| trace_back(&rows, lengths))
}

/// `None` steht für Stellen, die über das Ende einer Folge hinausgingen.
type Row = Vec<Option<usize>>;

struct Step {
    /// Stelle in `old` und `new` nach der Änderung, vor den gleichen Einträgen
    start: (usize, usize),
    /// Das `s` in der Zeile davor
    from: usize,
}

/// Der beste Schritt zu `rows[d][s]`, berechnet aus der Zeile davor.
fn step(rows: &[Row], d: usize, s: usize, lengths: (usize, usize)) -> Option<Step> {
    let Some(before) = d.checked_sub(1).map(|d| &rows[d]) else {
        return Some(Step {
            start: (0, 0),
            from: 0,
        });
    };
    let reached = |s: usize| before.get(s).copied().flatten();
    let step = |i: usize, from| Step {
        start: (i, i + d - 2 * s),
        from,
    };
    let removed = s
        .checked_sub(1)
        .and_then(|from| Some(step(reached(from)? + 1, from)))
        .filter(|step| step.start.0 <= lengths.0);
    let added = reached(s)
        .map(|i| step(i, s))
        .filter(|step| step.start.1 <= lengths.1);
    match (removed, added) {
        (Some(removed), Some(added)) if added.start.0 > removed.start.0 => Some(added),
        (removed, added) => removed.or(added),
    }
}

/// Geht vom Ende aus zurück und sammelt die gleichen Einträge ein.
fn trace_back(rows: &[Row], lengths: (usize, usize)) -> Vec<(usize, usize)> {
    let mut found = Vec::new();
    let mut s = rows.last().map_or(0, |row| row.len() - 1);
    for d in (0..rows.len()).rev() {
        let (Some(reached), Some(step)) = (rows[d][s], step(rows, d, s, lengths)) else {
            break;
        };
        let (i, j) = step.start;
        found.extend((0..reached - i).rev().map(|n| (i + n, j + n)));
        s = step.from;
    }
    found.reverse();
    found
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    fn split(text: &str) -> Vec<&str> {
        text.split_terminator("").skip(1).collect()
    }

    /// Länge der längsten gemeinsamen Teilfolge, einfach und langsam.
    fn longest(old: &[&str], new: &[&str]) -> usize {
        let mut row = vec![0; new.len() + 1];
        for a in old {
            let mut diagonal = 0;
            for (j, b) in new.iter().enumerate() {
                let above = row[j + 1];
                row[j + 1] = if a == b {
                    diagonal + 1
                } else {
                    above.max(row[j])
                };
                diagonal = above;
            }
        }
        row[new.len()]
    }

    fn is_valid(found: &[(usize, usize)], old: &[&str], new: &[&str]) -> bool {
        found.iter().all(|(i, j)| old[*i] == new[*j])
            && found
                .windows(2)
                .all(|pair| pair[0].0 < pair[1].0 && pair[0].1 < pair[1].1)
    }

    #[test]
    fn unique_entries_hold_the_result_together() {
        let (old, new) = (split("aXaYa"), split("aaXbaYaa"));
        let found = matches(&old, &new, &mut Budget::new());
        assert_eq!(found, [(0, 0), (1, 2), (2, 4), (3, 5), (4, 7)]);
    }

    #[test]
    fn without_budget_the_result_is_coarse_but_right() {
        let (old, new) = (split("xabcabcx"), split("xcbacbax"));
        let mut empty = Budget { left: 0 };
        assert_eq!(differences(&old, &new, &mut empty), [(1..7, 1..7)]);
        let fine = differences(&old, &new, &mut Budget::new());
        assert!(fine.len() > 1, "{fine:?}");
    }

    #[test]
    fn hard_gaps_use_only_their_share() {
        let side = |factor: usize, modulo: usize| -> Vec<String> {
            (0..20_000)
                .map(|n| (n * n % 10_007 * factor % modulo).to_string())
                .collect()
        };
        let (old, new) = (side(1, 13), side(7, 11));
        let old: Vec<_> = old.iter().map(String::as_str).collect();
        let new: Vec<_> = new.iter().map(String::as_str).collect();
        let mut budget = Budget::new();
        assert!(is_valid(&matches(&old, &new, &mut budget), &old, &new));
        let used = Budget::TOTAL - budget.left;
        assert!(used < Budget::PER_GAP + old.len(), "{used}");
    }

    proptest! {
        #[test]
        fn myers_finds_the_longest_match(old in "[abc]{0,14}", new in "[abc]{0,14}") {
            let (old, new) = (split(&old), split(&new));
            let items = |side: &[&str]| -> Vec<Item> {
                side.iter()
                    .enumerate()
                    .map(|(index, text)| Item {
                        index,
                        id: usize::from(text.as_bytes()[0]),
                        unique: false,
                    })
                    .collect()
            };
            let found = longest_matches(&items(&old), &items(&new), &mut Budget::new()).unwrap();
            prop_assert!(is_valid(&found, &old, &new));
            prop_assert_eq!(found.len(), longest(&old, &new));
        }

        #[test]
        fn differences_leave_only_equal_entries(
            old in "[a-h]{0,20}",
            new in "[a-h]{0,20}",
            left in prop::sample::select(vec![0, 3, 10, Budget::TOTAL]),
        ) {
            let (old, new) = (split(&old), split(&new));
            let found = matches(&old, &new, &mut Budget { left });
            prop_assert!(is_valid(&found, &old, &new));

            let (mut old_rest, mut new_rest) = (old.clone(), new.clone());
            for (removed, added) in differences(&old, &new, &mut Budget { left }).into_iter().rev() {
                prop_assert!(!removed.is_empty() || !added.is_empty());
                old_rest.drain(removed);
                new_rest.drain(added);
            }
            prop_assert_eq!(old_rest, new_rest);
        }
    }
}
