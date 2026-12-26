//! What a caller may read of their project's telemetry, for a route that builds a
//! ClickHouse query of its own (`TelemetryReadAccess`): nothing after it narrows the query
//! to the caller, so the route asks here and hands the answer to its query.

use std::collections::{BTreeSet, HashSet};
use std::sync::Arc;

use async_trait::async_trait;
use ou_ai::insight_scan::restricted_service_ids;
use ou_analytics_api::read_scope::{
    LabelledTable, PgResourceScopeStore, ReadScopes, ResourceScopeStore,
};
use ou_analytics_api::scope::{
    authorize_and_scope_query, owned_through_for_table, CallerContext, OperationKind,
    TelemetryServiceFilter,
};
use ou_analytics_api::AnalyticsApiError;
use ou_db_pg::{DbError, InteractionProps, OwnerTableEntry, UserPermission};
use ou_schema_ir::find_ch_table;
use ou_wire::ExceptionCode;
use serde_json::Map;
use sqlx::PgPool;
use uuid::Uuid;

/// The services whose rows of the analytics table `table` the caller may read
/// (`TelemetryReadAccess.getServiceFilter`), of those `requested` when the request names
/// some: one they may not read is left out, never read for them. Refuses a caller who may
/// read none of the table, and answers an error when what they may read cannot be told. A run
/// of OneUptime's own that reads for an audience reads none an owner or a label sets apart from
/// one of its readers, nor what a company's people wrote to its AI tools.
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
    let mut scope =
        authorize_and_scope_query(&caller, table, OperationKind::Read, &mut Map::new(), &[])?;
    if let (Some(audience), Some(owned)) =
        (props.audience(), owned_through_for_table(table.table_name))
    {
        let mut left_out = audience.telemetry_blocked_ids();
        if let Some(pool) = pool.filter(|_| owned.llm_privacy) {
            left_out.extend(
                restricted_service_ids(pool, audience.project_id)
                    .await
                    .map_err(AnalyticsApiError::Internal)?,
            );
        }
        scope = scope.with_blocked_services(&left_out);
    }
    Ok(scope.to_service_filter(requested, None))
}

/// Of these services, the ones whose rows of the analytics table `table` the caller may read:
/// none for a caller who may read none of the table.
pub(crate) async fn readable_services(
    pool: &PgPool,
    props: &InteractionProps,
    table: &str,
    services: &[Uuid],
) -> Result<HashSet<Uuid>, DbError> {
    match service_filter_of(Some(pool), props, table, None).await {
        Ok(filter) => Ok(services
            .iter()
            .copied()
            .filter(|service| filter.allows(&service.to_string()))
            .collect()),
        Err(
            AnalyticsApiError::NotAuthorized(_)
            | AnalyticsApiError::Refused(
                ExceptionCode::NotAuthorizedException | ExceptionCode::PaymentRequiredException,
                _,
            ),
        ) => Ok(HashSet::new()),
        Err(error) => Err(DbError::Database(error.to_string())),
    }
}

/// The analytics caller `props` describe, its permission rows in the project included, held to
/// the plan of the project: a server with billing says it with every request, any other never.
fn caller_from_props(props: &InteractionProps) -> CallerContext {
    let mut caller = CallerContext {
        tenant_id: props.normalized_tenant_id(),
        api_key: props.api_key_id.clone(),
        is_multi_tenant_query: props.is_multi_tenant_request,
        user_id: props.user_id.clone(),
        is_root: props.is_root,
        is_master_admin: props.is_master_admin,
        can_write: !props.is_read_only_credential,
        is_billing_enabled: props.current_plan.is_some(),
        current_plan: props.current_plan,
        is_subscription_unpaid: props.is_subscription_unpaid,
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

    async fn blocked_ids(
        &self,
        _kind: &LabelledTable,
        _project_id: &str,
        _label_ids: &[String],
    ) -> Result<Vec<String>, String> {
        Err(NO_DATABASE.to_string())
    }

    async fn restricted_ai_services(&self, _project_id: &str) -> Result<Vec<String>, String> {
        Err(NO_DATABASE.to_string())
    }
}

#[cfg(test)]
mod tests {
    use ou_db_pg::{PermissionScope, PlanType, ReadAudience, UserTenantAccessPermission};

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

    /// Recorded sessions are read on the plans that open them, whatever the person may read. No
    /// plan holds the other telemetry, a server without billing, or OneUptime itself.
    #[tokio::test]
    async fn recorded_sessions_are_read_on_a_plan_that_opens_them() -> TestResult {
        let on = |plan: Option<PlanType>| InteractionProps {
            current_plan: plan,
            ..member(vec![UserPermission::allow("ProjectOwner")])
        };
        for (plan, reads_sessions) in [
            (Some(PlanType::Free), false),
            (Some(PlanType::Growth), true),
            (Some(PlanType::Enterprise), true),
            (None, true),
        ] {
            let asked = service_filter_of(None, &on(plan), "RumSessionV1", None).await;
            match asked {
                Ok(_) => assert!(reads_sessions, "{plan:?}"),
                Err(AnalyticsApiError::Refused(code, _)) => {
                    assert_eq!(code, ExceptionCode::PaymentRequiredException);
                    assert!(!reads_sessions, "{plan:?}");
                }
                Err(other) => return Err(other.into()),
            }
            for table in ["LogItemV3", "SpanItemV3", "ExceptionItemV3", "MetricItemV3"] {
                service_filter_of(None, &on(plan), table, None).await?;
            }
        }
        let root = InteractionProps {
            current_plan: Some(PlanType::Free),
            ..InteractionProps::root()
        };
        service_filter_of(None, &root, "RumSessionV1", None).await?;
        Ok(())
    }

    /// A run that reads for everyone who may see its subject reads every service's telemetry but
    /// what is set apart from one of them; OneUptime's read for nobody in particular reads all.
    #[tokio::test]
    async fn what_is_set_apart_from_a_reader_is_not_read_for_them() -> TestResult {
        let payroll = "5d8e8c1e-6c5f-4c39-8f43-0d3c7fb3bd13";
        let shop = "5d8e8c1e-6c5f-4c39-8f43-0d3c7fb3bd14";
        let audience = ReadAudience {
            telemetry_blocked_ids: vec![payroll.to_string()],
            ..ReadAudience::of_project("5d8e8c1e-6c5f-4c39-8f43-0d3c7fb3bd10".parse()?)
        };
        let props = audience.read_props();
        for table in ["LogItemV3", "SpanItemV3", "SecurityEventItemV1"] {
            let everything = service_filter_of(None, &props, table, None).await?;
            assert_eq!(everything.service_ids, None, "{table}");
            assert_eq!(
                everything.excluded_service_ids,
                Some(vec![payroll.to_string()]),
                "{table}"
            );
        }
        let asked = [payroll.to_string(), shop.to_string()];
        let asked = service_filter_of(None, &props, "LogItemV3", Some(&asked)).await?;
        assert_eq!(asked.service_ids, Some(vec![shop.to_string()]));
        // A table whose rows name no resource is read whole.
        assert_eq!(
            service_filter_of(None, &props, "ThreatIntelIndicatorItemV1", None).await?,
            TelemetryServiceFilter::default()
        );
        assert_eq!(
            service_filter_of(None, &InteractionProps::root(), "LogItemV3", None).await?,
            TelemetryServiceFilter::default()
        );
        Ok(())
    }
}
