//! Abgleich über den temporären Server im lokalen Netz, für den PC und für das
//! Gerät.
//!
//! Beide arbeiten mit demselben Speicher wie der Abgleich mit dem Hauptserver. Was
//! von anderen kommt, gilt dort als unbestätigt. Eigenes bleibt im Postausgang, und
//! jedes Gerät schickt es dem Hauptserver später selbst. Fällt der PC aus, geht
//! deshalb nichts verloren.

use std::{
    collections::{BTreeMap, BTreeSet, HashSet},
    convert::Infallible,
    error::Error,
    fmt, io,
    sync::Arc,
    time::Duration,
};

use ep_core::{
    Attachment, Author, Change, ChangeContent, ChangeRejected, ChatMessage, Confirmation,
    DevicePass, Entry, FileContent, History, Id, LanFileChanges, LanPlace, LanViewer,
    LibraryContent, ObjectRef, Place, TempServerPc, WallTime, deleted_messages, is_file_change,
    objects_missing_content,
};
use ep_store::{Foreign, Store, StoreError};
use tokio::{
    io::{AsyncRead, AsyncWrite, split},
    sync::{mpsc, oneshot, watch},
    time::{MissedTickBehavior, interval, timeout},
};

use super::{
    connection::{SEND_TIMEOUT, SILENCE_TIMEOUT},
    direct::{Direct, Outgoing, news_about_given},
};
use crate::{
    BadSignature, EntryDigest, KnownServers, NewFileList, PublicKey, Receipt, SecretKey,
    SignedEntry, Standing, Unreadable, frame,
    lan::{
        BridgeOrder, BridgeReport, EnvelopeId, GuestMessage, PcMessage, Sealed, SealedPart, Taken,
    },
    lan_transfer::Shelf,
    limits,
};

const PING_EVERY: Duration = Duration::from_secs(20);
/// So viele Bestätigungen liest eine Seite höchstens auf einmal.
const LOAD_AT_ONCE: u32 = 100;
/// Das reicht für einige Millionen Dateien in einem Projekt.
const MAX_LIST_PARTS: usize = 256;

/// Was beide Seiten für den Abgleich brauchen.
#[derive(Clone, Debug)]
pub struct Lan {
    pub store: Store,
    /// Der eigene Schlüssel, siehe [`super::device_key`].
    pub key: SecretKey,
    /// Der PC aus dem eigenen Ausweis. Was abgeglichen wird, sagt
    /// [`TempServerPc::place_of`].
    pub pc: TempServerPc,
    /// Fehlt, wenn die andere Seite keine Umschläge kennt.
    pub direct: Option<Direct>,
    /// Fehlt, wenn die andere Seite keine Änderungen an Dateien kennt.
    pub files: Option<LanFiles>,
    /// Kennt die andere Seite GDTF-Ablage und Plugins?
    pub has_libraries: bool,
}

/// Was der Abgleich für Änderungen an Dateien braucht.
#[derive(Clone, Debug)]
pub enum LanFiles {
    /// Am PC. Hier stehen auch die Listen aller Geräte.
    Pc(Arc<Shelf>),
    Guest(GuestFiles),
}

/// Auf dem Gerät.
#[derive(Clone, Debug)]
pub struct GuestFiles {
    /// Die eigenen Dateilisten. Der PC bekommt daraus nur die unterschriebenen Teile.
    pub lists: watch::Receiver<BTreeMap<Id, Arc<NewFileList>>>,
    /// Neue Inhalte, die der PC schon hat. Erst dann bekommt er die Dateien und Nachrichten
    /// dazu.
    pub given: watch::Receiver<BTreeSet<FileContent>>,
}

/// Was das Gerät über den PC weiß.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LanStatus {
    /// Steigt mit jeder neuen Änderung von anderen. Dann muss die App
    /// [`Store::snapshot`] neu laden.
    pub revision: u64,
    /// Antworten des PCs auf eigene Änderungen. Vorläufig, auch die Ablehnungen.
    pub answers: BTreeMap<Id, Taken>,
}

/// Nachrichten zur Brücke, die neben dem Abgleich über dieselbe Verbindung laufen.
///
/// Was sie bewirken, entscheidet der Aufrufer. Verschwindet dessen Seite, läuft der
/// Abgleich weiter.
#[derive(Debug)]
pub struct BridgeTalk<Out, In> {
    pub outgoing: mpsc::Receiver<Out>,
    pub incoming: mpsc::Sender<In>,
}

/// Auf der Seite des PCs.
pub type PcTalk = BridgeTalk<BridgeOrder, BridgeReport>;
/// Auf der Seite des Geräts.
pub type GuestTalk = BridgeTalk<BridgeReport, BridgeOrder>;

impl<Out, In> BridgeTalk<Out, In> {
    /// Für ein Gegenüber, das keine Brücke kennt.
    pub fn none() -> Self {
        Self {
            outgoing: mpsc::channel(1).1,
            incoming: mpsc::channel(1).0,
        }
    }
}

/// Wartet auf eine Nachricht. Gibt es keinen Absender mehr, kommt auch keine.
async fn next<T>(outgoing: &mut mpsc::Receiver<T>) -> T {
    match outgoing.recv().await {
        Some(message) => message,
        None => std::future::pending().await,
    }
}

impl Lan {
    /// Für die Verbindung zu einem PC, der nur zum Hauptserver weiterreicht. Änderungen
    /// laufen dann nicht über ihn, nur noch die Nachrichten zur Brücke.
    pub fn without_projects(mut self) -> Self {
        self.pc.projects.clear();
        self.direct = None;
        self.files = None;
        self
    }

    /// Gleicht am PC mit einem angenommenen Gerät ab, bis die Verbindung endet.
    ///
    /// `pass` ist sein geprüfter Ausweis. `revision` steigt mit jeder neuen
    /// Änderung, die das Gerät mitbringt. `talk` ist nur für Geräte ab Version 2.
    pub async fn serve(
        &self,
        stream: impl AsyncRead + AsyncWrite,
        pass: &DevicePass,
        revision: &watch::Sender<u64>,
        talk: PcTalk,
    ) -> LanEnded {
        let Some(guest) = PublicKey::from_bytes(&pass.device.0) else {
            return LanEnded::BadSignature;
        };
        let (known, guest_known) = oneshot::channel();
        // Der Platz genügt, weil das Gerät unabhängig vom eigenen Senden liest.
        let (answers, waiting) = mpsc::channel(1);
        let (mut reader, mut writer) = split(Box::pin(stream));
        let receiving = async {
            let mut known = Some(known);
            let mut list = Vec::new();
            loop {
                match GuestMessage::from_json(&receive(&mut reader).await?)? {
                    GuestMessage::Known(number) => {
                        let known = known.take().ok_or(LanEnded::Protocol)?;
                        let _ = known.send(number);
                    }
                    GuestMessage::Own(entries) => {
                        let given = self.take(entries, guest, pass, revision).await?;
                        answers.send(given).await.map_err(|_| LanEnded::Lost)?;
                    }
                    GuestMessage::Confirmed(receipts) => {
                        self.take_confirmed(receipts, revision).await?;
                    }
                    GuestMessage::Sealed(messages) => {
                        let given = self.take_sealed(messages, pass).await?;
                        answers.send(given).await.map_err(|_| LanEnded::Lost)?;
                    }
                    GuestMessage::FileList { part, is_last } => {
                        if list.len() >= MAX_LIST_PARTS {
                            return Err(LanEnded::Protocol);
                        }
                        list.push(part);
                        if is_last {
                            let parts = std::mem::take(&mut list);
                            if let Some(LanFiles::Pc(shelf)) = &self.files {
                                shelf.learn(&parts, pass.device);
                            }
                        }
                    }
                    GuestMessage::Received(envelopes) => {
                        self.empty_envelopes(guest.id(), &envelopes).await?;
                    }
                    GuestMessage::Bridge(report) => {
                        let _ = talk.incoming.send(report).await;
                    }
                    GuestMessage::Ping => {}
                }
            }
        };
        let replies = Replies {
            answers: waiting,
            orders: talk.outgoing,
        };
        let sending = self.relay(&mut writer, guest.id(), pass, guest_known, replies);
        end_of(receiving, sending).await
    }

    /// Gleicht auf dem Gerät mit dem PC ab, bis die Verbindung endet.
    ///
    /// `account` ist das eigene Konto.
    pub async fn follow(
        &self,
        stream: impl AsyncRead + AsyncWrite,
        account: Id,
        status: &watch::Sender<LanStatus>,
        talk: GuestTalk,
    ) -> LanEnded {
        let (known, pc_known) = oneshot::channel();
        // Ohne Grenze, denn das Lesen darf hier nie auf das Senden warten.
        let (received, waiting) = mpsc::unbounded_channel();
        let (mut reader, mut writer) = split(Box::pin(stream));
        let receiving = async {
            let mut known = Some(known);
            loop {
                match PcMessage::from_json(&receive(&mut reader).await?)? {
                    PcMessage::Known(number) => {
                        let known = known.take().ok_or(LanEnded::Protocol)?;
                        let _ = known.send(number);
                    }
                    PcMessage::Changes(entries) => {
                        if self.save_shared(entries, true).await? {
                            status.send_modify(|status| status.revision += 1);
                        }
                    }
                    PcMessage::Answers(answers) => {
                        status.send_modify(|status| status.answers.extend(answers));
                    }
                    PcMessage::Envelopes(envelopes) => {
                        let opened = self.open(envelopes).await?;
                        if opened.has_new {
                            status.send_modify(|status| status.revision += 1);
                        }
                        let _ = received.send(opened.done);
                    }
                    PcMessage::Bridge(order) => {
                        let _ = talk.incoming.send(order).await;
                    }
                    PcMessage::Ping => {}
                }
            }
        };
        let sending = self.push(&mut writer, account, pc_known, waiting, talk.outgoing);
        end_of(receiving, sending).await
    }

    /// Prüft und speichert Änderungen, die auf dem Gerät `guest` entstanden sind.
    async fn take(
        &self,
        entries: Vec<SignedEntry>,
        guest: PublicKey,
        pass: &DevicePass,
        revision: &watch::Sender<u64>,
    ) -> Result<Vec<(Id, Taken)>, LanEnded> {
        let mut changes = Vec::with_capacity(entries.len());
        for signed in entries {
            signed.verify(guest)?;
            if signed.json_size() > limits::ENTRY {
                return Err(LanEnded::Protocol);
            }
            let change = into_change(signed).ok_or(LanEnded::Protocol)?;
            if change.content.timestamp.device() != guest.id() {
                return Err(LanEnded::Protocol);
            }
            changes.push(change);
        }
        let mut known = self.known_about(changes.iter().map(|c| &c.content)).await?;
        if matches!(&self.files, Some(LanFiles::Pc(_))) {
            let outbox = self.store.outbox().await?;
            // Was eine neue Datei ausmacht, steht in mehreren Änderungen. Ob das Gerät sie
            // sieht, zeigt sich erst an allen zusammen.
            let writable = changes.iter().filter(|change| {
                let place = self.place_of(&change.content, &known);
                pass.check_change(&change.content, place, &known.messages)
                    .is_ok()
            });
            let all = outbox.iter().chain(writable).map(|change| &change.content);
            known.file_changes = self.file_changes(all, &known);
        }
        let mut answers = BTreeMap::new();
        let mut accepted = Vec::new();
        for change in changes {
            let content = &change.content;
            let place = self.place_of(content, &known);
            let checked = pass.check_change(content, place, &known.messages);
            let checked = checked.and_then(|()| match place {
                Some(LanPlace::Files(project)) if !pass.writes_files(project) => {
                    Err(ChangeRejected::MissingPermission)
                }
                Some(LanPlace::Files(_)) if !self.may_change_file(pass, content, &known) => {
                    Err(ChangeRejected::NotShared)
                }
                _ => Ok(()),
            });
            let rejected = match checked {
                Ok(()) => {
                    known.add(&change);
                    accepted.push(change);
                    continue;
                }
                Err(ChangeRejected::WrongAuthor) => return Err(LanEnded::Protocol),
                Err(ChangeRejected::NotShared) => Taken::NotShared,
                Err(ChangeRejected::MissingPermission) => Taken::MissingPermission,
                Err(ChangeRejected::NotAllowed) => Taken::NotAllowed,
            };
            answers.insert(content.id, rejected);
        }
        let results = self.store.save_foreign(&accepted, digest_of).await?;
        if results.contains(&Foreign::New) {
            revision.send_modify(|revision| *revision += 1);
        }
        for (change, result) in accepted.iter().zip(results) {
            let answer = match result {
                // Vorenthaltenes hat der Hauptserver schon.
                Foreign::New | Foreign::Known | Foreign::Withheld => Taken::Saved,
                Foreign::IdTaken => Taken::DuplicateId,
            };
            answers.insert(change.content.id, answer);
        }
        Ok(answers.into_iter().collect())
    }

    /// Übernimmt, was der Hauptserver dem Gerät schon bestätigt hat und dem PC noch
    /// fehlt.
    ///
    /// Es gilt hier trotzdem als unbestätigt. Die Bestätigungen kommen später
    /// lückenlos vom Hauptserver.
    async fn take_confirmed(
        &self,
        receipts: Vec<Receipt>,
        revision: &watch::Sender<u64>,
    ) -> Result<(), LanEnded> {
        let connected = self.store.main_server().await?;
        let connected = connected.and_then(|main| PublicKey::from_bytes(&main.public_key));
        let known = KnownServers {
            last: None,
            lists: self.store.server_lists().await?,
        };
        // Bis zu dieser Nummer hat der PC alles, was seine Person sehen darf. Was dann noch
        // fehlt, hat ihm der Hauptserver vorenthalten.
        let last = self.store.last_place().await?;
        let last = last.map_or(0, |last| last.place.number);
        let genuine = receipts.into_iter().filter(|receipt| {
            let Place { term, number } = receipt.confirmation.place;
            number > last
                && receipt.standing == Standing::Final
                && connected
                    .is_some_and(|server| receipt.verify(known.signer(term, server)).is_ok())
        });
        let entries = genuine.map(as_signed_entry).collect();
        // Von Dateien weiß der PC nur, was die Person dort sehen darf. Das sagt ihm der
        // Hauptserver selbst.
        if self.save_shared(entries, false).await? {
            revision.send_modify(|revision| *revision += 1);
        }
        Ok(())
    }

    /// Speichert von den geprüften Änderungen alle, die über den PC gehen dürfen.
    /// Liefert, ob etwas Neues dabei war.
    async fn save_shared(
        &self,
        entries: Vec<SignedEntry>,
        with_files: bool,
    ) -> Result<bool, LanEnded> {
        let own_device = self.key.public().id();
        let mut changes: Vec<Change> = entries.into_iter().filter_map(into_change).collect();
        // Eigenes kennt dieses Gerät schon. Sonst käme es in den Postausgang.
        changes.retain(|change| change.content.timestamp.device() != own_device);
        let mut known = self.known_about(changes.iter().map(|c| &c.content)).await?;
        changes.retain(|change| {
            let place = self.place_of(&change.content, &known);
            let is_shared = match place {
                Some(LanPlace::Files(_)) => with_files,
                place => place.is_some(),
            };
            if is_shared {
                known.add(change);
            }
            is_shared
        });
        let results = self.store.save_foreign(&changes, digest_of).await?;
        Ok(results.contains(&Foreign::New))
    }

    /// Schickt dem Gerät alles, was ihm fehlen kann, und die Antworten.
    async fn relay(
        &self,
        writer: &mut (impl AsyncWrite + Unpin),
        guest: Id,
        pass: &DevicePass,
        guest_known: oneshot::Receiver<u64>,
        mut replies: Replies,
    ) -> Result<Infallible, LanEnded> {
        let mut saved = self.store.saved();
        let mut news = News::start(&self.store, guest_known);
        let number = news.own_number().await?;
        send(writer, &PcMessage::Known(number).to_json()).await?;
        news.wait_for_peer().await?;
        let mut ping = ping();
        let mut last_envelope = 0;
        let mut lists = match &self.files {
            Some(LanFiles::Pc(shelf)) => Some(shelf.news()),
            _ => None,
        };
        loop {
            saved.borrow_and_update();
            if let Some(lists) = &mut lists {
                lists.borrow_and_update();
            }
            while let Some(envelopes) = self.next_envelopes(guest, pass, &mut last_envelope).await?
            {
                for batch in batches(envelopes, |one| one.content.len() * 2) {
                    send(writer, &PcMessage::Envelopes(batch).to_json()).await?;
                }
            }
            // Vom Gerät selbst stammt nur, was es schon hat. Was die Person nicht lesen
            // darf, bekommt es gar nicht.
            let is_wanted = |change: &ChangeContent, place, known: &Known| {
                change.timestamp.device() != guest
                    && pass.reads(place)
                    && (!matches!(place, LanPlace::Files(_))
                        || self.sees_file(pass, change.object, known))
            };
            while let Some(receipts) = news.confirmed(self, is_wanted).await? {
                let entries: Vec<_> = receipts.into_iter().map(as_signed_entry).collect();
                for batch in batches(entries, SignedEntry::json_size) {
                    send(writer, &PcMessage::Changes(batch).to_json()).await?;
                }
            }
            let unconfirmed = news.unconfirmed(self, is_wanted, None).await?;
            for batch in batches(unconfirmed, SignedEntry::json_size) {
                send(writer, &PcMessage::Changes(batch).to_json()).await?;
            }
            tokio::select! {
                changed = saved.changed() => changed.map_err(|_| LanEnded::Lost)?,
                () = any_news(&mut lists) => {}
                given = replies.answers.recv() => {
                    let given = given.ok_or(LanEnded::Lost)?;
                    send(writer, &PcMessage::Answers(given).to_json()).await?;
                }
                order = next(&mut replies.orders) => {
                    send(writer, &PcMessage::Bridge(order).to_json()).await?;
                }
                _ = ping.tick() => send(writer, &PcMessage::Ping.to_json()).await?,
            }
        }
    }

    /// Schickt dem PC den eigenen Postausgang und was ihm sonst fehlt.
    async fn push(
        &self,
        writer: &mut (impl AsyncWrite + Unpin),
        account: Id,
        pc_known: oneshot::Receiver<u64>,
        mut received: mpsc::UnboundedReceiver<Vec<EnvelopeId>>,
        mut reports: mpsc::Receiver<BridgeReport>,
    ) -> Result<Infallible, LanEnded> {
        let own_device = self.key.public().id();
        let mut saved = self.store.saved();
        let mut news = News::start(&self.store, pc_known);
        let mut files = match &self.files {
            Some(LanFiles::Guest(files)) => Some(files.clone()),
            _ => None,
        };
        let mut shown = BTreeMap::new();
        let number = news.own_number().await?;
        send(writer, &GuestMessage::Known(number).to_json()).await?;
        news.wait_for_peer().await?;
        let mut ping = ping();
        let mut outgoing = Outgoing::default();
        let mut sealed_files = self.direct.as_ref().and_then(|direct| direct.given.clone());
        loop {
            saved.borrow_and_update();
            if let Some(given) = &mut sealed_files {
                given.borrow_and_update();
            }
            if let Some(files) = &mut files {
                show_lists(writer, files, &mut shown).await?;
            }
            while let Some(receipts) = news.confirmed(self, |_, _, _| true).await? {
                for batch in batches(receipts, Receipt::json_size) {
                    send(writer, &GuestMessage::Confirmed(batch).to_json()).await?;
                }
            }
            let given = match &mut files {
                Some(files) => files.given.borrow_and_update().clone(),
                None => BTreeSet::new(),
            };
            let is_own = |change: &ChangeContent, _, _: &Known| {
                change.author == account && change.timestamp.device() == own_device
            };
            let own = by_object(news.unconfirmed(self, is_own, Some(&given)).await?);
            let size = |entries: &Vec<_>| entries.iter().map(SignedEntry::json_size).sum();
            for batch in batches(own, size) {
                let batch = batch.into_iter().flatten().collect();
                send(writer, &GuestMessage::Own(batch).to_json()).await?;
            }
            for batch in batches(self.seal_own(&mut outgoing).await?, sealed_size) {
                send(writer, &GuestMessage::Sealed(batch).to_json()).await?;
            }
            tokio::select! {
                changed = saved.changed() => changed.map_err(|_| LanEnded::Lost)?,
                () = news_about_files(&mut files) => {}
                () = news_about_given(&mut sealed_files) => {}
                Some(envelopes) = received.recv() => {
                    if !envelopes.is_empty() {
                        send(writer, &GuestMessage::Received(envelopes).to_json()).await?;
                    }
                }
                report = next(&mut reports) => {
                    send(writer, &GuestMessage::Bridge(report).to_json()).await?;
                }
                _ = ping.tick() => send(writer, &GuestMessage::Ping.to_json()).await?,
            }
        }
    }

    /// Lädt, was [`Self::place_of`] zu diesen Änderungen braucht.
    async fn known_about(
        &self,
        changes: impl Iterator<Item = &ChangeContent>,
    ) -> Result<Known, LanEnded> {
        let objects = changes.map(|change| change.object);
        let messages: BTreeSet<_> = objects
            .filter(|one| ChatMessage::is_message(*one))
            .collect();
        Ok(Known {
            files: self.store.file_objects().await?,
            messages: self.store.history_of(&messages).await?,
            file_changes: LanFileChanges::default(),
        })
    }

    /// `None`, wenn die Änderung nicht über den PC geht.
    fn place_of(&self, change: &ChangeContent, known: &Known) -> Option<LanPlace> {
        if self.is_about_file(change, known) {
            let project = change.object.project;
            let is_shared = self.files.is_some() && self.pc.shares(project);
            return is_shared.then_some(LanPlace::Files(project));
        }
        let place = self.pc.place_of(change, &known.messages);
        let is_known = |place: &LanPlace| {
            self.has_libraries || !matches!(place, LanPlace::Gdtf | LanPlace::Plugins)
        };
        place.filter(is_known)
    }

    /// Der PC kennt nicht jede Datei selbst. Eine Löschung verrät nicht, was sie löscht.
    /// Hielte er sie für etwas anderes, bekäme sie auch, wer die Datei nicht sehen darf.
    fn is_about_file(&self, change: &ChangeContent, known: &Known) -> bool {
        is_file_change(change)
            || known.files.contains_key(&change.object)
            || matches!(&self.files, Some(LanFiles::Pc(shelf)) if shelf.is_file(change.object))
    }

    /// Fasst am PC zusammen, was seit dem Ausfall mit Dateien geschah.
    fn file_changes<'a>(
        &self,
        unconfirmed: impl Iterator<Item = &'a ChangeContent>,
        known: &Known,
    ) -> LanFileChanges {
        let mut all = LanFileChanges::default();
        let Some(LanFiles::Pc(shelf)) = &self.files else {
            return all;
        };
        for change in unconfirmed.filter(|change| self.is_about_file(change, known)) {
            all.add(change);
            let is_confirmed = known.files.get(&change.object) == Some(&true);
            if is_confirmed || shelf.is_file(change.object) {
                all.add_known(change.object);
            }
        }
        all
    }

    /// Bekommt das Gerät mit diesem Ausweis Änderungen an der Datei? Nur am PC.
    fn sees_file(&self, pass: &DevicePass, file: ObjectRef, known: &Known) -> bool {
        self.with_list_of(pass, file.project, |viewer, now| {
            known.file_changes.sees(viewer, file, now)
        })
    }

    fn may_change_file(&self, pass: &DevicePass, change: &ChangeContent, known: &Known) -> bool {
        self.with_list_of(pass, change.object.project, |viewer, now| {
            known.file_changes.accepts(viewer, change, now)
        })
    }

    fn with_list_of(
        &self,
        pass: &DevicePass,
        project: Id,
        check: impl FnOnce(LanViewer<'_>, WallTime) -> bool,
    ) -> bool {
        let Some(LanFiles::Pc(shelf)) = &self.files else {
            return false;
        };
        let Some(access) = shelf.list_of(pass.device, project) else {
            return false;
        };
        let viewer = LanViewer {
            account: pass.account,
            access: &access,
        };
        check(viewer, shelf.now())
    }

    /// Hat `file` seit dem Ausfall diesen Inhalt bekommen, und sieht ihn das Gerät mit
    /// diesem Ausweis? Nur am PC. Ob es ihn auch herunterladen darf, prüft der Aufrufer.
    pub async fn shows_new_content(
        &self,
        pass: &DevicePass,
        file: ObjectRef,
        content: FileContent,
    ) -> Result<bool, StoreError> {
        let outbox = self.store.outbox().await?;
        let known = Known {
            files: self.store.file_objects().await?,
            ..Known::default()
        };
        let changes = outbox.iter().map(|change| &change.content);
        let known = Known {
            file_changes: self.file_changes(changes, &known),
            ..known
        };
        Ok(self.pc.shares(file.project)
            && pass.reads(LanPlace::Files(file.project))
            && known.file_changes.has_content(file, content)
            && self.sees_file(pass, file, &known)
            && self.may_use_content(file, content, &known).await?)
    }

    /// Hat ihn jemand der Datei gegeben, der ihn selbst gebracht hat oder dort haben darf?
    async fn may_use_content(
        &self,
        file: ObjectRef,
        content: FileContent,
        known: &Known,
    ) -> Result<bool, StoreError> {
        let Some(LanFiles::Pc(shelf)) = &self.files else {
            return Ok(false);
        };
        let brought = self.store.brought_by(content).await?;
        let changes = &known.file_changes;
        let sees = |author: Author, file: ObjectRef| {
            let access = shelf.list_of_id(author.device, file.project);
            access.is_some_and(|access| {
                let viewer = LanViewer {
                    account: author.account,
                    access: &access,
                };
                changes.sees(viewer, file, shelf.now())
            })
        };
        Ok(changes.may_use_content(file, content, &brought, sees))
    }

    /// Die Datei an der Nachricht `message` mit diesem Inhalt und das Projekt dazu, wenn das
    /// Gerät mit diesem Ausweis die Nachricht lesen darf. Nur am PC. Ob es die Datei auch
    /// herunterladen darf, prüft der Aufrufer.
    pub async fn shown_attachment(
        &self,
        pass: &DevicePass,
        message: ObjectRef,
        content: FileContent,
    ) -> Result<Option<(Id, Attachment)>, StoreError> {
        let history = self.store.history_of(&[message].into()).await?;
        let Some(message) = ChatMessage::find(&history, message.object) else {
            return Ok(None);
        };
        let Some(project) = message.project() else {
            return Ok(None);
        };
        if !self.pc.shares(project) || !pass.reads(LanPlace::Chat(project)) {
            return Ok(None);
        }
        // Wer nur die Prüfsumme kennt, bekäme sonst mit einer eigenen Nachricht den Inhalt.
        let brought = self.store.brought_by(content).await?;
        if !brought.contains(&message.author) {
            return Ok(None);
        }
        let mut attachments = message.attachments.into_iter();
        let found = attachments.find(|attachment| attachment.content == content);
        Ok(found.map(|attachment| (project, attachment)))
    }

    /// Als was steht dieser Inhalt in der GDTF-Datei oder dem Plugin `object`, wenn das Gerät
    /// mit diesem Ausweis davon lesen darf? Nur am PC. Ob es Dateien daraus auch herunterladen
    /// darf, prüft der Aufrufer.
    pub async fn shown_in_library(
        &self,
        pass: &DevicePass,
        object: ObjectRef,
        content: FileContent,
    ) -> Result<LibraryContent, StoreError> {
        let place = LanPlace::library_of(object);
        if !self.has_libraries
            || self.pc.projects.is_empty()
            || !place.is_some_and(|place| pass.reads(place))
        {
            return Ok(LibraryContent::default());
        }
        let history = self.store.history_of(&[object].into()).await?;
        let brought = self.store.brought_by(content).await?;
        Ok(LibraryContent::find(&history, object, content, &brought))
    }

    /// Dateien, Nachrichten und Plugins aus `outbox`, zu denen dem PC noch ein neuer Inhalt
    /// fehlt. In `given` steht, was er schon hat.
    async fn objects_to_wait_for(
        &self,
        outbox: &[Change],
        given: &BTreeSet<FileContent>,
    ) -> Result<BTreeSet<ObjectRef>, LanEnded> {
        let new = self.store.new_contents().await?;
        let missing: BTreeSet<_> = new.difference(given).copied().collect();
        let changes = || outbox.iter().map(|change| &change.content);
        // Zu einer gelöschten Nachricht bringt niemand mehr etwas. Dass sie gelöscht ist,
        // muss der PC trotzdem erfahren.
        let deleted = deleted_messages(changes());
        let mut waiting = objects_missing_content(changes(), &missing);
        waiting.retain(|object| !deleted.contains(object));
        Ok(waiting)
    }
}

/// Zeigt dem PC alle Dateilisten, die er von diesem Gerät noch nicht kennt.
async fn show_lists(
    writer: &mut (impl AsyncWrite + Unpin),
    files: &mut GuestFiles,
    shown: &mut BTreeMap<Id, u64>,
) -> Result<(), LanEnded> {
    let lists = files.lists.borrow_and_update().clone();
    for (project, list) in lists {
        let issued_at = list.known.issued_at();
        if shown.insert(project, issued_at) == Some(issued_at) {
            continue;
        }
        let last = list.access.len().saturating_sub(1);
        for (number, part) in list.access.iter().enumerate() {
            let message = GuestMessage::FileList {
                part: part.clone(),
                is_last: number == last,
            };
            send(writer, &message.to_json()).await?;
        }
    }
    Ok(())
}

/// Wartet auf eine neue Dateiliste. Gibt es keinen Absender mehr, kommt auch keine.
async fn any_news(lists: &mut Option<watch::Receiver<()>>) {
    let is_gone = match lists {
        Some(lists) => lists.changed().await.is_err(),
        None => true,
    };
    if is_gone {
        std::future::pending().await
    }
}

/// Wartet auf eine neue eigene Liste oder darauf, dass der PC einen neuen Inhalt hat.
async fn news_about_files(files: &mut Option<GuestFiles>) {
    let is_gone = match files {
        Some(files) => tokio::select! {
            changed = files.lists.changed() => changed.is_err(),
            changed = files.given.changed() => changed.is_err(),
        },
        None => true,
    };
    if is_gone {
        std::future::pending().await
    }
}

/// Fasst zusammen, was zum selben Objekt gehört. Am PC kommt es dann zusammen an, denn ob
/// ein Gerät eine neue Datei anlegen darf, zeigt sich erst an allen Änderungen dazu.
fn by_object(entries: Vec<SignedEntry>) -> Vec<Vec<SignedEntry>> {
    let mut places = BTreeMap::new();
    let mut groups: Vec<Vec<_>> = Vec::new();
    for entry in entries {
        let place = *places.entry(entry.entry.object()).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[place].push(entry);
    }
    // Eine Gruppe allein soll keine Nachricht sprengen.
    let groups = groups.into_iter();
    groups
        .flat_map(|group| batches(group, SignedEntry::json_size))
        .collect()
}

/// Was dieses Gerät schon über die Objekte weiß, um die es gerade geht.
#[derive(Default)]
struct Known {
    /// Alle Dateien und Ordner. Dabei steht, ob der Hauptserver sie schon kennt.
    files: BTreeMap<ObjectRef, bool>,
    messages: History,
    /// Nur am PC und nur für Unbestätigtes.
    file_changes: LanFileChanges,
}

impl Known {
    /// Eine Nachricht und ihre Löschung können in derselben Gruppe stehen.
    fn add(&mut self, change: &Change) {
        if ChatMessage::is_message(change.content.object) {
            self.messages.insert(change.clone());
        }
    }
}

/// Was der PC dem Gerät außer Änderungen schickt.
struct Replies {
    answers: mpsc::Receiver<Vec<(Id, Taken)>>,
    orders: mpsc::Receiver<BridgeOrder>,
}

/// Was die andere Seite noch nicht hat.
struct News<'a> {
    store: &'a Store,
    peer: Option<oneshot::Receiver<u64>>,
    /// Bis zu dieser Nummer kennt sie alles, was der Hauptserver bestätigt hat.
    number: u64,
    /// Kennungen der unbestätigten Änderungen, die auf dieser Verbindung schon
    /// unterwegs waren.
    sent: HashSet<Id>,
}

impl<'a> News<'a> {
    fn start(store: &'a Store, peer: oneshot::Receiver<u64>) -> Self {
        Self {
            store,
            peer: Some(peer),
            number: 0,
            sent: HashSet::new(),
        }
    }

    async fn own_number(&self) -> Result<u64, LanEnded> {
        let last = self.store.last_place().await?;
        Ok(last.map_or(0, |last| last.place.number))
    }

    async fn wait_for_peer(&mut self) -> Result<(), LanEnded> {
        if let Some(peer) = self.peer.take() {
            self.number = peer.await.map_err(|_| LanEnded::Lost)?;
        }
        Ok(())
    }

    /// Der nächste Teil der Bestätigungen, die ihr fehlen. `None`, wenn sie alles
    /// hat.
    async fn confirmed(
        &mut self,
        lan: &Lan,
        wanted: impl Fn(&ChangeContent, LanPlace, &Known) -> bool,
    ) -> Result<Option<Vec<Receipt>>, LanEnded> {
        let confirmations = self
            .store
            .confirmations_after(self.number, LOAD_AT_ONCE)
            .await?;
        let Some(last) = confirmations.last() else {
            return Ok(None);
        };
        self.number = last.place.number;
        let changes = confirmations.iter().filter_map(as_change);
        let known = lan.known_about(changes).await?;
        let receipts = confirmations.into_iter().filter_map(|confirmation| {
            let change = as_change(&confirmation)?;
            let place = lan.place_of(change, &known)?;
            // Bestätigte Änderungen an Dateien gibt nur der Hauptserver weiter. Wer sie jetzt
            // sehen darf, weiß der PC nicht.
            let is_wanted = !matches!(place, LanPlace::Files(_)) && wanted(change, place, &known);
            is_wanted.then_some(Receipt {
                standing: Standing::Final,
                confirmation,
            })
        });
        Ok(Some(receipts.collect()))
    }

    /// Alles Unbestätigte aus `wanted`, das auf dieser Verbindung noch nicht unterwegs war.
    /// Auf dem Gerät steht in `given`, welche neuen Inhalte der PC schon hat. Dateien
    /// und Nachrichten mit anderen neuen Inhalten warten.
    async fn unconfirmed(
        &mut self,
        lan: &Lan,
        wanted: impl Fn(&ChangeContent, LanPlace, &Known) -> bool,
        given: Option<&BTreeSet<FileContent>>,
    ) -> Result<Vec<SignedEntry>, LanEnded> {
        let outbox = self.store.outbox().await?;
        if outbox
            .iter()
            .all(|change| self.sent.contains(&change.content.id))
        {
            return Ok(Vec::new());
        }
        let changes = || outbox.iter().map(|change| &change.content);
        let mut known = lan.known_about(changes()).await?;
        // Das muss derselbe Stand sein. Sonst fehlte hier vielleicht ein Umzug, nach dem
        // jemand eine Datei nicht mehr sehen darf.
        known.file_changes = lan.file_changes(changes(), &known);
        // Auch das muss derselbe Stand sein. Sonst ginge eine Datei, die gerade dazukam, vor
        // ihrem Inhalt weg.
        let waiting = match given {
            Some(given) => lan.objects_to_wait_for(&outbox, given).await?,
            None => BTreeSet::new(),
        };
        let own_device = lan.key.public().id();
        let mut entries = Vec::new();
        for Change { content, signature } in outbox {
            let place = lan.place_of(&content, &known);
            let is_wanted = place.is_some_and(|place| wanted(&content, place, &known));
            if !is_wanted || waiting.contains(&content.object) || self.sent.contains(&content.id) {
                continue;
            }
            let (id, device) = (content.id, content.timestamp.device());
            let entry = Entry::Change(content);
            let signed = match signature {
                Some(signature) => SignedEntry { entry, signature },
                None if device == own_device => SignedEntry::new(entry, &lan.key),
                // Ohne Unterschrift kann niemand prüfen, woher sie kommt.
                None => continue,
            };
            // Zu groß ist sie auch für den Hauptserver. Er lehnt sie später ab.
            if signed.json_size() <= limits::ENTRY {
                entries.push(signed);
            }
            self.sent.insert(id);
        }
        Ok(entries)
    }
}

fn as_change(confirmation: &Confirmation) -> Option<&ChangeContent> {
    match &confirmation.accepted.entry {
        Entry::Change(change) => Some(change),
        Entry::Decision(_) => None,
    }
}

/// Dieselbe Prüfsumme, die der Hauptserver zu einem vorenthaltenen Eintrag nennt.
pub(super) fn digest_of(change: &ChangeContent) -> [u8; 32] {
    EntryDigest::of(&Entry::Change(change.clone())).to_bytes()
}

pub(super) fn into_change(signed: SignedEntry) -> Option<Change> {
    match signed.entry {
        Entry::Change(content) => Some(Change {
            content,
            signature: Some(signed.signature),
        }),
        // Welche Entscheidung die erste war, weiß nur der Hauptserver.
        Entry::Decision(_) => None,
    }
}

/// Der Eintrag, wie ihn sein Gerät geschrieben und unterschrieben hat.
fn as_signed_entry(receipt: Receipt) -> SignedEntry {
    SignedEntry {
        entry: receipt.confirmation.accepted.original(),
        signature: receipt.confirmation.device_signature,
    }
}

/// Teilt in Gruppen, die in eine Nachricht passen.
pub(super) fn batches<T>(items: Vec<T>, size_of: impl Fn(&T) -> usize) -> Vec<Vec<T>> {
    let mut batches = Vec::new();
    let mut batch = Vec::new();
    let mut size = 0;
    for item in items {
        size += size_of(&item);
        batch.push(item);
        if size >= limits::BATCH {
            batches.push(std::mem::take(&mut batch));
            size = 0;
        }
    }
    if !batch.is_empty() {
        batches.push(batch);
    }
    batches
}

/// In JSON braucht jedes Byte zwei Zeichen.
pub(super) fn part_size(part: &SealedPart) -> usize {
    part.content.len() * 2
}

fn sealed_size(message: &Sealed) -> usize {
    // Zwei Prüfsummen und zwei Größen je Datei.
    const FILE: usize = 256;
    let files = message
        .files
        .as_ref()
        .map_or(0, |files| files.contents.len());
    message.parts.iter().map(part_size).sum::<usize>() + files * FILE
}

fn ping() -> tokio::time::Interval {
    let mut ping = interval(PING_EVERY);
    ping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    ping
}

/// Senden und Empfangen laufen unabhängig, sonst könnten sich beide Seiten bei
/// vollen Puffern gegenseitig sperren.
async fn end_of(
    receiving: impl Future<Output = Result<Infallible, LanEnded>>,
    sending: impl Future<Output = Result<Infallible, LanEnded>>,
) -> LanEnded {
    let result = tokio::select! {
        result = receiving => result,
        result = sending => result,
    };
    let Err(ended) = result;
    ended
}

async fn receive(reader: &mut (impl AsyncRead + Unpin)) -> Result<Vec<u8>, LanEnded> {
    let message = timeout(SILENCE_TIMEOUT, frame::read(reader, limits::MESSAGE));
    Ok(message.await.map_err(|_| LanEnded::Lost)??)
}

async fn send(writer: &mut (impl AsyncWrite + Unpin), text: &str) -> Result<(), LanEnded> {
    let message = timeout(SEND_TIMEOUT, frame::write(writer, text, limits::MESSAGE));
    Ok(message.await.map_err(|_| LanEnded::Lost)??)
}

/// Warum der Abgleich über das lokale Netz endet. Im Postausgang ändert das nichts.
#[derive(Debug)]
pub enum LanEnded {
    /// Die Verbindung ist weg, oder der lokale Admin hat sie beendet.
    Lost,
    /// Die andere Seite hält sich nicht an den Ablauf.
    Protocol,
    BadSignature,
    Storage(StoreError),
}

impl fmt::Display for LanEnded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Lost => f.write_str("Die Verbindung im lokalen Netz ist abgebrochen"),
            Self::Protocol => f.write_str("Die andere Seite antwortet unerwartet"),
            Self::BadSignature => BadSignature.fmt(f),
            Self::Storage(error) => error.fmt(f),
        }
    }
}

impl Error for LanEnded {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Storage(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for LanEnded {
    fn from(_: io::Error) -> Self {
        Self::Lost
    }
}

impl From<Unreadable> for LanEnded {
    fn from(_: Unreadable) -> Self {
        Self::Protocol
    }
}

impl From<BadSignature> for LanEnded {
    fn from(_: BadSignature) -> Self {
        Self::BadSignature
    }
}

impl From<StoreError> for LanEnded {
    fn from(error: StoreError) -> Self {
        Self::Storage(error)
    }
}
