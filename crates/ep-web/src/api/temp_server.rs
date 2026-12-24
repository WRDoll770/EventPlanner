//! Welcher PC ohne Hauptserver einspringt. Das dürfen nur Admins sehen und ändern.

use std::collections::{BTreeMap, BTreeSet};

use ep_core::{Id, WallTime};
use js_sys::{Array, Object};
use wasm_bindgen::{JsCast, JsValue};

use super::{ApiError, field, read_list, send, text};

const PATH: &str = "api/temp-server";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TempServerChoice {
    pub pcs: Vec<Pc>,
    /// `None`, solange kein PC festgelegt ist.
    pub chosen: Option<Chosen>,
    /// So viele Bytes brauchen die Dateien jedes Projekts. `None` bei älteren Servern,
    /// von denen der PC keine Dateien bekommt.
    pub file_sizes: Option<BTreeMap<Id, u64>>,
}

/// Ein Rechner, auf dem sich die Desktop-App schon gemeldet hat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pc {
    pub id: Id,
    /// Wer dort zuletzt angemeldet war.
    pub name: String,
    /// Auf etwa eine Stunde genau.
    pub last_seen: WallTime,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chosen {
    pub pc: Id,
    pub projects: BTreeSet<Id>,
    /// Sonst springt er nicht ein.
    pub is_signed_in: bool,
    /// `None`, solange er noch nichts dazu gemeldet hat.
    pub files: Option<PcFiles>,
}

/// Was der PC an Dateien bereithält.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PcFiles {
    pub ready: u64,
    pub ready_size: u64,
    pub missing: u64,
    pub missing_size: u64,
    pub is_disk_full: bool,
    pub reported_at: WallTime,
}

pub async fn load() -> Result<TempServerChoice, ApiError> {
    let answer = send("GET", PATH, &[]).await?;
    let pcs = field(&answer, "devices").ok_or(ApiError::Unreachable)?;
    let chosen = field(&answer, "chosen").filter(|chosen| !chosen.is_null());
    Ok(TempServerChoice {
        pcs: read_list(&pcs, read_pc)?,
        chosen: chosen
            .map(|chosen| read_chosen(&chosen).ok_or(ApiError::Unreachable))
            .transpose()?,
        file_sizes: field(&answer, "file_sizes").and_then(|sizes| read_sizes(&sizes)),
    })
}

/// Ersetzt, was vorher festgelegt war.
pub async fn choose(pc: Id, projects: &BTreeSet<Id>) -> Result<(), ApiError> {
    let ids = projects.iter().map(|id| JsValue::from(id.to_string()));
    let body = [
        ("device", pc.to_string().into()),
        ("projects", ids.collect::<Array>().into()),
    ];
    send("PUT", PATH, &body).await.map(drop)
}

/// Danach springt kein PC mehr ein.
pub async fn remove() -> Result<(), ApiError> {
    send("DELETE", PATH, &[]).await.map(drop)
}

fn read_pc(pc: &JsValue) -> Option<Pc> {
    Some(Pc {
        id: text(pc, "id")?.parse().ok()?,
        name: text(pc, "name")?,
        last_seen: WallTime::from_unix_millis(whole_number(pc, "last_seen")?),
    })
}

fn read_chosen(chosen: &JsValue) -> Option<Chosen> {
    let projects = field(chosen, "projects")?.dyn_into::<Array>().ok()?;
    let projects = projects.iter().map(|id| id.as_string()?.parse().ok());
    Some(Chosen {
        pc: text(chosen, "device")?.parse().ok()?,
        projects: projects.collect::<Option<_>>()?,
        is_signed_in: field(chosen, "is_signed_in")?.as_bool()?,
        files: field(chosen, "files").and_then(|files| read_files(&files)),
    })
}

fn read_files(files: &JsValue) -> Option<PcFiles> {
    Some(PcFiles {
        ready: whole_number(files, "files")?,
        ready_size: whole_number(files, "size")?,
        missing: whole_number(files, "missing_files")?,
        missing_size: whole_number(files, "missing_size")?,
        is_disk_full: field(files, "is_disk_full")?.as_bool()?,
        reported_at: WallTime::from_unix_millis(whole_number(files, "reported_at")?),
    })
}

fn read_sizes(sizes: &JsValue) -> Option<BTreeMap<Id, u64>> {
    let projects = Object::keys(sizes.dyn_ref::<Object>()?);
    let sizes = projects.iter().map(|project| {
        let project = project.as_string()?;
        Some((project.parse().ok()?, whole_number(sizes, &project)?))
    });
    sizes.collect()
}

/// Zeiten in Millisekunden und Größen in Bytes passen genau in ein `f64`.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn whole_number(value: &JsValue, name: &str) -> Option<u64> {
    Some(field(value, name)?.as_f64()? as u64)
}
