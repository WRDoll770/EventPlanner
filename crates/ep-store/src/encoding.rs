//! Übersetzt Änderungen und Entscheidungen in Zeilen und zurück.

use std::collections::BTreeSet;

use ep_core::{
    Action, Change, ChangeContent, Choice, Decision, Field, Id, ObjectRef, Permission,
    PermissionSet, Refusal, Scope, Signature, Timestamp, Value, WallTime,
};
use sqlx::{
    Decode, Row, Sqlite, Type,
    query::Query,
    sqlite::{SqliteArguments, SqliteRow},
};

use crate::StoreError;

// Diese Zahlen stehen in vorhandenen Datenbanken und dürfen sich nicht ändern.
pub const DELETE: i64 = 0;
const SET_EMPTY: i64 = 1;
const SET_BOOL: i64 = 2;
const SET_INTEGER: i64 = 3;
pub const SET_TEXT: i64 = 4;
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
    let row = StoredRow::new(row, "changes")?;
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

/// Bindet eine Entscheidung in der Reihenfolge `timestamp, author, project,
/// object, conflict, field, contenders, keep`.
pub fn bind_decision<'q>(
    query: Query<'q, Sqlite, SqliteArguments>,
    decision: &'q Decision,
) -> Query<'q, Sqlite, SqliteArguments> {
    let choice = &decision.choice;
    query
        .bind(timestamp_blob(decision.timestamp))
        .bind(id_blob(decision.author))
        .bind(id_blob(choice.object.project))
        .bind(id_blob(choice.object.object))
        .bind(id_blob(choice.conflict))
        .bind(match &choice.scope {
            Scope::Field(field) => Some(field.as_str()),
            Scope::Deletion => None,
        })
        .bind(ids_blob(&choice.contenders))
        .bind(id_blob(choice.keep))
}

pub fn read_decision(row: &SqliteRow) -> Result<Decision, StoreError> {
    let row = StoredRow::new(row, "decisions")?;
    let field: Option<String> = row.get_optional("field")?;
    Ok(Decision {
        timestamp: row.parse("timestamp", parse_timestamp)?,
        author: row.parse("author", parse_id)?,
        choice: Choice {
            conflict: row.parse("conflict", parse_id)?,
            object: ObjectRef {
                project: row.parse("project", parse_id)?,
                object: row.parse("object", parse_id)?,
            },
            scope: field.map_or(Scope::Deletion, |field| Scope::Field(Field::new(field))),
            contenders: row.parse("contenders", parse_ids)?,
            keep: row.parse("keep", parse_id)?,
        },
    })
}

// Auch diese Zahlen stehen in vorhandenen Datenbanken.
pub const fn permission_code(permission: Permission) -> i64 {
    match permission {
        Permission::EditProjects => 1,
        Permission::ViewAllFiles => 2,
        Permission::EditMaterial => 3,
        Permission::ResolveConflicts => 4,
        Permission::ShareTemporarily => 5,
        Permission::EditWiki => 6,
        Permission::WriteChat => 7,
        Permission::ReadProjects => 8,
        Permission::WriteFiles => 9,
        Permission::ReadMaterial => 10,
        Permission::ReadWiki => 11,
        Permission::ReadChat => 12,
        Permission::ReadDirect => 13,
        Permission::WriteDirect => 14,
        Permission::ReadFiles => 15,
        Permission::DownloadFiles => 16,
        Permission::ReadGdtf => 17,
        Permission::WriteGdtf => 18,
        Permission::DeleteGdtf => 19,
        Permission::ReadPlugins => 20,
        Permission::WritePlugins => 21,
        Permission::DeletePlugins => 22,
    }
}

pub fn parse_permission(code: i64) -> Option<Permission> {
    Permission::ALL
        .into_iter()
        .find(|permission| permission_code(*permission) == code)
}

/// Mehrere Rechte in einer Zahl. Für jedes steht das Bit mit der Nummer aus
/// [`permission_code`].
pub fn permissions_code(permissions: PermissionSet) -> i64 {
    permissions.iter().fold(0, |bits, permission| {
        bits | 1 << permission_code(permission)
    })
}

/// `None`, wenn ein Bit kein bekanntes Recht ist.
pub fn parse_permissions(code: i64) -> Option<PermissionSet> {
    let is_in = |permission: &Permission| code & (1 << permission_code(*permission)) != 0;
    let permissions = Permission::ALL.into_iter().filter(is_in).collect();
    (permissions_code(permissions) == code).then_some(permissions)
}

/// Fehlende Rechte stehen unter der Zahl des Rechts, alles andere ab 100.
pub const fn refusal_code(refusal: Refusal) -> i64 {
    match refusal {
        Refusal::MissingPermission(permission) => permission_code(permission),
        Refusal::DuplicateId => 100,
        Refusal::AlreadyDecided => 101,
        Refusal::Outdated => 102,
        Refusal::TooLarge => 103,
        Refusal::FileNotShared => 104,
        Refusal::InvalidMessage => 105,
        Refusal::RecipientDeleted => 108,
        Refusal::ForeignMessage => 106,
        Refusal::ContentMissing => 107,
        Refusal::InvalidGdtf => 109,
        Refusal::InvalidPlugin => 110,
        Refusal::PluginNumberTaken => 111,
    }
}

pub fn parse_refusal(code: i64) -> Option<Refusal> {
    match code {
        100 => Some(Refusal::DuplicateId),
        101 => Some(Refusal::AlreadyDecided),
        102 => Some(Refusal::Outdated),
        103 => Some(Refusal::TooLarge),
        104 => Some(Refusal::FileNotShared),
        105 => Some(Refusal::InvalidMessage),
        108 => Some(Refusal::RecipientDeleted),
        106 => Some(Refusal::ForeignMessage),
        107 => Some(Refusal::ContentMissing),
        109 => Some(Refusal::InvalidGdtf),
        110 => Some(Refusal::InvalidPlugin),
        111 => Some(Refusal::PluginNumberTaken),
        _ => parse_permission(code).map(Refusal::MissingPermission),
    }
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

pub struct StoredRow<'r> {
    row: &'r SqliteRow,
    table: &'static str,
    number: i64,
}

impl<'r> StoredRow<'r> {
    pub fn new(row: &'r SqliteRow, table: &'static str) -> Result<Self, StoreError> {
        Ok(Self {
            row,
            table,
            number: row.try_get("number")?,
        })
    }

    pub fn get_optional<T>(&self, column: &'static str) -> Result<Option<T>, StoreError>
    where
        T: Decode<'r, Sqlite> + Type<Sqlite>,
    {
        self.row.try_get(column).map_err(|_| self.damaged(column))
    }

    // Ohne den Umweg über `Option` läse sqlx ein fehlendes Feld als 0 oder
    // leeren Text.
    pub fn get<T>(&self, column: &'static str) -> Result<T, StoreError>
    where
        T: Decode<'r, Sqlite> + Type<Sqlite>,
    {
        self.get_optional(column)?
            .ok_or_else(|| self.damaged(column))
    }

    pub fn parse<T>(
        &self,
        column: &'static str,
        parse: fn(&[u8]) -> Option<T>,
    ) -> Result<T, StoreError> {
        parse(self.get(column)?).ok_or_else(|| self.damaged(column))
    }

    pub fn damaged(&self, column: &'static str) -> StoreError {
        StoreError::Damaged {
            table: self.table,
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

pub fn ids_blob(ids: &BTreeSet<Id>) -> Vec<u8> {
    ids.iter().copied().flat_map(id_bytes).collect()
}

pub fn parse_id(bytes: &[u8]) -> Option<Id> {
    let bytes = bytes.try_into().ok()?;
    Some(Id::from_u128(u128::from_be_bytes(bytes)))
}

fn parse_ids(bytes: &[u8]) -> Option<BTreeSet<Id>> {
    bytes.chunks(ID_LEN).map(parse_id).collect()
}

/// Uhrzeit, Zähler und Gerät hintereinander. SQLite sortiert diese Bytes genauso
/// wie `ep-core` die Zeitstempel. Als Zahl passt die Uhrzeit nicht immer in
/// SQLite, weil es dort keine 64 Bit ohne Vorzeichen gibt.
pub fn timestamp_blob(timestamp: Timestamp) -> Vec<u8> {
    let mut bytes = timestamp.time().as_unix_millis().to_be_bytes().to_vec();
    bytes.extend(timestamp.counter().to_be_bytes());
    bytes.extend(id_bytes(timestamp.device()));
    bytes
}

pub fn parse_timestamp(bytes: &[u8]) -> Option<Timestamp> {
    let (millis, rest) = bytes.split_first_chunk()?;
    let (counter, device) = rest.split_first_chunk()?;
    Some(Timestamp::from_parts(
        WallTime::from_unix_millis(u64::from_be_bytes(*millis)),
        u32::from_be_bytes(*counter),
        parse_id(device)?,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_sets_survive_as_a_number() {
        assert_eq!(permissions_code(PermissionSet::EMPTY), 0);
        assert_eq!(parse_permissions(0), Some(PermissionSet::EMPTY));
        for permission in Permission::ALL {
            let one: PermissionSet = [permission].into_iter().collect();
            assert_eq!(parse_permissions(permissions_code(one)), Some(one));
            let others = Permission::ALL
                .into_iter()
                .filter(|other| *other != permission);
            let others: PermissionSet = others.collect();
            assert_eq!(parse_permissions(permissions_code(others)), Some(others));
        }
        // Diese Zahl steht so in vorhandenen Datenbanken.
        let read_projects = [Permission::ReadProjects].into_iter().collect();
        assert_eq!(permissions_code(read_projects), 256);
        for unknown in [1, 1 << 40, -1] {
            assert_eq!(parse_permissions(unknown), None);
        }
    }
}
