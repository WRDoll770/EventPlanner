use std::{error::Error, fmt, str::FromStr};

use crate::{FileContent, FileName, Preview};

// Diese Wörter stehen in gespeicherten Nachrichten und dürfen sich nicht ändern.
const FILE: &str = "file";
const VOICE: &str = "voice";

/// Eine Datei an einer Nachricht. Der Inhalt selbst liegt in der Dateiablage des
/// Servers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Attachment {
    pub name: FileName,
    pub content: FileContent,
    /// Dauer in Millisekunden, wenn es eine Sprachnachricht ist.
    pub voice: Option<u32>,
}

/// Wofür eine Person einen Anhang haben will.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AttachmentPurpose {
    /// In der App ansehen oder anhören.
    Show,
    /// Als Datei speichern.
    Save,
}

impl Attachment {
    /// Zeigt die App den Anhang selbst, ohne dass man ihn speichert?
    pub fn can_be_shown(&self) -> bool {
        let preview = Preview::of(&self.name);
        self.voice.is_some()
            || matches!(
                preview,
                Some(Preview::Image(_) | Preview::Video(_) | Preview::Audio(_))
            )
    }
}

/// `file <Inhalt> <Name>` oder `voice <Inhalt> <Dauer> <Name>`. Ein Name enthält
/// nie einen Zeilenumbruch, darum steht jeder Anhang in einer eigenen Zeile.
impl fmt::Display for Attachment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, content) = (self.name.as_str(), self.content);
        match self.voice {
            None => write!(f, "{FILE} {content} {name}"),
            Some(millis) => write!(f, "{VOICE} {content} {millis} {name}"),
        }
    }
}

impl FromStr for Attachment {
    type Err = ParseAttachmentError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let read = || {
            let (kind, rest) = text.split_once(' ')?;
            let (hash, rest) = rest.split_once(' ')?;
            let (size, rest) = rest.split_once(' ')?;
            let (voice, name) = match kind {
                FILE => (None, rest),
                VOICE => {
                    let (millis, name) = rest.split_once(' ')?;
                    (Some(millis.parse().ok()?), name)
                }
                _ => return None,
            };
            Some(Self {
                name: FileName::new(name).ok()?,
                content: format!("{hash} {size}").parse().ok()?,
                voice,
            })
        };
        // Jeder Anhang hat genau eine Schreibweise.
        read()
            .filter(|attachment| attachment.to_string() == text)
            .ok_or(ParseAttachmentError)
    }
}

/// Der Text nennt keinen gültigen Anhang.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ParseAttachmentError;

impl fmt::Display for ParseAttachmentError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Der Anhang ist nicht lesbar")
    }
}

impl Error for ParseAttachmentError {}
