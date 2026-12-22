//! Zeilen und Texte nach RFC 5545, Abschnitte 3.1 und 3.3.11.

/// So viele Bytes darf eine Zeile ohne Zeilenende haben.
const MAX_LINE_BYTES: usize = 75;

/// Hängt eine Zeile an und bricht sie um, wenn sie zu lang ist.
///
/// `line` darf selbst keinen Zeilenumbruch enthalten.
pub(crate) fn push_line(out: &mut String, line: &str) {
    let mut used = 0;
    for c in line.chars() {
        if used + c.len_utf8() > MAX_LINE_BYTES {
            out.push_str("\r\n ");
            // Das Leerzeichen am Anfang zählt mit.
            used = 1;
        }
        out.push(c);
        used += c.len_utf8();
    }
    out.push_str("\r\n");
}

/// Hängt eine Zeile mit beliebigem Text an, zum Beispiel einem Projektnamen.
pub(crate) fn push_text(out: &mut String, property: &str, text: &str) {
    push_line(out, &format!("{property}:{}", escape(text)));
}

/// Macht aus beliebigem Text einen Wert ohne echte Zeilenumbrüche und ohne
/// Zeichen mit Sonderbedeutung.
///
/// Auch seltene Zeichen, die manche Programme als Zeilenende lesen, werden zu
/// `\n`. Übrige Steuerzeichen außer dem Tabulator sind verboten und entfallen.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' | ',' | ';' => escaped.extend(['\\', c]),
            '\r' => {
                chars.next_if_eq(&'\n');
                escaped.push_str("\\n");
            }
            '\n' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => {
                escaped.push_str("\\n");
            }
            '\t' => escaped.push(c),
            c if c.is_control() => {}
            c => escaped.push(c),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_characters_are_escaped() {
        assert_eq!(escape(r"a,b;c\d:e"), r"a\,b\;c\\d:e");
    }

    #[test]
    fn every_kind_of_line_break_becomes_one_escaped_break() {
        for text in [
            "a\nb",
            "a\rb",
            "a\r\nb",
            "a\u{b}b",
            "a\u{c}b",
            "a\u{85}b",
            "a\u{2028}b",
            "a\u{2029}b",
        ] {
            assert_eq!(escape(text), r"a\nb", "{text:?}");
        }
        assert_eq!(escape("a\n\rb"), r"a\n\nb");
    }

    #[test]
    fn control_characters_are_dropped_except_tab() {
        assert_eq!(escape("a\0b\u{1b}c\u{7f}d\te"), "abcd\te");
    }

    #[test]
    fn lines_break_after_75_bytes_and_never_inside_a_character() {
        let folded = |line: &str| {
            let mut out = String::new();
            push_line(&mut out, line);
            out
        };
        assert_eq!(folded(&"a".repeat(75)), format!("{}\r\n", "a".repeat(75)));
        assert_eq!(
            folded(&"a".repeat(76)),
            format!("{}\r\n a\r\n", "a".repeat(75))
        );
        assert_eq!(
            folded(&format!("{}🎤", "a".repeat(72))),
            format!("{}\r\n 🎤\r\n", "a".repeat(72))
        );
    }
}
