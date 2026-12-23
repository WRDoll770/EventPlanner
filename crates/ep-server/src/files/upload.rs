//! Hochladen in Teilen. Den Ablauf beschreibt `docs/server.md`.
//!
//! Hier kommt nur der Inhalt an. Zu einer Datei wird er erst durch eine Änderung
//! im Verlauf, und die nimmt der Server nur von der Person an, die ihn
//! hochgeladen hat oder schon sehen darf.

use std::{
    collections::HashMap,
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

use axum::{
    Json,
    body::Bytes,
    extract::{
        DefaultBodyLimit, Query, State, rejection::BytesRejection, rejection::QueryRejection,
    },
    handler::Handler,
    http::{Method, StatusCode},
    response::IntoResponse,
};
use ep_core::{FileContent, Id, Object, Permission, Person};
use ep_store::{ContentHash, FileStoreError, Upload};
use serde::{Deserialize, Deserializer, Serialize, de::Error as _};
use tokio::{sync::watch, time::timeout};
use tracing::error;

use super::blocking;
use crate::{
    auth::{Body, SignedIn, now},
    error::ApiError,
    server::{AppState, Endpoint},
};

const UPLOAD: &str = "/api/files/upload";

/// So groß darf ein Teil höchstens sein.
///
/// Dienste wie Cloudflare lassen höchstens 100 MB je Anfrage durch, und nginx
/// ohne eigene Einstellung nur 1 MB. Kleinere Teile sind immer erlaubt.
pub const MAX_PART: usize = 8 * 1024 * 1024;

/// So lange wartet eine Anfrage auf die Prüfung des ganzen Inhalts. Große Dateien
/// brauchen länger, und ein Proxy bräche die Anfrage irgendwann ab.
const CHECK_TIMEOUT: Duration = Duration::from_secs(20);

pub fn endpoints() -> [Endpoint; 2] {
    let receive = receive.layer(DefaultBodyLimit::max(MAX_PART));
    [
        Endpoint::new(Method::POST, UPLOAD, begin),
        Endpoint::new(Method::PUT, UPLOAD, receive),
    ]
}

/// Was die App als Nächstes tun muss.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum Progress {
    /// Den nächsten Teil senden, ab Byte `received`.
    Receiving { received: u64, max_part: usize },
    /// Alles ist da. Bald noch einmal fragen, ob die Prüfsumme stimmt.
    Checking,
    /// Der Inhalt ist gespeichert und lässt sich für eine Datei verwenden.
    Complete,
}

/// Wie die Prüfung des ganzen Inhalts ausging.
#[derive(Clone, Copy, Debug)]
enum Outcome {
    Complete,
    Damaged,
    /// Die Ursache steht im Protokoll.
    Failed,
}

type Checking = watch::Receiver<Option<Outcome>>;

/// Inhalte, die gerade geprüft werden. Jedes Konto lädt für sich hoch, deshalb
/// setzt niemand die Übertragung eines anderen fort.
#[derive(Default)]
pub struct Uploads {
    checking: Mutex<HashMap<(Id, FileContent), Checking>>,
}

impl Uploads {
    fn checking(&self) -> MutexGuard<'_, HashMap<(Id, FileContent), Checking>> {
        self.checking.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BeginRequest {
    #[serde(deserialize_with = "read_hash")]
    hash: ContentHash,
    size: u64,
}

/// Beginnt das Hochladen oder sagt, wo es weitergeht.
async fn begin(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    Body(BeginRequest { hash, size }): Body<BeginRequest>,
) -> Result<Json<Progress>, ApiError> {
    check_permission(&state, person).await?;
    let transfer = Transfer::new(state, person, hash, size);
    // Zuerst, denn eine Prüfung endet erst, wenn der Inhalt als hochgeladen gilt.
    if let Some(checking) = transfer.find_check() {
        return wait(checking).await;
    }
    if transfer.is_stored().await? {
        return Ok(Json(Progress::Complete));
    }
    let files = transfer.state.copier.files.clone();
    let account = transfer.account();
    let upload = blocking(move || files.upload(account, hash, size)).await?;
    transfer.go_on(upload).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PartQuery {
    #[serde(deserialize_with = "read_hash")]
    hash: ContentHash,
    size: u64,
    /// Ab diesem Byte.
    offset: u64,
    /// Prüfsumme dieses Teils.
    #[serde(deserialize_with = "read_hash")]
    checksum: ContentHash,
}

/// Nimmt den nächsten Teil an.
async fn receive(
    State(state): State<AppState>,
    SignedIn { person, .. }: SignedIn,
    query: Result<Query<PartQuery>, QueryRejection>,
    part: Result<Bytes, BytesRejection>,
) -> Result<Json<Progress>, ApiError> {
    check_permission(&state, person).await?;
    let Query(query) = query.map_err(|_| ApiError::BadQuery)?;
    let PartQuery {
        hash,
        size,
        offset,
        checksum,
    } = query;
    let part = part.map_err(|rejection| match rejection.into_response().status() {
        StatusCode::PAYLOAD_TOO_LARGE => ApiError::PartTooLarge,
        status => ApiError::BadBody(status),
    })?;
    let transfer = Transfer::new(state, person, hash, size);
    let files = transfer.state.copier.files.clone();
    let account = transfer.account();
    let upload = blocking(move || {
        let mut upload = files.upload(account, hash, size)?;
        if upload.received() == 0 && offset > 0 {
            // Meist ist die Datei schon fertig, und nur die Antwort ging
            // verloren. Ein neuer Anfang belegte dafür unnötig Platz.
            upload.discard()?;
            return Err(FileStoreError::WrongOffset { expected: 0 });
        }
        upload.write_part(offset, &part, checksum)?;
        Ok(upload)
    })
    .await?;
    transfer.go_on(upload).await
}

/// Hochladen darf, wer irgendwo Dateien, Nachrichten, Projekte, Plugins oder in
/// die GDTF-Ablage schreiben darf. Ohne diese Prüfung könnte jedes Konto den Speicher
/// füllen. In welches Projekt der Inhalt gehört, steht erst im Eintrag, und den prüft
/// der Abgleich.
async fn check_permission(state: &AppState, person: Person) -> Result<(), ApiError> {
    let accesses = state.store.project_accesses(person.account().id()).await?;
    let writing = [
        Permission::WriteChat,
        Permission::WriteDirect,
        Permission::EditProjects,
        Permission::WriteFiles,
        Permission::WriteGdtf,
        Permission::WritePlugins,
    ];
    if writing.map(|one| accesses.has_anywhere(person, one)) == [false; 6] {
        person.check(Permission::WriteFiles, Object::Upload)?;
    }
    Ok(())
}

/// Ein Inhalt, den ein Konto hochlädt.
struct Transfer {
    state: AppState,
    person: Person,
    content: FileContent,
}

impl Transfer {
    fn new(state: AppState, person: Person, hash: ContentHash, size: u64) -> Self {
        Self {
            state,
            person,
            content: FileContent {
                hash: *hash.as_bytes(),
                size,
            },
        }
    }

    fn account(&self) -> Id {
        self.person.account().id()
    }

    fn find_check(&self) -> Option<Checking> {
        let key = (self.account(), self.content);
        self.state.uploads.checking().get(&key).cloned()
    }

    /// Liegt der Inhalt schon da, und darf die Person ihn verwenden?
    ///
    /// Liegt er da, ohne dass sie es darf, erfährt sie davon nichts und lädt ihn
    /// ganz normal hoch.
    async fn is_stored(&self) -> Result<bool, ApiError> {
        let store = &self.state.store;
        let origin = store.content_origin(self.account(), self.content).await?;
        if !origin.is_open_to(self.person) {
            return Ok(false);
        }
        let files = self.state.copier.files.clone();
        let hash = ContentHash::from_bytes(self.content.hash);
        let Some(_held) = blocking(move || files.find(hash)).await? else {
            return Ok(false);
        };
        // Damit die Frist neu beginnt.
        store
            .remember_upload(self.account(), self.content, now())
            .await?;
        Ok(true)
    }

    async fn go_on(self, upload: Upload) -> Result<Json<Progress>, ApiError> {
        if upload.received() < self.content.size {
            return Ok(Json(Progress::Receiving {
                received: upload.received(),
                max_part: MAX_PART,
            }));
        }
        let (done, checking) = watch::channel(None);
        let key = (self.account(), self.content);
        self.state.uploads.checking().insert(key, checking.clone());
        // Läuft weiter, auch wenn die Person ihre Anfrage abbricht.
        tokio::spawn(async move {
            let outcome = self.finish(upload).await;
            // Erst danach. Sonst sähe es kurz so aus, als fehlte alles.
            self.state.uploads.checking().remove(&key);
            done.send_replace(Some(outcome));
        });
        wait(checking).await
    }

    async fn finish(&self, upload: Upload) -> Outcome {
        // `_stored` schützt den Inhalt vor dem Aufräumen, bis er vermerkt ist.
        let _stored = match blocking(move || upload.finish()).await {
            Ok(stored) => stored,
            Err(ApiError::File(FileStoreError::DamagedFile)) => return Outcome::Damaged,
            // Steht schon im Protokoll.
            Err(_) => return Outcome::Failed,
        };
        let saved = self
            .state
            .store
            .remember_upload(self.account(), self.content, now());
        match saved.await {
            Ok(()) => Outcome::Complete,
            Err(error) => {
                error!(error = &error as &dyn std::error::Error, "Hochladen");
                Outcome::Failed
            }
        }
    }
}

async fn wait(mut checking: Checking) -> Result<Json<Progress>, ApiError> {
    let outcome = match timeout(CHECK_TIMEOUT, checking.wait_for(Option::is_some)).await {
        Err(_) => return Ok(Json(Progress::Checking)),
        Ok(Ok(outcome)) => *outcome,
        // Die Prüfung ist abgestürzt.
        Ok(Err(_)) => None,
    };
    match outcome {
        Some(Outcome::Complete) => Ok(Json(Progress::Complete)),
        Some(Outcome::Damaged) => Err(FileStoreError::DamagedFile.into()),
        Some(Outcome::Failed) | None => Err(ApiError::Internal),
    }
}

pub fn read_hash<'de, D: Deserializer<'de>>(deserializer: D) -> Result<ContentHash, D::Error> {
    String::deserialize(deserializer)?
        .parse()
        .map_err(D::Error::custom)
}
