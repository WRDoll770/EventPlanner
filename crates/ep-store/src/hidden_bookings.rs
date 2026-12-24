//! Material, das in Projekten ohne Leserecht eingeplant ist: Der Hauptserver
//! rechnet es aus, die Geräte merken es sich.

use std::collections::BTreeSet;

use ep_core::{ChangeContent, ConflictView, Day, HiddenBooking, Id, Inventory, Period};
use sqlx::{SqliteConnection, sqlite::SqliteRow};

use crate::{
    Store, StoreError,
    accounts::read_id,
    encoding::{StoredRow, id_blob, parse_id},
    sync::{read_confirmed, to_sql},
};

impl Store {
    /// Ersetzt alles, was dieses Gerät über Material in verborgenen Projekten weiß.
    /// Liefert, ob das neu war.
    pub async fn save_hidden_bookings(
        &self,
        bookings: &[HiddenBooking],
    ) -> Result<bool, StoreError> {
        let mut new = bookings.to_vec();
        new.sort_unstable();
        let mut transaction = self.write().await?;
        if load_hidden_bookings(&mut transaction).await? == new {
            return Ok(false);
        }
        sqlx::query("DELETE FROM hidden_bookings")
            .execute(&mut *transaction)
            .await?;
        for booking in new {
            let day = |day: fn(Period) -> Day| booking.period.map(|one| day(one).days_since_1970());
            sqlx::query(
                "INSERT INTO hidden_bookings (material, first_day, last_day, quantity)
                 VALUES (?, ?, ?, ?)",
            )
            .bind(id_blob(booking.material))
            .bind(day(Period::first))
            .bind(day(Period::last))
            .bind(booking.quantity)
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(true)
    }
}

/// Alles aus [`Store::save_hidden_bookings`], sortiert.
pub async fn load_hidden_bookings(
    connection: &mut SqliteConnection,
) -> Result<Vec<HiddenBooking>, StoreError> {
    let rows = sqlx::query("SELECT * FROM hidden_bookings")
        .fetch_all(connection)
        .await?;
    let mut bookings = rows
        .iter()
        .map(read_booking)
        .collect::<Result<Vec<_>, _>>()?;
    bookings.sort_unstable();
    Ok(bookings)
}

fn read_booking(row: &SqliteRow) -> Result<HiddenBooking, StoreError> {
    let row = StoredRow::new(row, "hidden_bookings")?;
    let day = |column| -> Result<_, StoreError> {
        let day: Option<i32> = row.get_optional(column)?;
        Ok(day.map(Day::from_days_since_1970))
    };
    let period = match (day("first_day")?, day("last_day")?) {
        (Some(first), Some(last)) => {
            Some(Period::new(first, last).map_err(|_| row.damaged("last_day"))?)
        }
        _ => None,
    };
    Ok(HiddenBooking {
        material: row.parse("material", parse_id)?,
        period,
        quantity: row.get("quantity")?,
    })
}

/// Projekte, bei denen seit `number` etwas dazukam, das ihren Bedarf an Material
/// ändern kann.
pub async fn projects_with_new_needs(
    connection: &mut SqliteConnection,
    number: u64,
) -> Result<BTreeSet<Id>, StoreError> {
    sqlx::query(
        "SELECT DISTINCT project FROM (
             SELECT coalesce(changes.project, decisions.project) AS project,
                    coalesce(changes.object, decisions.object) AS object
             FROM confirmations
                 LEFT JOIN changes ON change = changes.number
                 LEFT JOIN decisions ON decision = decisions.number
             WHERE confirmations.number > ?) AS new
         WHERE project = object OR EXISTS (
             SELECT 1 FROM changes AS entry
             WHERE entry.project = new.project AND entry.object = new.object
                 AND entry.field GLOB 'packing.*')",
    )
    .bind(to_sql(number))
    .fetch_all(connection)
    .await?
    .iter()
    .map(|row| read_id(row, "project"))
    .collect()
}

/// Was ein Projekt nach allem Bestätigten braucht. Leer, wenn es gelöscht ist.
pub async fn load_needs(
    connection: &mut SqliteConnection,
    project: Id,
) -> Result<Vec<HiddenBooking>, StoreError> {
    let changes = sqlx::query(
        "SELECT changes.*, may_resolve
         FROM changes JOIN confirmations ON change = changes.number
         WHERE project = ?1 AND (object = ?1 OR object IN (
             SELECT object FROM changes WHERE project = ?1 AND field GLOB 'packing.*'))",
    )
    .bind(id_blob(project))
    .fetch_all(&mut *connection)
    .await?;
    let decisions = sqlx::query("SELECT * FROM decisions WHERE project = ? AND confirmed = 1")
        .bind(id_blob(project))
        .fetch_all(connection)
        .await?;
    let found = read_confirmed(&changes, &decisions)?;
    let may_resolve = |change: &ChangeContent| found.may_resolve.contains(&change.id);
    let view = ConflictView::new(&found.history, &found.decisions, &may_resolve);
    Ok(Inventory::from_history(&view.current()).needs_of(project))
}
