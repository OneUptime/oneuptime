//! What a delete finds out about other rows, and what it writes of them, in the transaction that
//! deletes its own: of two deletes at the same moment, each knows whether it came before the other
//! or after it.

use crate::props::DbError;
use async_trait::async_trait;
use sqlx::PgConnection;
use std::fmt;

/// Reads that go with a delete ([`crate::hooks::DeleteBy::reads`]). An error of theirs takes the
/// delete back: one that a read ran into, or a refusal of what the delete leaves.
#[async_trait]
pub trait ReadsWithDelete: fmt::Debug + Send + Sync {
    /// Reads on `connection` before the rows go, and locks there what nobody else may change
    /// until the delete is through.
    async fn before(&self, connection: &mut PgConnection) -> Result<(), DbError>;

    /// Reads on `connection` once the rows are gone, before the transaction ends. What follows from
    /// what it finds is written there, too: a job that it asks for, or a count of what is left.
    async fn after(&self, connection: &mut PgConnection) -> Result<(), DbError>;
}
