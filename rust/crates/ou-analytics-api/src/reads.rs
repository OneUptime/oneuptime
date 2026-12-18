//! Rows of the analytics tables read for someone the server acts for - a person whose request
//! in Code carries a trace, say - as the list routes read them for a request of theirs: refused
//! what their role does not read, and held to the services their labels and what they own let
//! them read. A profile's kinds, its functions and one of them are read the same way, as the
//! Profiler's routes answer them ([`profile_types`], [`function_list`], [`function_focus`]).

use ou_db_ch::{FindRequest, SortOrder, StatementGenerator};
use ou_db_pg::InteractionProps;
use ou_schema_ir::find_ch_table;
use serde_json::{Map, Value};

use crate::base_api::{bind_post_auth_read_query, serialize_analytics_row_for_wire};
use crate::caller::caller_of;
use crate::profiles_api::{function_focus_of, function_list_of, profile_types_of};
use crate::scope::{
    authorize_and_scope_query_with_columns, CheckedColumns, OperationKind, TelemetryReadScope,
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
    ask: RowsAsk<'_>,
) -> Result<Vec<Value>, AnalyticsApiError> {
    let table = find_ch_table(ask.table).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("There is no analytics table {}.", ask.table))
    })?;
    let caller = state
        .callers
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
    let mut query = ask.query;
    let columns: Vec<String> = query.keys().cloned().collect();
    let select: Vec<String> = ask.select.iter().map(ToString::to_string).collect();
    let sort = vec![(ask.sort.0.to_string(), ask.sort.1)];
    authorize_and_scope_query_with_columns(
        &caller,
        table,
        OperationKind::Read,
        &mut query,
        CheckedColumns {
            query: &columns,
            select: &select,
            sort: &[ask.sort.0.to_string()],
        },
    )?;
    bind_post_auth_read_query(state, &caller, table, &mut query).await?;
    let compiled = StatementGenerator::new(table, state.client.database()).to_find_statement(
        &FindRequest {
            query,
            select,
            sort,
            group_by: Vec::new(),
            limit: ask.limit,
            skip: 0,
        },
    )?;
    let mut rows = state
        .client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    for row in &mut rows {
        serialize_analytics_row_for_wire(table, row);
    }
    Ok(rows)
}

/// The project and the profiles' read scope `props` reads `table` with, as the Profiler's
/// routes hold a request of theirs to it.
async fn profile_scope(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    table: &str,
) -> Result<(String, TelemetryReadScope), AnalyticsApiError> {
    let table = find_ch_table(table).ok_or_else(|| {
        AnalyticsApiError::Internal(format!("There is no analytics table {table}."))
    })?;
    let caller = state
        .callers
        .scope_to_table(caller_of(props), table, OperationKind::Read)
        .await?;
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
    let (project_id, scope) = profile_scope(state, props, "ProfileItemV3").await?;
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
    let (project_id, scope) = profile_scope(state, props, "ProfileSampleItemV3").await?;
    function_list_of(state, &project_id, &scope, body, FUNCTION_LIST_LIMIT).await
}

/// One function's part of a window, with who calls it and what it calls, as
/// `POST /telemetry/profiles/function-focus` answers `body` for `props`.
pub async fn function_focus(
    state: &AnalyticsApiState,
    props: &InteractionProps,
    body: &Value,
) -> Result<Value, AnalyticsApiError> {
    let (project_id, scope) = profile_scope(state, props, "ProfileSampleItemV3").await?;
    function_focus_of(state, &project_id, &scope, body).await
}
