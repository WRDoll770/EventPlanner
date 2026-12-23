//! Zeigt zwei Inhalte nebeneinander, so wie es ihre Art erlaubt.

use std::sync::Arc;

use ep_compare::{Archive, ArchiveError, FileKind, Text, TextError};
use ep_core::{FileName, Preview};
use leptos::prelude::*;

use super::{
    archive_view::ArchiveView,
    media_view::{Media, MediaView},
    picture_view::{Picture, PictureView},
    text_view::{Difference, TextView},
};

const DOWNLOAD: &str = "Lade die Fassungen herunter, um sie zu vergleichen.";

/// Ein geladener Inhalt, einmal gelesen.
#[derive(Debug)]
pub enum Content {
    Text(Text),
    Archive(Arc<Archive<'static>>),
    /// Ton oder Video. Nur der Browser kann das lesen.
    Media(Arc<Media>),
    /// Bild oder PDF. Ob es heil ist, zeigt sich erst beim Anzeigen.
    Picture(Arc<Picture>),
    /// Lässt sich hier nicht zeigen, mit dem Grund.
    Unreadable(String),
}

impl Content {
    /// Der Inhalt einer Datei aus dem Projekt.
    pub fn new(name: &str, bytes: Vec<u8>) -> Self {
        Self::read(name, bytes, Archive::open)
    }

    /// Ein Eintrag aus `archive`. Nur so zählt mit, wie tief Archive ineinander
    /// stecken.
    pub fn inside(archive: &Archive<'_>, name: &str, bytes: Vec<u8>) -> Self {
        Self::read(name, bytes, |bytes| archive.open_unpacked(bytes))
    }

    fn read(
        name: &str,
        bytes: Vec<u8>,
        open: impl FnOnce(Vec<u8>) -> Result<Archive<'static>, ArchiveError>,
    ) -> Self {
        if let Some(media_type) = media_type(name) {
            return match Media::in_memory(&bytes, media_type) {
                Ok(media) => Self::Media(Arc::new(media)),
                Err(_) => {
                    Self::Unreadable("Dein Browser konnte die Datei nicht öffnen.".to_owned())
                }
            };
        }
        if let Some(picture) = Picture::read(name, &bytes) {
            return Self::Picture(Arc::new(picture));
        }
        if FileKind::of(&bytes) == FileKind::Zip {
            return match open(bytes) {
                Ok(archive) => Self::Archive(Arc::new(archive)),
                Err(error) => Self::Unreadable(error.to_string()),
            };
        }
        match Text::read(&bytes) {
            Ok(text) => Self::Text(text),
            Err(TextError::NotText) => Self::Unreadable(
                "Diese Art von Datei lässt sich hier nicht nebeneinander zeigen.".to_owned(),
            ),
            Err(error) => Self::Unreadable(error.to_string()),
        }
    }
}

/// Die Art, wenn die App eine Datei mit diesem Namen abspielt.
pub fn media_type(name: &str) -> Option<&'static str> {
    match Preview::of(&FileName::new(name).ok()?)? {
        Preview::Video(media_type) | Preview::Audio(media_type) => Some(media_type),
        _ => None,
    }
}

/// Zeigt die App eine Datei mit diesem Namen als Bild oder PDF? SVG zählt nicht mit,
/// es ist Text und klein.
pub fn is_picture_name(name: &str) -> bool {
    let preview = FileName::new(name).ok().and_then(|name| Preview::of(&name));
    matches!(preview, Some(Preview::Image(_) | Preview::Pdf))
}

/// Links und rechts, wie sie im Vergleich heißen.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Sides {
    /// Zum Beispiel „Kim, 22. Dez. 2026 um 15:03 Uhr“.
    pub labels: [String; 2],
    /// Dasselbe für Dateinamen.
    pub additions: [String; 2],
}

/// Sagt über einem Vergleich, was links und was rechts steht.
#[component]
pub fn SideLabels(sides: Arc<Sides>) -> impl IntoView {
    let [left, right] = &sides.labels;
    view! {
        <p class="diff-sides">
            <span>{format!("− Links: {left}")}</span>
            <span>{format!("+ Rechts: {right}")}</span>
        </p>
    }
}

/// Eine Seite fehlt, wenn es den Eintrag dort nicht gibt.
#[component]
pub fn ContentsView(
    left: Option<Arc<Content>>,
    right: Option<Arc<Content>>,
    sides: Arc<Sides>,
) -> impl IntoView {
    let reason = |text: &str| {
        view! { <p role="status" class="soft">{format!("{text} {DOWNLOAD}")}</p> }.into_any()
    };
    match (left.as_deref(), right.as_deref()) {
        (Some(Content::Unreadable(text)), _) | (_, Some(Content::Unreadable(text))) => reason(text),
        (Some(Content::Archive(old)), Some(Content::Archive(new))) => view! {
            <ArchiveView old=old.clone() new=new.clone() sides />
        }
        .into_any(),
        (Some(Content::Media(_)) | None, Some(Content::Media(_)) | None) => {
            let media = [left, right].map(|content| match content.as_deref() {
                Some(Content::Media(media)) => Some(media.clone()),
                _ => None,
            });
            view! { <MediaView media sides /> }.into_any()
        }
        (Some(Content::Picture(_)) | None, Some(Content::Picture(_)) | None) => {
            let pictures = [left, right].map(|content| match content.as_deref() {
                Some(Content::Picture(picture)) => Some(picture.clone()),
                _ => None,
            });
            view! { <PictureView pictures sides /> }.into_any()
        }
        (Some(Content::Text(old)), Some(Content::Text(new))) => {
            view! { <SideLabels sides=sides.clone() /> <TextView difference=difference(old, new) /> }.into_any()
        }
        (Some(Content::Text(only)), None) | (None, Some(Content::Text(only))) => {
            if only.as_str().is_empty() {
                return view! { <p class="soft">"Die Datei ist leer."</p> }.into_any();
            }
            let nothing = Text::empty(only.encoding());
            let difference = if left.is_some() {
                difference(only, &nothing)
            } else {
                difference(&nothing, only)
            };
            view! { <SideLabels sides=sides.clone() /> <TextView difference /> }.into_any()
        }
        (Some(Content::Archive(_)), None) | (None, Some(Content::Archive(_))) => {
            let text =
                "Dieses Archiv gibt es nur auf einer Seite. Lade es herunter, um es zu öffnen.";
            view! { <p class="soft">{text}</p> }.into_any()
        }
        _ => reason("Diese beiden Inhalte sind von verschiedener Art."),
    }
}

fn difference(old: &Text, new: &Text) -> Arc<Difference> {
    Arc::new(Difference::new(old, new))
}
