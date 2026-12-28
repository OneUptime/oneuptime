//! What a write OneUptime made with SQL of its own tells: the workflows that wait for the
//! record, the pages open on it, and what listens to the writes of its table
//! ([`crate::written_rows`]).
//!
//! An update of one row that [`make_update`] makes is told of as it is made, together with the row.
//!
//! [`PgService`] tells them of each write made through it. OneUptime also writes rows around it:
//! together with other rows in one transaction, on a condition the row has to meet, or in a crate
//! that holds only a pool. Node makes most of these writes through its database service, where
//! the workflows of the record's table start (`DatabaseService.triggerWorkflowAfterWrite`). Here
//! the writer says what it wrote, once the write is committed. One that holds the service calls
//! [`PgService::announce_insert`], [`PgService::announce_update`],
//! [`PgService::announce_upsert`] or [`PgService::announce_delete`]; one that holds only a pool,
//! the function of the same name, which goes through the server's own service
//! ([`install_server_service`]), as does whatever is written through a service made without
//! emitters of its own. An update of one row by its id needs no SQL of its own:
//! [`PgService::write_columns`]. Bookkeeping in many rows, that only the workflows watching it are
//! to hear of, is told of by [`PgService::announce_bookkeeping`], and bookkeeping that nobody is to
//! hear of has only what is worked out from it follow: [`PgService::follow_bookkeeping`].

use super::executor::queue_awaited;
use super::*;
use crate::heap_future::boxed;
use crate::hooks::HookContext;
use crate::hooks::UpdateBy;
use crate::metadata::find_table;
use crate::query_timeout::{CancelOnTimeoutPool, PgConnFuture};
use crate::writes_with_record::WritesWithRecord;
use parking_lot::RwLock;
use sqlx::PgConnection;
use std::collections::BTreeSet;
use std::time::Duration;

/// How long it is waited, each time, before what a write left in a row is read again when it
/// could not be.
const READ_AGAIN_AFTER: [Duration; 2] = [Duration::from_millis(500), Duration::from_secs(2)];

/// The server's own service, for the writers that hold only a pool.
static SERVER_SERVICE: RwLock<Option<Arc<PgService>>> = RwLock::new(None);

/// Has the writers that hold only a pool tell of what they write through `service`: the server
/// installs its own once it has built it. The last installed is used.
pub fn install_server_service(service: Arc<PgService>) {
    *SERVER_SERVICE.write() = Some(service);
}

/// The service installed, if any: without one (a command run beside the server) nobody is told.
pub fn server_service() -> Option<Arc<PgService>> {
    SERVER_SERVICE.read().clone()
}

/// [`PgService::announce_insert`], for a writer that holds only a pool.
pub async fn announce_insert(table_name: &str, ids: &[Uuid]) {
    if let Some(service) = server_service() {
        boxed(|| service.announce_insert(table_name, ids)).await;
    }
}

/// [`PgService::announce_update`], for a writer that holds only a pool.
pub async fn announce_update(table_name: &str, ids: &[Uuid], columns: &[&str]) {
    if let Some(service) = server_service() {
        boxed(|| service.announce_update(table_name, ids, columns)).await;
    }
}

/// [`PgService::announce_upsert`], for a writer that holds only a pool.
pub async fn announce_upsert(table_name: &str, id: Uuid, before: Option<&Value>, after: &Value) {
    if let Some(service) = server_service() {
        boxed(|| service.announce_upsert(table_name, id, before, after)).await;
    }
}

/// [`PgService::announce_delete`], for a writer that holds only a pool.
pub async fn announce_delete(table_name: &str, ids: &[Uuid], project_id: Uuid) {
    if let Some(service) = server_service() {
        boxed(|| service.announce_delete(table_name, ids, project_id)).await;
    }
}

/// An update of one row that OneUptime makes with a statement of its own ([`make_update`]).
#[derive(Debug, Clone, Copy)]
pub struct OwnUpdate<'a> {
    /// The table of the row.
    pub table_name: &'a str,
    /// The row.
    pub id: Uuid,
    /// The project of the row, where the writer knows it.
    pub project_id: Option<Uuid>,
    /// The columns it changes, where it changes the row at all.
    pub columns: &'a [&'a str],
    /// Whether it is bookkeeping, such as a reminder moved on: only the workflows that watch one
    /// of the columns hear of it (Node's `HEARD_ONLY_WHERE_WATCHED_KEY`), and nobody else.
    pub is_bookkeeping: bool,
}

/// Makes `update` with `write`, which answers whether it changed the row, and tells of it through
/// `service`, or through the server's own where the writer holds only a pool: as
/// [`PgService::announce_update`] does, but for what workflows wait for, which goes with the row.
/// Returns whether the row was changed.
///
/// # Errors
///
/// When the row, or what goes with it, could not be written: then neither is.
pub async fn make_update<F>(
    service: Option<&PgService>,
    pool: &PgPool,
    update: OwnUpdate<'_>,
    write: F,
) -> Result<bool, sqlx::Error>
where
    F: for<'c> FnOnce(&'c mut PgConnection) -> PgConnFuture<'c, bool> + Send,
{
    let servers = server_service();
    let pool = CancelOnTimeoutPool::from_process_default(pool.clone());
    let told = service.or(servers.as_deref());
    let Some((service, table)) = told.zip(announced_table(update.table_name)) else {
        return pool.execute_with(write).await;
    };
    let tenant_id = match update.project_id {
        Some(project_id) => Some(project_id.to_string()),
        None => {
            let now = service.columns_now(table, update.id, &[]).await;
            now.and_then(|(_, tenant_id)| tenant_id)
        }
    };
    let project = tenant_id.clone();
    let awaited = service.awaited_own_update(table, update, project).await;
    let is_changed = match &awaited {
        None => pool.execute_with(write).await?,
        Some(awaited) => {
            let mut tx = pool.begin().await?;
            let is_changed = tx.run(write).await?;
            if is_changed {
                // It says itself which columns it changes: each of them is told.
                let queued = queue_awaited(&mut tx, table, awaited, &PgRow::new()).await;
                queued.map_err(|error| sqlx::Error::AnyDriverError(Box::new(error)))?;
            }
            tx.commit().await?;
            is_changed
        }
    };
    if !is_changed {
        return Ok(false);
    }
    if !update.is_bookkeeping {
        let projects = Vec::from_iter(tenant_id.clone());
        let columns = update.columns.to_vec();
        boxed(|| service.tell_of_written_rows(table, &projects, columns)).await;
        let direct_columns = update.columns.to_vec();
        boxed(|| service.tell_direct_listener(table, &projects, direct_columns, false)).await;
    }
    if let Some(change) = awaited.and_then(|awaited| awaited.take()) {
        boxed(|| service.start_awaited_workflows(&change)).await;
    }
    if table.workflow_update && !update.is_bookkeeping {
        let (op, record_id) = (DatabaseRequestType::Update, update.id.to_string());
        boxed(|| service.emit_realtime(table, op, &record_id, tenant_id)).await;
    }
    Ok(true)
}

/// The columns in which a row, read as JSON (`to_jsonb`) before a write and after it, differs:
/// all but the two every write renews.
fn changed_columns<'a>(before: &Value, after: &'a Value) -> Vec<&'a str> {
    (after.as_object().into_iter().flatten())
        .filter(|(column, value)| {
            !matches!(column.as_str(), "version" | "updatedAt")
                && before.get(column.as_str()) != Some(value)
        })
        .map(|(column, _)| column.as_str())
        .collect()
}

/// The table `table_name` names. The name is the code's own: one that is no table is a mistake
/// in it, and is logged.
pub(super) fn announced_table(table_name: &str) -> Option<&'static PgTableDescriptor> {
    let table = find_table(table_name);
    if table.is_none() {
        tracing::error!(
            table = table_name,
            "A write of a table there is not cannot be told of"
        );
    }
    table
}

impl PgService {
    /// What starts the workflows of a write through this service: its own emitter or, for a
    /// service made beside the server's own (a mail sender makes one of its pool), the server's.
    pub(super) fn workflow_emitter(&self) -> Option<Arc<dyn WorkflowTriggerEmitter>> {
        let own = self.config.workflow_emitter.clone();
        own.or_else(|| server_service()?.config.workflow_emitter.clone())
    }

    /// What tells the open pages of a write through this service, as [`Self::workflow_emitter`].
    pub(super) fn realtime_emitter(&self) -> Option<Arc<dyn RealtimeEventEmitter>> {
        let own = self.config.realtime_emitter.clone();
        own.or_else(|| server_service()?.config.realtime_emitter.clone())
    }

    /// Writes `columns` of the row `id` of `table_name` as OneUptime itself, running none of the
    /// table's hooks (Node's `updateOneById` as root with `ignoreHooks`), and tells of what that
    /// changed as every update through the service does: the audit log, the workflows and the
    /// open pages. Returns whether there was a row to write.
    pub async fn write_columns<'a>(
        &self,
        table_name: &str,
        id: Uuid,
        columns: impl IntoIterator<Item = (&'a str, Value)>,
    ) -> Result<bool, DbError> {
        self.write_columns_with(table_name, id, columns, Vec::new())
            .await
    }

    /// [`Self::write_columns`], with `writes` in the transaction that writes the row: what people
    /// are to be told of it ([`crate::owed_notices`]).
    pub async fn write_columns_with<'a>(
        &self,
        table_name: &str,
        id: Uuid,
        columns: impl IntoIterator<Item = (&'a str, Value)>,
        writes: Vec<Arc<dyn WritesWithRecord>>,
    ) -> Result<bool, DbError> {
        let table = find_table(table_name)
            .ok_or_else(|| DbError::Database(format!("No table is named {table_name}.")))?;
        let data: PgRow = (columns.into_iter())
            .map(|(column, value)| (column.to_owned(), value))
            .collect();
        let mut update_by = UpdateBy::by_id(id, data, unhooked_root());
        update_by.writes = writes;
        let written = self.update_by(table, update_by).await?;
        Ok(written > 0)
    }

    /// Tells of the rows `ids` OneUptime wrote into `table_name` with SQL of its own, as the
    /// create of each would have: the audit log hears of it, the On Create workflows start and
    /// the open pages read it. None of the table's hooks run. A row that is gone again is passed
    /// over, and nothing here fails the write: what fails is logged.
    pub async fn announce_insert(&self, table_name: &str, ids: &[Uuid]) {
        let Some(table) = announced_table(table_name) else {
            return;
        };
        for &id in ids {
            let create_by = CreateBy::new(PgRow::new(), unhooked_root());
            match self.announce_create(table, id, create_by).await {
                Ok(Some(persisted)) => {
                    if let Some(tenant) = Self::tenant_of_row(table, &persisted) {
                        let projects = [tenant];
                        boxed(|| self.tell_direct_listener(table, &projects, Vec::new(), false))
                            .await;
                    }
                }
                Ok(None) => {}
                Err(error) => {
                    tracing::error!(
                        table = table_name,
                        record_id = %id,
                        %error,
                        "The workflows that wait for a new record could not be started"
                    );
                }
            }
        }
    }

    /// Tells of an update OneUptime made in the rows `ids` of `table_name` with SQL of its own:
    /// the On Update workflows of each start, handed what it holds in `columns` now, and the
    /// pages open on it read it again. `columns` are the ones the write changed, and `ids` the
    /// rows it changed them in: what was left as it was is no news to anyone (Node's
    /// `isRowChanged`). For bookkeeping that only the workflows watching it should hear, see
    /// [`Self::announce_bookkeeping`].
    pub async fn announce_update(&self, table_name: &str, ids: &[Uuid], columns: &[&str]) {
        let Some(table) = announced_table(table_name) else {
            return;
        };
        let is_told = table.workflow_update
            && (self.workflow_emitter().is_some() || self.realtime_emitter().is_some());
        let is_listened_to = self.hooks.told_of_writes(table.table_name).is_some();
        if columns.is_empty() || !(is_told || is_listened_to) {
            return;
        }
        let mut written = Vec::with_capacity(ids.len());
        for &id in ids {
            let now = self.columns_now(table, id, columns).await;
            written.extend(now.map(|(data, tenant_id)| (id, data, tenant_id)));
        }
        let projects: BTreeSet<&String> = (written.iter())
            .filter_map(|(_, _, tenant_id)| tenant_id.as_ref())
            .collect();
        if !projects.is_empty() {
            let projects: Vec<String> = projects.into_iter().cloned().collect();
            boxed(|| self.tell_of_written_rows(table, &projects, columns.to_vec())).await;
            boxed(|| self.tell_direct_listener(table, &projects, columns.to_vec(), false)).await;
        }
        if !is_told {
            return;
        }
        let update = DatabaseRequestType::Update;
        for (id, data, tenant_id) in written {
            let record_id = id.to_string();
            if let Some(emitter) = self.workflow_emitter() {
                let project = tenant_id.clone();
                let mut event =
                    WorkflowTriggerEvent::of_write(table, update, &record_id, project, data);
                event.is_part_of_create = is_record_being_created(table.table_name, &record_id);
                emitter.emit_workflow(event).await;
            }
            boxed(|| self.emit_realtime(table, update, &record_id, tenant_id)).await;
        }
    }

    /// Tells of bookkeeping OneUptime wrote in `columns` of the rows `ids` of `table_name`, all in
    /// `project_id`, with SQL of its own, such as when each was last seen: only the On Update
    /// workflows that watch one of `columns` start ([`OwnUpdate::is_bookkeeping`]). Where the
    /// project has none, no row is read. For a table that has no private records.
    pub async fn announce_bookkeeping(
        &self,
        table_name: &str,
        project_id: Uuid,
        ids: &[Uuid],
        columns: &[&str],
    ) {
        let Some(table) = announced_table(table_name).filter(|table| table.workflow_update) else {
            return;
        };
        let (Some(emitter), Some(first)) = (self.workflow_emitter(), ids.first()) else {
            return;
        };
        let event_of = |id: &Uuid, data: PgRow| {
            let (update, project) = (DatabaseRequestType::Update, Some(project_id.to_string()));
            let mut event =
                WorkflowTriggerEvent::of_write(table, update, &id.to_string(), project, data);
            event.heard_only_where_watched = true;
            event
        };
        let named = (columns.iter()).map(|column| ((*column).to_owned(), Value::Null));
        if !emitter.is_awaited(&event_of(first, named.collect())).await {
            return;
        }
        for id in ids {
            if let Some((data, _)) = self.columns_now(table, *id, columns).await {
                emitter.emit_workflow(event_of(id, data)).await;
            }
        }
    }

    /// Tells of the row `id` of `table_name` that one statement of OneUptime's own made or, if
    /// it was there, changed: as [`Self::announce_insert`] and [`Self::announce_update`] do.
    /// `before` is the row as it was, none for a new one, and `after` the row as it is, both as
    /// the statement read them (`to_jsonb`).
    pub async fn announce_upsert(
        &self,
        table_name: &str,
        id: Uuid,
        before: Option<&Value>,
        after: &Value,
    ) {
        match before {
            None => self.announce_insert(table_name, &[id]).await,
            Some(before) => {
                let changed = changed_columns(before, after);
                self.announce_update(table_name, &[id], &changed).await;
            }
        }
    }

    /// Tells of the rows `ids` of `project_id` OneUptime deleted from `table_name` with SQL of
    /// its own: their On Delete workflows start and the open pages drop them. For a table whose
    /// rows are part of a private record, only while the rows can still be read (a soft delete):
    /// whether one was private is read from it.
    pub async fn announce_delete(&self, table_name: &str, ids: &[Uuid], project_id: Uuid) {
        let Some(table) = announced_table(table_name) else {
            return;
        };
        if !ids.is_empty() {
            let projects = [project_id.to_string()];
            boxed(|| self.tell_of_deleted_rows(table, &projects)).await;
            boxed(|| self.tell_direct_listener(table, &projects, Vec::new(), true)).await;
        }
        let delete = DatabaseRequestType::Delete;
        for id in ids {
            let record_id = id.to_string();
            let mut row = PgRow::new();
            row.insert("_id".to_owned(), Value::String(record_id.clone()));
            if let Some(column) = table.tenant_column {
                row.insert(column.to_owned(), Value::String(project_id.to_string()));
            }
            let tenant_id = Self::tenant_of_row(table, &row);
            let workflows = (delete, table.workflow_delete);
            boxed(|| self.emit_workflow(table, workflows, &record_id, tenant_id.clone(), &row))
                .await;
            boxed(|| self.emit_realtime(table, delete, &record_id, tenant_id)).await;
        }
    }

    /// Has what is worked out from `columns` of the rows `ids` of `table_name`, in `project_id`,
    /// worked out again, once OneUptime wrote them there with SQL of its own as bookkeeping: such
    /// as when somebody was first paged about a record. Nobody edited the rows, so neither the
    /// audit log, nor the workflows, nor the open pages hear of it.
    pub async fn follow_bookkeeping(
        &self,
        table_name: &str,
        project_id: Uuid,
        ids: &[Uuid],
        columns: &[&str],
    ) {
        let Some(table) = announced_table(table_name) else {
            return;
        };
        if let Some(hooks) = self.hooks.get(table.table_name) {
            let ctx = HookContext {
                service: self,
                table,
            };
            hooks
                .on_bookkeeping_written(ctx, project_id, ids, columns)
                .await;
        }
    }

    /// What the row `id` of `table` holds in `columns` now, and the project it is in. None when
    /// it is gone, or cannot be read (logged), also not a moment later.
    pub(super) async fn columns_now(
        &self,
        table: &'static PgTableDescriptor,
        id: Uuid,
        columns: &[&str],
    ) -> Option<(PgRow, Option<String>)> {
        let read: Vec<String> = (columns.iter().copied())
            .chain(table.tenant_column)
            .map(str::to_owned)
            .collect();
        let mut waits = READ_AGAIN_AFTER.into_iter();
        let mut row = loop {
            let error = match self.executor.snapshot_row_for_diff(table, id, &read).await {
                Ok(row) => break row?,
                Err(error) => error,
            };
            let Some(wait) = waits.next() else {
                tracing::error!(
                    table = table.table_name,
                    record_id = %id,
                    %error,
                    "The workflows that wait for a change of a record could not be started"
                );
                return None;
            };
            tokio::time::sleep(wait).await;
        };
        let tenant_id = Self::tenant_of_row(table, &row);
        row.retain(|column, _| columns.contains(&column.as_str()));
        Some((row, tenant_id))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::emitters::{RecordingRealtimeEmitter, RecordingWorkflowEmitter};
    use crate::written_rows::WrittenRowsListener;
    use async_trait::async_trait;
    use parking_lot::Mutex;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

    struct Told {
        service: Arc<PgService>,
        rows: Arc<InMemoryPgExecutor>,
        workflows: Arc<RecordingWorkflowEmitter>,
        pages: Arc<RecordingRealtimeEmitter>,
    }

    fn told() -> Told {
        let rows = Arc::new(InMemoryPgExecutor::new());
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let pages = Arc::new(RecordingRealtimeEmitter::default());
        let config = PgServiceConfig {
            workflow_emitter: Some(workflows.clone()),
            realtime_emitter: Some(pages.clone()),
            ..PgServiceConfig::default()
        };
        Told {
            service: Arc::new(PgService::new(rows.clone(), config)),
            rows,
            workflows,
            pages,
        }
    }

    impl Told {
        fn seed(&self, table: &str, columns: Value) -> TestResult<Uuid> {
            let id = Uuid::new_v4();
            let mut row = columns.as_object().ok_or("columns")?.clone();
            row.insert("_id".to_owned(), json!(id.to_string()));
            row.insert("projectId".to_owned(), json!(PROJECT));
            self.rows.seed_row(table, row);
            Ok(id)
        }

        /// The table, trigger, record, project and data of each workflow event so far.
        fn workflow_events(&self) -> Vec<(String, String, String, Option<String>, Value)> {
            (self.workflows.events().into_iter())
                .map(|event| {
                    assert!(!event.heard_only_where_watched);
                    (
                        event.table_name,
                        event.trigger,
                        event.record_id,
                        event.tenant_id,
                        Value::Object(event.data),
                    )
                })
                .collect()
        }

        /// The table, kind and record of each event the open pages were sent so far.
        fn page_events(&self) -> Vec<(String, String, String)> {
            (self.pages.events().into_iter())
                .map(|event| (event.table_name, event.event_type, event.record_id))
                .collect()
        }
    }

    /// An update made around the service starts the On Update workflows of each row it changed,
    /// handed what the row holds in the columns that changed and nothing else, and the pages open
    /// on it hear of it.
    #[tokio::test]
    async fn an_update_made_around_the_service_is_told_as_one_made_through_it() -> TestResult {
        let told = told();
        let row =
            json!({ "status": "Response Breached", "respondedAt": null, "breachReason": "x" });
        let slas = [
            told.seed("IncidentSla", row.clone())?,
            told.seed("IncidentSla", row)?,
        ];
        (told.service)
            .announce_update("IncidentSla", &slas, &["status"])
            .await;
        let expected: Vec<_> = (slas.iter())
            .map(|id| {
                (
                    "IncidentSla".to_owned(),
                    "on-update".to_owned(),
                    id.to_string(),
                    Some(PROJECT.to_owned()),
                    json!({ "status": "Response Breached" }),
                )
            })
            .collect();
        assert_eq!(told.workflow_events(), expected);
        let expected: Vec<_> = (slas.iter())
            .map(|id| {
                (
                    "IncidentSla".to_owned(),
                    "update".to_owned(),
                    id.to_string(),
                )
            })
            .collect();
        assert_eq!(told.page_events(), expected);
        Ok(())
    }

    /// What OneUptime writes on a row through the service tells the same: what changed, once,
    /// and nothing when the row held it already.
    #[tokio::test]
    async fn columns_written_through_the_service_are_told_when_they_change() -> TestResult {
        let told = told();
        let slo = told.seed(
            "ServiceLevelObjective",
            json!({ "sloStatus": "Healthy", "currentBurnRate": 0.5 }),
        )?;
        let measured = [
            ("sloStatus", json!("At Risk")),
            ("currentBurnRate", json!(0.5)),
        ];
        let service = &told.service;
        for _ in 0..2 {
            assert!(
                service
                    .write_columns("ServiceLevelObjective", slo, measured.clone())
                    .await?
            );
        }
        let events = told.workflow_events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].4, json!({ "sloStatus": "At Risk" }));
        assert_eq!(told.page_events().len(), 1);
        assert!(
            !service
                .write_columns("ServiceLevelObjective", Uuid::new_v4(), measured)
                .await?
        );
        assert!(service.write_columns("NoSuchTable", slo, []).await.is_err());
        Ok(())
    }

    /// A row that cannot be read at first is read again a moment later, so the workflows that
    /// wait for its change start all the same.
    #[tokio::test]
    async fn a_row_that_cannot_be_read_at_first_is_told_a_moment_later() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(crate::testing::fresh_pool().await?);
        let run = |sql: String| {
            let pool = pool.clone();
            async move {
                let sql = sqlx::AssertSqlSafe(sql);
                sqlx::raw_sql(sql).execute(&pool).await.map(|_| ())
            }
        };
        let label = Uuid::new_v4();
        run(format!(
            r##"INSERT INTO "Project" (_id, version, name, slug)
                VALUES ('{PROJECT}', 1, 'Acme', 'acme');
                INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
                VALUES ('{label}', 1, '{PROJECT}', 'Blue', 'blue', '#0000ff');
                ALTER TABLE "Label" RENAME COLUMN "color" TO "colour""##
        ))
        .await?;
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let config = PgServiceConfig {
            workflow_emitter: Some(workflows.clone()),
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let service = PgService::new(executor, config);
        let ids = [label];
        let told = service.announce_update("Label", &ids, &["color"]);
        let put_back = async {
            tokio::time::sleep(Duration::from_millis(200)).await;
            run(r#"ALTER TABLE "Label" RENAME COLUMN "colour" TO "color""#.to_owned()).await
        };
        let ((), put_back) = tokio::join!(told, put_back);
        put_back?;
        let events = workflows.events();
        assert_eq!(events.len(), 1, "{events:?}");
        assert_eq!(events[0].record_id, label.to_string());
        assert_eq!(
            Value::Object(events[0].data.clone()),
            json!({ "color": "#0000ff" })
        );
        Ok(())
    }

    /// Nothing changed, a row that is gone, a table that starts no workflows on update, and a
    /// table there is not: nobody is told.
    #[tokio::test]
    async fn what_is_no_news_is_told_to_nobody() -> TestResult {
        let told = told();
        let sla = told.seed("IncidentSla", json!({ "status": "On Track" }))?;
        let certificate =
            told.seed("AcmeCertificate", json!({ "domain": "status.example.com" }))?;
        let service = &told.service;
        service.announce_update("IncidentSla", &[sla], &[]).await;
        service
            .announce_update("IncidentSla", &[], &["status"])
            .await;
        service
            .announce_update("IncidentSla", &[Uuid::new_v4()], &["status"])
            .await;
        service
            .announce_update("AcmeCertificate", &[certificate], &["domain"])
            .await;
        service
            .announce_update("NoSuchTable", &[sla], &["status"])
            .await;
        service
            .announce_insert("IncidentSla", &[Uuid::new_v4()])
            .await;
        service.announce_insert("NoSuchTable", &[sla]).await;
        service
            .announce_delete("NoSuchTable", &[sla], Uuid::new_v4())
            .await;
        assert_eq!(told.workflow_events(), []);
        assert_eq!(told.page_events(), []);
        Ok(())
    }

    /// A row one statement makes or changes: made, it is a create; changed, an update of what
    /// is not as it was; written again as it was, nothing.
    #[tokio::test]
    async fn a_row_made_or_changed_by_one_statement_is_told_as_what_it_was() -> TestResult {
        let told = told();
        let row = |status: &str, version: i32| json!({ "status": status, "statusMessage": "x", "version": version });
        let run = told.seed("OnCallDutyPolicyExecutionLog", row("Executing", 2))?;
        let table = "OnCallDutyPolicyExecutionLog";
        let now = row("Executing", 2);
        for before in [None, Some(row("Scheduled", 1)), Some(row("Executing", 1))] {
            (told.service)
                .announce_upsert(table, run, before.as_ref(), &now)
                .await;
        }
        let events: Vec<_> = (told.workflow_events().into_iter())
            .map(|(_, trigger, _, _, data)| (trigger, data))
            .collect();
        assert_eq!(events.len(), 2, "{events:?}");
        assert_eq!(events[0].0, "on-create");
        assert_eq!(
            events[1],
            ("on-update".to_owned(), json!({ "status": "Executing" }))
        );
        Ok(())
    }

    /// A row written and one deleted around the service, told through the server's own service:
    /// what a writer with only a pool calls. Without an installed service nobody is told, and
    /// nothing fails.
    #[tokio::test]
    async fn a_writer_with_only_a_pool_tells_through_the_servers_service() -> TestResult {
        let told = told();
        let log = told.seed(
            "SmsLog",
            json!({ "smsText": "Checkout is down", "status": "Error" }),
        )?;
        let project = Uuid::parse_str(PROJECT)?;
        announce_insert("SmsLog", &[log]).await;
        assert_eq!(told.workflow_events(), []);

        install_server_service(told.service.clone());
        announce_insert("SmsLog", &[log]).await;
        announce_update(
            "Service",
            &[told.seed("Service", json!({ "name": "checkout" }))?],
            &["name"],
        )
        .await;
        announce_delete("Service", &[log], project).await;
        let events = told.workflow_events();
        let kinds: Vec<_> = (events.iter())
            .map(|(table, trigger, _, project, _)| {
                (table.as_str(), trigger.as_str(), project.as_deref())
            })
            .collect();
        assert_eq!(
            kinds,
            [
                ("SmsLog", "on-create", Some(PROJECT)),
                ("Service", "on-update", Some(PROJECT)),
                ("Service", "on-delete", Some(PROJECT)),
            ]
        );
        assert_eq!(events[0].4["smsText"], json!("Checkout is down"));
        let kinds: Vec<_> = told
            .page_events()
            .into_iter()
            .map(|(_, kind, _)| kind)
            .collect();
        assert_eq!(kinds, ["create", "update", "delete"]);
        Ok(())
    }

    /// Bookkeeping has every layer of its table's hooks work out what follows from it, and nobody
    /// hears of it: no workflow, no open page.
    #[tokio::test]
    async fn bookkeeping_is_followed_by_its_tables_hooks_and_told_to_nobody() -> TestResult {
        /// The table, the project, the rows and the columns.
        type Written = (&'static str, Uuid, Vec<Uuid>, Vec<String>);
        #[derive(Default)]
        struct Follows(Mutex<Vec<Written>>);
        #[async_trait]
        impl ModelHooks for Follows {
            async fn on_bookkeeping_written(
                &self,
                ctx: HookContext<'_>,
                project_id: Uuid,
                ids: &[Uuid],
                columns: &[&str],
            ) {
                let columns = columns.iter().map(ToString::to_string).collect();
                (self.0.lock()).push((ctx.table.table_name, project_id, ids.to_vec(), columns));
            }
        }
        let layers: [Arc<Follows>; 3] = std::array::from_fn(|_| Arc::default());
        let [base, own, additional] = layers.clone();
        let mut hooks = PgHookRegistry::new();
        hooks.register_base("Alert", base)?;
        hooks.register("Alert", own)?;
        hooks.register_additional("Alert", additional)?;
        let told = told();
        let config = PgServiceConfig {
            hooks,
            workflow_emitter: Some(told.workflows.clone()),
            realtime_emitter: Some(told.pages.clone()),
            ..PgServiceConfig::default()
        };
        let service = PgService::new(told.rows.clone(), config);
        let (alert, project) = (told.seed("Alert", json!({}))?, Uuid::parse_str(PROJECT)?);
        for table in ["Alert", "Incident", "NoSuchTable"] {
            service
                .follow_bookkeeping(table, project, &[alert], &["firstPagedAt"])
                .await;
        }
        let followed = (
            "Alert",
            project,
            vec![alert],
            vec!["firstPagedAt".to_owned()],
        );
        for layer in layers {
            assert_eq!(*layer.0.lock(), vec![followed.clone()]);
        }
        assert_eq!(told.workflow_events(), []);
        assert_eq!(told.page_events(), []);
        Ok(())
    }

    /// Bookkeeping in many rows starts the workflows that watch it and nothing else hears of it.
    /// Where no workflow of the project waits for it, none is told of any row.
    #[tokio::test]
    async fn bookkeeping_in_many_rows_is_told_to_the_workflows_that_watch_it() -> TestResult {
        struct NobodyWaits(Arc<RecordingWorkflowEmitter>);
        #[async_trait]
        impl WorkflowTriggerEmitter for NobodyWaits {
            async fn emit_workflow(&self, event: WorkflowTriggerEvent) {
                self.0.emit_workflow(event).await;
            }

            async fn is_awaited(&self, _event: &WorkflowTriggerEvent) -> bool {
                false
            }
        }
        let told = told();
        let seen = json!({ "name": "orders", "lastSeenAt": "2026-12-17T08:00:00.000Z" });
        let stores = [
            told.seed("DataStore", seen.clone())?,
            told.seed("DataStore", seen)?,
        ];
        let (project, columns) = (Uuid::parse_str(PROJECT)?, ["lastSeenAt"]);
        (told.service)
            .announce_bookkeeping("DataStore", project, &stores, &columns)
            .await;
        let heard: Vec<_> = (told.workflows.events().into_iter())
            .map(|event| {
                let columns: Vec<String> = event.data.keys().cloned().collect();
                let is_watched_only = event.heard_only_where_watched;
                (event.trigger, event.record_id, columns, is_watched_only)
            })
            .collect();
        let expected = stores.map(|id| {
            let columns = columns.map(str::to_owned).to_vec();
            ("on-update".to_owned(), id.to_string(), columns, true)
        });
        assert_eq!(heard, expected);
        assert_eq!(told.page_events(), []);

        let config = PgServiceConfig {
            workflow_emitter: Some(Arc::new(NobodyWaits(told.workflows.clone()))),
            ..PgServiceConfig::default()
        };
        PgService::new(told.rows.clone(), config)
            .announce_bookkeeping("DataStore", project, &stores, &columns)
            .await;
        assert_eq!(told.workflows.events().len(), stores.len());
        Ok(())
    }

    /// What listens to a table's writes (what is kept of the status pages, the configuration
    /// ingest goes by) hears of one made around the service, each project once, as of any other -
    /// also of a table that starts no workflows - and of a row that is gone, nothing.
    #[tokio::test]
    async fn what_listens_to_a_tables_writes_hears_of_these_too() -> TestResult {
        /// The table, the projects, the columns, and whether the rows were deleted.
        type Write = (String, Vec<String>, Vec<String>, bool);
        #[derive(Default)]
        struct Heard(Mutex<Vec<Write>>);
        #[async_trait]
        impl WrittenRowsListener for Heard {
            async fn rows_written(&self, written: RowsWritten<'_>) {
                let columns = written.columns.iter().map(ToString::to_string).collect();
                let table = written.table_name.to_owned();
                (self.0.lock()).push((table, written.project_ids, columns, written.are_deleted));
            }
        }
        let heard = Arc::new(Heard::default());
        let mut hooks = PgHookRegistry::new();
        for table in ["Monitor", "LogScrubRule"] {
            hooks.tell_of_writes(table, Arc::clone(&heard) as _)?;
        }
        let told = told();
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let service = PgService::new(told.rows.clone(), config);
        let monitors = [
            told.seed("Monitor", json!({ "name": "checkout" }))?,
            told.seed("Monitor", json!({ "name": "payments" }))?,
        ];
        let rule = told.seed("LogScrubRule", json!({ "name": "Card numbers" }))?;
        let gone = Uuid::new_v4();

        service.announce_insert("Monitor", &[monitors[0]]).await;
        service
            .announce_update("Monitor", &monitors, &["name"])
            .await;
        service.announce_update("Monitor", &[gone], &["name"]).await;
        (service.announce_update("LogScrubRule", &[rule], &["name"])).await;
        let project = Uuid::parse_str(PROJECT)?;
        service.announce_delete("Monitor", &monitors, project).await;
        service.announce_delete("Monitor", &[], project).await;

        let write = |table: &str, columns: &[&str], are_deleted| {
            let columns: Vec<String> = columns.iter().map(ToString::to_string).collect();
            (
                table.to_owned(),
                vec![PROJECT.to_owned()],
                columns,
                are_deleted,
            )
        };
        let expected = [
            write("Monitor", &[], false),
            write("Monitor", &["name"], false),
            write("LogScrubRule", &["name"], false),
            write("Monitor", &[], true),
        ];
        assert_eq!(*heard.0.lock(), expected);
        Ok(())
    }

    /// A service made of the pool alone, as a mail sender keeps one for its log, starts the
    /// same workflows as the server's own.
    #[tokio::test]
    async fn a_service_without_emitters_tells_through_the_servers_service() -> TestResult {
        let told = told();
        install_server_service(told.service.clone());
        let made_of_the_pool = PgService::new(told.rows.clone(), PgServiceConfig::default());
        let table = find_table("Service").ok_or("Service")?;
        let row = json!({ "name": "checkout", "projectId": PROJECT });
        let made = made_of_the_pool
            .create(
                table,
                row.as_object().ok_or("row")?.clone(),
                &unhooked_root(),
                Vec::new(),
            )
            .await?;
        let id = Uuid::parse_str(made.record["_id"].as_str().ok_or("id")?)?;
        made_of_the_pool
            .write_columns("Service", id, [("name", json!("payments"))])
            .await?;
        made_of_the_pool
            .delete_one_by_id(table, id, false, &unhooked_root())
            .await?;
        let triggers: Vec<_> = (told.workflow_events().into_iter())
            .map(|(_, trigger, record, _, _)| (trigger, record))
            .collect();
        let expected =
            ["on-create", "on-update", "on-delete"].map(|on| (on.to_owned(), id.to_string()));
        assert_eq!(triggers, expected);
        assert_eq!(told.page_events().len(), 3);
        Ok(())
    }
}
