//! Die beiden Hauptserver, nur für Admins.

use wasm_bindgen::JsValue;

use super::{ApiError, field, read_list, send, text};

const SECOND: &str = "api/main-servers/second";

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MainServers {
    /// Adresse von Server 1. Fehlt, solange es keinen zweiten gibt.
    pub first: Option<String>,
    pub second: Option<Second>,
    /// Antwortet gerade Server 2, weil Server 1 fehlt? Dann ist über seine Kopie
    /// nichts bekannt.
    pub is_standing_in: bool,
    /// Neue Server, die Server 2 werden möchten.
    pub requests: Vec<Request>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Request {
    pub id: String,
    pub address: String,
    /// Unter dieser Adresse hat er Server 1 erreicht.
    pub first_address: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Second {
    pub address: String,
    pub is_connected: bool,
    /// Hat er gerade alles, was Server 1 hat?
    pub is_complete: bool,
    /// `None`, wenn er sich seit dem Start von Server 1 nicht gemeldet hat.
    pub missing_changes: Option<u32>,
    pub missing_files: u32,
    /// So viele Dateien holt sich Server 1 gerade von ihm zurück.
    pub returning_files: u32,
    pub problem: Option<String>,
}

pub async fn load() -> Result<MainServers, ApiError> {
    let answer = send("GET", "api/main-servers", &[]).await?;
    read(&answer).ok_or(ApiError::Unreachable)
}

/// `own_address` ist die Adresse des Servers, der die Anfrage bekommt.
pub async fn connect(own_address: &str, address: &str, code: &str) -> Result<(), ApiError> {
    let body = [
        ("address", address.into()),
        ("code", code.into()),
        ("own_address", own_address.into()),
    ];
    send("POST", SECOND, &body).await.map(drop)
}

/// Verbindet einen Server, der angefragt hat. `number` zeigt nur er selbst.
pub async fn accept(request: &str, number: &str) -> Result<(), ApiError> {
    let body = [("request", request.into()), ("number", number.into())];
    let path = "api/main-servers/requests/accept";
    send("POST", path, &body).await.map(drop)
}

pub async fn decline(request: &str) -> Result<(), ApiError> {
    let body = [("request", request.into())];
    let path = "api/main-servers/requests/decline";
    send("POST", path, &body).await.map(drop)
}

/// Findet Server 2 nach dem Einspielen eines Backups wieder, das ihn nicht kennt.
pub async fn reconnect(address: &str) -> Result<(), ApiError> {
    let body = [("address", address.into())];
    let path = "api/main-servers/second/reconnect";
    send("POST", path, &body).await.map(drop)
}

/// Liefert, ob Server 2 schon davon weiß.
pub async fn remove() -> Result<bool, ApiError> {
    let answer = send("DELETE", SECOND, &[]).await?;
    let was_told = field(&answer, "was_told").and_then(|told| told.as_bool());
    was_told.ok_or(ApiError::Unreachable)
}

/// Macht Server 2 zu Server 1 und umgekehrt.
pub async fn swap() -> Result<(), ApiError> {
    send("POST", "api/main-servers/swap", &[]).await.map(drop)
}

/// Macht Server 2 zu Server 1, weil dieser verloren ist.
pub async fn promote() -> Result<(), ApiError> {
    let path = "api/main-servers/promote";
    send("POST", path, &[]).await.map(drop)
}

fn read(answer: &JsValue) -> Option<MainServers> {
    let second = field(answer, "second").filter(JsValue::is_object);
    Some(MainServers {
        first: text(answer, "first"),
        second: match second {
            Some(second) => Some(read_second(&second)?),
            None => None,
        },
        is_standing_in: field(answer, "is_standing_in")?.as_bool()?,
        requests: match field(answer, "requests").filter(JsValue::is_object) {
            Some(requests) => read_list(&requests, read_request).ok()?,
            // Ein älterer Server kennt keine Anfragen.
            None => Vec::new(),
        },
    })
}

fn read_request(request: &JsValue) -> Option<Request> {
    Some(Request {
        id: text(request, "id")?,
        address: text(request, "address")?,
        first_address: text(request, "first_address")?,
    })
}

fn read_second(second: &JsValue) -> Option<Second> {
    // Mehr als vier Milliarden fehlen nie.
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let number = |name| Some(field(second, name)?.as_f64()? as u32);
    let flag = |name| field(second, name)?.as_bool();
    Some(Second {
        address: text(second, "address")?,
        is_connected: flag("is_connected")?,
        is_complete: flag("is_complete")?,
        missing_changes: number("missing_changes"),
        missing_files: number("missing_files")?,
        returning_files: number("returning_files")?,
        problem: text(second, "problem"),
    })
}
