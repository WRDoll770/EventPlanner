use std::{collections::BTreeMap, fs, io::Write, path::Path};

use ep_core::{Id, Permission, PermissionSet};
use ep_json::{Absence, RightsByProject, read_codes};
use ep_sync::is_same_address;
use serde::{Deserialize, Serialize};

use crate::{AppError, viewer::unreadable, workspace::Person};

const FILE: &str = "verbindung.json";

/// Was die Person beim ersten Start gewählt hat und wer angemeldet ist.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Saved {
    /// Es wurde noch nichts gewählt.
    #[default]
    Undecided,
    Local,
    Server {
        /// Von der Person eingetragen. Geprüft von
        /// [`ep_sync::client::normalize_address`].
        address: String,
        /// Adressen beider Hauptserver aus der Serverliste, zuerst die von Server 1.
        /// Leer, solange es keinen zweiten gibt.
        #[serde(default)]
        servers: Vec<String>,
        login: Option<Box<Login>>,
    },
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Login {
    /// Cookie der Sitzung in der Form `name=wert`. Es verlässt die App nur zum
    /// Server und kommt nie in der Oberfläche an.
    pub session: String,
    pub account: SavedAccount,
}

/// Damit startet die App auch ohne Netz.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedAccount {
    pub id: String,
    pub name: String,
    pub is_admin: bool,
    /// Letzter bekannter Stand. Endgültig prüft immer der Server.
    pub permissions: Vec<String>,
    /// Ältere Versionen haben das nicht gespeichert.
    #[serde(default)]
    pub projects: RightsByProject,
    pub names: BTreeMap<String, String>,
    /// Wer gesperrt oder gelöscht ist. Ältere Versionen haben das nicht gespeichert.
    #[serde(default)]
    pub absent: BTreeMap<String, Absence>,
}

// Die Sitzung soll in keinem Protokoll landen.
impl std::fmt::Debug for Login {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Login")
            .field("account", &self.account)
            .finish_non_exhaustive()
    }
}

impl SavedAccount {
    pub fn id(&self) -> Option<Id> {
        self.id.parse().ok()
    }

    pub fn may(&self, permission: Permission) -> bool {
        self.is_admin || self.permissions.iter().any(|own| own == permission.code())
    }

    /// Was die Person in diesem Projekt darf.
    pub fn permissions_in(&self, project: Id) -> PermissionSet {
        if self.is_admin {
            return Permission::ALL.into_iter().collect();
        }
        let general = read_codes(&self.permissions);
        self.projects.accesses().get(project).permissions(general)
    }

    pub fn person(&self) -> Person {
        Person {
            may_resolve: self.may(Permission::ResolveConflicts),
            resolves_in: self.projects.resolving(self.is_admin),
            names: self.names.clone(),
            absent: self.absent.clone(),
            unreadable: unreadable(|permission| self.may(permission)),
        }
    }
}

impl Saved {
    /// Alle Adressen, unter denen sich jemand anmelden kann, die beste zuerst.
    pub fn addresses(&self) -> Vec<String> {
        let Self::Server {
            address, servers, ..
        } = self
        else {
            return Vec::new();
        };
        let mut all = vec![address.clone()];
        for server in servers {
            if !all.iter().any(|known| is_same_address(known, server)) {
                all.push(server.clone());
            }
        }
        all
    }

    /// Fehlt die Datei oder ist sie unlesbar, wählt die Person noch einmal. An
    /// den Projekten ändert das nichts.
    pub fn load(folder: &Path) -> Self {
        fs::read_to_string(folder.join(FILE))
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, folder: &Path) -> Result<(), AppError> {
        let text = serde_json::to_string(self).expect("nur Texte, das geht immer");
        write_private(&folder.join(FILE), &text)
    }
}

/// Ersetzt eine Datei, die nur dieses Benutzerkonto lesen darf.
///
/// Erst vollständig schreiben, dann umbenennen. So steht nach einem Absturz nie
/// eine halbe Datei da.
pub fn write_private(path: &Path, text: &str) -> Result<(), AppError> {
    let unfinished = path.with_extension("neu");
    // Eine alte Datei behielte ihre Rechte.
    match fs::remove_file(&unfinished) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => return Err(error.into()),
        _ => {}
    }
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&unfinished)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&unfinished, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;

    const PROJECTS: &str =
        r#"{"00000000000000000000000000000009":{"is_owner":true,"permissions":[]}}"#;

    fn signed_in() -> Saved {
        Saved::Server {
            address: "https://planer.example.com".to_owned(),
            servers: vec!["https://s1.example.com".to_owned()],
            login: Some(Box::new(Login {
                session: "cookie=geheim".to_owned(),
                account: SavedAccount {
                    id: Id::from_u128(7).to_string(),
                    name: "Kim".to_owned(),
                    is_admin: false,
                    permissions: vec!["edit_projects".to_owned()],
                    projects: RightsByProject::from_json(PROJECTS).unwrap(),
                    names: BTreeMap::new(),
                    absent: BTreeMap::from([("8".to_owned(), Absence::Blocked)]),
                },
            })),
        }
    }

    #[test]
    fn choice_survives_and_damage_only_asks_again() {
        let folder = TempDir::new().unwrap();
        assert_eq!(Saved::load(folder.path()), Saved::Undecided);
        for saved in [Saved::Local, signed_in()] {
            saved.save(folder.path()).unwrap();
            assert_eq!(Saved::load(folder.path()), saved);
        }
        fs::write(folder.path().join(FILE), "{").unwrap();
        assert_eq!(Saved::load(folder.path()), Saved::Undecided);
    }

    #[test]
    fn choice_of_an_older_version_still_counts() {
        let folder = TempDir::new().unwrap();
        let old = r#"{"Server":{"address":"https://planer.example.com","login":null}}"#;
        fs::write(folder.path().join(FILE), old).unwrap();
        let expected = Saved::Server {
            address: "https://planer.example.com".to_owned(),
            servers: Vec::new(),
            login: None,
        };
        assert_eq!(Saved::load(folder.path()), expected);
    }

    #[test]
    fn older_files_lack_what_came_later() {
        let text = serde_json::to_string(&signed_in()).unwrap();
        let mut old = text;
        for later in [
            r#","absent":{"8":"blocked"}"#,
            &format!(r#","projects":{PROJECTS}"#),
        ] {
            assert!(old.contains(later), "{old}");
            old = old.replace(later, "");
        }
        let Ok(Saved::Server {
            login: Some(login), ..
        }) = serde_json::from_str(&old)
        else {
            panic!("nicht lesbar");
        };
        assert!(login.account.absent.is_empty());
        assert_eq!(login.account.projects, RightsByProject::default());
    }

    #[test]
    fn session_stays_out_of_logs() {
        assert!(!format!("{:?}", signed_in()).contains("geheim"));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_owner_can_read_the_session() {
        use std::os::unix::fs::PermissionsExt;

        let folder = TempDir::new().unwrap();
        signed_in().save(folder.path()).unwrap();
        let mode = fs::metadata(folder.path().join(FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    #[test]
    fn admins_may_do_everything_and_others_what_they_were_given() {
        let Saved::Server {
            login: Some(mut login),
            ..
        } = signed_in()
        else {
            unreachable!()
        };
        assert!(login.account.may(Permission::EditProjects));
        assert!(!login.account.may(Permission::EditMaterial));
        let may_download = |account: &SavedAccount, project| {
            let permissions = account.permissions_in(Id::from_u128(project));
            permissions.contains(Permission::DownloadFiles)
        };
        // Projekt 9 gehört der Person.
        assert!(may_download(&login.account, 9));
        assert!(!may_download(&login.account, 10));
        login.account.is_admin = true;
        assert!(login.account.may(Permission::EditMaterial));
        assert!(may_download(&login.account, 10));
    }
}
