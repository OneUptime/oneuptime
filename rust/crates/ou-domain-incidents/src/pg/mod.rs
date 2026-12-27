//! The crate's stores over the tables Node's release keeps, in PostgreSQL: what
//! `ou-app` mounts the routers on, so a record written by either release is read by the
//! other.
//!
//! Each store reads and writes the columns Node's services do (`IncidentService`,
//! `OnCallDutyPolicyService` and the rest), with the columns every Node row carries:
//! `version`, `createdAt`/`updatedAt`, `createdByActorType`, `slug` where the table has one.
//! A delete is a hard delete, as `DatabaseService.deleteBy` makes it. What a record of this
//! crate holds that Node keeps in no column is derived from the rows Node does keep, where it
//! can be (an episode's reopenings from its state timeline, a run's passed-on people from its
//! pages); each such field says so where it is read.

mod incidents;
mod oncall;
mod twilio;

pub use incidents::PgIncidentsStore;
pub use oncall::PgOnCallStore;
pub(crate) use oncall::{
    get_schedule_ids_off_on_holiday_calendars, mark_schedules_for_roster_refresh,
    mark_schedules_off_on_holiday_calendars, mask_identifier, rotation_of, MaskedIdentifierKind,
};
pub use twilio::{PgTwilioAccounts, ServerTwilioEnvironment};

use crate::state::DomainError;
use ou_db_pg::{DbError, PostgresErrorTranslator};
use ou_wire::read_stored_row;
use serde::de::DeserializeOwned;
use serde_json::Value;
use uuid::Uuid;

/// What a request is told when the database cannot be read or written.
pub const STORE_UNAVAILABLE_MESSAGE: &str =
    "Your request could not be completed right now. Please try again in a few minutes.";

/// What a request is told when a row the database holds cannot be read as its record.
pub const ROW_UNREADABLE_MESSAGE: &str =
    "A record could not be read. Please try again, or contact support if this persists.";

/// When the `n`th of a list's link rows is written: a microsecond after the one before it,
/// so that the list is read back in its order, as Node writes the rows one by one.
const IN_ORDER: &str = "now() + x.n * interval '1 microsecond'";

/// Who a row OneUptime writes on its own is created by (`RecordActorType.System`).
const SYSTEM_ACTOR: &str = "System";

/// Who a row a person's request writes is created by (`RecordActorType.User`).
const USER_ACTOR: &str = "User";

/// The database could not be read or written: translates PostgreSQL constraint, invalid-input,
/// length, and query-timeout SQLSTATEs into actionable errors; anything else tells the request
/// to try again.
fn failed(err: sqlx::Error) -> DomainError {
    pg_failed("incidents store", err)
}

/// Logs a PostgreSQL failure tagged with `context` and returns the standard service-unavailable
/// domain error, after translating constraint, invalid-input, length, and timeout SQLSTATEs.
pub(crate) fn pg_failed(context: &str, err: sqlx::Error) -> DomainError {
    if let Some(column) = required_column(&err) {
        return DomainError::BadData(format!(
            "{column} is required. Fill in {column}, then try again."
        ));
    }
    match PostgresErrorTranslator::translate_sqlx(&err, None) {
        DbError::Database(_) => {
            tracing::error!(context, error = %err, "incidents PostgreSQL error");
            DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
        }
        translated => DomainError::from(translated),
    }
}

/// Returns a [`sqlx::Error`] mapper closure tagging the error log with `context`.
pub(crate) fn pg_err(context: &'static str) -> impl FnOnce(sqlx::Error) -> DomainError {
    move |err| pg_failed(context, err)
}

/// The column a write left empty that the table requires (`not_null_violation`).
fn required_column(err: &sqlx::Error) -> Option<String> {
    let err = err.as_database_error()?;
    if err.code().as_deref() != Some("23502") {
        return None;
    }
    err.try_downcast_ref::<sqlx::postgres::PgDatabaseError>()?
        .column()
        .map(str::to_string)
}

/// A row that is not what its record reads.
fn undecodable(err: serde_json::Error) -> DomainError {
    tracing::error!(error = %err, "incidents store: a row could not be read as its record");
    DomainError::Internal(ROW_UNREADABLE_MESSAGE.to_string())
}

/// A row, read as JSON by its query, as its record.
fn decode<T: DeserializeOwned>(value: Value) -> Result<T, DomainError> {
    read_stored_row(value).map_err(undecodable)
}

/// Each row, read as JSON by its query, as its record.
fn decode_all<T: DeserializeOwned>(values: Vec<Value>) -> Result<Vec<T>, DomainError> {
    values.into_iter().map(decode).collect()
}

/// The rows that can be read, as their records. One that cannot is left out, and the log says
/// which: it must not keep the others from being read.
fn decode_readable<T: DeserializeOwned>(values: Vec<Value>, what: &str) -> Vec<T> {
    let mut read = Vec::with_capacity(values.len());
    for value in values {
        let id = value.get("id").and_then(Value::as_str).map(str::to_string);
        match read_stored_row(value) {
            Ok(record) => read.push(record),
            Err(err) => {
                tracing::error!(what, id, error = %err, "A record cannot be read, and is left out.");
            }
        }
    }
    read
}

/// A record id as Node keeps it, a UUID; none for one that is not, which no row has.
fn uuid_of(raw: &str) -> Option<Uuid> {
    Uuid::parse_str(raw.trim()).ok()
}

/// An id a write names: Node keeps only UUIDs.
fn id_to_write(raw: &str) -> Result<Uuid, DomainError> {
    uuid_of(raw).ok_or_else(|| DomainError::BadData(format!("\"{raw}\" is not a valid id.")))
}

/// The ids a write names.
fn ids_to_write(raw: &[String]) -> Result<Vec<Uuid>, DomainError> {
    raw.iter().map(|id| id_to_write(id)).collect()
}

/// An id a write may leave out: none, or empty, is none.
fn optional_id(raw: Option<&str>) -> Result<Option<Uuid>, DomainError> {
    match raw.map(str::trim).filter(|id| !id.is_empty()) {
        Some(id) => id_to_write(id).map(Some),
        None => Ok(None),
    }
}

/// Who created a row (`createdByActorType`): the person who wrote it, else OneUptime.
fn actor_of(user_id: Option<&str>) -> &'static str {
    if user_id.is_some_and(|id| !id.trim().is_empty()) {
        USER_ACTOR
    } else {
        SYSTEM_ACTOR
    }
}

/// A column Node keeps encrypted, as it was written (`EncryptedColumnValue`): a value written
/// before the column was encrypted is read as it is, and one no secret opens is empty.
fn decrypted(stored: Option<String>, secret: &str, previous: Option<&str>) -> Option<String> {
    stored.map(|value| {
        if value.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
            ou_crypto::decrypt_with_rotation(&value, secret, previous).unwrap_or_default()
        } else {
            value
        }
    })
}

/// `text` cut to the `max` characters its column holds.
fn fit(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_that_is_not_its_record_is_an_internal_error() -> Result<(), Box<dyn std::error::Error>>
    {
        let read: Result<Uuid, DomainError> = decode(Value::Bool(true));
        assert_eq!(
            read,
            Err(DomainError::Internal(ROW_UNREADABLE_MESSAGE.to_string()))
        );
        Ok(())
    }

    #[test]
    fn ids_are_uuids_and_an_empty_one_is_none() -> Result<(), Box<dyn std::error::Error>> {
        assert!(id_to_write("not-an-id").is_err());
        assert_eq!(optional_id(Some(" ")), Ok(None));
        assert_eq!(optional_id(None), Ok(None));
        assert!(optional_id(Some("x")).is_err());
        assert_eq!(actor_of(Some("")), SYSTEM_ACTOR);
        assert_eq!(
            actor_of(Some("6f1b8c2e-3d4a-4b5c-8d6e-7f8091a2b3c4")),
            USER_ACTOR
        );
        assert_eq!(fit("abcdef", 3), "abc");
        Ok(())
    }

    #[test]
    fn an_encrypted_column_is_read_with_the_secret_and_a_plain_one_as_it_is(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let secret = "first-secret";
        let feed = "https://calendar.example/feed.ics";
        let stored = ou_crypto::encrypt(feed, secret);
        assert_eq!(
            decrypted(Some(stored.clone()), secret, None).as_deref(),
            Some(feed)
        );
        assert_eq!(
            decrypted(Some(stored), "new-secret", Some(secret)).as_deref(),
            Some(feed)
        );
        // Under a wrong secret, about one salt in 256 leaves a last block whose padding
        // still reads as valid, and the value is then a few bytes of noise rather than
        // empty, as with Node's `Encryption.decrypt`. This salt is not one of them.
        let salted = ou_crypto::encrypt_with_salt(feed, secret, b"saltsalt");
        assert_eq!(
            decrypted(Some(salted), "other-secret", None).as_deref(),
            Some("")
        );
        // Whatever the salt, a wrong secret never reads the value.
        for first in 0..=u8::MAX {
            let salt = [first, 1, 2, 3, 4, 5, 6, 7];
            let stored = ou_crypto::encrypt_with_salt(feed, secret, &salt);
            assert_ne!(
                decrypted(Some(stored), "other-secret", None).as_deref(),
                Some(feed),
                "salt {salt:?}"
            );
        }
        assert_eq!(
            decrypted(Some("plain".to_string()), secret, None).as_deref(),
            Some("plain")
        );
        assert_eq!(decrypted(None, secret, None), None);
        Ok(())
    }

    #[test]
    fn pg_failed_keeps_pool_timeouts_503() {
        assert_eq!(
            pg_failed("incidents store", sqlx::Error::PoolTimedOut),
            DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
        );
    }

    #[tokio::test]
    async fn pg_failed_translates_fk_not_null_invalid_uuid_and_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let bad_uuid = sqlx::query("SELECT $1::uuid")
            .bind("not-a-uuid")
            .execute(&pool)
            .await
            .err()
            .ok_or("expected 22P02")?;
        assert!(matches!(
            pg_failed("incidents store", bad_uuid),
            DomainError::BadData(_)
        ));

        let nn_err = sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, NULL, 'inc-nn', 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .err()
        .ok_or("expected 23502")?;
        assert!(matches!(
            failed(nn_err),
            DomainError::BadData(ref m) if m.contains("name is required")
        ));

        let fk_err = sqlx::query(
            r#"INSERT INTO "IncidentState"
                 ("_id", "projectId", "name", "slug", "color", "order", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Investigating', 'inc-fk-slug', '#ef4444', 1, 1, now(), now())"#,
        )
        .bind(Uuid::new_v4())
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await
        .err()
        .ok_or("expected 23503")?;
        assert!(matches!(
            pg_failed("incidents store", fk_err),
            DomainError::BadData(ref m) if m.contains("Project")
        ));

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '10ms'")
            .execute(&mut *tx)
            .await?;
        let timeout_err = sqlx::query("SELECT pg_sleep(0.2)")
            .execute(&mut *tx)
            .await
            .err()
            .ok_or("expected 57014")?;
        assert!(matches!(
            pg_failed("incidents store", timeout_err),
            DomainError::QueryTimeout(_)
        ));
        Ok(())
    }
}
