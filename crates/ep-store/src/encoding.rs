//! Übersetzt Änderungen in Zeilen der Tabelle `changes` und zurück.

use std::collections::BTreeSet;

use ep_core::{
    Action, Change, ChangeContent, Field, Id, ObjectRef, Signature, Timestamp, Value, WallTime,
};
use sqlx::{
    Decode, Row, Sqlite, Type,
    query::Query,
    sqlite::{SqliteArguments, SqliteRow},
};

use crate::StoreError;

// Diese Zahlen stehen in vorhandenen Datenbanken und dürfen sich nicht ändern.
const DELETE: i64 = 0;
const SET_EMPTY: i64 = 1;
const SET_BOOL: i64 = 2;
const SET_INTEGER: i64 = 3;
const SET_TEXT: i64 = 4;
const SET_ID: i64 = 5;
const RESTORE: i64 = 6;

const ID_LEN: usize = 16;

/// Bindet den Inhalt in der Reihenfolge `id, timestamp, author, project,
/// object, seen, seen_decisions, action, field, value`.
pub fn bind_content<'q>(
    query: Query<'q, Sqlite, SqliteArguments>,
    content: &'q ChangeContent,
) -> Query<'q, Sqlite, SqliteArguments> {
    // Ohne `..`, damit ein neues Feld in `ep-core` auch hier auffällt.
    let ChangeContent {
        timestamp,
        id,
        author,
        object: ObjectRef { project, object },
        action,
        seen,
        seen_decisions,
    } = content;
    let query = query
        .bind(id_blob(*id))
        .bind(timestamp_blob(*timestamp))
        .bind(id_blob(*author))
        .bind(id_blob(*project))
        .bind(id_blob(*object))
        .bind(ids_blob(seen))
        .bind(ids_blob(seen_decisions));
    let (field, value) = match action {
        Action::Delete => {
            return query.bind(DELETE).bind(None::<&str>).bind(None::<i64>);
        }
        Action::Restore => {
            return query.bind(RESTORE).bind(None::<&str>).bind(None::<i64>);
        }
        Action::Set { field, value } => (field.as_str(), value),
    };
    match value {
        Value::Empty => query.bind(SET_EMPTY).bind(field).bind(None::<i64>),
        Value::Bool(value) => query.bind(SET_BOOL).bind(field).bind(*value),
        Value::Integer(value) => query.bind(SET_INTEGER).bind(field).bind(*value),
        Value::Text(value) => query.bind(SET_TEXT).bind(field).bind(value.as_str()),
        Value::Id(value) => query.bind(SET_ID).bind(field).bind(id_blob(*value)),
    }
}

/// Liest eine Zeile. Passt etwas nicht, ist das ein Fehler, damit keine
/// Änderung unbemerkt fehlt.
pub fn read_change(row: &SqliteRow) -> Result<Change, StoreError> {
    let row = StoredRow {
        row,
        number: row.try_get("number")?,
    };
    let content = ChangeContent {
        timestamp: row.parse("timestamp", parse_timestamp)?,
        id: row.parse("id", parse_id)?,
        author: row.parse("author", parse_id)?,
        object: ObjectRef {
            project: row.parse("project", parse_id)?,
            object: row.parse("object", parse_id)?,
        },
        action: read_action(&row)?,
        seen: row.parse("seen", parse_ids)?,
        seen_decisions: row.parse("seen_decisions", parse_ids)?,
    };
    let signature: Option<Vec<u8>> = row.get_optional("signature")?;
    Ok(Change {
        content,
        signature: signature.map(Signature::from_bytes),
    })
}

fn read_action(row: &StoredRow<'_>) -> Result<Action, StoreError> {
    let value = match row.get("action")? {
        DELETE => return Ok(Action::Delete),
        RESTORE => return Ok(Action::Restore),
        SET_EMPTY => Value::Empty,
        SET_BOOL => Value::Bool(row.get("value")?),
        SET_INTEGER => Value::Integer(row.get("value")?),
        SET_TEXT => Value::Text(row.get("value")?),
        SET_ID => Value::Id(row.parse("value", parse_id)?),
        _ => return Err(row.damaged("action")),
    };
    let field: String = row.get("field")?;
    Ok(Action::Set {
        field: Field::new(field),
        value,
    })
}

struct StoredRow<'r> {
    row: &'r SqliteRow,
    number: i64,
}

impl<'r> StoredRow<'r> {
    fn get_optional<T>(&self, column: &'static str) -> Result<Option<T>, StoreError>
    where
        T: Decode<'r, Sqlite> + Type<Sqlite>,
    {
        self.row.try_get(column).map_err(|_| self.damaged(column))
    }

    // Ohne den Umweg über `Option` läse sqlx ein fehlendes Feld als 0 oder
    // leeren Text.
    fn get<T>(&self, column: &'static str) -> Result<T, StoreError>
    where
        T: Decode<'r, Sqlite> + Type<Sqlite>,
    {
        self.get_optional(column)?
            .ok_or_else(|| self.damaged(column))
    }

    fn parse<T>(
        &self,
        column: &'static str,
        parse: fn(&[u8]) -> Option<T>,
    ) -> Result<T, StoreError> {
        parse(self.get(column)?).ok_or_else(|| self.damaged(column))
    }

    fn damaged(&self, column: &'static str) -> StoreError {
        StoreError::Damaged {
            number: self.number,
            column,
        }
    }
}

fn id_bytes(id: Id) -> [u8; ID_LEN] {
    id.as_u128().to_be_bytes()
}

pub fn id_blob(id: Id) -> Vec<u8> {
    id_bytes(id).to_vec()
}

pub fn parse_id(bytes: &[u8]) -> Option<Id> {
    let bytes = bytes.try_into().ok()?;
    Some(Id::from_u128(u128::from_be_bytes(bytes)))
}

fn ids_blob(ids: &BTreeSet<Id>) -> Vec<u8> {
    ids.iter().copied().flat_map(id_bytes).collect()
}

fn parse_ids(bytes: &[u8]) -> Option<BTreeSet<Id>> {
    bytes.chunks(ID_LEN).map(parse_id).collect()
}

/// Uhrzeit, Zähler und Gerät hintereinander. SQLite sortiert diese Bytes genauso
/// wie `ep-core` die Zeitstempel. Als Zahl passt die Uhrzeit nicht immer in
/// SQLite, weil es dort keine 64 Bit ohne Vorzeichen gibt.
fn timestamp_blob(timestamp: Timestamp) -> Vec<u8> {
    let mut bytes = timestamp.time().as_unix_millis().to_be_bytes().to_vec();
    bytes.extend(timestamp.counter().to_be_bytes());
    bytes.extend(id_bytes(timestamp.device()));
    bytes
}

fn parse_timestamp(bytes: &[u8]) -> Option<Timestamp> {
    let (millis, rest) = bytes.split_first_chunk()?;
    let (counter, device) = rest.split_first_chunk()?;
    Some(Timestamp::from_parts(
        WallTime::from_unix_millis(u64::from_be_bytes(*millis)),
        u32::from_be_bytes(*counter),
        parse_id(device)?,
    ))
}
