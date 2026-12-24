//! Dateien über den temporären Server: Womit der Hauptserver Geräten sagt, welche sie
//! dort bekommen, und dem PC, welche er bereithält. Den Ablauf beschreibt
//! `docs/TEMPORAERER-SERVER.md`.

use std::{collections::BTreeMap, error::Error, fmt, time::Duration};

use ep_core::{FileContent, Id, LanAccess, Signature, WallTime};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{
    BadSignature, PublicKey, SecretKey,
    device_pass::signature_text,
    encoding::{Encoder, Purpose},
    hex::{Hex, IdText},
    message::to_json,
};

/// So viele Einträge und Inhalte stehen höchstens in einem Teil. Als Text bleibt er
/// damit unter 1 MiB.
const PER_PART: usize = 10_000;

/// Damit beweist ein Gerät dem Hauptserver seinen Schlüssel, bevor es etwas über Dateien
/// für den temporären Server erfährt.
///
/// Wer ihn mitliest, kann ohne Anmeldung nichts damit anfangen.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceProof {
    device: Hex<[u8; 32]>,
    #[serde(with = "signature_text")]
    signature: Signature,
}

impl DeviceProof {
    /// `server` ist der Hauptserver, dem das Gerät vertraut.
    pub fn new(device: &SecretKey, server: PublicKey, account: Id) -> Self {
        Self {
            device: Hex(device.public().to_bytes()),
            signature: device.sign(&proof_bytes(server, account)),
        }
    }

    pub fn verify(&self, server: PublicKey, account: Id) -> Result<PublicKey, BadSignature> {
        let device = PublicKey::from_bytes(&self.device.0).ok_or(BadSignature)?;
        device.verify(&proof_bytes(server, account), &self.signature)?;
        Ok(device)
    }

    /// Wer es zu sein behauptet, siehe [`Self::verify`].
    pub fn device(&self) -> Option<PublicKey> {
        PublicKey::from_bytes(&self.device.0)
    }

    /// Dasselbe für eine Adresse, hinter dem Fragezeichen.
    pub fn to_query(&self) -> String {
        let device = self.device.to_text();
        let signature = Hex::from(&self.signature).to_text();
        format!("device={device}&signature={signature}")
    }
}

fn proof_bytes(server: PublicKey, account: Id) -> Vec<u8> {
    Encoder::new(Purpose::LanFilesProof)
        .bytes(&server.to_bytes())
        .id(account)
        .finish()
}

/// Damit fragt eine App nach ihren Dateilisten.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileListRequest {
    pub proof: DeviceProof,
    /// Die Listen, die sie schon hat.
    #[serde(default)]
    pub known: Vec<KnownFileList>,
}

/// Welche Liste ein Gerät für ein Projekt hat. Gelogen schadet nur ihm selbst.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownFileList {
    project: IdText,
    digest: Hex<[u8; 32]>,
    issued_at: u64,
}

impl KnownFileList {
    pub const fn project(&self) -> Id {
        self.project.0
    }

    /// Millisekunden seit 1970 nach der Uhr des Hauptservers.
    pub const fn issued_at(&self) -> u64 {
        self.issued_at
    }
}

/// Was der Hauptserver zu einem Projekt antwortet. Fehlt eins, bekommt die Person daraus
/// keine Dateien, und das Gerät löscht seine Liste dazu.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectFileList {
    project: IdText,
    /// Fehlt, wenn die bekannte weiter passt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list: Option<NewFileList>,
}

impl ProjectFileList {
    pub const fn new(project: Id, list: Option<NewFileList>) -> Self {
        Self {
            project: IdText(project),
            list,
        }
    }

    pub const fn project(&self) -> Id {
        self.project.0
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewFileList {
    /// Womit das Gerät sagt, dass es diese Liste schon hat.
    pub known: KnownFileList,
    /// Der Zugriff für den PC, in unterschriebenen Teilen.
    pub access: Vec<SignedLanAccess>,
    /// Bleiben auf dem Gerät, auch der PC bekommt sie nie.
    pub keys: Vec<ContentKey>,
}

/// Womit sich ein Inhalt vom PC öffnen lässt.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "ContentKeyText", into = "ContentKeyText")]
pub struct ContentKey {
    /// Unter dieser Kennung liegt er auf dem PC.
    pub id: Id,
    pub content: FileContent,
    pub key: [u8; 32],
    /// Darf die Person ihn nur ansehen und nicht herunterladen?
    pub show_only: bool,
}

impl fmt::Debug for ContentKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ContentKey")
            .field("id", &self.id)
            .field("content", &self.content)
            .field("show_only", &self.show_only)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
struct ContentKeyText {
    id: IdText,
    hash: Hex<[u8; 32]>,
    size: u64,
    key: Hex<[u8; 32]>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    show_only: bool,
}

impl From<ContentKey> for ContentKeyText {
    fn from(key: ContentKey) -> Self {
        Self {
            id: IdText(key.id),
            hash: Hex(key.content.hash),
            size: key.content.size,
            key: Hex(key.key),
            show_only: key.show_only,
        }
    }
}

impl From<ContentKeyText> for ContentKey {
    fn from(text: ContentKeyText) -> Self {
        Self {
            id: text.id.0,
            content: FileContent {
                hash: text.hash.0,
                size: text.size,
            },
            key: text.key.0,
            show_only: text.show_only,
        }
    }
}

impl NewFileList {
    /// So alt muss eine Liste sein, damit sich eine neue mit gleichem Inhalt lohnt.
    const RENEW_AFTER: Duration = Duration::from_secs(60 * 60);

    /// Stellt eine neue Liste aus. `None`, wenn das Gerät mit `known` schon eine hat, die
    /// noch passt.
    ///
    /// Was es laden darf, steht nur in `keys`, denn beides gehört immer zusammen:
    /// `access.contents` wird daraus gefüllt.
    pub fn issue(
        mut access: LanAccess,
        mut keys: Vec<ContentKey>,
        server: &SecretKey,
        known: Option<&KnownFileList>,
    ) -> Option<Self> {
        // Sonst hätte dieselbe Liste verschiedene Prüfsummen.
        keys.sort_unstable_by_key(|key| key.id);
        access.contents = keys.iter().map(|key| key.id).collect();
        let issued_at = access.issued_at.as_unix_millis();
        let digest = digest(&access, &keys);
        let is_current = known.is_some_and(|known| {
            let age = issued_at.abs_diff(known.issued_at);
            known.digest.0 == digest && u128::from(age) < Self::RENEW_AFTER.as_millis()
        });
        if is_current {
            return None;
        }
        Some(Self {
            known: KnownFileList {
                project: IdText(access.project),
                digest: Hex(digest),
                issued_at,
            },
            access: SignedLanAccess::sign(&access, digest, server),
            keys,
        })
    }
}

impl NewFileList {
    /// Was die Person auf diesem Gerät sieht. Die Liste kam vom Hauptserver, deshalb prüft
    /// das hier keine Unterschrift. `None`, wenn sie beschädigt ist.
    pub fn own_access(&self) -> Option<LanAccess> {
        SignedLanAccess::join(&self.access, SignedLanAccess::read).ok()
    }
}

/// Ändert sich mit allem, was das Gerät sehen oder laden darf.
fn digest(access: &LanAccess, keys: &[ContentKey]) -> [u8; 32] {
    let entries: Vec<_> = access.entries.iter().map(entry_text).collect();
    let contents: Vec<_> = keys
        .iter()
        .map(|key| (IdText(key.id), key.show_only))
        .collect();
    Sha256::digest(to_json(&(access.sees_all, entries, contents))).into()
}

type EntryText = (IdText, Option<IdText>);

fn entry_text((entry, parent): (&Id, &Option<Id>)) -> EntryText {
    (IdText(*entry), parent.map(IdText))
}

/// Ein Teil des Zugriffs, wie ihn das Gerät dem PC zeigt. Unterschrieben ist genau der
/// Text, wie beim [`SignedPass`](crate::SignedPass).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedLanAccess {
    pub content: String,
    #[serde(with = "signature_text")]
    pub signature: Signature,
}

#[derive(Serialize, Deserialize)]
struct PartText {
    #[serde(flatten)]
    issue: Issue,
    /// Der wievielte Teil, ab 0.
    number: usize,
    entries: Vec<EntryText>,
    contents: Vec<IdText>,
}

/// Was in allen Teilen derselben Ausstellung gleich ist.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Issue {
    device: Hex<[u8; 32]>,
    project: IdText,
    issued_at: u64,
    valid_until: u64,
    digest: Hex<[u8; 32]>,
    sees_all: bool,
    /// So viele Teile gibt es.
    count: usize,
}

impl SignedLanAccess {
    fn sign(access: &LanAccess, digest: [u8; 32], server: &SecretKey) -> Vec<Self> {
        let entries: Vec<_> = access.entries.iter().map(entry_text).collect();
        let contents: Vec<_> = access.contents.iter().copied().map(IdText).collect();
        let with_entries = entries
            .chunks(PER_PART)
            .map(|part| (part.to_vec(), Vec::new()));
        let with_contents = contents
            .chunks(PER_PART)
            .map(|part| (Vec::new(), part.to_vec()));
        let mut parts: Vec<_> = with_entries.chain(with_contents).collect();
        if entries.len() + contents.len() <= PER_PART {
            // Das meiste passt in einen Teil. Auch eine leere Liste hat einen.
            parts = vec![(entries, contents)];
        }
        let issue = Issue {
            device: Hex(access.device.0),
            project: IdText(access.project),
            issued_at: access.issued_at.as_unix_millis(),
            valid_until: access.valid_until.as_unix_millis(),
            digest: Hex(digest),
            sees_all: access.sees_all,
            count: parts.len(),
        };
        let sign = |(number, (entries, contents))| {
            let content = to_json(&PartText {
                issue: issue.clone(),
                number,
                entries,
                contents,
            });
            Self {
                signature: server.sign(&part_bytes(&content)),
                content,
            }
        };
        parts.into_iter().enumerate().map(sign).collect()
    }

    /// Setzt alle Teile zusammen, egal in welcher Reihenfolge. Einer der `servers` muss
    /// jeden unterschrieben haben.
    ///
    /// Ob der Zugriff zu einem Gerät gehört und noch gilt, sagt [`LanAccess::allows`].
    pub fn open_all(parts: &[Self], servers: &[PublicKey]) -> Result<LanAccess, LanAccessError> {
        Self::join(parts, |part| part.open(servers))
    }

    fn join(
        parts: &[Self],
        open: impl Fn(&Self) -> Result<PartText, LanAccessError>,
    ) -> Result<LanAccess, LanAccessError> {
        let mut common: Option<Issue> = None;
        let mut found = BTreeMap::new();
        for part in parts {
            let part = open(part)?;
            if *common.get_or_insert_with(|| part.issue.clone()) != part.issue {
                return Err(LanAccessError::Incomplete);
            }
            found.insert(part.number, (part.entries, part.contents));
        }
        let issue = common.ok_or(LanAccessError::Incomplete)?;
        if !found.keys().copied().eq(0..issue.count) {
            return Err(LanAccessError::Incomplete);
        }
        let mut access = LanAccess {
            device: ep_core::PublicKey(issue.device.0),
            project: issue.project.0,
            issued_at: WallTime::from_unix_millis(issue.issued_at),
            valid_until: WallTime::from_unix_millis(issue.valid_until),
            sees_all: issue.sees_all,
            entries: BTreeMap::new(),
            contents: found
                .values()
                .flat_map(|(_, contents)| contents)
                .map(|id| id.0)
                .collect(),
        };
        for (entry, parent) in found.into_values().flat_map(|(entries, _)| entries) {
            access
                .entries
                .insert(entry.0, parent.map(|parent| parent.0));
        }
        Ok(access)
    }

    fn open(&self, servers: &[PublicKey]) -> Result<PartText, LanAccessError> {
        let bytes = part_bytes(&self.content);
        let is_genuine = servers
            .iter()
            .any(|server| server.verify(&bytes, &self.signature).is_ok());
        if !is_genuine {
            return Err(LanAccessError::Signature);
        }
        self.read()
    }

    fn read(&self) -> Result<PartText, LanAccessError> {
        serde_json::from_str(&self.content).map_err(|_| LanAccessError::Unreadable)
    }
}

fn part_bytes(content: &str) -> Vec<u8> {
    Encoder::new(Purpose::LanAccess)
        .bytes(content.as_bytes())
        .finish()
}

/// Warum ein Zugriff nichts wert ist.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LanAccessError {
    Signature,
    Unreadable,
    /// Teile fehlen oder stammen aus verschiedenen Ausstellungen.
    Incomplete,
}

impl fmt::Display for LanAccessError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Signature => "Die Dateiliste stammt nicht vom Hauptserver",
            Self::Unreadable => "Die Dateiliste ist nicht lesbar",
            Self::Incomplete => "Die Dateiliste ist nicht vollständig",
        })
    }
}

impl Error for LanAccessError {}

/// Damit fragt der PC, welche Inhalte er bereithalten soll.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockRequest {
    pub proof: DeviceProof,
    /// Der Stand seiner Liste, siehe [`Stock::revision`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<Revision>,
    /// Was er schon hat. Fehlt, solange er die Liste noch nicht kennt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<StockReport>,
}

/// Was der PC bereithält und was ihm fehlt, für die Anzeige beim Admin.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StockReport {
    pub files: u64,
    pub size: u64,
    pub missing_files: u64,
    pub missing_size: u64,
    /// Fehlt etwas, weil der Platz nicht reicht?
    pub is_disk_full: bool,
}

/// Kennzeichnet eine Liste mit genau diesen Inhalten.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Revision(#[serde(with = "revision_text")] [u8; 32]);

mod revision_text {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    use crate::hex::Hex;

    pub fn serialize<S: Serializer>(value: &[u8; 32], serializer: S) -> Result<S::Ok, S::Error> {
        Hex(*value).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(source: D) -> Result<[u8; 32], D::Error> {
        Hex::deserialize(source).map(|bytes| bytes.0)
    }
}

/// Alle Inhalte, die der PC bereithalten soll. Mehr erfährt er darüber nicht.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stock {
    pub revision: Revision,
    /// Die kleinsten zuerst.
    pub contents: Vec<StockedContent>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StockedContent {
    id: IdText,
    /// Verschlüsselt, also etwas größer als die Datei selbst.
    pub size: u64,
}

impl StockedContent {
    pub const fn new(id: Id, size: u64) -> Self {
        Self {
            id: IdText(id),
            size,
        }
    }

    pub const fn id(&self) -> Id {
        self.id.0
    }
}

impl Stock {
    pub fn new(mut contents: Vec<StockedContent>) -> Self {
        contents.sort_unstable_by_key(|content| (content.size, content.id));
        Self {
            revision: Revision(Sha256::digest(to_json(&contents)).into()),
            contents,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIM: Id = Id::from_u128(0x10);
    const ALEX: Id = Id::from_u128(0x20);
    const PROJECT: Id = Id::from_u128(1);
    const HOUR: u64 = 60 * 60 * 1000;

    fn secret(number: u8) -> SecretKey {
        SecretKey::from_bytes(&[number; 32])
    }

    fn at(millis: u64) -> WallTime {
        WallTime::from_unix_millis(millis)
    }

    fn key(number: u128, show_only: bool) -> ContentKey {
        ContentKey {
            id: Id::from_u128(number),
            content: FileContent {
                hash: [3; 32],
                size: 5,
            },
            key: [7; 32],
            show_only,
        }
    }

    /// Mit so vielen Einträgen im Ordner 1000.
    fn access(entries: u128, issued_at: u64) -> LanAccess {
        LanAccess {
            device: secret(2).public().into(),
            project: PROJECT,
            issued_at: at(issued_at),
            valid_until: LanAccess::end(at(issued_at)),
            sees_all: false,
            entries: (0..entries)
                .map(|number| (Id::from_u128(2000 + number), Some(Id::from_u128(1000))))
                .collect(),
            contents: [].into(),
        }
    }

    fn issue(access: LanAccess, keys: &[ContentKey]) -> NewFileList {
        NewFileList::issue(access, keys.to_vec(), &secret(1), None).unwrap()
    }

    #[test]
    fn proof_binds_device_server_and_account() {
        let server = secret(1).public();
        let proof = DeviceProof::new(&secret(2), server, ALEX);
        assert_eq!(proof.verify(server, ALEX), Ok(secret(2).public()));
        assert_eq!(proof.verify(secret(9).public(), ALEX), Err(BadSignature));
        assert_eq!(proof.verify(server, KIM), Err(BadSignature));
        let stolen = DeviceProof {
            device: Hex(secret(3).public().to_bytes()),
            ..proof
        };
        assert_eq!(stolen.verify(server, ALEX), Err(BadSignature));
    }

    #[test]
    fn list_survives_the_way_and_only_real_servers_count() {
        let list = issue(access(2, 1_000), &[key(9, true), key(8, false)]);
        let text = to_json(&ProjectFileList::new(PROJECT, Some(list.clone())));
        let read: ProjectFileList = serde_json::from_str(&text).unwrap();
        assert_eq!(read, ProjectFileList::new(PROJECT, Some(list.clone())));
        assert_eq!(list.keys, [key(8, false), key(9, true)]);
        assert_eq!(list.known.project(), PROJECT);

        let servers = [secret(8).public(), secret(1).public()];
        let expected = LanAccess {
            contents: [8, 9].map(Id::from_u128).into(),
            ..access(2, 1_000)
        };
        let opened = SignedLanAccess::open_all(&list.access, &servers);
        assert_eq!(opened, Ok(expected));
        let foreign = SignedLanAccess::open_all(&list.access, &[secret(8).public()]);
        assert_eq!(foreign, Err(LanAccessError::Signature));
        let [part] = &list.access[..] else {
            panic!("{} Teile", list.access.len())
        };
        let changed = SignedLanAccess {
            content: part.content.replace("false", "true"),
            ..part.clone()
        };
        assert_ne!(&changed, part);
        let changed = SignedLanAccess::open_all(&[changed], &servers);
        assert_eq!(changed, Err(LanAccessError::Signature));
    }

    #[test]
    fn neither_the_pc_nor_a_log_sees_keys() {
        let list = issue(access(1, 0), &[key(8, false)]);
        let secret = "07".repeat(32);
        assert!(to_json(&list.keys).contains(&secret));
        assert!(!to_json(&list.access).contains(&secret));
        // Auch keine Prüfsumme, mit der sich eine bekannte Datei erkennen ließe.
        assert!(!to_json(&list.access).contains(&"03".repeat(32)));
        assert!(!format!("{list:?}").contains("7, 7, 7"));
    }

    #[test]
    fn long_list_counts_only_when_every_part_is_there() {
        let servers = [secret(1).public()];
        let open = |parts: &[SignedLanAccess]| SignedLanAccess::open_all(parts, &servers);
        let keys: Vec<_> = (0..5).map(|number| key(number, false)).collect();
        let long = issue(access(20_001, 0), &keys);
        assert_eq!(long.access.len(), 4);
        for part in &long.access {
            assert!(part.content.len() < 1024 * 1024);
        }
        let mut mixed: Vec<_> = long.access.iter().cloned().rev().collect();
        let opened = open(&mixed).unwrap();
        assert_eq!((opened.entries.len(), opened.contents.len()), (20_001, 5));

        for missing in 0..4 {
            let mut parts = long.access.clone();
            parts.remove(missing);
            assert_eq!(open(&parts), Err(LanAccessError::Incomplete));
        }
        // Aus einer anderen Ausstellung, sonst aber gleich.
        mixed[0] = issue(access(20_001, 1), &keys).access.pop().unwrap();
        assert_eq!(open(&mixed), Err(LanAccessError::Incomplete));
        assert_eq!(open(&[]), Err(LanAccessError::Incomplete));

        let empty = issue(access(0, 0), &[]);
        assert_eq!(open(&empty.access), Ok(access(0, 0)));
    }

    #[test]
    fn same_list_is_only_sent_again_after_an_hour() {
        let keys = [key(8, false), key(9, false)];
        let known = issue(access(2, 0), &keys).known;
        let again = |access, keys: &[ContentKey]| {
            NewFileList::issue(access, keys.to_vec(), &secret(1), Some(&known)).is_some()
        };
        let reversed = [key(9, false), key(8, false)];
        assert!(!again(access(2, HOUR - 1), &reversed));
        assert!(again(access(2, HOUR), &keys));
        assert!(again(access(3, 1), &keys));
        assert!(again(access(2, 1), &keys[..1]));
        // Das Recht zum Herunterladen ist weg.
        assert!(again(access(2, 1), &[key(8, false), key(9, true)]));
        let mut sees_all = access(2, 1);
        sees_all.sees_all = true;
        assert!(again(sees_all, &keys));
        let mut moved = access(2, 1);
        moved.entries.insert(Id::from_u128(2000), None);
        assert!(again(moved, &keys));
    }

    #[test]
    fn stock_starts_with_the_smallest_and_has_one_revision() {
        let content = |id, size| StockedContent::new(Id::from_u128(id), size);
        let stock = Stock::new(vec![content(1, 30), content(3, 20), content(2, 20)]);
        let order: Vec<_> = stock
            .contents
            .iter()
            .map(|one| one.id().as_u128())
            .collect();
        assert_eq!(order, [2, 3, 1]);
        let same = Stock::new(vec![content(2, 20), content(1, 30), content(3, 20)]);
        assert_eq!(same, stock);
        let other = Stock::new(vec![content(2, 20), content(1, 31), content(3, 20)]);
        assert_ne!(other.revision, stock.revision);
        let text = to_json(&stock);
        assert_eq!(serde_json::from_str::<Stock>(&text).unwrap(), stock);
    }
}
