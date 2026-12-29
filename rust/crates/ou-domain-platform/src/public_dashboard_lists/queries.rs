//! PostgreSQL and ClickHouse query execution for public dashboard list widgets.

use super::*;
use crate::PlatformError;
use ou_analytics_api::base_api::serialize_analytics_row_for_wire;
use ou_analytics_api::hashed_address::{bind_query_for_hashed_addresses, HashedAddressSignal};
use ou_db_ch::{
    ClickHouseClient, ClickHouseError, FindRequest, SortOrder as TelemetrySortOrder,
    StatementGenerator,
};
use ou_db_pg::{
    bind_sqlx_params, column_expr_sql, compile_branches_where, find_table, quote_ident,
    quote_table_ident, DbError, ParamBinder, PgRow, PostgresErrorTranslator, ScopedQueryBranch,
    SqlParam,
};
use ou_db_pg::{FindBy, InteractionProps, PgService};
use ou_model_hooks::state_order;
use ou_schema_ir::{find_ch_table, PgTableDescriptor};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::HashMap;
use uuid::Uuid;

// ============================================================================
// The reads (`DashboardAPI.servePublicResourceList`)
// ============================================================================

/// What a read the database could not do answers a visitor: never the database's own words.
pub(super) fn database_unavailable() -> PlatformError {
    PlatformError::ServiceUnavailable {
        message: "OneUptime could not reach its database. Please try again in a moment."
            .to_string(),
        retry_after_secs: None,
    }
}

/// A refused read keeps its reason when it is the query's (an id in a widget's settings that is
/// no id); anything else the database says stays in the server's log.
pub(super) fn read_error(err: DbError) -> PlatformError {
    match err {
        DbError::BadData(message) => PlatformError::BadData(message),
        other => {
            tracing::warn!(error = %other, "A public dashboard list could not be read.");
            database_unavailable()
        }
    }
}

pub(super) fn sqlx_error(err: sqlx::Error) -> PlatformError {
    match PostgresErrorTranslator::translate_sqlx(&err, None) {
        DbError::BadData(message) => PlatformError::BadData(message),
        DbError::QueryTimeout(message) => PlatformError::Refused {
            code: ExceptionCode::QueryTimeoutException,
            message,
        },
        _ => {
            tracing::warn!(error = %err, "A public dashboard list could not be read.");
            database_unavailable()
        }
    }
}

pub(super) fn pg_table(name: &str) -> Result<&'static PgTableDescriptor, PlatformError> {
    find_table(name).ok_or_else(|| {
        tracing::warn!(table = name, "A public dashboard list names no table.");
        database_unavailable()
    })
}

/// The SQL one field of the order reads: a column of the record, or a related record's field
/// through a many-to-one relation (the related record not deleted, as the read joins it).
pub(super) fn sort_term_sql(
    table: &PgTableDescriptor,
    term: &SortTerm,
) -> Result<String, PlatformError> {
    let invalid = || {
        tracing::warn!(path = %term.path, table = table.table_name, "A public dashboard list orders by no field.");
        database_unavailable()
    };
    let expression = match term.path.split_once('.') {
        None => {
            table.find_column(&term.path).ok_or_else(invalid)?;
            column_expr_sql(table.table_name, &term.path, "t0").map_err(read_error)?
        }
        Some((relation, related_field)) => {
            let relation = table
                .relations()
                .iter()
                .find(|r| r.property_name == relation && r.relation_type == "many-to-one")
                .ok_or_else(invalid)?;
            let join_column = relation.join_column.ok_or_else(invalid)?;
            let target = find_table(relation.target_table).ok_or_else(invalid)?;
            target.find_column(related_field).ok_or_else(invalid)?;
            let live = if target.find_column("deletedAt").is_some() {
                " AND s.\"deletedAt\" IS NULL"
            } else {
                ""
            };
            format!(
                "(SELECT {} FROM {} s WHERE s.\"_id\" = t0.{}{live})",
                column_expr_sql(target.table_name, related_field, "s").map_err(read_error)?,
                quote_table_ident(target.table_name).map_err(read_error)?,
                quote_ident(join_column).map_err(read_error)?,
            )
        }
    };
    let direction = match (term.order, term.nulls_last) {
        (SortOrder::Ascending, _) => "ASC",
        (SortOrder::Descending, true) => "DESC NULLS LAST",
        (SortOrder::Descending, false) => "DESC",
    };
    Ok(format!("{expression} {direction}"))
}

/// The ids of one step's rows, in its order: the step's query as the server's query compiler
/// reads every list's, and the order - which may run through a related record's field and keep
/// empty values last, as the widget's does.
pub(super) async fn read_ordered_ids(
    pool: &sqlx::PgPool,
    table: &'static PgTableDescriptor,
    step: &ReadStep,
    limit: u32,
) -> Result<Vec<Uuid>, PlatformError> {
    let mut binder = ParamBinder::new();
    let branch = ScopedQueryBranch {
        query: step.query.clone(),
        scope_predicates: Vec::new(),
    };
    let condition = compile_branches_where(
        table,
        "t0",
        &[branch],
        &InteractionProps::root(),
        false,
        &mut binder,
    )
    .map_err(read_error)?;
    let mut order = Vec::with_capacity(step.sort.len() + 1);
    for term in &step.sort {
        order.push(sort_term_sql(table, term)?);
    }
    // Rows the order ties on keep one order from one read to the next.
    order.push("t0.\"_id\" ASC".to_string());
    let limit_placeholder = binder.push(SqlParam::I64(i64::from(limit)));
    let sql = format!(
        "SELECT t0.\"_id\" AS \"_id\" FROM {} t0 WHERE {} ORDER BY {} LIMIT {limit_placeholder}",
        quote_table_ident(table.table_name).map_err(read_error)?,
        condition,
        order.join(", "),
    );
    let params = binder.into_params();
    let rows = bind_sqlx_params(sqlx::query(sqlx::AssertSqlSafe(sql.as_str())), &params)
        .fetch_all(pool)
        .await
        .map_err(sqlx_error)?;
    rows.iter()
        .map(|row| row.try_get::<Uuid, _>("_id").map_err(sqlx_error))
        .collect()
}

/// The rows named by `ids`, in that order, with the widget's fields and its related records',
/// encoded as every list answer encodes them. A row says its own id only where the widget reads
/// it.
pub(super) async fn read_rows_by_id(
    service: &PgService,
    table: &'static PgTableDescriptor,
    project_id: &str,
    ids: &[Uuid],
    select: &Map<String, Value>,
) -> Result<Vec<Value>, PlatformError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let id_texts: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    let mut props = InteractionProps::root();
    props.tenant_id = Some(project_id.to_string());
    let mut find_by = FindBy::new(
        query_of(vec![
            ("_id", includes(&id_texts)),
            ("projectId", Value::String(project_id.to_string())),
        ]),
        props,
    );
    let mut read = select.clone();
    read.insert("_id".to_string(), Value::Bool(true));
    find_by.select = Some(read);
    find_by.limit = u32::try_from(ids.len()).unwrap_or(u32::MAX);
    let found = service
        .find_with(table, find_by)
        .await
        .map_err(read_error)?;
    let mut by_id: HashMap<String, PgRow> = found
        .rows
        .into_iter()
        .filter_map(|row| {
            let id = row.get("_id").and_then(Value::as_str)?.to_ascii_lowercase();
            Some((id, row))
        })
        .collect();
    Ok(id_texts
        .iter()
        .filter_map(|id| by_id.remove(id))
        .map(|row| {
            let mut answer = ou_base_api::wire_response::encode_row_for_wire(table, row);
            if !select.contains_key("_id") {
                answer.remove("_id");
            }
            Value::Object(answer)
        })
        .collect())
}

/// The project's states an incident or alert list kept to Unresolved, Resolved or Acknowledged
/// lists (`IncidentStateService` / `AlertStateService`, by `ResolvedStateUtil` and
/// `AcknowledgedStateUtil`): a state at or after the resolved one is resolved, flagged or not;
/// one at or after the acknowledged one, short of resolved, acknowledged.
pub async fn resolved_state_ids(
    service: &PgService,
    state_table: &str,
    project_id: &str,
    filter: ResolvedStateFilter,
) -> Result<Vec<String>, PlatformError> {
    const RESOLVED: &str = "isResolvedState";
    const ACKNOWLEDGED: &str = "isAcknowledgedState";
    let definition = state_order::state_list_of_table(state_table).ok_or_else(|| {
        tracing::warn!(
            table = state_table,
            "No state list is defined for the table."
        );
        database_unavailable()
    })?;
    let table = pg_table(state_table)?;
    let found = service
        .find_by(
            table,
            query_of(vec![("projectId", Value::String(project_id.to_string()))]),
            Some(&query_of(vec![
                ("_id", json!(true)),
                ("order", json!(true)),
                ("isCreatedState", json!(true)),
                ("isAcknowledgedState", json!(true)),
                ("isResolvedState", json!(true)),
            ])),
            Some(&query_of(vec![("order", json!("ASC"))])),
            0,
            LIMIT_PER_PROJECT,
            &InteractionProps::root(),
            false,
        )
        .await
        .map_err(read_error)?;
    let rows: Vec<state_order::StateListRow> = found
        .rows
        .iter()
        .map(|row| state_order::to_state_list_row(definition, row))
        .collect();
    let resolved = |row: &state_order::StateListRow| {
        row.has(RESOLVED) || state_order::reached_built_in(definition, &rows, row) == Some(RESOLVED)
    };
    let acknowledged = |row: &state_order::StateListRow| {
        row.has(ACKNOWLEDGED)
            || row.has(RESOLVED)
            || matches!(
                state_order::reached_built_in(definition, &rows, row),
                Some(ACKNOWLEDGED | RESOLVED)
            )
    };
    Ok(rows
        .iter()
        .filter(|row| match filter {
            ResolvedStateFilter::Unresolved => !resolved(row),
            ResolvedStateFilter::Resolved => resolved(row),
            ResolvedStateFilter::Acknowledged => acknowledged(row) && !resolved(row),
        })
        .filter(|row| !row.id.is_empty())
        .map(|row| row.id.clone())
        .collect())
}

/// `applyResolvedStateFilter`: the list kept to `state_ids` - among the states it names
/// already, when it names some.
pub fn keep_to_states(query: &mut Map<String, Value>, state_column: &str, state_ids: &[String]) {
    let named: Option<Vec<String>> =
        query
            .get(state_column)
            .and_then(included_values)
            .map(|values| {
                values
                    .iter()
                    .map(|value| match value {
                        Value::String(text) => text.to_lowercase(),
                        other => other.to_string().to_lowercase(),
                    })
                    .collect()
            });
    let allowed: Vec<&String> = state_ids
        .iter()
        .filter(|id| {
            named
                .as_ref()
                .is_none_or(|named| named.contains(&id.to_lowercase()))
        })
        .collect();
    query.insert(state_column.to_string(), includes(&allowed));
}

/// `readDashboardWidgetListInSteps` over PostgreSQL: each step for the rows still wanted, until
/// the widget has its rows. Every read is held to `project_id`.
pub async fn read_list(
    pool: &sqlx::PgPool,
    service: &PgService,
    table_name: &str,
    project_id: &str,
    steps: &[ReadStep],
    policy: &ResourceListPolicy,
) -> Result<Vec<Value>, PlatformError> {
    let table = pg_table(table_name)?;
    let mut rows: Vec<Value> = Vec::new();
    for step in steps {
        let wanted = (policy.limit as usize).saturating_sub(rows.len());
        if wanted == 0 {
            break;
        }
        let mut held = step.clone();
        held.query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        let ids = read_ordered_ids(
            pool,
            table,
            &held,
            u32::try_from(wanted).unwrap_or(u32::MAX),
        )
        .await?;
        let step_rows = read_rows_by_id(service, table, project_id, &ids, &policy.select).await?;
        rows.extend(step_rows.into_iter().take(wanted));
    }
    Ok(rows)
}

/// What a trace or log list is read from: the telemetry store, and the PostgreSQL that keeps
/// the project's scrub rules with the key their address tokens are made with.
#[derive(Clone, Copy)]
pub struct TelemetryStore<'a> {
    /// The telemetry store, when the server has one.
    pub client: Option<&'a ClickHouseClient>,
    /// The PostgreSQL that keeps the project's scrub rules.
    pub pg_pool: Option<&'a sqlx::PgPool>,
    /// The key an IP Address rule's hashed tokens are made with.
    pub encryption_secret: &'a str,
}

// The key stays out of what a log line or a test failure prints.
impl std::fmt::Debug for TelemetryStore<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryStore")
            .field("has_client", &self.client.is_some())
            .field("has_pg_pool", &self.pg_pool.is_some())
            .finish_non_exhaustive()
    }
}

/// A read the telemetry store refused keeps its reason when it is the query's; anything else it
/// says stays in the server's log.
pub(super) fn telemetry_error(err: ClickHouseError) -> PlatformError {
    match err {
        ClickHouseError::BadQuery(message) => PlatformError::BadData(message),
        other => {
            tracing::warn!(error = %other, "A public dashboard list could not be read.");
            database_unavailable()
        }
    }
}

/// `readDashboardWidgetListInSteps` over the telemetry store, for a trace or log list: each step
/// read as every root read of spans and logs is (`AnalyticsDatabaseService.findBy`) - a search
/// for an IP address also matching the project's hashed tokens for it
/// (`HashedAddressSearch.bindQuery`), the widget's columns and `_id`, in the step's order - until
/// the widget has its rows. Every read is held to `project_id`.
pub async fn read_telemetry_list(
    store: TelemetryStore<'_>,
    table_name: &str,
    project_id: &str,
    steps: &[ReadStep],
    policy: &ResourceListPolicy,
) -> Result<Vec<Value>, PlatformError> {
    let Some(client) = store.client else {
        tracing::warn!(
            table = table_name,
            "A public dashboard list reads the telemetry store, which this server has no client of."
        );
        return Err(database_unavailable());
    };
    let Some(table) = find_ch_table(table_name) else {
        tracing::warn!(
            table = table_name,
            "A public dashboard list names no telemetry table."
        );
        return Err(database_unavailable());
    };
    let signal = HashedAddressSignal::from_table_name(table_name);
    let select: Vec<String> = policy
        .select
        .iter()
        .filter(|(_, shown)| shown.as_bool() == Some(true))
        .map(|(column, _)| column.clone())
        .collect();
    let mut rows: Vec<Value> = Vec::new();
    for step in steps {
        let wanted = (policy.limit as usize).saturating_sub(rows.len());
        if wanted == 0 {
            break;
        }
        let mut query = step.query.clone();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        if let Some(signal) = signal {
            bind_query_for_hashed_addresses(
                &mut query,
                store.pg_pool,
                store.encryption_secret,
                Some(project_id),
                false,
                signal,
            )
            .await;
        }
        let sort = step
            .sort
            .iter()
            .map(|term| {
                let order = match term.order {
                    SortOrder::Ascending => TelemetrySortOrder::Asc,
                    SortOrder::Descending => TelemetrySortOrder::Desc,
                };
                (term.path.clone(), order)
            })
            .collect();
        let compiled = StatementGenerator::new(table, client.database())
            .to_find_statement(&FindRequest {
                query,
                select: select.clone(),
                sort,
                group_by: Vec::new(),
                limit: u32::try_from(wanted).unwrap_or(u32::MAX),
                skip: 0,
            })
            .map_err(telemetry_error)?;
        let mut step_rows = client
            .query_statement_json_values(&compiled.statement, &compiled.settings)
            .await
            .map_err(telemetry_error)?;
        for row in &mut step_rows {
            serialize_analytics_row_for_wire(table, row);
        }
        rows.extend(step_rows.into_iter().take(wanted));
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sqlx_error_keeps_pool_timeouts_503() {
        assert!(matches!(
            sqlx_error(sqlx::Error::PoolTimedOut),
            PlatformError::ServiceUnavailable { .. }
        ));
    }

    #[tokio::test]
    async fn sqlx_error_translates_invalid_uuid_and_query_timeout(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let bad_uuid_err = sqlx::query("SELECT $1::uuid")
            .bind("not-a-uuid")
            .execute(&pool)
            .await
            .err()
            .ok_or("expected 22P02 error")?;
        assert!(matches!(
            sqlx_error(bad_uuid_err),
            PlatformError::BadData(_)
        ));

        let mut tx = pool.begin().await?;
        sqlx::query("SET LOCAL statement_timeout = '10ms'")
            .execute(&mut *tx)
            .await?;
        let timeout_err = sqlx::query("SELECT pg_sleep(0.2)")
            .execute(&mut *tx)
            .await
            .err()
            .ok_or("expected 57014 error")?;
        assert!(matches!(
            sqlx_error(timeout_err),
            PlatformError::Refused {
                code: ExceptionCode::QueryTimeoutException,
                ..
            }
        ));
        Ok(())
    }
}
