//! What a caller may read of their project's telemetry, for a route that builds a
//! ClickHouse query of its own (`TelemetryReadAccess`): nothing after it narrows the query
//! to the caller, so the route asks here and hands the answer to its query.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use ou_analytics_api::read_scope::{
    AiConnection, LabelledTable, PgResourceScopeStore, ReadScopes, ResourceScopeStore,
};
use ou_analytics_api::scope::{
    authorize_and_scope_query, CallerContext, OperationKind, TelemetryServiceFilter,
};
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::{InteractionProps, OwnerTableEntry, UserPermission};
use ou_schema_ir::find_ch_table;
use serde_json::Map;
use sqlx::PgPool;

/// The services whose rows of the analytics table `table` the caller may read
/// (`TelemetryReadAccess.getServiceFilter`), of those `requested` when the request names
/// some: one they may not read is left out, never read for them. Refuses a caller who may
/// read none of the table, and answers an error when what they may read cannot be told.
pub(crate) async fn service_filter_of(
    pool: Option<&PgPool>,
    props: &InteractionProps,
    table: &str,
    requested: Option<&[String]>,
) -> Result<TelemetryServiceFilter, AnalyticsApiError> {
    let table = find_ch_table(table)
        .ok_or_else(|| AnalyticsApiError::Internal(format!("Unknown analytics table: {table}")))?;
    let store: Arc<dyn ResourceScopeStore> = match pool {
        Some(pool) => Arc::new(PgResourceScopeStore::new(pool.clone())),
        None => Arc::new(NoResources),
    };
    let caller = ReadScopes::new(store)
        .scope_to_table(caller_from_props(props), table, OperationKind::Read)
        .await?;
    let scope =
        authorize_and_scope_query(&caller, table, OperationKind::Read, &mut Map::new(), &[])?;
    Ok(scope.to_service_filter(requested, None))
}

/// The analytics caller `props` describe, its permission rows in the project included.
fn caller_from_props(props: &InteractionProps) -> CallerContext {
    let mut caller = CallerContext {
        tenant_id: props.normalized_tenant_id(),
        api_key: props.api_key_id.clone(),
        is_multi_tenant_query: props.is_multi_tenant_request,
        user_id: props.user_id.clone(),
        is_root: props.is_root,
        is_master_admin: props.is_master_admin,
        can_write: !props.is_read_only_credential,
        ..CallerContext::default()
    };
    let Some(tenant) = caller.tenant_id.clone() else {
        return caller;
    };
    if let Some(access) = props.tenant_access(&tenant) {
        (caller.permissions, caller.blocked_permissions) = held_table_wide(&access.permissions);
        caller
            .permission_rows
            .insert(tenant, access.permissions.clone());
    }
    caller
}

/// The permissions `rows` grant, and those they block for every label.
fn held_table_wide(rows: &[UserPermission]) -> (BTreeSet<String>, BTreeSet<String>) {
    let mut granted = BTreeSet::new();
    let mut blocked = BTreeSet::new();
    for row in rows.iter().filter(|row| !row.permission.is_empty()) {
        if !row.is_block_permission {
            granted.insert(row.permission.clone());
        } else if row.label_ids.is_empty() {
            blocked.insert(row.permission.clone());
        }
    }
    (granted, blocked)
}

/// A state without a database, as tests make: whoever reads only some services is refused,
/// since which ones cannot be told.
struct NoResources;

const NO_DATABASE: &str = "Which services this caller may read cannot be told without a database.";

#[async_trait]
impl ResourceScopeStore for NoResources {
    async fn owned_ids(
        &self,
        _owner: &OwnerTableEntry,
        _project_id: &str,
        _user_id: Option<&str>,
        _team_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err(NO_DATABASE.to_string())
    }

    async fn labelled_ids(
        &self,
        _kind: &LabelledTable,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err(NO_DATABASE.to_string())
    }

    async fn ai_connections(&self, _project_id: &str) -> Result<Vec<AiConnection>, String> {
        Err(NO_DATABASE.to_string())
    }
}

#[cfg(test)]
mod tests {
    use ou_db_pg::{PermissionScope, UserTenantAccessPermission};

    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    fn member(permissions: Vec<UserPermission>) -> InteractionProps {
        let project = "5d8e8c1e-6c5f-4c39-8f43-0d3c7fb3bd10";
        let mut props =
            InteractionProps::for_user("5d8e8c1e-6c5f-4c39-8f43-0d3c7fb3bd11", Some(project));
        props.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    /// A caller who reads every service reads without a filter, one who may not read the
    /// table is refused, and one whose services cannot be told is refused too.
    #[tokio::test]
    async fn what_cannot_be_told_is_not_read() -> TestResult {
        let owner = member(vec![UserPermission::allow("ProjectOwner")]);
        assert_eq!(
            service_filter_of(None, &owner, "MetricItemV3", None).await?,
            TelemetryServiceFilter::default()
        );
        for may_not in [
            member(vec![UserPermission::allow("StatusPageAdmin")]),
            member(vec![
                UserPermission::allow("TelemetryViewer"),
                UserPermission::block("TelemetryViewer"),
            ]),
            member(Vec::new()),
        ] {
            assert!(matches!(
                service_filter_of(None, &may_not, "MetricItemV3", None).await,
                Err(AnalyticsApiError::NotAuthorized(_))
            ));
        }
        let some_services = member(vec![UserPermission::allow("ReadTelemetryServiceMetrics")
            .with_scope(PermissionScope::Labels)
            .with_labels(["5d8e8c1e-6c5f-4c39-8f43-0d3c7fb3bd12"])]);
        assert!(
            service_filter_of(None, &some_services, "MetricItemV3", None)
                .await
                .is_err()
        );
        assert!(service_filter_of(None, &owner, "NoSuchTable", None)
            .await
            .is_err());
        Ok(())
    }
}
