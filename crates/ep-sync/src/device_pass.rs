//! Unterschriebene Ausweise für die Zeit ohne Hauptserver. Die Regeln dazu stehen
//! in `ep-core`, der Ablauf in `docs/TEMPORAERER-SERVER.md`.

use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fmt,
};

use ep_core::{
    AccountName, DevicePass, Id, Permission, PermissionSet, Signature, TempServerPc, WallTime,
};
use serde::{Deserialize, Serialize};

use crate::{
    BadSignature, PublicKey, SecretKey, Unreadable,
    encoding::{Encoder, Purpose},
    hex::{Hex, IdText},
    message::to_json,
};

/// Ein Ausweis, wie ihn das Gerät speichert und vorzeigt.
///
/// Unterschrieben ist genau der Text in `content`. Er darf deshalb nie neu
/// geschrieben werden, auch nicht mit gleichem Inhalt. Dafür kann ein älterer PC
/// auch den Ausweis eines neueren Servers prüfen und übergeht, was er nicht kennt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedPass {
    pub content: String,
    #[serde(with = "signature_text")]
    pub signature: Signature,
}

/// Damit bittet ein Gerät um seinen Ausweis und beweist seinen Schlüssel.
///
/// Wer die Anfrage mitliest und wiederholt, bekommt nur einen Ausweis, der ihm
/// ohne den geheimen Schlüssel nichts nützt.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PassRequest {
    device: Hex<[u8; 32]>,
    #[serde(with = "signature_text")]
    signature: Signature,
}

/// Zeigt einem unbekannten Gerät, dass dieses zum selben Hauptserver gehört, und sonst
/// nichts: keinen Namen, kein Konto und keine Rechte.
///
/// Damit beginnen zwei Geräte, von denen keins der festgelegte PC ist. Erst wenn beide
/// Karten stimmen, zeigt eins dem anderen seinen Ausweis. Sie steht im Ausweis selbst.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceCard {
    device: Hex<[u8; 32]>,
    valid_until: u64,
    #[serde(with = "signature_text")]
    signature: Signature,
}

impl DeviceCard {
    fn sign(pass: &DevicePass, server: &SecretKey) -> Self {
        let valid_until = pass.valid_until.as_unix_millis();
        Self {
            device: Hex(pass.device.0),
            valid_until,
            signature: server.sign(&card_bytes(&pass.device.0, valid_until)),
        }
    }

    /// Gehört die Karte zu dem Gerät, das den Schlüssel `device` bewiesen hat, und gilt
    /// sie noch? Einer der `servers` muss sie unterschrieben haben.
    pub fn is_genuine(&self, device: PublicKey, servers: &[PublicKey], now: WallTime) -> bool {
        let bytes = card_bytes(&self.device.0, self.valid_until);
        self.device.0 == device.to_bytes()
            && now.as_unix_millis() < self.valid_until
            && servers
                .iter()
                .any(|server| server.verify(&bytes, &self.signature).is_ok())
    }

    pub fn to_json(&self) -> String {
        to_json(self)
    }

    pub fn from_json(text: &[u8]) -> Result<Self, Unreadable> {
        serde_json::from_slice(text).map_err(Unreadable)
    }
}

fn card_bytes(device: &[u8; 32], valid_until: u64) -> Vec<u8> {
    Encoder::new(Purpose::DeviceCard)
        .bytes(device)
        .number(valid_until)
        .finish()
}

pub(crate) mod signature_text {
    use ep_core::Signature;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::hex::Hex;

    pub fn serialize<S: Serializer>(value: &Signature, serializer: S) -> Result<S::Ok, S::Error> {
        Hex::<Vec<u8>>::from(value).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(source: D) -> Result<Signature, D::Error> {
        Hex::<Vec<u8>>::deserialize(source).map(Into::into)
    }
}

#[derive(Serialize, Deserialize)]
struct PassText {
    device: Hex<[u8; 32]>,
    account: IdText,
    name: String,
    is_admin: bool,
    permissions: Vec<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    in_projects: BTreeMap<IdText, Vec<String>>,
    /// Ältere Server sagen es nicht. Dann gibt der PC keine Dateien aus Direktnachrichten
    /// heraus.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    downloads_everywhere: bool,
    issued_at: u64,
    valid_until: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    temp_server: Option<PcText>,
    /// Ausweise von älteren Servern haben keine.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    card: Option<DeviceCard>,
}

#[derive(Serialize, Deserialize)]
struct PcText {
    key: Hex<[u8; 32]>,
    projects: BTreeSet<IdText>,
}

impl PassRequest {
    /// `server` ist der Hauptserver, dem das Gerät vertraut.
    pub fn new(device: &SecretKey, server: PublicKey, account: Id) -> Self {
        Self {
            device: Hex(device.public().to_bytes()),
            signature: device.sign(&request_bytes(server, account)),
        }
    }

    /// Liefert den Schlüssel des Geräts, wenn es ihn wirklich hat und den Ausweis
    /// bei diesem Server für dieses Konto will.
    pub fn verify(&self, server: PublicKey, account: Id) -> Result<PublicKey, BadSignature> {
        let device = PublicKey::from_bytes(&self.device.0).ok_or(BadSignature)?;
        device.verify(&request_bytes(server, account), &self.signature)?;
        Ok(device)
    }
}

fn request_bytes(server: PublicKey, account: Id) -> Vec<u8> {
    Encoder::new(Purpose::DevicePassRequest)
        .bytes(&server.to_bytes())
        .id(account)
        .finish()
}

impl SignedPass {
    pub fn sign(pass: &DevicePass, server: &SecretKey) -> Self {
        let content = to_json(&PassText {
            card: Some(DeviceCard::sign(pass, server)),
            ..PassText::from(pass)
        });
        Self {
            signature: server.sign(&pass_bytes(&content)),
            content,
        }
    }

    /// Die Karte zu diesem Ausweis. Ungeprüft, das tut das Gegenüber.
    pub fn card(&self) -> Option<DeviceCard> {
        serde_json::from_str::<PassText>(&self.content).ok()?.card
    }

    /// Prüft die Unterschrift des Hauptservers und liest erst danach den Inhalt.
    ///
    /// Ob der Ausweis noch gilt und zu wem er gehört, prüft danach
    /// [`DevicePass::check_holder`] oder [`DevicePass::check_temp_server`].
    pub fn open(&self, server: PublicKey) -> Result<DevicePass, PassError> {
        server
            .verify(&pass_bytes(&self.content), &self.signature)
            .map_err(PassError::Signature)?;
        serde_json::from_str::<PassText>(&self.content)
            .ok()
            .and_then(PassText::into_pass)
            .ok_or(PassError::Unreadable)
    }

    /// Wie [`Self::open`], wenn es mehrere Hauptserver gibt. Einer von ihnen muss
    /// unterschrieben haben.
    pub fn open_from(&self, servers: &[PublicKey]) -> Result<DevicePass, PassError> {
        let mut result = Err(PassError::Signature(BadSignature));
        for server in servers {
            result = self.open(*server);
            if !matches!(result, Err(PassError::Signature(_))) {
                break;
            }
        }
        result
    }
}

fn pass_bytes(content: &str) -> Vec<u8> {
    Encoder::new(Purpose::DevicePass)
        .bytes(content.as_bytes())
        .finish()
}

fn codes(permissions: PermissionSet) -> Vec<String> {
    permissions.iter().map(|p| p.code().to_owned()).collect()
}

/// Rechte eines neueren Servers kennt dieses Programm noch nicht.
fn read_codes(codes: &[String]) -> PermissionSet {
    codes
        .iter()
        .filter_map(|code| Permission::from_code(code))
        .collect()
}

impl From<&DevicePass> for PassText {
    fn from(pass: &DevicePass) -> Self {
        // Zerlegt vollständig. Ein neues Feld fällt so beim Übersetzen auf.
        let DevicePass {
            device,
            account,
            name,
            is_admin,
            permissions,
            in_projects,
            downloads_everywhere,
            issued_at,
            valid_until,
            temp_server,
        } = pass;
        Self {
            device: Hex(device.0),
            account: IdText(*account),
            name: name.as_str().to_owned(),
            is_admin: *is_admin,
            permissions: codes(*permissions),
            in_projects: in_projects
                .iter()
                .map(|(project, permissions)| (IdText(*project), codes(*permissions)))
                .collect(),
            downloads_everywhere: *downloads_everywhere,
            issued_at: issued_at.as_unix_millis(),
            valid_until: valid_until.as_unix_millis(),
            temp_server: temp_server.as_ref().map(|pc| PcText {
                key: Hex(pc.key.0),
                projects: pc.projects.iter().copied().map(IdText).collect(),
            }),
            card: None,
        }
    }
}

impl PassText {
    fn into_pass(self) -> Option<DevicePass> {
        Some(DevicePass {
            device: ep_core::PublicKey(self.device.0),
            account: self.account.0,
            name: AccountName::new(&self.name).ok()?,
            is_admin: self.is_admin,
            permissions: read_codes(&self.permissions),
            in_projects: self
                .in_projects
                .iter()
                .map(|(project, codes)| (project.0, read_codes(codes)))
                .collect(),
            downloads_everywhere: self.downloads_everywhere,
            issued_at: WallTime::from_unix_millis(self.issued_at),
            valid_until: WallTime::from_unix_millis(self.valid_until),
            temp_server: self.temp_server.map(|pc| TempServerPc {
                key: ep_core::PublicKey(pc.key.0),
                projects: pc.projects.into_iter().map(|id| id.0).collect(),
            }),
        })
    }
}

/// Warum ein Ausweis nichts wert ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassError {
    Signature(BadSignature),
    Unreadable,
}

impl fmt::Display for PassError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Signature(_) => f.write_str("Der Ausweis stammt nicht vom Hauptserver"),
            Self::Unreadable => f.write_str("Der Ausweis ist nicht lesbar"),
        }
    }
}

impl Error for PassError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Signature(error) => Some(error),
            Self::Unreadable => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use ep_core::{Account, InitialSetup, Person, ProjectAccesses};

    use super::*;

    const ALEX: Id = Id::from_u128(7);

    fn key(number: u8) -> SecretKey {
        SecretKey::from_bytes(&[number; 32])
    }

    fn pass(temp_server: Option<TempServerPc>) -> DevicePass {
        let account = Account::new(ALEX, Permission::ALL.into_iter().collect());
        let person = Person::from_local_login(account, &InitialSetup::open());
        let name = AccountName::new("Alex „Lichtpult“").unwrap();
        let now = WallTime::from_unix_millis(5);
        DevicePass::issue(
            key(2).public().into(),
            person,
            &ProjectAccesses::default(),
            name,
            temp_server,
            now,
        )
    }

    fn pc() -> TempServerPc {
        TempServerPc {
            key: key(3).public().into(),
            projects: [Id::from_u128(10), Id::from_u128(11)].into(),
        }
    }

    #[test]
    fn pass_survives_the_transfer() {
        for temp_server in [None, Some(pc())] {
            let pass = pass(temp_server);
            let signed = SignedPass::sign(&pass, &key(1));
            let read: SignedPass = serde_json::from_str(&to_json(&signed)).unwrap();
            assert_eq!(read, signed);
            assert_eq!(read.open(key(1).public()), Ok(pass));
        }
    }

    #[test]
    fn any_listed_server_may_sign() {
        let pass = pass(Some(pc()));
        let signed = SignedPass::sign(&pass, &key(4));
        let open = |servers: &[u8]| {
            let servers: Vec<_> = servers.iter().map(|n| key(*n).public()).collect();
            signed.open_from(&servers)
        };
        assert_eq!(open(&[4, 1]), Ok(pass.clone()));
        assert_eq!(open(&[1, 4]), Ok(pass));
        for servers in [&[][..], &[1], &[1, 9]] {
            assert_eq!(open(servers), Err(PassError::Signature(BadSignature)));
        }
    }

    #[test]
    fn changed_or_foreign_pass_is_refused() {
        let signed = SignedPass::sign(&pass(Some(pc())), &key(1));
        let refused = Err(PassError::Signature(BadSignature));
        assert_eq!(signed.open(key(9).public()), refused);

        let changes = [
            ("\"is_admin\":false", "\"is_admin\":true"),
            ("\"issued_at\":5", "\"issued_at\":6"),
            // Gleicher Inhalt, anders geschrieben.
            ("\"issued_at\":5", "\"issued_at\": 5"),
        ];
        for (from, to) in changes {
            let mut changed = signed.clone();
            changed.content = signed.content.replace(from, to);
            assert_ne!(changed, signed);
            assert_eq!(changed.open(key(1).public()), refused);
        }
    }

    #[test]
    fn additions_of_a_newer_server_are_ignored() {
        let pass = pass(None);
        let mut content: serde_json::Value =
            serde_json::from_str(&SignedPass::sign(&pass, &key(1)).content).unwrap();
        content["new"] = true.into();
        content["permissions"]
            .as_array_mut()
            .unwrap()
            .push("fly".into());
        let content = content.to_string();
        let signed = SignedPass {
            signature: key(1).sign(&pass_bytes(&content)),
            content,
        };
        assert_eq!(signed.open(key(1).public()), Ok(pass));
    }

    #[test]
    fn signed_nonsense_is_unreadable() {
        for content in ["", "{}", "null"] {
            let signed = SignedPass {
                content: content.to_owned(),
                signature: key(1).sign(&pass_bytes(content)),
            };
            assert_eq!(signed.open(key(1).public()), Err(PassError::Unreadable));
        }
    }

    #[test]
    fn request_counts_only_for_its_key_server_and_account() {
        let (server, device) = (key(1).public(), key(2).public());
        let request = PassRequest::new(&key(2), server, ALEX);
        assert_eq!(request.verify(server, ALEX), Ok(device));
        assert_eq!(request.verify(key(9).public(), ALEX), Err(BadSignature));
        let other = Id::from_u128(8);
        assert_eq!(request.verify(server, other), Err(BadSignature));

        // Fremder öffentlicher Schlüssel, eigene Unterschrift.
        let mut stolen = request;
        stolen.device = Hex(key(3).public().to_bytes());
        assert_eq!(stolen.verify(server, ALEX), Err(BadSignature));
        stolen.device = Hex([2; 32]);
        assert_eq!(stolen.verify(server, ALEX), Err(BadSignature));
    }

    /// Gespeicherte Ausweise müssen nach einem Update weiter gelten.
    #[test]
    fn form_of_the_pass_does_not_change() {
        let mut pass = pass(Some(TempServerPc {
            key: ep_core::PublicKey([0xab; 32]),
            projects: [Id::from_u128(10)].into(),
        }));
        pass.device = ep_core::PublicKey([1; 32]);
        pass.permissions = [Permission::EditWiki].into_iter().collect();
        pass.in_projects.clear();
        pass.downloads_everywhere = false;
        let without_card = |pass: &DevicePass| to_json(&PassText::from(pass));
        assert_eq!(
            without_card(&pass),
            format!(
                "{{\"device\":\"{}\",\"account\":\"{ALEX}\",\"name\":\"Alex „Lichtpult“\",\
                 \"is_admin\":false,\"permissions\":[\"edit_wiki\"],\"issued_at\":5,\
                 \"valid_until\":1209600005,\"temp_server\":{{\"key\":\"{}\",\
                 \"projects\":[\"{}\"]}}}}",
                "01".repeat(32),
                "ab".repeat(32),
                Id::from_u128(10),
            )
        );
        let read = [Permission::ReadProjects].into_iter().collect();
        pass.in_projects = [(Id::from_u128(10), read)].into();
        let in_projects = format!(
            ",\"in_projects\":{{\"{}\":[\"read_projects\"]}},",
            Id::from_u128(10)
        );
        pass.downloads_everywhere = true;
        let content = without_card(&pass);
        assert!(content.contains(&in_projects), "{content}");
        assert!(
            content.contains("},\"downloads_everywhere\":true,"),
            "{content}"
        );
        // Ein Ausweis von einem Server, der noch keine Karten kennt, gilt weiter.
        let old = SignedPass {
            signature: key(1).sign(&pass_bytes(&content)),
            content,
        };
        assert_eq!(old.open(key(1).public()), Ok(pass));
        assert_eq!(old.card(), None);
    }

    #[test]
    fn card_proves_the_server_and_tells_nothing_else() {
        let pass = pass(Some(pc()));
        let card = SignedPass::sign(&pass, &key(1)).card().unwrap();
        let text = card.to_json();
        assert_eq!(DeviceCard::from_json(text.as_bytes()).unwrap(), card);
        for secret in ["Alex", &ALEX.to_string(), "project", "admin"] {
            assert!(!text.contains(secret), "{text}");
        }

        let (device, servers) = (key(2).public(), [key(4).public(), key(1).public()]);
        let last = WallTime::from_unix_millis(pass.valid_until.as_unix_millis() - 1);
        assert!(card.is_genuine(device, &servers, last));
        assert!(!card.is_genuine(device, &servers, pass.valid_until));
        assert!(!card.is_genuine(key(3).public(), &servers, last));
        assert!(!card.is_genuine(device, &servers[..1], last));
        let longer = DeviceCard {
            valid_until: card.valid_until + 1,
            ..card.clone()
        };
        assert!(!longer.is_genuine(device, &servers, last));
        // Auch mit einem eigenen Hauptserver wird daraus keine fremde Karte.
        let own = SignedPass::sign(&pass, &key(9)).card().unwrap();
        assert!(!own.is_genuine(device, &servers, last));
    }
}
