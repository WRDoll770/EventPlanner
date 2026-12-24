//! Welche Geräte der lokale Admin an diesem PC hereingelassen hat.

use std::{
    fs,
    path::PathBuf,
    sync::{Mutex, PoisonError},
};

use ep_core::{AccountName, JoinState};
use ep_discovery::{JoinDesk, JoiningDevice};
use serde::{Deserialize, Serialize};

use crate::{AppError, saved::write_private};

/// Die Liste der Geräte und die Datei, in der sie einen Neustart übersteht.
pub(super) struct Desk {
    pub(super) list: JoinDesk,
    /// Nur einer schreibt, sonst gewänne vielleicht der ältere Stand.
    file: Mutex<PathBuf>,
}

#[derive(Serialize, Deserialize)]
struct SavedDevice {
    device: String,
    account: String,
    name: String,
    #[serde(with = "StateNames")]
    state: JoinState,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case", remote = "JoinState")]
enum StateNames {
    Requested,
    Accepted,
    Rejected,
    Blocked,
}

impl SavedDevice {
    fn read(&self) -> Option<JoiningDevice> {
        Some(JoiningDevice {
            device: self.device.parse().ok()?,
            account: self.account.parse().ok()?,
            name: AccountName::new(&self.name).ok()?,
            state: self.state,
            // Wer es nicht ist, steht nicht in der Datei.
            is_remembered: self.state == JoinState::Accepted,
        })
    }
}

impl Desk {
    /// Fehlt die Datei oder ist sie unlesbar, müssen alle neu anfragen.
    pub(super) fn load(file: PathBuf) -> Self {
        let saved: Vec<SavedDevice> = fs::read_to_string(&file)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        Self {
            list: JoinDesk::restore(saved.iter().filter_map(SavedDevice::read)),
            file: Mutex::new(file),
        }
    }

    pub(super) fn save(&self) -> Result<(), AppError> {
        let file = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let devices: Vec<_> = self
            .list
            .devices()
            .into_iter()
            .filter(|known| known.state != JoinState::Accepted || known.is_remembered)
            .map(|known| SavedDevice {
                device: known.device.to_string(),
                account: known.account.to_string(),
                name: known.name.as_str().to_owned(),
                state: known.state,
            })
            .collect();
        let text = serde_json::to_string(&devices).expect("nur Texte, das geht immer");
        write_private(&file, &text)
    }
}

#[cfg(test)]
mod tests {
    use ep_core::Id;
    use tempfile::TempDir;

    use super::*;

    #[test]
    fn decisions_survive_a_restart_and_damage_only_asks_again() {
        let folder = TempDir::new().unwrap();
        let file = folder.path().join("geraete.json");
        let devices = [
            (1, JoinState::Requested),
            (2, JoinState::Accepted),
            (3, JoinState::Rejected),
            (4, JoinState::Blocked),
        ]
        .map(|(number, state)| JoiningDevice {
            device: Id::from_u128(number),
            account: Id::from_u128(9),
            name: AccountName::new("Alex").unwrap(),
            state,
            is_remembered: state == JoinState::Accepted,
        });
        let once = JoiningDevice {
            device: Id::from_u128(5),
            is_remembered: false,
            ..devices[1].clone()
        };
        let desk = Desk {
            list: JoinDesk::restore(devices.iter().cloned().chain([once])),
            file: Mutex::new(file.clone()),
        };
        desk.save().unwrap();
        assert_eq!(Desk::load(file.clone()).list.devices(), devices);
        fs::write(&file, "[{").unwrap();
        assert_eq!(Desk::load(file).list.devices(), []);
    }
}
