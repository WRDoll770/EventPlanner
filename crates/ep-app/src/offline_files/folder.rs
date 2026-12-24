//! Der Ordner mit den Kopien eines Kontos.
//!
//! Eine Kopie heißt wie die Prüfsumme ihres Inhalts. Diesen Namen bekommt sie erst,
//! wenn sie vollständig und geprüft ist. Bis dahin endet er auf `.teil`. So gilt nach
//! einem Absturz nie etwas Halbes als fertig, und derselbe Inhalt liegt nur einmal da.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File, OpenOptions},
    io,
    path::{Path, PathBuf},
    time::Duration,
};

use ep_core::{FileContent, Id, ObjectRef};
use ep_store::ContentHash;
use serde::{Deserialize, Serialize};
use tokio::time::sleep;

use crate::{AppError, saved::write_private};

const LIST: &str = "dateien.json";
const PREFIX: &str = "offline-";
/// So oft und in diesem Abstand versucht die App zu löschen. Unter Windows geht das
/// erst, wenn niemand mehr in der Datei liest oder schreibt.
const TRIES: usize = 20;
const PAUSE: Duration = Duration::from_millis(100);

/// Was sich die App merkt.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Saved {
    /// Diese Dateien und Ordner will die Person behalten. Das bleibt auch nach dem
    /// Abmelden, damit sie nicht alles neu heraussuchen muss.
    pub marked: BTreeSet<ObjectRef>,
    /// Von diesen Dateien gibt es eine Kopie, vielleicht noch in einer älteren Fassung.
    pub copies: BTreeMap<ObjectRef, FileContent>,
}

/// [`Saved`] auf der Festplatte: Projekt, Eintrag und Inhalt als Text.
#[derive(Default, Serialize, Deserialize)]
struct List {
    marked: Vec<(String, String)>,
    copies: Vec<(String, String, String)>,
}

#[derive(Clone, Debug)]
pub struct Folder(PathBuf);

impl Folder {
    /// Legt den Ordner für `account` in `data` an, falls es ihn nicht gibt.
    pub fn open(data: &Path, account: Id) -> io::Result<Self> {
        private_folder(data.join(format!("{PREFIX}{account}"))).map(Self)
    }

    /// Eine vollständige, geprüfte Kopie.
    pub fn copy(&self, content: FileContent) -> PathBuf {
        self.0.join(name(content))
    }

    /// Hier sammelt sie sich, solange sie es nicht ist.
    pub fn part(&self, content: FileContent) -> PathBuf {
        self.0.join(part_name(content))
    }

    pub fn has(&self, content: FileContent) -> bool {
        let found = fs::symlink_metadata(self.copy(content));
        found.is_ok_and(|found| found.is_file() && found.len() == content.size)
    }

    /// Kopien, die inzwischen fehlen, zählen nicht. Ist die Liste unlesbar, ist nichts
    /// markiert.
    pub fn load(&self) -> Saved {
        let list: List = fs::read_to_string(self.0.join(LIST))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let object = |project: &str, entry: &str| {
            Some(ObjectRef {
                project: project.parse().ok()?,
                object: entry.parse().ok()?,
            })
        };
        let marked = list.marked.iter();
        let copies = list.copies.iter().filter_map(|(project, entry, content)| {
            Some((object(project, entry)?, content.parse().ok()?))
        });
        Saved {
            marked: marked.filter_map(|(p, e)| object(p, e)).collect(),
            copies: copies.filter(|(_, content)| self.has(*content)).collect(),
        }
    }

    pub fn save(&self, saved: &Saved) -> Result<(), AppError> {
        let texts = |object: &ObjectRef| (object.project.to_string(), object.object.to_string());
        let list = List {
            marked: saved.marked.iter().map(texts).collect(),
            copies: saved
                .copies
                .iter()
                .map(|(object, content)| {
                    let (project, entry) = texts(object);
                    (project, entry, content.to_string())
                })
                .collect(),
        };
        let text = serde_json::to_string(&list).expect("nur Texte, das geht immer");
        write_private(&self.0.join(LIST), &text)
    }

    /// Löscht alles außer der Liste, den Inhalten `copies` und den angefangenen `parts`.
    /// Was sich gerade nicht löschen lässt, kommt beim nächsten Mal dran.
    pub fn clean(
        &self,
        copies: impl IntoIterator<Item = FileContent>,
        parts: impl IntoIterator<Item = FileContent>,
    ) {
        let copies = copies.into_iter().map(name);
        let kept: BTreeSet<_> = copies.chain(parts.into_iter().map(part_name)).collect();
        for entry in fs::read_dir(&self.0).into_iter().flatten().flatten() {
            let name = entry.file_name();
            if name != LIST && !name.to_str().is_some_and(|name| kept.contains(name)) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
}

/// Legt den Ordner an, falls es ihn nicht gibt. Nur dieses Benutzerkonto darf hinein.
pub fn private_folder(folder: PathBuf) -> io::Result<PathBuf> {
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(&folder)?;
    Ok(folder)
}

fn name(content: FileContent) -> String {
    ContentHash::from_bytes(content.hash).to_string()
}

fn part_name(content: FileContent) -> String {
    format!("{}.teil", name(content))
}

/// Öffnet, was von einer Kopie schon da ist, oder beginnt sie. Lesen darf sie nur
/// dieses Benutzerkonto.
pub fn open_part(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)
}

/// Löscht die Kopien aller Konten außer `signed_in`. Was die Personen markiert haben,
/// bleibt.
///
/// Klappt es nicht ganz, holt die App es beim nächsten Start nach.
pub async fn delete_copies_except(data: &Path, signed_in: Option<Id>) {
    let own = signed_in.map(|account| format!("{PREFIX}{account}"));
    let folders: Vec<_> = fs::read_dir(data)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_str().unwrap_or_default();
            name.starts_with(PREFIX) && Some(name) != own.as_deref()
        })
        .map(|entry| Folder(entry.path()))
        .collect();
    for folder in folders {
        for _ in 0..TRIES {
            folder.clean([], []);
            let left = fs::read_dir(&folder.0).into_iter().flatten().flatten();
            if left.into_iter().all(|entry| entry.file_name() == LIST) {
                break;
            }
            sleep(PAUSE).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const ACCOUNT: Id = Id::from_u128(7);

    fn content(bytes: &[u8]) -> FileContent {
        FileContent {
            hash: *blake3::hash(bytes).as_bytes(),
            size: bytes.len() as u64,
        }
    }

    fn file(number: u128) -> ObjectRef {
        ObjectRef {
            project: Id::from_u128(1),
            object: Id::from_u128(number),
        }
    }

    fn names(folder: &Folder) -> BTreeSet<String> {
        let entries = fs::read_dir(&folder.0).unwrap();
        entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect()
    }

    #[test]
    fn only_complete_copies_survive_a_restart() {
        let data = TempDir::new().unwrap();
        let folder = Folder::open(data.path(), ACCOUNT).unwrap();
        assert_eq!(folder.load(), Saved::default());
        let (whole, cut, missing) = (content(b"abc"), content(b"abcd"), content(b"x"));
        fs::write(folder.copy(whole), b"abc").unwrap();
        fs::write(folder.copy(cut), b"ab").unwrap();
        fs::write(folder.part(missing), b"").unwrap();
        let marked = BTreeSet::from([file(2), file(5)]);
        let saved = Saved {
            marked: marked.clone(),
            copies: [(file(2), whole), (file(3), cut), (file(4), missing)].into(),
        };
        folder.save(&saved).unwrap();
        let loaded = Folder::open(data.path(), ACCOUNT).unwrap().load();
        assert_eq!(loaded.marked, marked);
        assert_eq!(loaded.copies, [(file(2), whole)].into());
        fs::write(folder.0.join(LIST), "{").unwrap();
        assert_eq!(folder.load(), Saved::default());
    }

    #[test]
    fn cleaning_leaves_only_what_is_still_needed() {
        let data = TempDir::new().unwrap();
        let folder = Folder::open(data.path(), ACCOUNT).unwrap();
        let (a, b, c) = (content(b"a"), content(b"b"), content(b"c"));
        for path in [
            folder.copy(a),
            folder.copy(b),
            folder.part(b),
            folder.part(c),
        ] {
            fs::write(path, b"?").unwrap();
        }
        folder.save(&Saved::default()).unwrap();
        folder.clean([a], [c]);
        let expected = [name(a), part_name(c), LIST.to_owned()];
        assert_eq!(names(&folder), expected.into());
    }

    #[tokio::test]
    async fn copies_of_other_accounts_go_but_their_marks_stay() {
        let data = TempDir::new().unwrap();
        fs::write(data.path().join("event-planner.db"), b"").unwrap();
        let folders = [ACCOUNT, Id::from_u128(8)].map(|account| {
            let folder = Folder::open(data.path(), account).unwrap();
            fs::write(folder.copy(content(b"a")), b"a").unwrap();
            let saved = Saved {
                marked: [file(2)].into(),
                copies: [(file(2), content(b"a"))].into(),
            };
            folder.save(&saved).unwrap();
            folder
        });
        let copies = || folders.each_ref().map(|folder| folder.load().copies.len());
        delete_copies_except(data.path(), Some(ACCOUNT)).await;
        assert_eq!(copies(), [1, 0]);
        delete_copies_except(data.path(), None).await;
        assert_eq!(copies(), [0, 0]);
        for folder in &folders {
            assert_eq!(folder.load().marked, [file(2)].into());
            assert_eq!(names(folder), [LIST.to_owned()].into());
        }
        assert!(data.path().join("event-planner.db").exists());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_copies() {
        use std::os::unix::fs::PermissionsExt;

        let data = TempDir::new().unwrap();
        let folder = Folder::open(data.path(), ACCOUNT).unwrap();
        let part = folder.part(content(b"a"));
        open_part(&part).unwrap();
        for (path, expected) in [(&folder.0, 0o700), (&part, 0o600)] {
            let mode = fs::metadata(path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, expected);
        }
    }
}
