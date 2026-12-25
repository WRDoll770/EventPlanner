//! Dateien und Bilder von Plugins, die der Hauptserver noch nicht hat. Sie liegen auf diesem
//! Rechner oder kommen vom temporären Server.

use std::{path::Path, sync::Arc};

use ep_core::{FileContent, History, Id, Plugin, PluginImage, PluginVersion};
use ep_store::{ContentHash, StoredFile};

use super::Backend;
use crate::{
    AppError,
    download::{self, Packed},
    lan_files::{LanFile, LanFiles},
};

/// Eine oder mehrere Dateien desselben Plugins, alle von hier oder vom temporären Server.
pub(super) struct NewPluginFiles {
    files: Vec<(String, Origin)>,
    at_pc: Option<Arc<LanFiles>>,
}

enum Origin {
    Here(StoredFile),
    Pc(LanFile),
}

impl NewPluginFiles {
    fn take_packed(&mut self) -> Result<Vec<(String, Packed<'_>)>, AppError> {
        let at_pc = self.at_pc.as_deref();
        let files = std::mem::take(&mut self.files).into_iter();
        files
            .map(|(name, origin)| {
                let packed = match origin {
                    Origin::Here(stored) => Packed::Here(stored.path()),
                    Origin::Pc(file) => {
                        file.check_download()?;
                        Packed::Coming(at_pc.ok_or(AppError::NoAttachment)?, file)
                    }
                };
                Ok((name, packed))
            })
            .collect()
    }

    pub(super) async fn save_archive(
        mut self,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        download::save_archive(self.take_packed()?, folder, name).await
    }

    pub(super) async fn save_first(
        mut self,
        folder: &Path,
        name: &str,
    ) -> Result<String, AppError> {
        let first = self.take_packed()?.into_iter().next();
        match first.ok_or(AppError::NoAttachment)?.1 {
            Packed::Here(path) => download::save_copy(&path, folder, name).await,
            Packed::Coming(files, file) => {
                let reading = files.open_whole(&file).await?;
                download::save_reading(reading, folder, name).await
            }
        }
    }

    /// Nur zum Anzeigen. „Dateien herunterladen“ braucht es dafür nicht.
    pub(super) async fn read_first(self) -> Result<Vec<u8>, AppError> {
        let first = self.files.into_iter().next();
        match first.ok_or(AppError::NoAttachment)?.1 {
            Origin::Here(stored) => {
                let read = tokio::fs::read(stored.path()).await;
                read.map_err(AppError::Folder)
            }
            Origin::Pc(file) => {
                let files = self.at_pc.ok_or(AppError::NoAttachment)?;
                files.open_whole(&file).await?.read_all().await
            }
        }
    }
}

impl Backend {
    /// Die Dateien einer Version, mit `file` nur diese. `None`, wenn sie vom Hauptserver
    /// kommen müssen.
    pub(super) async fn new_plugin_files(
        &self,
        plugin: Id,
        version: Id,
        file: Option<usize>,
    ) -> Result<Option<NewPluginFiles>, AppError> {
        let find = |history: &History| {
            let mut changes = history.object_changes(Plugin::object(plugin));
            let change = changes.find(|change| change.id == version)?;
            let version = PluginVersion::from_change(change)?;
            if !version.exists(history, plugin) {
                return None;
            }
            let files = version.details.files().iter();
            let files = files.map(|file| (file.name.as_str().to_owned(), file.content));
            Some(match file {
                Some(number) => files.skip(number).take(1).collect(),
                None => files.collect(),
            })
        };
        self.new_contents_of(plugin, find).await
    }

    /// Ein Bild auf der Seite des Plugins, sonst wie [`Self::new_plugin_files`].
    pub(super) async fn new_plugin_image(
        &self,
        plugin: Id,
        image: ContentHash,
    ) -> Result<Option<NewPluginFiles>, AppError> {
        let find = |history: &History| {
            let images = Plugin::find(history, plugin)?.images;
            let is_wanted = |one: &PluginImage| {
                one.content.hash == *image.as_bytes() && one.content.size <= PluginImage::MAX_BYTES
            };
            let image = images.into_iter().find(is_wanted)?;
            let name = image.download_name().as_str().to_owned();
            Some(vec![(name, image.content)])
        };
        self.new_contents_of(plugin, find).await
    }

    async fn new_contents_of(
        &self,
        plugin: Id,
        find: impl FnOnce(&History) -> Option<Vec<(String, FileContent)>>,
    ) -> Result<Option<NewPluginFiles>, AppError> {
        let object = Plugin::object(plugin);
        let (store, own) = {
            let current = self.0.current.read().await;
            let Some(online) = &current.online else {
                return Ok(None);
            };
            (
                online.workspace.store.clone(),
                Arc::clone(&online.new_files),
            )
        };
        let history = store.history_of(&[object].into()).await?;
        let Some(wanted) = find(&history).filter(|wanted| !wanted.is_empty()) else {
            return Ok(None);
        };
        let at_pc = self.files_at_pc().await;
        let mut files = Vec::with_capacity(wanted.len());
        for (name, content) in wanted {
            let origin = if let Some(stored) = own.own_content(content).await? {
                Origin::Here(stored)
            } else {
                let at_pc = at_pc.as_ref();
                let found =
                    at_pc.and_then(|files| files.find_in_library(object, name.clone(), content));
                let Some(found) = found else {
                    return Ok(None);
                };
                Origin::Pc(found)
            };
            files.push((name, origin));
        }
        Ok(Some(NewPluginFiles { files, at_pc }))
    }
}
