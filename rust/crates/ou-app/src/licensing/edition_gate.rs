//! Live Enterprise Edition & license write gate (`EditionWriteGate`) wired into
//! `ou-db-pg`'s [`RbacEngine`](ou_db_pg::RbacEngine) by `ou-app`.
//!
//! Mirrors Node's `EditionPermission.ts` + `EnterpriseEdition.ts`:
//! - On Community Edition: refuses Enterprise-gated tables and Enterprise-gated
//!   columns with `402 PaymentRequired` using [`COMMUNITY_EDITION_MESSAGE`].
//! - On Enterprise Edition: reads the shared [`EnterpriseLicensing::cached_snapshot`]
//!   synchronously and fails closed with `402 PaymentRequired` using
//!   [`LICENSE_REQUIRED_MESSAGE`] whenever the license is missing, expired,
//!   invalid, not yet loaded, or does not cover the requested feature.
//! - Clearing an Enterprise-gated column (writing `null`, `false`, `""`, `0`, or
//!   an empty retention object) is always allowed so an installation whose
//!   license lapsed can still remove configuration.

use std::sync::{Arc, OnceLock};

use chrono::Utc;
use ou_db_pg::{DbError, EditionWriteGate};
use serde_json::{Map, Value};

use crate::licensing::{
    EnterpriseLicenseFeatures, EnterpriseLicenseSnapshot, EnterpriseLicenseStatus,
    EnterpriseLicensing,
};

/// Node's Community Edition refusal message (`EnterpriseEdition.ts`), and
/// its lapsed or unlicensed Enterprise refusal message, as every Enterprise
/// refusal says them.
pub use ou_db_pg::enterprise_features::{COMMUNITY_EDITION_MESSAGE, LICENSE_REQUIRED_MESSAGE};

/// Whether the license `snapshot` lets `feature` be used (the license half of
/// Node's `EnterpriseEdition.isFeatureAvailable`): failing closed, so a
/// license not loaded yet, missing, expired, invalid, past its grace period
/// or leaving the feature out does not.
pub fn license_entitles(snapshot: Option<&EnterpriseLicenseSnapshot>, feature: &str) -> bool {
    let Some(snapshot) = snapshot else {
        return false;
    };
    if !snapshot.is_usable()
        || (snapshot.status == EnterpriseLicenseStatus::Grace
            && snapshot.grace_ends_at.is_some_and(|end| Utc::now() >= end))
    {
        return false;
    }
    match &snapshot.features {
        EnterpriseLicenseFeatures::All => true,
        EnterpriseLicenseFeatures::Listed(list) => {
            feature != "*" && list.iter().any(|f| f == "*" || f == feature)
        }
    }
}

/// Tables whose telemetry retention columns are Enterprise-gated
/// (`TELEMETRY_RETENTION_RESOURCE_TABLE_NAMES` in `EnterpriseEdition.ts`).
const TELEMETRY_RETENTION_RESOURCE_TABLES: &[&str] = &[
    "Service",
    "Host",
    "DockerHost",
    "PodmanHost",
    "DockerSwarmCluster",
    "KubernetesCluster",
    "ProxmoxCluster",
    "OpenStackCloud",
    "CephCluster",
    "StorageArray",
    "VMwareVCenter",
    "XcpNgPool",
    "IoTFleet",
    "CloudResource",
    "ServerlessFunction",
    "DatabaseServer",
    "RumApplication",
];

/// Late-bound holder for the server's shared [`EnterpriseLicensing`] provider,
/// populated once `EnterpriseModule` initializes during boot (same pattern as
/// `AccessChangeRelay` and `PermissionRefreshRelay`).
#[derive(Debug, Clone, Default)]
pub struct LicensingRelay {
    inner: Arc<OnceLock<Arc<dyn EnterpriseLicensing>>>,
}

impl LicensingRelay {
    /// Creates an empty relay awaiting Enterprise boot wiring.
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs the shared [`EnterpriseLicensing`] provider (first call wins).
    pub fn set(&self, licensing: Arc<dyn EnterpriseLicensing>) {
        let _ = self.inner.set(licensing);
    }

    /// Returns the installed [`EnterpriseLicensing`] provider, if any.
    pub fn get(&self) -> Option<&Arc<dyn EnterpriseLicensing>> {
        self.inner.get()
    }
}

/// Maps an Enterprise-gated table (`@TableEditionAccessControl`) to its
/// canonical feature name (`EnterpriseEdition.getModelFeature`).
/// Returns `"*"` for any unlisted enterprise table (fail closed).
pub(super) fn feature_for_enterprise_table(table_name: &str) -> &'static str {
    match table_name {
        "ProjectSCIM" | "StatusPageSCIM" => "scim",
        "TeamComplianceSetting" => "team-compliance",
        "CustomRole" | "CustomRolePermission" | "TeamCustomRole" | "ApiKeyCustomRole" => {
            "custom-roles"
        }
        "AuditLogExport" => "audit-logs",
        "BackupSetting" | "BackupRun" => "backups",
        "CustomNotificationChannel" => "custom-notification-channels",
        _ => "*",
    }
}

/// Maps `(table_name, column_name)` to its Enterprise feature when the column
/// is Enterprise-gated (`EnterpriseEdition.getEnterpriseColumnsForTableName`).
pub(super) fn feature_for_enterprise_column(
    table_name: &str,
    column_name: &str,
) -> Option<&'static str> {
    match (table_name, column_name) {
        ("Project", "telemetryRetentionConfig") => Some("telemetry-retention"),
        // `Project`'s `enableAuditLogs`, `storeSystemEventsInAuditLogs`, and
        // `auditLogsRetentionInDays` are gated on widening in `ProjectHooks`
        // (`ProjectService.assertAuditLogSettingsChangeIsLicensed`), so turning
        // them off, lowering retention, or re-saving unchanged values from the
        // Audit Logs Settings form stays allowed without a license.
        (table, "retainTelemetryDataForDays" | "telemetryRetentionConfig")
            if TELEMETRY_RETENTION_RESOURCE_TABLES.contains(&table) =>
        {
            Some("telemetry-retention")
        }
        ("StatusPage" | "Dashboard" | "Form", "ipWhitelist") => Some("ip-allowlists"),
        ("StatusPage", "hidePoweredByOneUptimeBranding") => Some("status-page-branding"),
        (
            "StatusPage",
            "privateUserSessionLengthInHours"
            | "limitSubscribersToPrivateUsers"
            | "allowedSubscriberEmailDomains",
        ) => Some("status-page-access-controls"),
        ("UserNotificationRule", "customNotificationChannelId")
        | ("UserNotificationSetting", "alertByCustomChannel") => {
            Some("custom-notification-channels")
        }
        (
            "GlobalConfig",
            "sessionLengthInMinutes"
            | "sessionIdleTimeoutInMinutes"
            | "useSeparateSsoSessionLengths"
            | "ssoSessionLengthInMinutes"
            | "ssoSessionIdleTimeoutInMinutes",
        ) => Some("session-length"),
        _ => None,
    }
}

/// Returns `true` when a retention override value contains any positive number
/// (`EditionPermissions.isEnterpriseColumnValueSet`).
fn has_positive_retention_value(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) => false,
        Value::Number(n) => n.as_f64().is_some_and(|v| v.is_finite() && v > 0.0),
        Value::String(s) => s
            .trim()
            .parse::<f64>()
            .ok()
            .is_some_and(|v| v.is_finite() && v > 0.0),
        Value::Array(items) => items.iter().any(has_positive_retention_value),
        Value::Object(map) => map.values().any(has_positive_retention_value),
    }
}

/// Returns `true` when writing `value` to an Enterprise-gated column enables or
/// configures the feature rather than clearing it back to its default.
fn is_setting_enterprise_column(feature: &str, value: &Value) -> bool {
    if feature == "telemetry-retention" {
        return has_positive_retention_value(value);
    }
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::String(s) => !s.trim().is_empty(),
        Value::Number(n) => n.as_f64().is_some_and(|v| v != 0.0),
        Value::Array(arr) => !arr.is_empty(),
        Value::Object(map) => {
            if let Some(inner) = map.get("value") {
                is_setting_enterprise_column(feature, inner)
            } else {
                !map.is_empty()
            }
        }
    }
}

/// Server-level [`EditionWriteGate`] enforcing Community vs Enterprise license
/// availability on CRUD writes.
#[derive(Debug, Clone)]
pub struct AppEditionWriteGate {
    is_enterprise: bool,
    billing_enabled: bool,
    licensing: LicensingRelay,
}

impl AppEditionWriteGate {
    /// Builds the gate for a Community (`is_enterprise == false`) or Enterprise
    /// (`is_enterprise == true`) server. When `billing_enabled` is `true`
    /// (`IS_BILLING_ENABLED=true`, OneUptime Cloud), per-project Stripe plans
    /// govern Enterprise entitlements instead of offline self-hosted Ed25519
    /// license tokens.
    pub fn new(is_enterprise: bool, billing_enabled: bool, licensing: LicensingRelay) -> Self {
        Self {
            is_enterprise,
            billing_enabled,
            licensing,
        }
    }

    fn assert_feature_available(&self, feature: &str) -> Result<(), DbError> {
        if !self.is_enterprise {
            return Err(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string(),
            ));
        }
        if self.billing_enabled {
            return Ok(());
        }
        let snapshot = self
            .licensing
            .get()
            .and_then(|provider| provider.cached_snapshot());
        if !license_entitles(snapshot.as_ref(), feature) {
            return Err(DbError::PaymentRequired(
                LICENSE_REQUIRED_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }
}

impl EditionWriteGate for AppEditionWriteGate {
    fn check_table_write(&self, table_name: &str) -> Result<(), DbError> {
        let feature = feature_for_enterprise_table(table_name);
        self.assert_feature_available(feature)
    }

    fn check_column_writes(
        &self,
        table_name: &str,
        data: &Map<String, Value>,
    ) -> Result<(), DbError> {
        for (column, value) in data {
            if let Some(feature) = feature_for_enterprise_column(table_name, column) {
                if is_setting_enterprise_column(feature, value) {
                    self.assert_feature_available(feature)?;
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::licensing::{EnterpriseLicenseVerification, SeatUsage};
    use async_trait::async_trait;
    use serde_json::json;

    #[derive(Debug)]
    struct StaticLicensing(Option<EnterpriseLicenseSnapshot>);

    #[async_trait]
    impl EnterpriseLicensing for StaticLicensing {
        async fn snapshot(&self) -> Result<EnterpriseLicenseSnapshot, DbError> {
            Ok(self
                .0
                .clone()
                .unwrap_or_else(|| EnterpriseLicenseSnapshot::missing(None)))
        }
        fn cached_snapshot(&self) -> Option<EnterpriseLicenseSnapshot> {
            self.0.clone()
        }
        async fn seat_usage(&self) -> Result<Option<SeatUsage>, DbError> {
            Ok(None)
        }
        async fn assert_seat_available_for_new_user(&self) -> Result<(), DbError> {
            Ok(())
        }
    }

    fn snapshot(
        status: EnterpriseLicenseStatus,
        features: EnterpriseLicenseFeatures,
    ) -> EnterpriseLicenseSnapshot {
        EnterpriseLicenseSnapshot {
            status,
            verification: EnterpriseLicenseVerification::Verified,
            grace_reason: None,
            company_name: None,
            expires_at: None,
            grace_ends_at: None,
            user_limit: None,
            is_evaluation: false,
            features,
            environment: None,
            token_source: None,
            message: None,
            marketplace: None,
        }
    }

    #[test]
    fn community_edition_refuses_with_community_message() {
        let gate = AppEditionWriteGate::new(false, false, LicensingRelay::new());
        let err = gate.check_table_write("ProjectSCIM").err();
        assert_eq!(
            err,
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );
        let hide_branding: Map<String, Value> = json!({"hidePoweredByOneUptimeBranding": true})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            gate.check_column_writes("StatusPage", &hide_branding).err(),
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );
        let show_branding: Map<String, Value> = json!({"hidePoweredByOneUptimeBranding": false})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(gate
            .check_column_writes("StatusPage", &show_branding)
            .is_ok());

        // Project audit log settings are gated on widening in `ProjectHooks`
        // so narrowing or re-saving unchanged retention is not refused here.
        let narrow_audit: Map<String, Value> = json!({
            "enableAuditLogs": false,
            "storeSystemEventsInAuditLogs": false,
            "auditLogsRetentionInDays": 90
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert!(gate.check_column_writes("Project", &narrow_audit).is_ok());

        // Community Edition refuses even if billing_enabled is true.
        let community_billing = AppEditionWriteGate::new(false, true, LicensingRelay::new());
        assert_eq!(
            community_billing.check_table_write("ProjectSCIM").err(),
            Some(DbError::PaymentRequired(
                COMMUNITY_EDITION_MESSAGE.to_string()
            ))
        );
    }

    #[test]
    fn enterprise_billing_enabled_allows_writes_without_offline_license() {
        // Unloaded license snapshot on OneUptime Cloud (IS_BILLING_ENABLED=true).
        let cloud_gate = AppEditionWriteGate::new(true, true, LicensingRelay::new());
        assert!(cloud_gate.check_table_write("ProjectSCIM").is_ok());
        assert!(cloud_gate.check_table_write("AuditLogExport").is_ok());
        let hide_branding: Map<String, Value> = json!({"hidePoweredByOneUptimeBranding": true})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(cloud_gate
            .check_column_writes("StatusPage", &hide_branding)
            .is_ok());

        // Even with an Expired offline snapshot, Cloud billing mode allows Enterprise writes.
        let expired_relay = LicensingRelay::new();
        expired_relay.set(Arc::new(StaticLicensing(Some(snapshot(
            EnterpriseLicenseStatus::Expired,
            EnterpriseLicenseFeatures::All,
        )))));
        let cloud_expired = AppEditionWriteGate::new(true, true, expired_relay);
        assert!(cloud_expired.check_table_write("ProjectSCIM").is_ok());
    }

    #[test]
    fn enterprise_lapsed_or_unloaded_refuses_with_license_message() {
        let relay = LicensingRelay::new();
        let gate = AppEditionWriteGate::new(true, false, relay.clone());
        // Unloaded snapshot fails closed with license message.
        assert_eq!(
            gate.check_table_write("ProjectSCIM").err(),
            Some(DbError::PaymentRequired(
                LICENSE_REQUIRED_MESSAGE.to_string()
            ))
        );

        let expired_relay = LicensingRelay::new();
        expired_relay.set(Arc::new(StaticLicensing(Some(snapshot(
            EnterpriseLicenseStatus::Expired,
            EnterpriseLicenseFeatures::All,
        )))));
        let expired_gate = AppEditionWriteGate::new(true, false, expired_relay);
        assert_eq!(
            expired_gate.check_table_write("ProjectSCIM").err(),
            Some(DbError::PaymentRequired(
                LICENSE_REQUIRED_MESSAGE.to_string()
            ))
        );
    }

    #[test]
    fn enterprise_active_and_grace_allow_covered_features_and_clearing_columns() {
        let relay = LicensingRelay::new();
        relay.set(Arc::new(StaticLicensing(Some(snapshot(
            EnterpriseLicenseStatus::Grace,
            EnterpriseLicenseFeatures::All,
        )))));
        let gate = AppEditionWriteGate::new(true, false, relay);
        assert!(gate.check_table_write("ProjectSCIM").is_ok());

        let expired_relay = LicensingRelay::new();
        expired_relay.set(Arc::new(StaticLicensing(Some(snapshot(
            EnterpriseLicenseStatus::Expired,
            EnterpriseLicenseFeatures::All,
        )))));
        let expired_gate = AppEditionWriteGate::new(true, false, expired_relay);
        // Setting an enterprise column fails with 402; clearing it succeeds.
        let setting: Map<String, Value> = json!({"hidePoweredByOneUptimeBranding": true})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            expired_gate
                .check_column_writes("StatusPage", &setting)
                .err(),
            Some(DbError::PaymentRequired(
                LICENSE_REQUIRED_MESSAGE.to_string()
            ))
        );
        let clearing: Map<String, Value> = json!({"hidePoweredByOneUptimeBranding": false})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(expired_gate
            .check_column_writes("StatusPage", &clearing)
            .is_ok());

        // A cached Grace snapshot whose grace_ends_at has already passed fails closed.
        let mut lapsed_grace = snapshot(
            EnterpriseLicenseStatus::Grace,
            EnterpriseLicenseFeatures::All,
        );
        lapsed_grace.grace_ends_at = Some(Utc::now() - chrono::Duration::seconds(5));
        let lapsed_grace_relay = LicensingRelay::new();
        lapsed_grace_relay.set(Arc::new(StaticLicensing(Some(lapsed_grace))));
        let lapsed_grace_gate = AppEditionWriteGate::new(true, false, lapsed_grace_relay);
        assert_eq!(
            lapsed_grace_gate.check_table_write("ProjectSCIM").err(),
            Some(DbError::PaymentRequired(
                LICENSE_REQUIRED_MESSAGE.to_string()
            ))
        );
    }
}
