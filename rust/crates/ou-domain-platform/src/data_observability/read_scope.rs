//! What a caller of Data Observability's routes may read (Node's
//! `DataObservabilityReadScope.ts`, at `9d77202ce4e`).
//!
//! Data Observability's pages are read by anyone who may read the product, but a role limited to
//! what its members own, or to some labels, answers about those records only: its tables, the
//! checks of those tables and its pipelines. A database is Data Security's record, which the
//! readers of table health may not read, so its name, kind and how its last collection went are
//! read as OneUptime, and shown to such a caller for the databases holding a table they may read.
//! Which databases a caller reaches, to read or to change, is decided here ([`DatabaseReach`]).

use crate::security_data::{DATA_OBSERVABILITY_CONNECT, DATA_OBSERVABILITY_OPERATE};
use crate::state::CallerPrincipal;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{
    find_table, CountBy, DatabaseRequestType, DbError, InteractionProps, PgService, ReadAudience,
    ScopePredicate,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use uuid::Uuid;

/// What an action on a table the caller may not read answers.
pub const TABLE_NOT_FOUND: &str = "Table not found.";
/// What an action on a check the caller may not change answers.
pub const CHECK_NOT_FOUND: &str = "Data check not found.";
/// The databases asked about at once: the most groups a count by group answers.
const DATABASES_PER_READ: usize = 1_000;

/// A failed read, as the database layer reports one.
pub(crate) fn db(error: sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// A time as `toISOString()` writes it.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A table of the schema, by its name.
pub(crate) fn table(name: &str) -> Result<&'static PgTableDescriptor, DbError> {
    find_table(name).ok_or_else(|| DbError::Database(format!("Unknown table {name}")))
}

/// A query of `conditions`.
pub(crate) fn query<const N: usize>(conditions: [(&str, Value); N]) -> Map<String, Value> {
    conditions
        .into_iter()
        .map(|(column, condition)| (column.to_string(), condition))
        .collect()
}

/// A condition on one of `ids`.
pub(crate) fn any_of(ids: impl IntoIterator<Item = Uuid>) -> Value {
    let ids: Vec<String> = ids.into_iter().map(|id| id.to_string()).collect();
    json!({ "_type": "Includes", "value": ids })
}

/// The page of a list a request asks for: how many to leave out before it, and how many it holds -
/// `default` when the request does not say, and `max` at most.
pub(crate) fn page_asked_for(body: &Value, default: usize, max: usize) -> (usize, usize) {
    let whole = |name: &str| {
        body.get(name)
            .and_then(Value::as_f64)
            .filter(|value| value.fract() == 0.0 && *value > 0.0)
            .map(|value| value as usize)
    };
    let limit = whole("limit").map_or(default, |limit| limit.min(max));
    (whole("skip").unwrap_or(0), limit)
}

/// Whether `error` says that the caller may not, rather than that something failed.
pub(crate) fn is_refusal(error: &DbError) -> bool {
    matches!(
        error,
        DbError::NotAuthorized(_)
            | DbError::Forbidden(_)
            | DbError::PaymentRequired(_)
            | DbError::NotFound(_)
    )
}

/// The caller's reads of the project's tables, checks and pipelines
/// (`DataObservabilityReadScope.get`).
#[derive(Debug)]
pub struct ReadScope<'a> {
    /// The project.
    pub project_id: Uuid,
    props: &'a InteractionProps,
    root: InteractionProps,
    reads_every_table: bool,
    reads_every_check: bool,
    reads_every_pipeline: bool,
}

impl<'a> ReadScope<'a> {
    /// The caller's scope. Refused for a caller who may not read one of the three at all, as the
    /// read of it would be.
    pub fn of(
        service: &PgService,
        project_id: Uuid,
        props: &'a InteractionProps,
        principal: &CallerPrincipal,
    ) -> Result<Self, DbError> {
        Ok(Self {
            reads_every_table: principal.reads_every_record_of("DataAsset"),
            reads_every_check: principal.reads_every_record_of("DataCheck"),
            reads_every_pipeline: principal.reads_every_record_of("DataPipeline"),
            ..Self::of_props(service, project_id, props)?
        })
    }

    /// The scope of whoever reads with `props`, every read made with them: a person, a workflow's
    /// run, or a run of OneUptime's own, whose props are those of everyone who may read what it
    /// writes (`forRootRun`). Refused as [`Self::of`] is.
    pub fn of_props(
        service: &PgService,
        project_id: Uuid,
        props: &'a InteractionProps,
    ) -> Result<Self, DbError> {
        let project = query([("projectId", json!(project_id.to_string()))]);
        for name in ["DataAsset", "DataCheck", "DataPipeline"] {
            service.rbac().check_query_permissions(
                table(name)?,
                &project,
                None,
                None,
                props,
                DatabaseRequestType::Read,
                None,
            )?;
        }
        let reads_everything = props.reads_everything();
        Ok(Self {
            project_id,
            props,
            root: InteractionProps::root(),
            reads_every_table: reads_everything,
            reads_every_check: reads_everything,
            reads_every_pipeline: reads_everything,
        })
    }

    /// The scope of everyone in `audience`, for what they all read (`forAudience`): `props` are
    /// the audience's own ([`ReadAudience::read_props`]). A kind that no role reads only by owner
    /// or by label is read whole; of another, only what nobody set apart, and what the audience's
    /// record names itself.
    pub fn for_audience(
        audience: &ReadAudience,
        props: &'a InteractionProps,
    ) -> Result<Self, DbError> {
        let reads_every =
            |name: &str| table(name).map(|table| audience.conditions(table).is_empty());
        Ok(Self {
            project_id: audience.project_id,
            props,
            root: InteractionProps::root(),
            reads_every_table: reads_every("DataAsset")?,
            reads_every_check: reads_every("DataCheck")?,
            reads_every_pipeline: reads_every("DataPipeline")?,
        })
    }

    /// Whether the caller's grants narrow none of these reads (`isWholeProject`).
    pub fn is_whole_project(&self) -> bool {
        self.reads_every_table && self.reads_every_check && self.reads_every_pipeline
    }

    /// What a read of tables is made with.
    pub fn table_props(&self) -> &InteractionProps {
        if self.reads_every_table {
            &self.root
        } else {
            self.props
        }
    }

    /// What a read of checks is made with.
    pub fn check_props(&self) -> &InteractionProps {
        if self.reads_every_check {
            &self.root
        } else {
            self.props
        }
    }

    /// What a read of pipelines is made with.
    pub fn pipeline_props(&self) -> &InteractionProps {
        if self.reads_every_pipeline {
            &self.root
        } else {
            self.props
        }
    }

    /// What a read of data products and reconciliations is made with: no grant narrows them.
    pub fn shared_props(&self) -> &InteractionProps {
        &self.root
    }

    /// Who reads.
    pub fn reader(&self) -> &InteractionProps {
        self.props
    }

    /// The databases the caller reaches.
    pub fn databases<'s>(&'s self, service: &'s PgService) -> DatabaseReach<'s> {
        DatabaseReach {
            service,
            project_id: self.project_id,
            props: self.props,
            reads_every_table: self.reads_every_table,
        }
    }

    /// Of these tables, the ones the caller may read (`getReadableIds`).
    pub async fn readable_tables(
        &self,
        service: &PgService,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, DbError> {
        readable_ids(
            service,
            "DataAsset",
            self.project_id,
            ids,
            self.table_props(),
        )
        .await
    }

    /// Of these pipelines, the ones the caller may read.
    pub async fn readable_pipelines(
        &self,
        service: &PgService,
        ids: &[Uuid],
    ) -> Result<HashSet<Uuid>, DbError> {
        readable_ids(
            service,
            "DataPipeline",
            self.project_id,
            ids,
            self.pipeline_props(),
        )
        .await
    }
}

/// What a caller does with a database, and so which of their grants it asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DatabaseUse {
    /// Reads its name, its state and its settings.
    Read,
    /// Has it collected now, or its tables watched or not.
    Operate,
    /// Changes how it is reached, removes it or deletes it.
    Connect,
}

/// The databases a caller reaches, for every list that names one and every action on one.
///
/// A database is reached through its tables. Grants that reach the whole project reach every
/// database, one without tables too. Grants limited to what their holder or a team owns, or to
/// labels, reach the databases that hold a table they reach: owning a database does not make
/// someone an owner of its tables.
#[derive(Debug, Clone, Copy)]
pub struct DatabaseReach<'a> {
    service: &'a PgService,
    project_id: Uuid,
    props: &'a InteractionProps,
    reads_every_table: bool,
}

impl<'a> DatabaseReach<'a> {
    /// What this caller reaches of the project's databases.
    pub fn of(
        service: &'a PgService,
        project_id: Uuid,
        props: &'a InteractionProps,
        principal: &CallerPrincipal,
    ) -> Self {
        Self {
            service,
            project_id,
            props,
            reads_every_table: principal.reads_every_record_of("DataAsset"),
        }
    }

    /// What the grants this use asks for reach of the tables, beside what the caller reads of
    /// them; `None` when both reach the whole project.
    fn narrowing(&self, to: DatabaseUse) -> Result<Option<Vec<ScopePredicate>>, DbError> {
        let permissions = match to {
            DatabaseUse::Read => return Ok((!self.reads_every_table).then(Vec::new)),
            DatabaseUse::Operate => DATA_OBSERVABILITY_OPERATE,
            DatabaseUse::Connect => DATA_OBSERVABILITY_CONNECT,
        };
        let tables = table("DataAsset")?;
        let reach = self
            .service
            .rbac()
            .reach_of_grants(tables, self.props, permissions);
        Ok((!reach.is_empty() || !self.reads_every_table).then_some(reach))
    }

    /// The tables of these databases.
    fn tables_of(&self, databases: &[Uuid]) -> Map<String, Value> {
        query([
            ("projectId", json!(self.project_id.to_string())),
            ("dataStoreId", any_of(databases.iter().copied())),
        ])
    }

    /// Of these databases, the ones the caller reads; `None` when they read every one.
    pub async fn readable(&self, databases: &[Uuid]) -> Result<Option<HashSet<Uuid>>, DbError> {
        if self.reads_every_table {
            return Ok(None);
        }
        let mut reached = HashSet::new();
        for some in databases.chunks(DATABASES_PER_READ) {
            let counted = self
                .service
                .count_by_group(
                    table("DataAsset")?,
                    self.tables_of(some),
                    &["dataStoreId".to_string()],
                    self.props,
                    false,
                )
                .await?;
            reached.extend(counted.groups.iter().filter_map(|group| {
                let database = group.values.get("dataStoreId").and_then(Value::as_str)?;
                Uuid::parse_str(database).ok()
            }));
        }
        Ok(Some(reached))
    }

    /// Whether the caller reaches this database, to do this with it.
    pub async fn reaches(&self, database: Uuid, to: DatabaseUse) -> Result<bool, DbError> {
        match self.narrowing(to)? {
            Some(narrowing) => Ok(self.count_tables(database, narrowing, Some(1)).await? > 0),
            None => Ok(true),
        }
    }

    /// Whether the caller's grants to connect databases reach every table of this one: removing
    /// or deleting it takes each of them with it.
    pub async fn reaches_every_table_of(&self, database: Uuid) -> Result<bool, DbError> {
        let Some(narrowing) = self.narrowing(DatabaseUse::Connect)? else {
            return Ok(true);
        };
        let reached = self.count_tables(database, narrowing, None).await?;
        let all = self
            .service
            .count_by(
                table("DataAsset")?,
                self.tables_of(&[database]),
                None,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(reached > 0 && reached == all.count)
    }

    async fn count_tables(
        &self,
        database: Uuid,
        narrowing: Vec<ScopePredicate>,
        up_to: Option<u64>,
    ) -> Result<u64, DbError> {
        let mut count = CountBy::new(self.tables_of(&[database]), self.props.clone());
        count.narrowed_by = narrowing;
        let counted = self
            .service
            .count_with(table("DataAsset")?, count, up_to, false)
            .await?;
        Ok(counted.count)
    }

    /// Of these database servers, the ones the caller is told of: the ones they may read, and the
    /// ones a database they read is on. `None` when they read every database.
    pub async fn readable_servers(
        &self,
        pool: &PgPool,
        servers: &[Uuid],
    ) -> Result<Option<HashSet<Uuid>>, DbError> {
        if self.reads_every_table {
            return Ok(None);
        }
        let own = readable_ids(
            self.service,
            "DatabaseServer",
            self.project_id,
            servers,
            self.props,
        );
        let mut told = match own.await {
            Ok(own) => own,
            Err(error) if is_refusal(&error) => HashSet::new(),
            Err(error) => return Err(error),
        };
        // A database, the server it was found on and the one whose Database Agent reads it.
        type OnServer = (Uuid, Option<Uuid>, Option<Uuid>);
        let on_them: Vec<OnServer> = sqlx::query_as(
            r#"SELECT "_id", "databaseServerId", "tableHealthDatabaseServerId" FROM "DataStore"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("databaseServerId" = ANY($2) OR "tableHealthDatabaseServerId" = ANY($2))"#,
        )
        .bind(self.project_id)
        .bind(servers)
        .fetch_all(pool)
        .await
        .map_err(db)?;
        let databases: Vec<Uuid> = on_them.iter().map(|(database, ..)| *database).collect();
        let readable = self.readable(&databases).await?.unwrap_or_default();
        for (_, found_on, read_by) in on_them.iter().filter(|(id, ..)| readable.contains(id)) {
            told.extend(found_on.iter().chain(read_by));
        }
        Ok(Some(told))
    }
}

/// Of the records of `table_name` these ids name, the ones `props` may read.
pub(crate) async fn readable_ids(
    service: &PgService,
    table_name: &str,
    project_id: Uuid,
    ids: &[Uuid],
    props: &InteractionProps,
) -> Result<HashSet<Uuid>, DbError> {
    if ids.is_empty() {
        return Ok(HashSet::new());
    }
    let found = service
        .find_by(
            table(table_name)?,
            query([
                ("projectId", json!(project_id.to_string())),
                ("_id", any_of(ids.iter().copied())),
            ]),
            Some(&query([("_id", json!(true))])),
            None,
            0,
            u32::try_from(ids.len()).unwrap_or(u32::MAX),
            props,
            false,
        )
        .await?;
    Ok(found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect())
}

/// Whether the caller may read this table: a route about one table answers only then
/// (`assertCanReadTable`).
pub async fn assert_can_read_table(
    service: &PgService,
    project_id: Uuid,
    data_asset_id: Uuid,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let readable = readable_ids(service, "DataAsset", project_id, &[data_asset_id], props).await?;
    if readable.contains(&data_asset_id) {
        Ok(())
    } else {
        Err(DbError::BadData(TABLE_NOT_FOUND.to_string()))
    }
}

/// Whether the caller may change this check, as a change of it through its own route is narrowed:
/// an action on one check is taken only then (`assertCanChangeCheck`).
pub async fn assert_can_change_check(
    service: &PgService,
    project_id: Uuid,
    data_check_id: Uuid,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let row = service
        .find_one_updatable_by_id(
            table("DataCheck")?,
            data_check_id,
            &query([("_id", json!(true)), ("projectId", json!(true))]),
            props,
        )
        .await?;
    let is_of_project = row
        .as_ref()
        .and_then(|row| row.get("projectId"))
        .and_then(Value::as_str)
        .and_then(|id| Uuid::parse_str(id).ok())
        == Some(project_id);
    if is_of_project {
        Ok(())
    } else {
        Err(DbError::BadData(CHECK_NOT_FOUND.to_string()))
    }
}

/// Reads of a row the database service hands back.
pub(crate) mod row {
    use chrono::{DateTime, Utc};
    use ou_db_pg::PgRow;
    use serde_json::Value;
    use uuid::Uuid;

    /// A text column, none when it is empty.
    pub(crate) fn text<'a>(row: &'a PgRow, column: &str) -> Option<&'a str> {
        row.get(column)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
    }

    /// An id column.
    pub(crate) fn id(row: &PgRow, column: &str) -> Option<Uuid> {
        row.get(column)
            .and_then(ou_db_pg::relation_id::read)
            .and_then(|id| Uuid::parse_str(&id).ok())
    }

    /// A time column.
    pub(crate) fn time(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
        text(row, column)
            .and_then(|text| DateTime::parse_from_rfc3339(text).ok())
            .map(|at| at.with_timezone(&Utc))
    }

    /// A whole number column.
    pub(crate) fn int(row: &PgRow, column: &str) -> Option<i64> {
        let value = row.get(column)?;
        value
            .as_i64()
            .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
    }
}
