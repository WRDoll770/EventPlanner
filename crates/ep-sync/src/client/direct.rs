//! Direktnachrichten über den temporären Server: verschließen, aufheben und öffnen.
//!
//! Der PC hebt nur Umschläge auf. Auch die Person am PC schreibt und bekommt sie wie auf
//! jedem anderen Gerät, siehe [`Lan::exchange_own`].

use std::{
    collections::{BTreeSet, HashSet},
    convert::Infallible,
    fmt,
    sync::Arc,
};

use ep_core::{
    Action, Change, ChangeContent, ChatMessage, ChatTarget, DevicePass, Entry, FileContent,
    History, Id, Signature, WallTime, accepts_direct_message, direct_message_of,
};
use ep_store::{Foreign, SealedContent, SealedMessage, Store};
use tokio::sync::watch;

use super::{
    envelope::{self, Address, FileKey, Letter, OpeningKey, opening_key},
    lan::{Lan, LanEnded, batches, digest_of, into_change, part_size},
};
use crate::{
    KeyList, PublicKey, SignedEntry, SignedKeyList,
    lan::{Envelope, EnvelopeId, Sealed, SealedFiles, SealedPart, Taken},
    lan_cipher::sealed_size,
};

/// So viele Umschläge liest der PC höchstens auf einmal.
const LOAD_AT_ONCE: u32 = 100;
/// Für so viele Geräte ist eine Nachricht höchstens verschlossen.
const MAX_PARTS: usize = 256;

/// Was Direktnachrichten über den temporären Server brauchen.
#[derive(Clone)]
pub struct Direct {
    /// Das eigene Konto.
    pub account: Id,
    /// Diesen Hauptservern vertraut das Gerät.
    pub servers: Vec<PublicKey>,
    pub now: Arc<dyn Fn() -> WallTime + Send + Sync>,
    /// Verschlüsselte Dateien, die der PC schon ganz hat. Erst danach bekommt er die
    /// Nachrichten dazu. Fehlt, wenn er keine nimmt.
    pub given: Option<watch::Receiver<BTreeSet<FileContent>>>,
}

impl fmt::Debug for Direct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Direct")
            .field("account", &self.account)
            .field("servers", &self.servers)
            .finish_non_exhaustive()
    }
}

impl Direct {
    /// Die gespeicherte Schlüsselliste, wenn sie von einem Hauptserver stammt und gilt.
    pub async fn key_list(&self, store: &Store) -> Result<Option<KeyList>, LanEnded> {
        let stored = store.message_key_list().await?;
        Ok(stored.and_then(|(content, signature)| self.check(content, signature)))
    }

    fn check(&self, content: String, signature: Signature) -> Option<KeyList> {
        let list = SignedKeyList { content, signature }.open_from(&self.servers);
        list.ok().filter(|list| list.is_valid((self.now)()))
    }
}

/// Wartet auf die nächste Datei, die der PC ganz hat.
pub(super) async fn news_about_given(given: &mut Option<watch::Receiver<BTreeSet<FileContent>>>) {
    let is_gone = match given {
        Some(given) => given.changed().await.is_err(),
        None => true,
    };
    if is_gone {
        std::future::pending().await
    }
}

/// Wie es um die Dateien einer eigenen Nachricht steht.
enum Files {
    /// Der PC hat alle, die er braucht.
    Ready(Vec<FileKey>),
    /// Mindestens eine fehlt ihm noch.
    Missing,
    /// Er nimmt keine.
    NotTaken,
}

/// Was auf dieser Verbindung schon verschlossen ist.
#[derive(Default)]
pub struct Outgoing {
    /// Kennungen der Änderungen, um die sich mit dieser Liste niemand mehr kümmern muss.
    done: HashSet<Id>,
    /// Mit einer neuen Liste gibt es vielleicht neue Geräte.
    list: Option<Signature>,
}

/// Was aus angekommenen Umschlägen wurde.
#[derive(Default)]
pub struct Opened {
    pub has_new: bool,
    /// Diese muss der PC nicht mehr aufheben.
    pub done: Vec<EnvelopeId>,
}

impl Lan {
    /// Am PC: schreibt und bekommt eigene Direktnachrichten. `pass` ist der eigene
    /// Ausweis. `revision` steigt mit jeder neuen.
    pub async fn exchange_own(
        &self,
        pass: &DevicePass,
        revision: &watch::Sender<u64>,
    ) -> Result<Infallible, LanEnded> {
        let own = self.key.public().id();
        if let Some(direct) = &self.direct {
            self.store.forget_old_envelopes((direct.now)()).await?;
        }
        let mut saved = self.store.saved();
        let mut given = self.direct.as_ref().and_then(|direct| direct.given.clone());
        let mut outgoing = Outgoing::default();
        let mut last = 0;
        loop {
            saved.borrow_and_update();
            if let Some(given) = &mut given {
                given.borrow_and_update();
            }
            let sealed = self.seal_own(&mut outgoing).await?;
            if !sealed.is_empty() {
                self.keep(own, pass, sealed).await?;
            }
            while let Some(envelopes) = self.next_envelopes(own, pass, &mut last).await? {
                let opened = self.open(envelopes).await?;
                if opened.has_new {
                    revision.send_modify(|revision| *revision += 1);
                }
                self.empty_envelopes(own, &opened.done).await?;
            }
            tokio::select! {
                changed = saved.changed() => changed.map_err(|_| LanEnded::Lost)?,
                () = news_about_given(&mut given) => {}
            }
        }
    }

    /// Verschließt alles Eigene aus dem Postausgang, was in `outgoing` noch fehlt.
    ///
    /// Gibt es für den Empfänger keinen Schlüssel, wartet die Nachricht auf den
    /// Hauptserver.
    pub(super) async fn seal_own(&self, outgoing: &mut Outgoing) -> Result<Vec<Sealed>, LanEnded> {
        let Some(direct) = &self.direct else {
            return Ok(Vec::new());
        };
        let Some((content, signature)) = self.store.message_key_list().await? else {
            return Ok(Vec::new());
        };
        if outgoing.list.as_ref() != Some(&signature) {
            outgoing.done.clear();
            outgoing.list = Some(signature.clone());
        }
        let own_device = self.key.public().id();
        let mut own = self.store.outbox().await?;
        own.retain(|Change { content, .. }| {
            ChatMessage::is_message(content.object)
                && content.author == direct.account
                && content.timestamp.device() == own_device
                && !outgoing.done.contains(&content.id)
        });
        if own.is_empty() {
            return Ok(Vec::new());
        }
        let Some(list) = direct.check(content, signature) else {
            return Ok(Vec::new());
        };
        let known = self
            .history_around(own.iter().map(|one| &one.content))
            .await?;
        let mut sealed = Vec::new();
        for change in own {
            let id = change.content.id;
            let message = direct_message_of(&known, &change.content);
            let Some((message, ChatTarget::Person(to))) =
                message.map(|message| (message.clone(), message.target))
            else {
                outgoing.done.insert(id);
                continue;
            };
            let is_deletion = change.content.action == Action::Delete;
            let keys = match self.files_of(&message, direct).await? {
                Files::Ready(keys) => keys,
                Files::Missing if is_deletion => Vec::new(),
                // Ist sie schon wieder gelöscht, bringt niemand mehr ihre Dateien.
                Files::Missing if ChatMessage::find(&known, message.id).is_some() => continue,
                Files::Missing | Files::NotTaken => {
                    outgoing.done.insert(id);
                    continue;
                }
            };
            outgoing.done.insert(id);
            let keys = if is_deletion { Vec::new() } else { keys };
            let files = (!keys.is_empty()).then(|| SealedFiles {
                contents: keys.iter().map(|key| key.sealed).collect(),
                entry: digest_of(&change.content),
            });
            let parts = self.seal(change, keys, direct.account, to, &list);
            // Eine lange an viele Geräte passt nicht in eine einzige Nachricht.
            let groups = batches(parts, part_size).into_iter();
            sealed.extend(groups.map(|parts| Sealed {
                change: id,
                to,
                parts,
                files: files.clone(),
            }));
        }
        Ok(sealed)
    }

    async fn files_of(&self, message: &ChatMessage, direct: &Direct) -> Result<Files, LanEnded> {
        if message.attachments.is_empty() {
            return Ok(Files::Ready(Vec::new()));
        }
        let Some(given) = &direct.given else {
            return Ok(Files::NotTaken);
        };
        let given = given.borrow().clone();
        let new = self.store.new_contents().await?;
        let mut keys = self.store.sealed_contents(message.id).await?;
        keys.retain(|key| given.contains(&key.sealed));
        // Was der Hauptserver schon hat, muss niemand mehr zum PC bringen.
        let mut needed = message.attachments.iter().map(|one| one.content);
        let is_there = needed.all(|content| {
            !new.contains(&content) || keys.iter().any(|key| key.content == content)
        });
        if !is_there {
            return Ok(Files::Missing);
        }
        let keys = keys.into_iter().map(|key| FileKey {
            content: key.content,
            secret: key.secret,
            sealed: key.sealed,
        });
        Ok(Files::Ready(keys.collect()))
    }

    /// Leer, wenn es für den Empfänger keinen brauchbaren Schlüssel gibt.
    fn seal(
        &self,
        change: Change,
        files: Vec<FileKey>,
        me: Id,
        to: Id,
        list: &KeyList,
    ) -> Vec<SealedPart> {
        let own_device = self.key.public().id();
        let id = change.content.id;
        let entry = Entry::Change(change.content);
        let signed = match change.signature {
            Some(signature) => SignedEntry { entry, signature },
            None => SignedEntry::new(entry, &self.key),
        };
        let letter = Letter {
            entry: signed,
            files,
        };
        let mut reaches_recipient = false;
        let mut parts = Vec::new();
        // Zuerst der Empfänger, falls es zu viele Geräte sind.
        for account in [to, me] {
            let devices = list.devices.iter().filter(|one| one.account == account);
            for listed in devices {
                let device = listed.key.id();
                let Some(key) = listed.sealing.filter(|_| device != own_device) else {
                    continue;
                };
                let address = Address {
                    change: id,
                    from_device: own_device,
                    from: me,
                    to,
                    device,
                };
                if let Some(content) = envelope::seal(&letter, &address, key)
                    && parts.len() < MAX_PARTS
                {
                    reaches_recipient |= account == to;
                    parts.push(SealedPart { device, content });
                }
            }
        }
        if reaches_recipient { parts } else { Vec::new() }
    }

    /// Öffnet, was der PC gebracht hat, und speichert davon nur, was nachweislich vom
    /// genannten Verfasser stammt und in diesen Chat gehört.
    pub(super) async fn open(&self, envelopes: Vec<Envelope>) -> Result<Opened, LanEnded> {
        let mut opened = Opened::default();
        let Some(direct) = &self.direct else {
            return Ok(opened);
        };
        // Ohne gültige Liste bleiben sie beim PC. Vielleicht kommt noch eine.
        let Some(list) = direct.key_list(&self.store).await? else {
            return Ok(opened);
        };
        let key = opening_key(&self.store).await?;
        let mut changes = Vec::new();
        for envelope in &envelopes {
            opened.done.push(envelope.id);
            if let Some((change, files)) = self.unseal(envelope, &key, &list) {
                changes.push((change, files, envelope));
            }
        }
        let contents = changes.iter().map(|(change, ..)| &change.content);
        let mut known = self.history_around(contents).await?;
        let mut accepted = Vec::new();
        let mut keys = Vec::new();
        for (change, files, envelope) in changes {
            let Envelope { from, to, .. } = *envelope;
            if accepts_direct_message(&known, &change.content, direct.account, from, to) {
                // Eine Nachricht und ihre Löschung können zusammen ankommen.
                known.insert(change.clone());
                keys.extend(keys_for(&change.content, files));
                accepted.push(change);
            }
        }
        let saving = self
            .store
            .save_foreign_messages(&accepted, &keys, digest_of);
        let results = saving.await?;
        opened.has_new = results.contains(&Foreign::New);
        Ok(opened)
    }

    fn unseal(
        &self,
        envelope: &Envelope,
        key: &OpeningKey,
        list: &KeyList,
    ) -> Option<(Change, Vec<FileKey>)> {
        let EnvelopeId {
            change,
            from_device,
        } = envelope.id;
        let own_device = self.key.public().id();
        let sender = list.device(from_device)?;
        // Eigenes kennt dieses Gerät schon. Sonst käme es in den Postausgang.
        if sender.account != envelope.from || from_device == own_device {
            return None;
        }
        let address = Address {
            change,
            from_device,
            from: envelope.from,
            to: envelope.to,
            device: own_device,
        };
        let Letter { entry, files } = key.open(&address, &envelope.content)?;
        entry.verify(sender.key).ok()?;
        let opened = into_change(entry).filter(|Change { content, .. }| {
            content.id == change && content.timestamp.device() == from_device
        })?;
        Some((opened, files))
    }

    /// Am PC: nimmt Umschläge von einem Gerät mit dem Ausweis `pass` an.
    pub(super) async fn take_sealed(
        &self,
        messages: Vec<Sealed>,
        pass: &DevicePass,
    ) -> Result<Vec<(Id, Taken)>, LanEnded> {
        let device = PublicKey::from_bytes(&pass.device.0).ok_or(LanEnded::BadSignature)?;
        let fits = |message: &Sealed| {
            let mut contents = message.parts.iter().map(|part| part.content.len());
            let files = message.files.as_ref();
            let files = files.map_or(0, |files| files.contents.len());
            message.parts.len() <= MAX_PARTS
                && contents.all(|size| size <= envelope::LARGEST)
                && files <= ChatMessage::MAX_ATTACHMENTS
        };
        if !messages.iter().all(fits) {
            return Err(LanEnded::Protocol);
        }
        self.keep(device.id(), pass, messages).await
    }

    /// Am PC: hebt Umschläge auf, wenn die Person Direktnachrichten schreiben darf.
    async fn keep(
        &self,
        device: Id,
        pass: &DevicePass,
        messages: Vec<Sealed>,
    ) -> Result<Vec<(Id, Taken)>, LanEnded> {
        let ids: Vec<_> = messages.iter().map(|message| message.change).collect();
        let all = |taken| Ok(ids.iter().map(|id| (*id, taken)).collect());
        let Some(direct) = &self.direct else {
            return all(Taken::NotShared);
        };
        if !pass.writes_direct_messages() {
            return all(Taken::MissingPermission);
        }
        let messages: Vec<_> = messages
            .into_iter()
            .map(|message| SealedMessage {
                change: message.change,
                to: message.to,
                parts: message
                    .parts
                    .into_iter()
                    .map(|part| (part.device, part.content))
                    .collect(),
                files: message.files.map(|files| ep_store::SealedFiles {
                    contents: files.contents,
                    entry: files.entry,
                }),
            })
            .collect();
        let now = (direct.now)();
        self.store.forget_old_envelopes(now).await?;
        let saved = self
            .store
            .save_envelopes(device, pass.account, &messages, now)
            .await?;
        let results = saved.into_iter().map(|is_saved| match is_saved {
            true => Taken::Saved,
            false => Taken::NotShared,
        });
        Ok(ids.iter().copied().zip(results).collect())
    }

    /// Am PC: die nächsten Umschläge für dieses Gerät. `last` ist der letzte, der auf
    /// dieser Verbindung schon unterwegs war.
    pub(super) async fn next_envelopes(
        &self,
        device: Id,
        pass: &DevicePass,
        last: &mut i64,
    ) -> Result<Option<Vec<Envelope>>, LanEnded> {
        if self.direct.is_none() || !pass.reads_direct_messages() {
            return Ok(None);
        }
        let found = self
            .store
            .envelopes_for(device, *last, LOAD_AT_ONCE)
            .await?;
        let Some(newest) = found.last() else {
            return Ok(None);
        };
        *last = newest.number;
        let envelopes = found.into_iter().map(|found| Envelope {
            id: EnvelopeId {
                change: found.change,
                from_device: found.from_device,
            },
            from: found.from,
            to: found.to,
            content: found.content,
        });
        Ok(Some(envelopes.collect()))
    }

    pub(super) async fn empty_envelopes(
        &self,
        device: Id,
        envelopes: &[EnvelopeId],
    ) -> Result<(), LanEnded> {
        if envelopes.is_empty() {
            return Ok(());
        }
        let received = envelopes.iter().map(|one| (one.change, one.from_device));
        let received: Vec<_> = received.collect();
        Ok(self.store.empty_envelopes(device, &received).await?)
    }

    /// Alles, was dieses Gerät zu den Nachrichten in diesen Änderungen weiß.
    async fn history_around(
        &self,
        changes: impl Iterator<Item = &ChangeContent>,
    ) -> Result<History, LanEnded> {
        let objects: BTreeSet<_> = changes.map(|change| change.object).collect();
        Ok(self.store.history_of(&objects).await?)
    }
}

/// Die Schlüssel, die wirklich zu Dateien der neuen Nachricht gehören.
fn keys_for(change: &ChangeContent, files: Vec<FileKey>) -> Vec<SealedContent> {
    let Some(message) = ChatMessage::from_change(change) else {
        return Vec::new();
    };
    let belongs = |key: &FileKey| {
        message
            .attachments
            .iter()
            .any(|one| one.content == key.content)
            && sealed_size(key.content.size) == Some(key.sealed.size)
    };
    let files = files.into_iter().filter(belongs);
    let keys = files.map(|key| SealedContent {
        message: message.id,
        change: change.id,
        from_device: change.timestamp.device(),
        content: key.content,
        secret: key.secret,
        sealed: key.sealed,
    });
    keys.collect()
}
