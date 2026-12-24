//! What a caller of Data Observability's routes may read (Node's
//! `DataObservabilityReadScope.ts`, at `9d77202ce4e`).
//!
//! Data Observability's pages are read by anyone who may read the product, but a role limited to
//! what its members own, or to some labels, answers about those records only: its tables, the
//! checks of those tables and its pipelines. A database is Data Security's record, which the
//! readers of table health may not read, so its name, kind and how its last collection went are
//! read as OneUptime, and shown to such a caller for the databases holding a table they may read.

use crate::state::CallerPrincipal;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::{
    find_table, DatabaseRequestType, DbError, InteractionProps, PgService, ReadAudience,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// What an action on a table the caller may not read answers.
pub const TABLE_NOT_FOUND: &str = "Table not found.";
/// What an action on a check the caller may not change answers.
pub const CHECK_NOT_FOUND: &str = "Data check not found.";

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
        Ok(Self {
            project_id,
            props,
            root: InteractionProps::root(),
            reads_every_table: principal.reads_every_record_of("DataAsset"),
            reads_every_check: principal.reads_every_record_of("DataCheck"),
            reads_every_pipeline: principal.reads_every_record_of("DataPipeline"),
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

    /// Who reads.
    pub fn reader(&self) -> &InteractionProps {
        self.props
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

async fn readable_ids(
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
