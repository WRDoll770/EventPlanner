//! GDTF-Ablage und Plugins ohne Hauptserver.

use std::io::{Cursor, Write as _};

use ep_core::{
    GdtfDetails, GdtfFile, ImageFormat, Permission, Plugin, PluginDraft, PluginFile, PluginImage,
    PluginVersion, PluginVersionDraft, Refusal,
};
use ep_store::ContentHash;
use zip::{ZipArchive, ZipWriter, write::SimpleFileOptions};

use super::*;

const READ: [&str; 3] = ["read_projects", "read_gdtf", "read_plugins"];
const WRITE: [&str; 2] = ["write_gdtf", "write_plugins"];
const PLUGIN: Id = Id::from_u128(60);
const FILES: [(&str, &[u8]); 2] = [("Geheim.xml", b"<GMA3/>"), ("Geheim.lua", b"Geheime Zeile")];

/// Eine gültige GDTF-Datei für ein erfundenes Gerät.
fn gdtf(name: &str) -> Vec<u8> {
    let mut archive = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default();
    archive.start_file("description.xml", options).unwrap();
    let xml = format!(r#"<GDTF><FixtureType Name="{name}" Manufacturer="Beispiel"/></GDTF>"#);
    archive.write_all(xml.as_bytes()).unwrap();
    archive.finish().unwrap().into_inner()
}

/// Eine Halle mit Alex am PC, der beide Ablagen nicht sieht. Zoe darf alles außer löschen,
/// Max darf nichts herunterladen, und Eva schreibt nur.
async fn library_hall() -> (Hall, [App; 3]) {
    let zoe = [&READ[..], &WRITE, &["download_files"]].concat();
    let eva = [&["read_projects", "download_files"][..], &WRITE].concat();
    let guests = [("Zoe", &zoe[..]), ("Max", &READ), ("Eva", &eva)];
    Hall::new().await.with_guests(guests, 0).await
}

impl App {
    /// Wartet, bis die Oberfläche neue Dateien für beide Ablagen anbietet.
    async fn until_takes_libraries(&self) {
        let takes = async |overview: &Overview| match &overview.place {
            Place::SignedIn { temp_server, .. } => temp_server.has_libraries,
            _ => false,
        };
        self.until("Ablagen", takes).await;
    }

    async fn enter_gdtf(&self, content: FileContent, details: &GdtfDetails) -> ObjectRef {
        let object = GdtfFile::object(content);
        let current = self.state().await.current;
        let actions = GdtfFile::add(&current, content, details).into_iter();
        self.write(actions.map(|action| (object, action)).collect())
            .await;
        object
    }

    async fn add_gdtf(&self, bytes: &[u8]) -> ObjectRef {
        let content = self.add_here(bytes).await;
        let details = ep_gdtf::read(bytes).unwrap();
        self.enter_gdtf(content, &details).await
    }

    async fn has(&self, object: ObjectRef) -> bool {
        let current = self.state().await.current;
        let state = current.object_state(object);
        state.is_some_and(|state| state.deleted_by.is_none())
    }

    async fn until_has(&self, object: ObjectRef) {
        self.until("Eintrag", async |_: &Overview| self.has(object).await)
            .await;
    }

    async fn until_lost(&self, object: ObjectRef) {
        self.until("gelöscht", async |_: &Overview| !self.has(object).await)
            .await;
    }

    async fn add_plugin(&self, images: Vec<PluginImage>) {
        let page = PluginDraft {
            title: "Geheimer Farbkreis".to_owned(),
            desk: "grandMA3".to_owned(),
            images,
            ..PluginDraft::default()
        };
        self.create(Plugin::object(PLUGIN), page.check().unwrap().create())
            .await;
    }

    async fn add_version(&self, number: &str, files: &[(&str, FileContent)]) {
        let files = files.iter().map(|(name, content)| PluginFile {
            name: FileName::new(name).unwrap(),
            content: *content,
        });
        let version = PluginVersionDraft {
            number: number.to_owned(),
            software: "2.1".to_owned(),
            notes: String::new(),
            files: files.collect(),
        };
        let current = self.state().await.current;
        let action = version.check().unwrap().add(&current, PLUGIN).unwrap();
        self.write(vec![(Plugin::object(PLUGIN), action)]).await;
    }

    async fn versions(&self) -> Vec<(String, Id)> {
        let versions = self.state().await;
        let versions = versions.view(|view| PluginVersion::all(&view, PLUGIN));
        let versions = versions.into_iter().filter(|version| !version.is_deleted);
        let name = |version: &PluginVersion| version.details.number().as_str().to_owned();
        let mut versions: Vec<_> = versions
            .map(|version| (name(&version), version.change))
            .collect();
        versions.sort();
        versions
    }

    /// Liefert die Kennung dieser Version, sobald sie da ist.
    async fn until_version(&self, number: &str) -> Id {
        let find = async || {
            let versions = self.versions().await;
            versions.into_iter().find(|(name, _)| name == number)
        };
        self.until(number, async |_: &Overview| find().await.is_some())
            .await;
        find().await.unwrap().1
    }

    async fn save_gdtf(&self, file: ObjectRef) -> Result<Vec<u8>, AppError> {
        let downloads = TempDir::new().unwrap();
        let name = "Spot.gdtf";
        let saving = self.backend.save_file(file, None, downloads.path(), name);
        let saved = saving.await;
        if saved.is_err() {
            // Auch von einem Versuch bleibt nichts liegen.
            assert_eq!(fs::read_dir(downloads.path()).unwrap().count(), 0);
        }
        saved.map(|name| fs::read(downloads.path().join(name)).unwrap())
    }

    async fn save_version(&self, version: Id, file: Option<usize>) -> Result<Vec<u8>, AppError> {
        let downloads = TempDir::new().unwrap();
        let backend = &self.backend;
        let saving = backend.save_plugin_version(PLUGIN, version, file, downloads.path(), "Datei");
        let saved = saving.await;
        if saved.is_err() {
            assert_eq!(fs::read_dir(downloads.path()).unwrap().count(), 0);
        }
        saved.map(|name| fs::read(downloads.path().join(name)).unwrap())
    }

    async fn image(&self, image: PluginImage) -> Result<Vec<u8>, AppError> {
        let hash = ContentHash::from_bytes(image.content.hash);
        self.backend.plugin_image(PLUGIN, hash).await
    }

    /// Lassen sich beide Dateien einzeln und als Archiv laden?
    async fn assert_opens(&self, version: Id) {
        for (number, (_, bytes)) in FILES.iter().enumerate() {
            let saved = self.save_version(version, Some(number)).await;
            assert_eq!(saved.unwrap(), *bytes);
        }
        let archive = self.save_version(version, None).await.unwrap();
        let mut archive = ZipArchive::new(Cursor::new(archive)).unwrap();
        assert_eq!(archive.len(), FILES.len());
        for (name, bytes) in FILES {
            let mut found = Vec::new();
            let mut file = archive.by_name(name).unwrap();
            std::io::copy(&mut file, &mut found).unwrap();
            assert_eq!(found, bytes);
        }
    }
}

fn is_missing_download(result: &Result<Vec<u8>, AppError>) -> bool {
    matches!(result, Err(AppError::MissingPermission(_)))
}

/// Danach hat der Hauptserver alles genau einmal, und der PC hat keine Kopie mehr.
#[tokio::test]
async fn new_gdtf_files_and_plugins_pass_a_pc_whose_person_sees_neither() {
    let (hall, [zoe, max, eva]) = library_hall().await;
    let Hall {
        server,
        data,
        kim,
        alex,
        ..
    } = hall;
    let old = gdtf("Geheim alt");
    let content = kim.upload(&old).await.unwrap();
    let old_file = kim.enter_gdtf(content, &ep_gdtf::read(&old).unwrap()).await;
    kim.until_nothing_waits().await;
    for app in [&zoe, &max] {
        app.until_has(old_file).await;
    }
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &max, &eva, &kim] {
        alex.accept(guest).await;
        guest.until_takes_libraries().await;
    }

    let spot = gdtf("Geheim neu");
    let file = zoe.add_gdtf(&spot).await;
    let image = PluginImage {
        content: zoe.add_here(PICTURE).await,
        format: ImageFormat::Png,
    };
    zoe.add_plugin(vec![image]).await;
    let mut contents = Vec::new();
    for (name, bytes) in FILES {
        contents.push((name, zoe.add_here(bytes).await));
    }
    zoe.add_version("1.0", &contents).await;
    for app in [&zoe, &max, &kim] {
        app.until_has(file).await;
        app.until_version("1.0").await;
        assert_eq!(app.image(image).await.unwrap(), PICTURE);
    }
    let first = kim.until_version("1.0").await;
    for app in [&zoe, &kim] {
        assert_eq!(app.save_gdtf(file).await.unwrap(), spot);
        app.assert_opens(first).await;
    }
    let refused = max.save_gdtf(file).await;
    assert!(is_missing_download(&refused), "{refused:?}");
    for number in [None, Some(0)] {
        let refused = max.save_version(first, number).await;
        assert!(is_missing_download(&refused), "{refused:?}");
    }
    // Älteres hat der PC nicht.
    kim.save_gdtf(old_file).await.unwrap_err();

    // Eva schreibt nur. Ihre Datei kommt an, sie selbst sieht nichts, und Alex am PC auch nicht.
    let from_eva = eva.add_gdtf(&gdtf("Geheim von Eva")).await;
    max.until_has(from_eva).await;
    kim.name_project(GALA, "Gala 2").await;
    for app in [&eva, &alex] {
        app.until_names(&["Gala 2"]).await;
        assert!(!app.has(file).await && !app.has(Plugin::object(PLUGIN)).await);
        app.save_gdtf(file).await.unwrap_err();
        app.save_version(first, Some(0)).await.unwrap_err();
        app.image(image).await.unwrap_err();
    }
    let state = format!("{:?}", alex.state().await.history);
    assert!(!state.contains("Geheim"), "{state}");

    // Kims Version zu Zoes Plugin darf nicht vor dem Plugin am Hauptserver ankommen.
    let update = kim.add_here(b"Geheime Zeile 2").await;
    kim.add_version("1.1", &[("Geheim.lua", update)]).await;
    let second = zoe.until_version("1.1").await;
    let saved = zoe.save_version(second, Some(0)).await;
    assert_eq!(saved.unwrap(), b"Geheime Zeile 2");
    // Nur Kim darf löschen.
    kim.write(vec![(from_eva, Action::Delete)]).await;
    for app in [&zoe, &max] {
        app.until_lost(from_eva).await;
    }

    // Kim ist zuerst wieder da, Zoe erst danach.
    let App {
        backend,
        folder,
        cable,
        times,
        account,
    } = zoe;
    drop(backend);
    let _server = TestServer::start(data.path(), Some(&address)).await;
    kim.until_online().await;
    let zoe = App {
        backend: open(&folder, &cable, times).await,
        folder,
        cable,
        times,
        account,
    };
    for app in [&zoe, &eva, &kim] {
        app.until_online().await;
        app.until_nothing_waits().await;
        assert_eq!(app.store().await.refused().await.unwrap(), []);
    }
    for app in [&zoe, &kim] {
        app.until_has(file).await;
        app.until_lost(from_eva).await;
        let versions = [("1.0".to_owned(), first), ("1.1".to_owned(), second)];
        assert_eq!(app.versions().await, versions);
        assert_eq!(app.save_gdtf(file).await.unwrap(), spot);
        assert_eq!(app.save_gdtf(old_file).await.unwrap(), old);
        app.assert_opens(first).await;
        assert_eq!(app.image(image).await.unwrap(), PICTURE);
    }
    for app in [&zoe, &eva, &kim, &alex] {
        app.until_new_files(0).await;
    }
}

/// Der PC lehnt ab, wofür das Recht fehlt. Was keine GDTF-Datei ist, lehnt der Hauptserver
/// auch auf diesem Weg ab, und wer es eingetragen hat, erfährt den Grund.
#[tokio::test]
async fn neither_missing_rights_nor_an_invalid_file_pass() {
    let (hall, [zoe, max, _eva]) = library_hall().await;
    let Hall {
        server,
        data,
        kim,
        alex,
        ..
    } = hall;
    let address = server.stop().await;
    alex.until_status(TempServerState::Hosting).await;
    for guest in [&zoe, &max, &kim] {
        alex.accept(guest).await;
        guest.until_takes_libraries().await;
    }
    let good = zoe.add_gdtf(&gdtf("Spot")).await;
    max.until_has(good).await;

    // So macht es nur eine veränderte App.
    let content = zoe.add_here(b"kein Archiv").await;
    let details = GdtfDetails::new("", "Beispiel", "Falsch", "", []).unwrap();
    let invalid = zoe.enter_gdtf(content, &details).await;
    kim.until_has(invalid).await;
    zoe.write(vec![(good, Action::Delete)]).await;
    let forbidden = max.add_gdtf(&gdtf("Von Max")).await;
    let later = zoe.add_gdtf(&gdtf("Danach")).await;
    kim.until_has(later).await;
    kim.name_project(GALA, "Gala 2").await;
    for app in [&zoe, &max] {
        app.until_names(&["Gala 2"]).await;
    }
    assert!(max.has(good).await && kim.has(good).await);
    assert!(!kim.has(forbidden).await && !zoe.has(forbidden).await);

    let _server = TestServer::start(data.path(), Some(&address)).await;
    for app in [&zoe, &max, &kim] {
        app.until_online().await;
        app.until_nothing_waits().await;
    }
    let refused = async |app: &App| {
        let refused = app.store().await.refused().await.unwrap().into_iter();
        let mut refused: Vec<_> = refused
            .map(|(entry, refusal)| (entry.object(), refusal))
            .collect();
        refused.sort_by_key(|(object, _)| *object != good);
        refused
    };
    let missing = |permission| Refusal::MissingPermission(permission);
    let of_zoe = [
        (good, missing(Permission::DeleteGdtf)),
        (invalid, Refusal::InvalidGdtf),
    ];
    assert_eq!(refused(&zoe).await, of_zoe);
    let of_max = [(forbidden, missing(Permission::WriteGdtf))];
    assert_eq!(refused(&max).await, of_max);
    assert_eq!(refused(&kim).await, []);
    kim.until_lost(invalid).await;
    for app in [&zoe, &max, &kim] {
        assert!(app.has(good).await);
        assert!(!app.has(forbidden).await && !app.has(invalid).await);
    }
}
