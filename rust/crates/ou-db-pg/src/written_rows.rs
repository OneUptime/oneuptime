//! What is told of every write of a table's rows, once it is committed, whoever made it and
//! whether or not it ran hooks: as Node's `DatabaseService` tells `TelemetryConfigVersions`
//! after each create, update, delete and move in a list. Told by table
//! ([`PgHookRegistry::tell_of_writes`](crate::hooks::PgHookRegistry::tell_of_writes)).

use async_trait::async_trait;

/// Rows of a table that a write created, changed or deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowsWritten<'a> {
    /// The table they are in.
    pub table_name: &'static str,
    /// The projects they are in, and the one an update moved them to; empty when the write
    /// does not say.
    pub project_ids: Vec<String>,
    /// The columns an update wrote; empty for any other write.
    pub columns: Vec<&'a str>,
    /// Whether the write deleted them.
    pub are_deleted: bool,
}

/// What is told of the writes of the tables it is registered for.
#[async_trait]
pub trait WrittenRowsListener: Send + Sync {
    /// `written` is committed. The write waits for this and cannot fail because of it.
    async fn rows_written(&self, written: RowsWritten<'_>);

    /// `written` is committed by a plain-SQL write that bypassed model hooks
    /// (`announce_insert`, `announce_update`, `announce_delete`, `make_update`). Defaults to a
    /// no-op because [`Self::rows_written`] already receives both hooked and unhooked writes;
    /// listeners whose table also registers `ModelHooks` can implement this to react to plain-SQL
    /// writes without duplicating what the hooks already ran.
    async fn direct_rows_written(&self, _written: RowsWritten<'_>) {}
}
