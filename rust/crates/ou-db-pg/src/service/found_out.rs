//! What OneUptime finds out about a record by itself, and writes with a statement of its own: that
//! a data check fails, how a pipeline's last run ended, that a data product is late.
//!
//! [`make_update`](super::direct_writes::make_update) is for a writer that knows which columns it
//! changes. Here nearly every statement writes what the row holds already. So the row is read
//! before it and after it, in its transaction, and what differs is told ([`FoundOut`]).
//!
//! What moves with every pass, such as when a check ran last, is bookkeeping
//! ([`OwnUpdate::is_bookkeeping`]): when nothing else changed, only the workflows that watch it
//! hear of it.

use super::direct_writes::{announced_table, server_service, OwnUpdate};
use super::executor::stored_columns_on;
use super::workflow_changes::AwaitedUpdate;
use super::*;
use crate::heap_future::boxed;
use sqlx::postgres::PgArguments;
use sqlx::query::Query;
use sqlx::{PgConnection, Postgres};

/// A row that OneUptime writes what it found out into.
#[derive(Debug, Clone, Copy)]
pub struct FoundRow {
    /// Its table.
    pub table_name: &'static str,
    /// The row.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The columns that change only when there is something new to say, such as a status.
    pub news: &'static [&'static str],
    /// The columns that move with every pass, such as when the row was looked at last.
    pub moves_with_every_pass: &'static [&'static str],
}

/// What the statements of one transaction change of a [`FoundRow`], told through the server's own
/// service: asked for before the transaction begins, read around the statements
/// ([`Self::read_before`], [`Self::read_after`]), and told once it is committed ([`Self::tell`]).
#[derive(Debug)]
pub struct FoundOut {
    row: FoundRow,
    /// What tells of it. None where nobody could hear of it: then nothing is read either.
    told_by: Option<(Arc<PgService>, &'static PgTableDescriptor)>,
    /// What workflows wait for when there is news in the row.
    awaited_news: Option<Arc<AwaitedUpdate>>,
    /// What they wait for when it only moved on.
    awaited_movement: Option<Arc<AwaitedUpdate>>,
    before: Option<PgRow>,
    news: Vec<&'static str>,
    change: Option<WorkflowChange>,
}

impl FoundOut {
    /// Asks who waits for what the writer is about to find out about `row`.
    pub async fn about(row: FoundRow) -> Self {
        let mut found = Self {
            row,
            told_by: None,
            awaited_news: None,
            awaited_movement: None,
            before: None,
            news: Vec::new(),
            change: None,
        };
        let Some((service, table)) = server_service().zip(announced_table(row.table_name)) else {
            return found;
        };
        let has_news = !row.news.is_empty();
        if has_news {
            let all = [row.news, row.moves_with_every_pass].concat();
            found.awaited_news = found.awaited(&service, table, &all, false).await;
        }
        // Whoever waits for a part of what moves waits for all of it.
        let may_move = !row.moves_with_every_pass.is_empty();
        if may_move && (!has_news || found.awaited_news.is_some()) {
            let moving = row.moves_with_every_pass;
            found.awaited_movement = found.awaited(&service, table, moving, true).await;
        }
        let is_awaited = found.awaited_news.is_some() || found.awaited_movement.is_some();
        let is_shown = table.workflow_update && service.realtime_emitter().is_some();
        let is_listened_to = service.hooks.told_of_writes(table.table_name).is_some();
        if is_awaited || (has_news && (is_shown || is_listened_to)) {
            found.told_by = Some((service, table));
        }
        found
    }

    async fn awaited(
        &self,
        service: &PgService,
        table: &'static PgTableDescriptor,
        columns: &[&str],
        is_bookkeeping: bool,
    ) -> Option<Arc<AwaitedUpdate>> {
        let update = OwnUpdate {
            table_name: self.row.table_name,
            id: self.row.id,
            project_id: Some(self.row.project_id),
            columns,
            is_bookkeeping,
        };
        let project = Some(self.row.project_id.to_string());
        boxed(|| service.awaited_own_update(table, update, project)).await
    }

    /// Reads the row before it is written, on the connection of the writer's transaction. Nobody
    /// else changes it until that ends.
    ///
    /// # Errors
    ///
    /// When the row could not be read.
    pub async fn read_before(&mut self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        self.before = self.read(conn, true).await?;
        Ok(())
    }

    /// Reads what the statements since [`Self::read_before`] left in the row, and queues the job
    /// that starts the workflows waiting for what changed, together with the row.
    ///
    /// # Errors
    ///
    /// When the row could not be read, or the job not be queued.
    pub async fn read_after(&mut self, conn: &mut PgConnection) -> Result<(), sqlx::Error> {
        let Some(before) = self.before.take() else {
            return Ok(());
        };
        let Some(after) = self.read(conn, false).await? else {
            return Ok(());
        };
        let is_new = |column: &&'static str| before.get(*column) != after.get(*column);
        self.news = self.row.news.iter().copied().filter(is_new).collect();
        let awaited = if self.news.is_empty() {
            &self.awaited_movement
        } else {
            &self.awaited_news
        };
        let change = (awaited.as_ref()).and_then(|awaited| awaited.note(&before, &after));
        if let Some(change) = &change {
            change.job().queue_on(conn).await?;
        }
        self.change = change;
        Ok(())
    }

    async fn read(
        &self,
        conn: &mut PgConnection,
        is_held: bool,
    ) -> Result<Option<PgRow>, sqlx::Error> {
        let Some((_, table)) = self.told_by.as_ref() else {
            return Ok(None);
        };
        let columns: Vec<&str> = std::iter::once(&"_id")
            .chain(self.row.news)
            .chain(self.row.moves_with_every_pass)
            .copied()
            .collect();
        stored_columns_on(conn, table, self.row.id, &columns, is_held)
            .await
            .map_err(|error| sqlx::Error::AnyDriverError(Box::new(error)))
    }

    /// Tells of what changed, once the transaction is committed: the workflows that wait for it
    /// and, when there is news, the pages open on the row and what listens to its table.
    pub async fn tell(self) {
        let Some((service, table)) = &self.told_by else {
            return;
        };
        let project = self.row.project_id.to_string();
        let has_news = !self.news.is_empty();
        if has_news {
            let projects = [project.clone()];
            let columns = self.news.clone();
            boxed(|| service.tell_of_written_rows(table, &projects, columns)).await;
        }
        if let Some(change) = &self.change {
            boxed(|| service.start_awaited_workflows(change)).await;
        }
        if has_news && table.workflow_update {
            let (update, id) = (DatabaseRequestType::Update, self.row.id.to_string());
            boxed(|| service.emit_realtime(table, update, &id, Some(project))).await;
        }
    }
}

/// Runs `statement`, which writes what OneUptime found out into `row`, and tells of what that
/// changed ([`FoundOut`]). Returns whether it wrote the row.
///
/// # Errors
///
/// When the row, or what goes with it, could not be written: then neither is.
pub async fn write_found(
    pool: &PgPool,
    row: FoundRow,
    statement: Query<'_, Postgres, PgArguments>,
) -> Result<bool, sqlx::Error> {
    let mut found = FoundOut::about(row).await;
    if found.told_by.is_none() {
        return Ok(statement.execute(pool).await?.rows_affected() > 0);
    }
    let mut tx = pool.begin().await?;
    found.read_before(&mut tx).await?;
    let written = statement.execute(&mut *tx).await?;
    found.read_after(&mut tx).await?;
    tx.commit().await?;
    found.tell().await;
    Ok(written.rows_affected() > 0)
}
