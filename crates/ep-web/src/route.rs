use std::fmt;

use ep_core::Id;

/// Eine Seite der App. Sie steht hinter dem `#` der Adresse.
///
/// So braucht der Server keine Regeln für Unterseiten, und dieselben Adressen
/// gelten in der Desktop-App, wo es keinen Server gibt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Route {
    Projects,
    Project(Id),
    PackingList(Id),
    Power(Id),
    Dmx(Id),
    /// Das 3D-Modell der Location.
    Model(Id),
    Stock,
    StockItem(Id),
    Wiki,
    WikiPage(Id),
    WikiHistory(Id),
    /// Die gemeinsame Ablage für GDTF-Dateien.
    Gdtf,
    /// Plugins für Lichtpulte.
    Plugins,
    Plugin(Id),
    /// Alle Chats.
    Chat,
    ProjectChat(Id),
    /// Wer in einem Projekt was darf.
    Access(Id),
    /// Dateien eines Projekts, ganz oben oder in einem Ordner.
    Files(Id, Option<Id>),
    /// Direktnachrichten mit dieser Person.
    DirectChat(Id),
    /// Widersprüche, über die jemand entscheiden muss.
    Conflicts,
    /// Die Fassungen einer Datei, über die jemand entscheiden muss: Projekt und Datei.
    FileConflict(Id, Id),
    /// Alles, was sich wiederherstellen lässt.
    Deleted,
    /// Dateien kurz weitergeben.
    Share,
    /// Laden, was andere kurz teilen, nur in der Desktop-App.
    Receive,
    /// Konten und Rechte, nur für Admins.
    People,
    /// Anmeldung über Keycloak einrichten, nur für den lokalen Admin.
    LoginService,
    /// Backups und Google Drive, nur für Admins.
    Backups,
    /// Zweiter Hauptserver und Rollen, nur für Admins.
    MainServers,
    /// Der PC, der ohne Hauptserver einspringt.
    TempServer,
    /// Das eigene Konto.
    Account,
    /// Welcher Stand der App und des Servers läuft.
    Version,
    Unknown,
}

impl Route {
    pub fn parse(hash: &str) -> Self {
        let path = hash.trim_start_matches('#').trim_matches('/');
        match path.split_once('/') {
            None if path.is_empty() || path == "projekte" => Self::Projects,
            None if path == "material" => Self::Stock,
            None if path == "wiki" => Self::Wiki,
            None if path == "gdtf" => Self::Gdtf,
            None if path == "plugins" => Self::Plugins,
            None if path == "chat" => Self::Chat,
            None if path == "konflikte" => Self::Conflicts,
            None if path == "geloeschtes" => Self::Deleted,
            None if path == "teilen" => Self::Share,
            None if path == "empfangen" => Self::Receive,
            None if path == "personen" => Self::People,
            None if path == "keycloak" => Self::LoginService,
            None if path == "backups" => Self::Backups,
            None if path == "hauptserver" => Self::MainServers,
            None if path == "temporaerer-server" => Self::TempServer,
            None if path == "konto" => Self::Account,
            None if path == "version" => Self::Version,
            Some(("projekte", rest)) => match rest.split_once('/') {
                None => rest.parse().map_or(Self::Unknown, Self::Project),
                Some((id, "packliste")) => id.parse().map_or(Self::Unknown, Self::PackingList),
                Some((id, "strom")) => id.parse().map_or(Self::Unknown, Self::Power),
                Some((id, "dmx")) => id.parse().map_or(Self::Unknown, Self::Dmx),
                Some((id, "dateien")) => {
                    id.parse().map_or(Self::Unknown, |id| Self::Files(id, None))
                }
                Some((id, "chat")) => id.parse().map_or(Self::Unknown, Self::ProjectChat),
                Some((id, "zugriff")) => id.parse().map_or(Self::Unknown, Self::Access),
                Some((id, "modell")) => id.parse().map_or(Self::Unknown, Self::Model),
                Some((id, place)) => match place.strip_prefix("dateien/") {
                    Some(folder) => match (id.parse(), folder.parse()) {
                        (Ok(id), Ok(folder)) => Self::Files(id, Some(folder)),
                        _ => Self::Unknown,
                    },
                    None => Self::Unknown,
                },
            },
            Some(("konflikte", file)) => match file.split_once('/') {
                Some((project, file)) => match (project.parse(), file.parse()) {
                    (Ok(project), Ok(file)) => Self::FileConflict(project, file),
                    _ => Self::Unknown,
                },
                None => Self::Unknown,
            },
            Some(("material", id)) => id.parse().map_or(Self::Unknown, Self::StockItem),
            Some(("plugins", id)) => id.parse().map_or(Self::Unknown, Self::Plugin),
            Some(("chat", id)) => id.parse().map_or(Self::Unknown, Self::DirectChat),
            Some(("wiki", rest)) => match rest.split_once('/') {
                None => rest.parse().map_or(Self::Unknown, Self::WikiPage),
                Some((id, "verlauf")) => id.parse().map_or(Self::Unknown, Self::WikiHistory),
                Some(_) => Self::Unknown,
            },
            _ => Self::Unknown,
        }
    }
}

/// Die Adresse zum Verlinken.
impl fmt::Display for Route {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Projects | Self::Unknown => f.write_str("#/projekte"),
            Self::Project(id) => write!(f, "#/projekte/{id}"),
            Self::PackingList(id) => write!(f, "#/projekte/{id}/packliste"),
            Self::Power(id) => write!(f, "#/projekte/{id}/strom"),
            Self::Dmx(id) => write!(f, "#/projekte/{id}/dmx"),
            Self::Model(id) => write!(f, "#/projekte/{id}/modell"),
            Self::Stock => f.write_str("#/material"),
            Self::StockItem(id) => write!(f, "#/material/{id}"),
            Self::Wiki => f.write_str("#/wiki"),
            Self::WikiPage(id) => write!(f, "#/wiki/{id}"),
            Self::WikiHistory(id) => write!(f, "#/wiki/{id}/verlauf"),
            Self::Gdtf => f.write_str("#/gdtf"),
            Self::Plugins => f.write_str("#/plugins"),
            Self::Plugin(id) => write!(f, "#/plugins/{id}"),
            Self::Chat => f.write_str("#/chat"),
            Self::ProjectChat(id) => write!(f, "#/projekte/{id}/chat"),
            Self::Access(id) => write!(f, "#/projekte/{id}/zugriff"),
            Self::Files(id, None) => write!(f, "#/projekte/{id}/dateien"),
            Self::Files(id, Some(folder)) => write!(f, "#/projekte/{id}/dateien/{folder}"),
            Self::DirectChat(id) => write!(f, "#/chat/{id}"),
            Self::Conflicts => f.write_str("#/konflikte"),
            Self::FileConflict(project, file) => write!(f, "#/konflikte/{project}/{file}"),
            Self::Deleted => f.write_str("#/geloeschtes"),
            Self::Share => f.write_str("#/teilen"),
            Self::Receive => f.write_str("#/empfangen"),
            Self::People => f.write_str("#/personen"),
            Self::LoginService => f.write_str("#/keycloak"),
            Self::Backups => f.write_str("#/backups"),
            Self::MainServers => f.write_str("#/hauptserver"),
            Self::TempServer => f.write_str("#/temporaerer-server"),
            Self::Account => f.write_str("#/konto"),
            Self::Version => f.write_str("#/version"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_back_to_their_page() {
        let id = Id::from_u128(7);
        for route in [
            Route::Projects,
            Route::Project(id),
            Route::PackingList(id),
            Route::Power(id),
            Route::Dmx(id),
            Route::Model(id),
            Route::Stock,
            Route::StockItem(id),
            Route::Wiki,
            Route::WikiPage(id),
            Route::WikiHistory(id),
            Route::Gdtf,
            Route::Plugins,
            Route::Plugin(id),
            Route::Chat,
            Route::ProjectChat(id),
            Route::Access(id),
            Route::Files(id, None),
            Route::Files(id, Some(Id::from_u128(8))),
            Route::DirectChat(id),
            Route::Conflicts,
            Route::FileConflict(id, Id::from_u128(8)),
            Route::Deleted,
            Route::Share,
            Route::Receive,
            Route::People,
            Route::Backups,
            Route::MainServers,
            Route::TempServer,
            Route::Account,
            Route::Version,
        ] {
            assert_eq!(Route::parse(&route.to_string()), route);
        }
    }

    #[test]
    fn start_page_and_wrong_addresses() {
        for start in ["", "#", "#/", "#/projekte/"] {
            assert_eq!(Route::parse(start), Route::Projects, "{start}");
        }
        for wrong in [
            "#/gibt-es-nicht",
            "#/projekte/7",
            "#/projekte/7/8",
            "#/material/7",
            "#/wiki/7",
            "#/konflikte/7",
            "#/konflikte/00000000000000000000000000000007/8",
            "#/plugins/7",
            "#/wiki/00000000000000000000000000000007/x",
        ] {
            assert_eq!(Route::parse(wrong), Route::Unknown, "{wrong}");
        }
    }
}
