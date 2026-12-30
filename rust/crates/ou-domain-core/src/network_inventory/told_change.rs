//! A change a handler makes with SQL of its own, round the database's hooks, and tells the audit
//! log itself, as Node's `AuditLogService.recordUpdate` is told.

use super::rbac::pg_service_for;
use crate::state::CoreDomainState;
use crate::DomainError;
use ou_db_pg::metadata::find_table;
use ou_db_pg::InteractionProps;
use std::future::Future;
use uuid::Uuid;

/// Runs `write`, which changes `columns` of the record `record_id` of `table_name`, and tells the
/// project's audit log that `props` did: the columns are read before the write and again after it,
/// and told although only OneUptime writes them. A refused write is told to nobody.
pub(super) async fn told_to_audit_log<T>(
    state: &CoreDomainState,
    props: &InteractionProps,
    (table_name, record_id, project_id): (&str, &str, &str),
    columns: &'static [&'static str],
    write: impl Future<Output = Result<T, DomainError>>,
) -> Result<T, DomainError> {
    let ids = (Uuid::parse_str(record_id), Uuid::parse_str(project_id));
    let (Some(pool), Some(table), (Ok(record), Ok(project))) =
        (state.store.pg_pool(), find_table(table_name), ids)
    else {
        return write.await;
    };
    let service = pg_service_for(state, pool);
    let before = service.row_for_audit_log(table, record, columns).await;
    let written = write.await?;
    service
        .record_change_since(table, (record, project), before, columns, props)
        .await;
    Ok(written)
}
