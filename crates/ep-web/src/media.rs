//! Welche Dateien die Seite selbst zeigt oder abspielt, und wie sie sie nennt.

use ep_core::{Attachment, ChatMessage, FileName};
use ep_web_store::OutgoingMessage;

use crate::format::count;

/// Die Art einer Aufnahme nach ihrer Endung, siehe [`crate::recorder`].
pub fn audio_type(name: &FileName) -> &'static str {
    match name.extension().as_str() {
        "m4a" => "audio/mp4",
        "ogg" => "audio/ogg",
        _ => "audio/webm",
    }
}

/// Eine Dauer wie „1:05“.
pub fn duration(millis: u32) -> String {
    let seconds = millis.div_ceil(1000);
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// Worum es in einer Nachricht geht, mit ihren Dateien und dem Text.
pub fn summary(message: &ChatMessage) -> String {
    let files = message.attachments.iter();
    join(
        files.map(|Attachment { name, voice, .. }| (name, voice.is_some())),
        &message.text,
    )
}

pub fn outgoing_summary(message: &OutgoingMessage) -> String {
    let files = message.files.iter();
    join(
        files.map(|file| (&file.name, file.voice.is_some())),
        &message.text,
    )
}

fn join<'a>(files: impl Iterator<Item = (&'a FileName, bool)>, text: &str) -> String {
    let files: Vec<_> = files.collect();
    let number = files.len() as i64;
    let what = match files[..] {
        [] => return text.to_owned(),
        [(_, true)] => "Sprachnachricht".to_owned(),
        _ if files
            .iter()
            .all(|(name, is_voice)| !is_voice && name.image_type().is_some()) =>
        {
            count(number, "Bild", "Bilder")
                .trim_start_matches("1 ")
                .to_owned()
        }
        [(name, _)] => format!("Datei {}", name.as_str()),
        _ => format!("{number} Dateien"),
    };
    if text.is_empty() {
        what
    } else {
        format!("{what}: {text}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(text: &str) -> FileName {
        FileName::new(text).unwrap()
    }

    #[test]
    fn durations_round_up_so_that_short_ones_are_not_zero() {
        for (millis, text) in [
            (1, "0:01"),
            (59_001, "1:00"),
            (65_000, "1:05"),
            (600_000, "10:00"),
        ] {
            assert_eq!(duration(millis), text);
        }
    }

    #[test]
    fn summaries_name_what_is_attached() {
        let say = |files: &[(&str, bool)], text: &str| {
            let files: Vec<_> = files
                .iter()
                .map(|(text, voice)| (name(text), *voice))
                .collect();
            join(files.iter().map(|(name, voice)| (name, *voice)), text)
        };
        assert_eq!(say(&[], "Hallo"), "Hallo");
        assert_eq!(say(&[("a.png", false)], ""), "Bild");
        assert_eq!(
            say(&[("a.png", false), ("b.jpg", false)], "schau"),
            "2 Bilder: schau"
        );
        assert_eq!(say(&[("Plan.pdf", false)], ""), "Datei Plan.pdf");
        assert_eq!(
            say(&[("a.png", false), ("Plan.pdf", false)], ""),
            "2 Dateien"
        );
        assert_eq!(
            say(&[("Sprachnachricht.webm", true)], ""),
            "Sprachnachricht"
        );
    }
}
