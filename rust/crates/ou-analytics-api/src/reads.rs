//! Rows of the analytics tables read for someone the server acts for - a person whose request
//! in Code carries a trace, say - as the list routes read them for a request of theirs: refused
//! what their role does not read, and held to the services their labels and what they own let
//! them read. A profile's kinds, its functions and one of them are read the same way, as the
//! Profiler's routes answer them ([`profile_types`], [`function_list`], [`function_focus`]), and
//! rows are counted the same way, as the count route counts them ([`count_rows_as`]). An answer
//! too large to hold is read row by row ([`stream_rows_as`]).

use std::sync::Arc;

use ou_db_ch::{
    count_in_answer, ClickHouseClient, CompiledQuery, CountRequest, FindRequest, JsonRowStream,
    SortOrder, StatementGenerator,
};
use ou_db_pg::InteractionProps;
use ou_schema_ir::{find_ch_table, ChTableDescriptor};
use serde_json::{Map, Value};
use sqlx::PgPool;

use crate::base_api::{bind_post_auth_read_query, compile_count, serialize_analytics_row_for_wire};
use crate::caller::caller_of;
use crate::profile_trees::READABLE_FRAMES;
use crate::profiles_api::{function_focus_of, function_list_of, profile_types_of};
use crate::query_rewrites::{bind_security_watchlists_naming_missing, WatchlistBindError};
use crate::read_scope::{PgResourceScopeStore, ReadScopes};
use crate::scope::{
    authorize_and_scope_query_with_columns, extract_query_columns, CallerContext, CheckedColumns,
    OperationKind, TelemetryReadScope,
};
use crate::telemetry_api::authorize_guarded_reader;
use crate::{AnalyticsApiError, AnalyticsApiState};

/// What [`read_rows`] reads.
#[derive(Debug, Clone)]
pub struct RowsAsk<'a> {
    /// The table.
    pub table: &'a str,
    /// What the rows hold, written as a list request's `query`.
    pub query: Map<String, Value>,
    /// The columns read.
    pub select: &'a [&'a str],
    /// The column the rows are sorted by, and how.
    pub sort: (&'a str, SortOrder),
    /// The most rows.
    pub limit: u32,
}

/// The rows `ask` names that `props` may read in its project, as the list routes answer them.
pub async fn read_rows(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    mut ask: RowsAsk<'_>,
) -> Result<Vec<Value>, AnalyticsApiError> {
    let table = find_ch_table(ask.table).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("There is no analytics table {}.", ask.table))
    })?;
    let mut caller = state
        .callers
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
    caller.is_billing_enabled = state.is_billing_enabled();
    hold_to(&caller, table, &mut ask)?;
    bind_post_auth_read_query(state, &caller, table, &mut ask.query).await?;
    let compiled = find_statement(table, state.client.database(), ask)?;
    let mut rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    for row in &mut rows {
        serialize_analytics_row_for_wire(table, row);
    }
    Ok(rows)
}

/// Refuses what `caller` may not read of `ask`, and holds its query to what they may.
fn hold_to(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    ask: &mut RowsAsk<'_>,
) -> Result<(), AnalyticsApiError> {
    let columns = extract_query_columns(&ask.query);
    let select: Vec<String> = ask.select.iter().map(ToString::to_string).collect();
    authorize_and_scope_query_with_columns(
        caller,
        table,
        OperationKind::Read,
        &mut ask.query,
        CheckedColumns {
            query: &columns,
            select: &select,
            sort: &[ask.sort.0.to_string()],
        },
    )?;
    Ok(())
}

fn find_statement(
    table: &ChTableDescriptor,
    database: &str,
    ask: RowsAsk<'_>,
) -> Result<CompiledQuery, AnalyticsApiError> {
    Ok(
        StatementGenerator::new(table, database).to_find_statement(&FindRequest {
            query: ask.query,
            select: ask.select.iter().map(ToString::to_string).collect(),
            sort: vec![(ask.sort.0.to_string(), ask.sort.1)],
            group_by: Vec::new(),
            limit: ask.limit,
            skip: 0,
        })?,
    )
}

/// The rows `ask` names that `props` may read in its project, one by one as ClickHouse sends
/// them, for an answer too large to hold: refused, and held to what they may read, as
/// [`count_rows_as`] is.
pub async fn stream_rows_as(
    client: &ClickHouseClient,
    pool: &PgPool,
    props: &InteractionProps,
    mut ask: RowsAsk<'_>,
) -> Result<JsonRowStream, AnalyticsApiError> {
    let table = find_ch_table(ask.table).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("There is no analytics table {}.", ask.table))
    })?;
    let caller = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())))
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
    hold_to(&caller, table, &mut ask)?;
    let compiled = find_statement(table, client.database(), ask)?;
    Ok(client
        .stream_statement_json_rows(&compiled.statement, &compiled.settings)
        .await?)
}

/// What [`count_rows_as`] could not count.
#[derive(Debug)]
pub enum CountAsError {
    /// The query names watchlists its project does not have: their names, each once.
    MissingWatchlists(Vec<String>),
    /// Anything else, refused or failed as the count route answers it: a read the time limit
    /// stopped is [`AnalyticsApiError::Timeout`].
    Read(AnalyticsApiError),
}

impl From<AnalyticsApiError> for CountAsError {
    fn from(error: AnalyticsApiError) -> Self {
        Self::Read(error)
    }
}

impl From<ou_db_ch::ClickHouseError> for CountAsError {
    fn from(error: ou_db_ch::ClickHouseError) -> Self {
        Self::Read(error.into())
    }
}

/// How many rows of `table` `query` names that `props` may read in its project, counted as the
/// count route counts them for a request of theirs (`AnalyticsDatabaseService.countBy` with
/// their props), for a job the server runs on someone's behalf - a scheduled hunt's run, as
/// the person who set its schedule: refused what their role does not read, held to the
/// services their labels and what they own let them read, the watchlists it names read as they
/// may read them. With `exact`, a count the time limit stopped is an error, never a smaller
/// number; without it, it counts as none, as the route answers.
pub async fn count_rows_as(
    client: &ClickHouseClient,
    pool: &PgPool,
    props: &InteractionProps,
    table: &str,
    mut query: Map<String, Value>,
    exact: bool,
) -> Result<u64, CountAsError> {
    let table = find_ch_table(table).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("There is no analytics table {table}."))
    })?;
    let caller = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())))
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
    let columns = extract_query_columns(&query);
    authorize_and_scope_query_with_columns(
        &caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &columns,
            select: &[],
            sort: &[],
        },
    )
    .map_err(AnalyticsApiError::from)?;
    if table.table_name == "SecurityEventItemV1" {
        bind_security_watchlists_naming_missing(&mut query, &caller, Some(pool))
            .await
            .map_err(|error| match error {
                WatchlistBindError::Missing(names) => CountAsError::MissingWatchlists(names),
                WatchlistBindError::Refused(error) => CountAsError::Read(error),
            })?;
    }
    let compiled = compile_count(
        table,
        client.database(),
        &CountRequest {
            query,
            group_by: Vec::new(),
            exact,
        },
    )?;
    let rows = match client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await
    {
        Ok(rows) => rows,
        Err(error) if error.is_timeout() && !exact => return Ok(0),
        Err(error) => return Err(error.into()),
    };
    Ok(count_in_answer(&rows).unwrap_or(0))
}

/// The project and the read scope `props` reads `table` with, as the telemetry's routes hold a
/// request of theirs to it.
pub(crate) async fn read_scope_for(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    table: &str,
) -> Result<(String, TelemetryReadScope), AnalyticsApiError> {
    let table = find_ch_table(table).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("There is no analytics table {table}."))
    })?;
    let mut caller = state
        .callers
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
    caller.is_billing_enabled = state.is_billing_enabled();
    let (_, project_id, scope) = authorize_guarded_reader(caller, table, "Invalid Project ID")?;
    Ok((project_id, scope))
}

/// The kinds of profile a window holds, as `POST /telemetry/profiles/profile-types` answers
/// `body` for `props`: held to the services their labels and what they own let them read.
pub async fn profile_types(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let (project_id, scope) = read_scope_for(state, props, "ProfileItemV3").await?;
    profile_types_of(state, &project_id, &scope, body).await
}

/// The most functions [`function_list`] reads: a function's files are looked for among the
/// thousand that take the most time (Node's `ProfileEvidence.readFunction`).
const FUNCTION_LIST_LIMIT: u64 = 1000;

/// The functions a window's time went to, as `POST /telemetry/profiles/function-list` answers
/// `body` for `props` - up to a thousand of them.
pub async fn function_list(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let (project_id, scope) = read_scope_for(state, props, "ProfileSampleItemV3").await?;
    function_list_of(state, &project_id, &scope, body, FUNCTION_LIST_LIMIT).await
}

/// One function's part of a window, with who calls it and what it calls, as
/// `POST /telemetry/profiles/function-focus` answers `body` for `props`, as many frames away as
/// can be read back.
pub async fn function_focus(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let (project_id, scope) = read_scope_for(state, props, "ProfileSampleItemV3").await?;
    let focus = function_focus_of(state, &project_id, &scope, body, READABLE_FRAMES).await?;
    serde_json::from_str(&focus).map_err(|error| AnalyticsApiError::Internal(error.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clickhouse_error_converts_into_count_as_read_error() {
        let ch_err = ou_db_ch::ClickHouseError::Io(std::io::Error::other("io failure"));
        let converted = CountAsError::from(ch_err);
        assert!(matches!(converted, CountAsError::Read(_)));
    }
}
