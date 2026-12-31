//! The records of a project as whoever asks may read them: what Node's routes read with `findBy`,
//! `countBy` and `aggregateBy` and the caller's props.

use super::rbac::{enriched_props, pg_service_for};
use super::{assert_can_read, parse_uuid};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::Json;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, AggregateBy, FindBy, InteractionProps, NamedSql, PgRow, PgService, RbacEngine,
};
use ou_schema_ir::PgTableDescriptor;
use serde::Serialize;
use serde_json::{json, Map, Number, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// The most records one read takes (`LIMIT_PER_PROJECT`).
pub(super) const LIMIT_PER_PROJECT: u32 = 10_000;

/// The permission to read the project's monitor statuses.
const READ_STATUSES: &str = "ReadProjectMonitorStatus";

/// Reads the records of one project.
pub(super) struct ProjectReads {
    service: Arc<PgService>,
    props: InteractionProps,
    project_id: String,
}

/// Which records of a table to read, and what of them.
pub(super) struct Rows {
    /// The records, besides their project.
    pub query: Value,
    /// Their columns, and those of the records they name.
    pub select: Value,
    pub sort: Value,
    pub skip: usize,
    pub limit: u32,
}

impl Rows {
    /// Those `query` matches, as many as one read takes.
    pub(super) fn of(query: Value, select: Value) -> Self {
        Self {
            query,
            select,
            sort: Value::Null,
            skip: 0,
            limit: LIMIT_PER_PROJECT,
        }
    }
}

fn object(value: Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(object) => Some(object),
        _ => None,
    }
}

impl ProjectReads {
    /// What `props` may read in a project.
    pub(super) async fn of_caller(
        state: &CoreDomainState,
        pool: &PgPool,
        project_id: &str,
        props: &InteractionProps,
    ) -> Result<Self, DomainError> {
        Ok(Self {
            service: pg_service_for(state, pool),
            props: enriched_props(pool, props, project_id).await?,
            project_id: project_id.to_string(),
        })
    }

    /// The reads of the server itself, for what everybody in the project sees alike.
    pub(super) fn of_server(&self) -> Self {
        Self {
            service: Arc::clone(&self.service),
            props: InteractionProps::root(),
            project_id: self.project_id.clone(),
        }
    }

    /// The reads of the project's monitor statuses. Whoever reads a site or a device reads the
    /// status it is in, whether or not the statuses' own list is theirs, so the server reads them
    /// for every page - but not for somebody whom a block keeps from reading the statuses.
    pub(super) fn of_statuses(&self) -> Result<Self, DomainError> {
        let held = RbacEngine::held_permissions_for(&self.props, Some(&self.project_id));
        match held.block_clause(&[READ_STATUSES]) {
            Some(clause) => Err(DomainError::NotAuthorized(format!(
                "You are not authorized to read Monitor Status because {clause}."
            ))),
            None => Ok(self.of_server()),
        }
    }

    /// Whether the caller may read records of `table` at all. A page leaves what it says of other
    /// records than its own out for who may not.
    pub(super) fn may_read(&self, table: &str) -> bool {
        assert_can_read(table, &self.props).is_ok()
    }

    /// The project's records among those `query` asks for.
    fn of_project(&self, query: Value) -> Map<String, Value> {
        let mut query = object(query).unwrap_or_default();
        query.insert("projectId".to_string(), json!(self.project_id));
        query
    }

    pub(super) async fn rows(&self, table: &str, rows: Rows) -> Result<Vec<PgRow>, DomainError> {
        let table = table_called(table)?;
        let mut find = FindBy::new(self.of_project(rows.query), self.props.clone());
        find.select = object(rows.select);
        find.sort = object(rows.sort);
        find.skip = u64::try_from(rows.skip).unwrap_or(u64::MAX);
        find.limit = rows.limit;
        Ok(self.service.find_with(table, find).await?.rows)
    }

    /// The ids of the records of `table` that the caller reads; `None` for every one the project
    /// has.
    pub(super) async fn ids(&self, table: &str) -> Result<Option<Vec<Uuid>>, DomainError> {
        Ok(self
            .service
            .ids_read(table_called(table)?, &self.props)
            .await?)
    }

    /// Those of `ids` that the caller reads in `table`.
    pub(super) async fn ids_among(
        &self,
        table: &str,
        ids: &[Uuid],
    ) -> Result<Vec<Uuid>, DomainError> {
        let table = table_called(table)?;
        Ok(self.service.ids_read_among(table, ids, &self.props).await?)
    }

    /// How many records `query` asks for there are: all of them, not a page.
    pub(super) async fn count(&self, table: &str, query: Value) -> Result<u64, DomainError> {
        let table = table_called(table)?;
        let query = self.of_project(query);
        let counted = self
            .service
            .count_by(table, query, None, &self.props, false);
        Ok(counted.await?.count)
    }

    /// What the records `query` asks for add up to, group by group, whatever their number.
    pub(super) async fn groups(
        &self,
        table: &str,
        query: Value,
        group_by: &[NamedSql<'_>],
        select: &[NamedSql<'_>],
        order_by: &[&str],
    ) -> Result<Vec<PgRow>, DomainError> {
        let by = AggregateBy {
            query: self.of_project(query),
            group_by,
            select,
            order_by,
            limit: None,
            props: self.props.clone(),
        };
        Ok(self.service.aggregate_by(table_called(table)?, by).await?)
    }

    /// The first `most` groups of the records `query` asks for, in the order of what they are
    /// grouped by.
    pub(super) async fn first_groups(
        &self,
        table: &str,
        query: Value,
        group_by: NamedSql<'_>,
        select: NamedSql<'_>,
        most: u32,
    ) -> Result<Vec<PgRow>, DomainError> {
        let by = AggregateBy {
            query: self.of_project(query),
            group_by: &[group_by],
            select: &[select],
            order_by: &[group_by.1],
            limit: Some(most),
            props: self.props.clone(),
        };
        Ok(self.service.aggregate_by(table_called(table)?, by).await?)
    }

    /// The statuses the project's monitors have, by their ids.
    pub(super) async fn statuses(&self) -> Result<Statuses, DomainError> {
        let select = json!({
            "_id": true,
            "name": true,
            "color": true,
            "priority": true,
            "isOperationalState": true,
            "isOfflineState": true,
        });
        let rows = self
            .of_statuses()?
            .rows("MonitorStatus", Rows::of(json!({}), select))
            .await?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let status = MonitorStatus {
                    id: id_in(row, "_id")?,
                    name: text_in(row, "name").unwrap_or_default(),
                    color: text_in(row, "color").filter(|color| !color.is_empty()),
                    priority: count_in(row, "priority").unwrap_or(0),
                    is_operational_state: flag_in(row, "isOperationalState") == Some(true),
                    is_offline_state: flag_in(row, "isOfflineState") == Some(true),
                };
                Some((status.id.clone(), status))
            })
            .collect())
    }
}

/// A status monitors have, and sites and devices take from them.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct MonitorStatus {
    pub id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    pub priority: i64,
    pub is_operational_state: bool,
    /// The worst of the ladder. A degraded status is neither operational nor offline.
    pub is_offline_state: bool,
}

/// How whatever has a status is, from the best to the worst.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum StatusHealth {
    Operational,
    /// Not operational, but not offline either.
    Degraded,
    Offline,
}

impl MonitorStatus {
    pub(super) fn health(&self) -> StatusHealth {
        if self.is_operational_state {
            StatusHealth::Operational
        } else if self.is_offline_state {
            StatusHealth::Offline
        } else {
            StatusHealth::Degraded
        }
    }
}

/// The project's statuses by their ids.
pub(super) type Statuses = HashMap<String, MonitorStatus>;

/// What a page is answered.
pub(super) fn answer(page: impl Serialize) -> Result<Json<Value>, DomainError> {
    serde_json::to_value(page)
        .map(Json)
        .map_err(|error| DomainError::Internal(error.to_string()))
}

pub(super) fn table_called(name: &str) -> Result<&'static PgTableDescriptor, DomainError> {
    find_table(name).ok_or_else(|| DomainError::Internal(format!("No table {name} is known.")))
}

/// The site a page is of, if it is of one.
pub(super) fn asked_site(asked: &Map<String, Value>) -> Result<Option<String>, DomainError> {
    match asked.get("siteId") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(id)) if id.is_empty() => Ok(None),
        Some(Value::String(id)) => parse_uuid(id, "siteId must be the ID of a site.").map(Some),
        Some(_) => Err(DomainError::BadData("siteId must be a string".to_string())),
    }
}

/// The related record a row was read with.
pub(super) fn related<'a>(row: &'a PgRow, column: &str) -> Option<&'a PgRow> {
    row.get(column)?.as_object()
}

/// Why nothing checks a monitor, when nothing does (`MonitoringOff.getNotCheckedReason`): what it
/// says is then only what its last check saw.
pub(super) fn not_checked(monitor: &PgRow) -> Option<&'static str> {
    if flag_in(monitor, "isArchived") == Some(true) {
        return Some("monitorArchived");
    }
    (flag_in(monitor, "disableActiveMonitoring") == Some(true)).then_some("monitoringOff")
}

/// A list of values a column may have (`QueryHelper.any`).
pub(super) fn any_of(values: impl IntoIterator<Item = impl Into<Value>>) -> Value {
    let values: Vec<Value> = values.into_iter().map(Into::into).collect();
    json!({ "_type": "Includes", "value": values })
}

/// The id a column holds.
pub(super) fn id_in(row: &PgRow, column: &str) -> Option<String> {
    relation_id::read(row.get(column)?)
}

/// The ids of the records a many-to-many column names.
pub(super) fn ids_in(row: &PgRow, column: &str) -> Vec<String> {
    let records = row.get(column).and_then(Value::as_array);
    records
        .into_iter()
        .flatten()
        .filter_map(relation_id::read)
        .collect()
}

pub(super) fn text_in(row: &PgRow, column: &str) -> Option<String> {
    row.get(column)?.as_str().map(str::to_string)
}

pub(super) fn flag_in(row: &PgRow, column: &str) -> Option<bool> {
    row.get(column)?.as_bool()
}

pub(super) fn count_in(row: &PgRow, column: &str) -> Option<i64> {
    row.get(column)?.as_i64()
}

/// How many a group says it holds, or its rows add up to.
pub(super) fn total_in(group: &PgRow, name: &str) -> Result<i64, DomainError> {
    count_in(group, name)
        .ok_or_else(|| DomainError::Internal(format!("A group does not say its {name}.")))
}

pub(super) fn number_in(row: &PgRow, column: &str) -> Option<Number> {
    row.get(column)?.as_number().cloned()
}
