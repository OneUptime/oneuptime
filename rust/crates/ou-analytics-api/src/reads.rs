//! Rows of the analytics tables read for someone the server acts for - a person whose request
//! in Code carries a trace, say - as the list routes read them for a request of theirs: refused
//! what their role does not read, and held to the services their labels and what they own let
//! them read.

use ou_db_ch::{FindRequest, SortOrder, StatementGenerator};
use ou_db_pg::InteractionProps;
use ou_schema_ir::find_ch_table;
use serde_json::{Map, Value};

use crate::base_api::{bind_post_auth_read_query, serialize_analytics_row_for_wire};
use crate::caller::caller_of;
use crate::scope::{authorize_and_scope_query_with_columns, CheckedColumns, OperationKind};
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
