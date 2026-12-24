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
    time::Duration,
};

use ep_core::{
    Change, ChangeContent, ChangeRejected, ChatMessage, Confirmation, DevicePass, Entry, History,
    Id, LanPlace, ObjectRef, Place, TempServerPc, is_file_change,
};
use ep_store::{Foreign, Store, StoreError};
use tokio::{
    io::{AsyncRead, AsyncWrite, split},
    sync::{mpsc, oneshot, watch},
    time::{MissedTickBehavior, interval, timeout},
};

use super::{
    connection::{SEND_TIMEOUT, SILENCE_TIMEOUT},
    direct::{Direct, Outgoing},
};
use crate::{
    BadSignature, EntryDigest, KnownServers, PublicKey, Receipt, SecretKey, SignedEntry, Standing,
    Unreadable, frame,
    lan::{
        BridgeOrder, BridgeReport, EnvelopeId, GuestMessage, PcMessage, Sealed, SealedPart, Taken,
    },
    limits,
};

const PING_EVERY: Duration = Duration::from_secs(20);
/// So viele Bestätigungen liest eine Seite höchstens auf einmal.
const LOAD_AT_ONCE: u32 = 100;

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
                        if self.save_shared(entries).await? {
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
        let mut answers = BTreeMap::new();
        let mut accepted = Vec::new();
        for change in changes {
            let content = &change.content;
            let place = self.place_of(content, &known);
            let rejected = match pass.check_change(content, place, &known.messages) {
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
        if self.save_shared(entries).await? {
            revision.send_modify(|revision| *revision += 1);
        }
        Ok(())
    }

    /// Speichert von den geprüften Änderungen alle, die über den PC gehen dürfen.
    /// Liefert, ob etwas Neues dabei war.
    async fn save_shared(&self, entries: Vec<SignedEntry>) -> Result<bool, LanEnded> {
        let own_device = self.key.public().id();
        let mut changes: Vec<Change> = entries.into_iter().filter_map(into_change).collect();
        // Eigenes kennt dieses Gerät schon. Sonst käme es in den Postausgang.
        changes.retain(|change| change.content.timestamp.device() != own_device);
        let mut known = self.known_about(changes.iter().map(|c| &c.content)).await?;
        changes.retain(|change| {
            let is_shared = self.place_of(&change.content, &known).is_some();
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
        loop {
            saved.borrow_and_update();
            while let Some(envelopes) = self.next_envelopes(guest, pass, &mut last_envelope).await?
            {
                for batch in batches(envelopes, |one| one.content.len() * 2) {
                    send(writer, &PcMessage::Envelopes(batch).to_json()).await?;
                }
            }
            // Vom Gerät selbst stammt nur, was es schon hat. Was die Person nicht lesen
            // darf, bekommt es gar nicht.
            let is_wanted = |change: &ChangeContent, place| {
                change.timestamp.device() != guest && pass.reads(place)
            };
            while let Some(receipts) = news.confirmed(self, is_wanted).await? {
                let entries: Vec<_> = receipts.into_iter().map(as_signed_entry).collect();
                for batch in batches(entries, SignedEntry::json_size) {
                    send(writer, &PcMessage::Changes(batch).to_json()).await?;
                }
            }
            let unconfirmed = news.unconfirmed(self, is_wanted).await?;
            for batch in batches(unconfirmed, SignedEntry::json_size) {
                send(writer, &PcMessage::Changes(batch).to_json()).await?;
            }
            tokio::select! {
                changed = saved.changed() => changed.map_err(|_| LanEnded::Lost)?,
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
        let number = news.own_number().await?;
        send(writer, &GuestMessage::Known(number).to_json()).await?;
        news.wait_for_peer().await?;
        let mut ping = ping();
        let mut outgoing = Outgoing::default();
        loop {
            saved.borrow_and_update();
            while let Some(receipts) = news.confirmed(self, |_, _| true).await? {
                for batch in batches(receipts, Receipt::json_size) {
                    send(writer, &GuestMessage::Confirmed(batch).to_json()).await?;
                }
            }
            let is_own = |change: &ChangeContent, _| {
                change.author == account && change.timestamp.device() == own_device
            };
            let own = news.unconfirmed(self, is_own).await?;
            for batch in batches(own, SignedEntry::json_size) {
                send(writer, &GuestMessage::Own(batch).to_json()).await?;
            }
            for batch in batches(self.seal_own(&mut outgoing).await?, sealed_size) {
                send(writer, &GuestMessage::Sealed(batch).to_json()).await?;
            }
            tokio::select! {
                changed = saved.changed() => changed.map_err(|_| LanEnded::Lost)?,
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
        })
    }

    /// `None`, wenn die Änderung nicht über den PC geht.
    fn place_of(&self, change: &ChangeContent, known: &Known) -> Option<LanPlace> {
        if is_file_change(change) || known.files.contains(&change.object) {
            return None;
        }
        self.pc.place_of(change, &known.messages)
    }
}

/// Was dieses Gerät schon über die Objekte weiß, um die es gerade geht.
struct Known {
    files: BTreeSet<ObjectRef>,
    messages: History,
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
        wanted: impl Fn(&ChangeContent, LanPlace) -> bool,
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
            wanted(change, place).then_some(Receipt {
                standing: Standing::Final,
                confirmation,
            })
        });
        Ok(Some(receipts.collect()))
    }

    async fn unconfirmed(
        &mut self,
        lan: &Lan,
        wanted: impl Fn(&ChangeContent, LanPlace) -> bool,
    ) -> Result<Vec<SignedEntry>, LanEnded> {
        let outbox = self.store.outbox().await?;
        if outbox
            .iter()
            .all(|change| self.sent.contains(&change.content.id))
        {
            return Ok(Vec::new());
        }
        let known = lan.known_about(outbox.iter().map(|c| &c.content)).await?;
        let own_device = lan.key.public().id();
        let mut entries = Vec::new();
        for Change { content, signature } in outbox {
            let place = lan.place_of(&content, &known);
            let is_wanted = place.is_some_and(|place| wanted(&content, place));
            if !is_wanted || self.sent.contains(&content.id) {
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
    message.parts.iter().map(part_size).sum()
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
