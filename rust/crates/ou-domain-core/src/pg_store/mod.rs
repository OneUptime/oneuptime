//! The stores over the tables Node's release keeps: `PgCoreStore` reads and
//! writes the rows Node's services read and write, the same columns and JSON
//! shapes, so either release serves what the other wrote.
//!
//! A record field Node keeps nowhere in its tables (a project's invoices,
//! which are Stripe's, say) is answered with what a new record holds
//! (`ProjectRecord::new`, `UserRecord::new`) and is not written: each area's
//! module says which.

mod global_config;
mod projects;
mod users;

pub use projects::{
    hidden_products_of, onboarding_state_json, onboarding_state_of, visible_products_of,
    ALWAYS_SHOWN_PRODUCTS, PRODUCT_KEYS,
};
pub use users::{
    API_KEY_WITHOUT_END_MS, REAUTHENTICATION_FAILED_REASON, SIGNED_IN_WITHOUT_SSO_REASON,
};

use crate::DomainError;
use chrono::{DateTime, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// What a caller is told when the database cannot be read or written: the
/// words ou-auth's identity store answers with.
pub const STORE_UNAVAILABLE_MESSAGE: &str =
    "Your request could not be completed right now. Please try again in a few minutes.";

/// What a caller is told when a row names one that does not exist (a team
/// member of a project that is gone, say): Postgres refuses it by its
/// foreign key, as it refuses Node's.
pub const REFERS_TO_NOTHING_MESSAGE: &str = "A record this one refers to does not exist.";

/// Postgres's `foreign_key_violation`.
const FOREIGN_KEY_VIOLATION: &str = "23503";

/// The actor type Node records on a row OneUptime itself wrote.
const SYSTEM_ACTOR: &str = "System";

/// Projects, teams, users and the server's settings, kept in Node's tables.
#[derive(Clone)]
pub struct PgCoreStore {
    pool: PgPool,
}

impl std::fmt::Debug for PgCoreStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgCoreStore").finish_non_exhaustive()
    }
}

impl PgCoreStore {
    /// The store over the database `pool` connects to, which `oneuptime
    /// migrate` (or Node's own migrations) set up.
    pub const fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    /// The pool this store reads and writes through.
    pub const fn pool(&self) -> &PgPool {
        &self.pool
    }
}

/// The UUID `text` names; `None` when it names none, as no row's ID can be.
fn id_of(text: &str) -> Option<Uuid> {
    Uuid::parse_str(text.trim()).ok()
}

/// A statement that failed, as the caller hears of it.
fn failed(err: sqlx::Error) -> DomainError {
    if err
        .as_database_error()
        .and_then(|e| e.code())
        .is_some_and(|code| code == FOREIGN_KEY_VIOLATION)
    {
        return DomainError::BadData(REFERS_TO_NOTHING_MESSAGE.to_string());
    }
    tracing::warn!(error = %err, "ou-domain-core could not read or write its database.");
    DomainError::ServiceUnavailable(STORE_UNAVAILABLE_MESSAGE.to_string())
}

/// `ms` (milliseconds since the epoch) as a timestamp column holds it.
fn at(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::from_timestamp_millis(ms)
}

/// A nullable timestamp column, in milliseconds since the epoch.
fn ms_of(row: &PgRow, column: &str) -> Result<Option<i64>, sqlx::Error> {
    Ok(row
        .try_get::<Option<DateTime<Utc>>, _>(column)?
        .map(|t| t.timestamp_millis()))
}

/// A nullable boolean column, false when it holds nothing.
fn flag(row: &PgRow, column: &str) -> Result<bool, sqlx::Error> {
    Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
}

/// A nullable text column, empty when it holds nothing.
fn text(row: &PgRow, column: &str) -> Result<String, sqlx::Error> {
    Ok(row
        .try_get::<Option<String>, _>(column)?
        .unwrap_or_default())
}

/// A nullable UUID column, as the records keep IDs: lowercase text.
fn uuid_text(row: &PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    Ok(row
        .try_get::<Option<Uuid>, _>(column)?
        .map(|id| id.to_string()))
}

/// `value` for an `integer` column, refused when the column cannot hold it.
fn int4(value: i64, what: &str) -> Result<i32, DomainError> {
    i32::try_from(value).map_err(|_| DomainError::BadData(format!("{what} is out of range.")))
}

/// `value` for an `integer` column of a count, refused when the column
/// cannot hold it.
fn count4(value: u64, what: &str) -> Result<i32, DomainError> {
    i32::try_from(value).map_err(|_| DomainError::BadData(format!("{what} is out of range.")))
}

/// An `integer` column holding a count or a number of days, never below zero.
fn unsigned(row: &PgRow, column: &str) -> Result<u64, sqlx::Error> {
    let value = row.try_get::<Option<i32>, _>(column)?.unwrap_or(0);
    Ok(u64::try_from(value).unwrap_or(0))
}

/// `Some(value)`, or `None` for an empty one, as Node leaves a blank column null.
fn nonempty(value: &str) -> Option<&str> {
    (!value.is_empty()).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_out_of_an_integer_columns_range_are_refused() {
        assert_eq!(int4(-5, "x").ok(), Some(-5));
        assert!(
            matches!(int4(i64::MAX, "The balance"), Err(DomainError::BadData(m)) if m == "The balance is out of range.")
        );
        assert_eq!(count4(7, "x").ok(), Some(7));
        assert!(count4(u64::MAX, "x").is_err());
        assert_eq!(nonempty(""), None);
        assert_eq!(nonempty("a"), Some("a"));
        assert!(id_of("nope").is_none());
        assert!(at(0).is_some());
    }
}
