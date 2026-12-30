//! Enterprise license check for widening a project's audit log settings
//! (Node's `ProjectService.assertAuditLogSettingsChangeIsLicensed` and
//! `widensAuditLogging`).
//!
//! `Project.enableAuditLogs`, `Project.storeSystemEventsInAuditLogs`, and
//! `Project.auditLogsRetentionInDays` are submitted together by the Audit Logs
//! Settings form. On self-hosted installations without an active `audit-logs`
//! license (Community Edition, or Enterprise Edition with a missing, expired,
//! invalid, unloaded, or non-covering license):
//! - Widening audit logging (turning on `enableAuditLogs` or
//!   `storeSystemEventsInAuditLogs`, or increasing `auditLogsRetentionInDays`
//!   above the stored value, or writing a non-finite retention value) is
//!   refused with `402 PaymentRequired`, even for a master admin.
//! - Switching off, lowering retention, or re-saving the values a project
//!   already has is allowed.
//! - Internal root writes and billing-enabled (Cloud) installations bypass
//!   this license check (Cloud enforces per-project Stripe plan gates).

use super::{AUDIT_LOG_MAX_RETENTION_DAYS, AUDIT_LOG_MIN_RETENTION_DAYS};
use ou_db_pg::enterprise_features::{
    CommunityEditionFeatures, EnterpriseFeatures, AUDIT_LOGS_FEATURE,
};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UpdateBy};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use std::collections::HashSet;

/// Default retention in days for a new project's audit logs
/// (`AUDIT_LOG_DEFAULT_RETENTION_IN_DAYS`).
const AUDIT_LOG_DEFAULT_RETENTION_DAYS: i64 = 7;

/// Stored audit log settings of a `Project` row
/// (`StoredProjectAuditLogSettings`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct StoredProjectAuditLogSettings {
    enable_audit_logs: Option<bool>,
    store_system_events_in_audit_logs: Option<bool>,
    audit_logs_retention_in_days: Option<i64>,
}

impl StoredProjectAuditLogSettings {
    /// Extracts stored audit log settings from a `Project` row.
    fn from_row(row: &PgRow) -> Self {
        Self {
            enable_audit_logs: row.get("enableAuditLogs").and_then(Value::as_bool),
            store_system_events_in_audit_logs: row
                .get("storeSystemEventsInAuditLogs")
                .and_then(Value::as_bool),
            audit_logs_retention_in_days: row
                .get("auditLogsRetentionInDays")
                .and_then(parse_finite_number)
                .map(|v| v.round() as i64),
        }
    }
}

/// Defaults a new project starts with (`DEFAULT_PROJECT_AUDIT_LOG_SETTINGS`).
const DEFAULT_PROJECT_AUDIT_LOG_SETTINGS: StoredProjectAuditLogSettings =
    StoredProjectAuditLogSettings {
        enable_audit_logs: Some(false),
        store_system_events_in_audit_logs: Some(false),
        audit_logs_retention_in_days: Some(AUDIT_LOG_DEFAULT_RETENTION_DAYS),
    };

/// Narrowest possible audit log settings (`NARROWEST_AUDIT_LOG_SETTINGS`): a
/// write that does not widen even these can never widen any stored project.
const NARROWEST_AUDIT_LOG_SETTINGS: StoredProjectAuditLogSettings = StoredProjectAuditLogSettings {
    enable_audit_logs: Some(false),
    store_system_events_in_audit_logs: Some(false),
    audit_logs_retention_in_days: Some(AUDIT_LOG_MIN_RETENTION_DAYS),
};

/// Parses a JSON number or numeric string into a finite `f64`, failing closed
/// (`None`) on non-numeric or non-finite values.
fn parse_finite_number(value: &Value) -> Option<f64> {
    match value {
        Value::Number(n) => n.as_f64().filter(|v| v.is_finite()),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed.parse::<f64>().ok().filter(|v| v.is_finite())
        }
        _ => None,
    }
}

/// Clamps a stored or written retention value to whole days in
/// `AUDIT_LOG_MIN_RETENTION_DAYS..=AUDIT_LOG_MAX_RETENTION_DAYS`
/// (`readAuditLogRetentionInDays`).
fn read_audit_log_retention_in_days(value: Option<&Value>) -> i64 {
    let Some(days) = value.and_then(parse_finite_number) else {
        return AUDIT_LOG_DEFAULT_RETENTION_DAYS;
    };
    (days.round() as i64).clamp(AUDIT_LOG_MIN_RETENTION_DAYS, AUDIT_LOG_MAX_RETENTION_DAYS)
}

/// Whether a written switch value turns the switch on (`isSwitchedOn`):
/// only missing, `null`, or `false` counts as off; anything else fails closed
/// as switching on.
fn is_switched_on(value: Option<&Value>) -> bool {
    matches!(value, Some(v) if !v.is_null() && *v != Value::Bool(false))
}

/// Whether writing `requested` over `current` widens audit logging
/// (`widensAuditLogging`).
fn widens_audit_logging(requested: &PgRow, current: StoredProjectAuditLogSettings) -> bool {
    if is_switched_on(requested.get("enableAuditLogs")) && current.enable_audit_logs != Some(true) {
        return true;
    }

    if is_switched_on(requested.get("storeSystemEventsInAuditLogs"))
        && current.store_system_events_in_audit_logs != Some(true)
    {
        return true;
    }

    let Some(requested_retention) = requested.get("auditLogsRetentionInDays") else {
        return false;
    };
    if requested_retention.is_null() {
        return false;
    }

    // Non-numeric / non-finite retention cannot be judged as narrowing: treat as widening.
    if parse_finite_number(requested_retention).is_none() {
        return true;
    }

    let current_val = current.audit_logs_retention_in_days.map(Value::from);
    read_audit_log_retention_in_days(Some(requested_retention))
        > read_audit_log_retention_in_days(current_val.as_ref())
}

/// Checks the `audit-logs` Enterprise license when creating a `Project`
/// (`ProjectService.onBeforeCreate` -> `assertAuditLogSettingsChangeIsLicensed`).
pub(crate) fn assert_audit_log_settings_change_is_licensed_on_create(
    requested: &PgRow,
    props: &InteractionProps,
    billing_enabled: bool,
    enterprise_features: Option<&dyn EnterpriseFeatures>,
) -> Result<(), DbError> {
    if billing_enabled || props.is_root {
        return Ok(());
    }
    if !widens_audit_logging(requested, DEFAULT_PROJECT_AUDIT_LOG_SETTINGS) {
        return Ok(());
    }
    let features: &dyn EnterpriseFeatures =
        enterprise_features.unwrap_or(&CommunityEditionFeatures);
    features
        .feature_availability(AUDIT_LOGS_FEATURE)
        .map_err(|unavailable| DbError::PaymentRequired(unavailable.message().to_string()))
}

/// Collects the normalized project IDs that `props` belongs to.
fn caller_project_ids(props: &InteractionProps) -> HashSet<String> {
    let mut ids = HashSet::new();
    if let Some(tid) = props.normalized_tenant_id() {
        ids.insert(tid.to_ascii_lowercase());
    }
    if let Some(global) = props.user_global_access_permission.as_ref() {
        for pid in &global.project_ids {
            let trimmed = pid.trim();
            if !trimmed.is_empty() {
                ids.insert(trimmed.to_ascii_lowercase());
            }
        }
    }
    ids
}

/// Checks the `audit-logs` Enterprise license when updating `Project` rows
/// (`ProjectService.onBeforeUpdate` -> `assertAuditLogSettingsChangeIsLicensed`).
///
/// Only loads stored settings when the write could widen them and the license
/// does not cover `audit-logs`. Limits the comparison to projects the caller
/// belongs to (or all matched projects for a master admin) so a refusal never
/// discloses another project's stored audit log settings before RBAC runs.
pub(crate) async fn assert_audit_log_settings_change_is_licensed_on_update(
    service: &PgService,
    table: &'static PgTableDescriptor,
    update_by: &mut UpdateBy,
    billing_enabled: bool,
    enterprise_features: Option<&dyn EnterpriseFeatures>,
) -> Result<(), DbError> {
    if billing_enabled || update_by.props.is_root {
        return Ok(());
    }
    if !widens_audit_logging(&update_by.data, NARROWEST_AUDIT_LOG_SETTINGS) {
        return Ok(());
    }
    let features: &dyn EnterpriseFeatures =
        enterprise_features.unwrap_or(&CommunityEditionFeatures);
    let Err(unavailable) = features.feature_availability(AUDIT_LOGS_FEATURE) else {
        return Ok(());
    };

    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("enableAuditLogs".to_string(), Value::Bool(true));
    select.insert(
        "storeSystemEventsInAuditLogs".to_string(),
        Value::Bool(true),
    );
    select.insert("auditLogsRetentionInDays".to_string(), Value::Bool(true));

    let matched = service
        .find_rows_and_hold_update_to_them(table, update_by, &select)
        .await?;

    let is_master_admin = update_by.props.is_master_admin;
    let allowed_ids = if is_master_admin {
        HashSet::new()
    } else {
        caller_project_ids(&update_by.props)
    };

    let widens = matched.iter().any(|row| {
        let in_scope = is_master_admin
            || row
                .get("_id")
                .and_then(Value::as_str)
                .is_some_and(|id| allowed_ids.contains(&id.trim().to_ascii_lowercase()));
        in_scope
            && widens_audit_logging(
                &update_by.data,
                StoredProjectAuditLogSettings::from_row(row),
            )
    });

    if widens {
        return Err(DbError::PaymentRequired(unavailable.message().to_string()));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hooks::{ProjectBillingConfig, ProjectHooks};
    use ou_db_pg::enterprise_features::{
        FeatureUnavailable, COMMUNITY_EDITION_MESSAGE, LICENSE_REQUIRED_MESSAGE,
    };
    use ou_db_pg::metadata::find_table;
    use ou_db_pg::{
        CreateBy, HookContext, InMemoryPgExecutor, ModelHooks, PgServiceConfig,
        UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
    };
    use serde_json::json;
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[derive(Debug)]
    struct StubFeatures {
        availability: Result<(), FeatureUnavailable>,
    }

    impl EnterpriseFeatures for StubFeatures {
        fn is_feature_active(&self, _feature: &str) -> bool {
            self.availability.is_ok()
        }

        fn feature_availability(&self, _feature: &str) -> Result<(), FeatureUnavailable> {
            self.availability
        }

        fn is_enterprise_edition(&self) -> bool {
            !matches!(self.availability, Err(FeatureUnavailable::CommunityEdition))
        }
    }

    fn obj(value: Value) -> PgRow {
        value.as_object().cloned().unwrap_or_default()
    }

    const PROJECT_A: &str = "11111111-1111-4111-8111-111111111111";
    const PROJECT_B: &str = "44444444-4444-4444-8444-444444444444";
    const USER_ID: &str = "22222222-2222-4222-8222-222222222222";

    const NARROW: StoredProjectAuditLogSettings = StoredProjectAuditLogSettings {
        enable_audit_logs: Some(false),
        store_system_events_in_audit_logs: Some(false),
        audit_logs_retention_in_days: Some(30),
    };

    const WIDE: StoredProjectAuditLogSettings = StoredProjectAuditLogSettings {
        enable_audit_logs: Some(true),
        store_system_events_in_audit_logs: Some(true),
        audit_logs_retention_in_days: Some(90),
    };

    fn owner_props(project_id: &str) -> InteractionProps {
        let mut props = InteractionProps::for_user(USER_ID, Some(project_id));
        props.user_tenant_access_permission.insert(
            project_id.to_ascii_lowercase(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    }

    fn master_admin_props() -> InteractionProps {
        let mut props = InteractionProps::for_user(USER_ID, None::<&str>);
        props.is_master_admin = true;
        props
    }

    async fn service_with_projects(
        rows: Vec<Value>,
    ) -> Result<(PgService, &'static PgTableDescriptor), Box<dyn std::error::Error>> {
        let exec = Arc::new(InMemoryPgExecutor::new());
        let service = PgService::new(exec, PgServiceConfig::default());
        let table = find_table("Project").ok_or("Project table missing")?;
        for row in rows {
            let mut create = CreateBy::new(obj(row), InteractionProps::root());
            create.props.ignore_hooks = true;
            service.create_with(table, create).await?;
        }
        Ok((service, table))
    }

    #[test]
    fn widens_audit_logging_distinguishes_widening_narrowing_and_unchanged() {
        assert!(widens_audit_logging(
            &obj(json!({ "enableAuditLogs": true })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "enableAuditLogs": true })),
            WIDE
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "enableAuditLogs": false })),
            WIDE
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "enableAuditLogs": false })),
            NARROW
        ));

        assert!(widens_audit_logging(
            &obj(json!({ "storeSystemEventsInAuditLogs": true })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "storeSystemEventsInAuditLogs": true })),
            WIDE
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "storeSystemEventsInAuditLogs": false })),
            WIDE
        ));

        assert!(widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 31 })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 30 })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 7 })),
            NARROW
        ));
        assert!(widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 180 })),
            WIDE
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 90 })),
            WIDE
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 7 })),
            WIDE
        ));
        assert!(widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": "90" })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": "30" })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": null })),
            NARROW
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "name": "Renamed" })),
            NARROW
        ));

        // Fail closed on odd switch values and non-numeric retention.
        for odd in [json!("true"), json!(1), json!("yes"), json!({})] {
            assert!(widens_audit_logging(
                &obj(json!({ "enableAuditLogs": odd })),
                NARROW
            ));
            assert!(widens_audit_logging(
                &obj(json!({ "storeSystemEventsInAuditLogs": odd })),
                NARROW
            ));
        }
        for bad_retention in [json!("forever"), json!({}), json!("")] {
            assert!(widens_audit_logging(
                &obj(json!({ "auditLogsRetentionInDays": bad_retention })),
                WIDE
            ));
        }

        // Empty stored settings compare against the column defaults (false, false, 7).
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 7 })),
            StoredProjectAuditLogSettings::default()
        ));
        assert!(widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 8 })),
            StoredProjectAuditLogSettings::default()
        ));
        // Out-of-bounds stored values are compared as clamped (7..=180).
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 7 })),
            StoredProjectAuditLogSettings {
                audit_logs_retention_in_days: Some(-3),
                ..Default::default()
            }
        ));
        assert!(!widens_audit_logging(
            &obj(json!({ "auditLogsRetentionInDays": 180 })),
            StoredProjectAuditLogSettings {
                audit_logs_retention_in_days: Some(500),
                ..Default::default()
            }
        ));
    }

    #[tokio::test]
    async fn turning_off_narrowing_or_resaving_audit_logs_works_without_license_while_widening_refuses(
    ) -> TestResult {
        let (service, table) = service_with_projects(vec![
            json!({
                "_id": PROJECT_A,
                "name": "Wide",
                "slug": "wide",
                "enableAuditLogs": true,
                "storeSystemEventsInAuditLogs": true,
                "auditLogsRetentionInDays": 90
            }),
            json!({
                "_id": PROJECT_B,
                "name": "Narrow",
                "slug": "narrow",
                "enableAuditLogs": false,
                "storeSystemEventsInAuditLogs": false,
                "auditLogsRetentionInDays": 30
            }),
        ])
        .await?;
        let ctx = HookContext {
            service: &service,
            table,
        };

        let community = ProjectHooks::default()
            .with_enterprise_features(Some(Arc::new(CommunityEditionFeatures)));
        let lapsed =
            ProjectHooks::default().with_enterprise_features(Some(Arc::new(StubFeatures {
                availability: Err(FeatureUnavailable::LicenseRequired),
            })));
        let licensed =
            ProjectHooks::default().with_enterprise_features(Some(Arc::new(StubFeatures {
                availability: Ok(()),
            })));

        // Turning off audit logs while submitting the whole settings form (retention still 90)
        // must succeed on Community Edition and on Enterprise with a lapsed license.
        for hooks in [&community, &lapsed] {
            for form in [
                json!({
                    "enableAuditLogs": false,
                    "storeSystemEventsInAuditLogs": false,
                    "auditLogsRetentionInDays": 90
                }),
                json!({
                    "enableAuditLogs": true,
                    "storeSystemEventsInAuditLogs": false,
                    "auditLogsRetentionInDays": 30
                }),
                json!({
                    "enableAuditLogs": true,
                    "storeSystemEventsInAuditLogs": true,
                    "auditLogsRetentionInDays": 90
                }),
            ] {
                let upd = UpdateBy::new(
                    obj(json!({ "_id": PROJECT_A })),
                    obj(form),
                    owner_props(PROJECT_A),
                );
                hooks.on_before_update(ctx, upd).await?;
            }
        }

        // Widening a narrow project (or extending wide retention 90 -> 180) refuses with 402.
        let community_err = community
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({ "enableAuditLogs": true })),
                    owner_props(PROJECT_B),
                ),
            )
            .await
            .err();
        assert_eq!(
            community_err,
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );

        let master_admin_err = community
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({ "auditLogsRetentionInDays": 90 })),
                    master_admin_props(),
                ),
            )
            .await
            .err();
        assert_eq!(
            master_admin_err,
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );

        let lapsed_err = lapsed
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_A })),
                    obj(json!({ "auditLogsRetentionInDays": 180 })),
                    owner_props(PROJECT_A),
                ),
            )
            .await
            .err();
        assert_eq!(
            lapsed_err,
            Some(DbError::PaymentRequired(
                LICENSE_REQUIRED_MESSAGE.to_string()
            ))
        );

        // Licensed Enterprise allows widening.
        licensed
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({
                        "enableAuditLogs": true,
                        "storeSystemEventsInAuditLogs": true,
                        "auditLogsRetentionInDays": 180
                    })),
                    owner_props(PROJECT_B),
                ),
            )
            .await?;

        // Root and Cloud billing bypass the offline license check.
        community
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({ "enableAuditLogs": true })),
                    InteractionProps::root(),
                ),
            )
            .await?;
        let cloud = ProjectHooks::with_billing_config(ProjectBillingConfig {
            billing_enabled: true,
            ..ProjectBillingConfig::default()
        })
        .with_enterprise_features(Some(Arc::new(CommunityEditionFeatures)));
        cloud
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({ "enableAuditLogs": true, "auditLogsRetentionInDays": 180 })),
                    owner_props(PROJECT_B),
                ),
            )
            .await?;

        // Cross-project privacy: a caller belonging only to PROJECT_A cannot probe PROJECT_B's
        // stored settings through a 402 refusal (RBAC refuses the write after on_before_update).
        community
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({ "enableAuditLogs": true })),
                    owner_props(PROJECT_A),
                ),
            )
            .await?;

        // A multi-tenant master-admin caller belonging to PROJECT_B via
        // user_global_access_permission IS checked (while one belonging only to PROJECT_A is not).
        let mut member_of_b = master_admin_props();
        member_of_b.is_multi_tenant_request = true;
        member_of_b.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: vec![PROJECT_B.to_string()],
            global_permissions: Vec::new(),
        });
        assert!(caller_project_ids(&member_of_b).contains(&PROJECT_B.to_ascii_lowercase()));
        let member_err = community
            .on_before_update(
                ctx,
                UpdateBy::new(
                    obj(json!({ "_id": PROJECT_B })),
                    obj(json!({ "enableAuditLogs": true })),
                    member_of_b,
                ),
            )
            .await
            .err();
        assert_eq!(
            member_err,
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );

        // Create: defaults (false, false, 7) are allowed; widening is refused before user lookup.
        let mut create_default = CreateBy::new(
            obj(json!({
                "name": "Default",
                "enableAuditLogs": false,
                "storeSystemEventsInAuditLogs": false,
                "auditLogsRetentionInDays": 7
            })),
            owner_props(PROJECT_A),
        );
        create_default.props.user_id = Some(USER_ID.to_string());
        assert!(assert_audit_log_settings_change_is_licensed_on_create(
            &create_default.data,
            &create_default.props,
            false,
            Some(&CommunityEditionFeatures),
        )
        .is_ok());

        let create_wide = CreateBy::new(
            obj(json!({
                "name": "WideNew",
                "auditLogsRetentionInDays": 30
            })),
            owner_props(PROJECT_A),
        );
        assert_eq!(
            community.on_before_create(ctx, create_wide).await.err(),
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );

        Ok(())
    }
}
