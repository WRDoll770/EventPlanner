use std::fmt;

use ep_core::Id;

/// Eine Seite der App. Sie steht hinter dem `#` der Adresse.
///
/// So braucht der Server keine Regeln für Unterseiten, und dieselben Adressen
/// gelten in der Desktop-App, wo es keinen Server gibt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    Projects,
    Project(Id),
    Unknown,
}

impl Route {
    pub fn parse(hash: &str) -> Self {
        let path = hash.trim_start_matches('#').trim_matches('/');
        match path.split_once('/') {
            None if path.is_empty() || path == "projekte" => Self::Projects,
            Some(("projekte", id)) => id.parse().map_or(Self::Unknown, Self::Project),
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
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_lead_back_to_their_page() {
        for route in [Route::Projects, Route::Project(Id::from_u128(7))] {
            assert_eq!(Route::parse(&route.to_string()), route);
        }
    }

    #[test]
    fn start_page_and_wrong_addresses() {
        for start in ["", "#", "#/", "#/projekte/"] {
            assert_eq!(Route::parse(start), Route::Projects, "{start}");
        }
        for wrong in ["#/gibt-es-nicht", "#/projekte/7", "#/projekte/7/8"] {
            assert_eq!(Route::parse(wrong), Route::Unknown, "{wrong}");
        }
    }
}
