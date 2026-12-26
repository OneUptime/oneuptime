//! What else is written with a change of a record, in the transaction that writes the record: all
//! of it is written, or none of it is, whatever happens to the server meanwhile.

use crate::job_with_record::JobWithRecord;
use crate::props::DbError;
use crate::service::PgRow;
use async_trait::async_trait;
use sqlx::PgConnection;
use std::fmt;

/// Other rows that change with each row an update writes ([`crate::hooks::UpdateBy::writes`]), that
/// a create writes with its record ([`crate::hooks::CreateBy::writes`]), or that change with a row
/// that is moved in its list ([`crate::hooks::ModelHooks::writes_with_move`]).
#[async_trait]
pub trait WritesWithRecord: fmt::Debug + Send + Sync {
    /// The columns of the record they depend on.
    fn columns(&self) -> &'static [&'static str];

    /// Writes them on `connection`. The record was `before` and is `after` now, `columns` of it
    /// as they are stored; a new record was nothing before, and is there whole. Nobody else
    /// changes it before the transaction ends. An error takes the record's own change back.
    async fn write(
        &self,
        connection: &mut PgConnection,
        before: &PgRow,
        after: &PgRow,
    ) -> Result<(), DbError>;
}

/// Queued with the record a create writes, for one that has more jobs than
/// [`crate::hooks::OnCreate::job`] holds.
#[async_trait]
impl WritesWithRecord for JobWithRecord {
    fn columns(&self) -> &'static [&'static str] {
        &["_id"]
    }

    async fn write(
        &self,
        connection: &mut PgConnection,
        _before: &PgRow,
        _after: &PgRow,
    ) -> Result<(), DbError> {
        self.queue_on(connection)
            .await
            .map_err(|error| DbError::Database(error.to_string()))
    }
}
