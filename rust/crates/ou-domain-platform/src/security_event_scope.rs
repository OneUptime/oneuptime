//! Whose security events a caller reads (`TelemetryReadAccess.getServiceFilter` for
//! `SecurityEvent`): every one of the project's, or those of the resources the labels of the
//! caller's roles - or what it owns - let it read.

use crate::message_queue_topology::caller_from_props;
use crate::PlatformError;
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_analytics_api::scope::{OperationKind, TelemetryReadScope, TelemetryServiceFilter};
use ou_db_ch::Statement;
use ou_db_pg::InteractionProps;
use ou_schema_ir::find_ch_table;
use sqlx::PgPool;
use std::sync::Arc;

/// The resources whose events of `table` the caller reads.
///
/// # Errors
///
/// When what its roles name cannot be read: nobody reads more for that.
pub(crate) async fn event_filter(
    pool: &PgPool,
    props: &InteractionProps,
    table: &str,
) -> Result<TelemetryServiceFilter, PlatformError> {
    let table = find_ch_table(table)
        .ok_or_else(|| PlatformError::Internal(format!("No table is named {table}.")))?;
    let scope = ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool.clone())))
        .scope_to_table(caller_from_props(props), table, OperationKind::Read)
        .await
        .map_err(|error| PlatformError::Internal(error.to_string()))?;
    Ok(TelemetryReadScope {
        readable_ids: scope.readable_resource_ids,
        blocked_ids: scope.blocked_resource_ids,
    }
    .to_service_filter(None, None))
}

/// Narrows a read to them (`TelemetryReadScopeUtil.appendServiceFilter`).
pub(crate) fn push_event_filter(stmt: &mut Statement, filter: &TelemetryServiceFilter) {
    for (comparison, ids) in [
        (" AND primaryEntityId IN ", &filter.service_ids),
        (" AND primaryEntityId NOT IN ", &filter.excluded_service_ids),
    ] {
        if let Some(ids) = ids.as_ref().filter(|ids| !ids.is_empty()) {
            stmt.push_sql(comparison);
            stmt.push_text_in_list(ids, false);
        }
    }
}
