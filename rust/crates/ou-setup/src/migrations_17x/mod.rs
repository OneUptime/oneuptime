//! Rust ports of all 29 OneUptime `17.x` data migrations (20 self-contained
//! PostgreSQL/ClickHouse migrations in this module + 9 domain-engine-backed
//! migrations dispatched through [`DomainDataMigrationRunner`]) so any
//! `17.x` or `18.x` database can upgrade straight to the Rust release.

mod audit_record_names;
mod clickhouse;
#[cfg(test)]
mod migrations_17x_tests;
mod postgres_devices;
mod postgres_oncall;
pub(crate) mod postgres_simple;

use crate::migrations_18x::ClickHouseMigrationContext;
use sqlx::PgPool;
use std::future::Future;
use std::pin::Pin;

/// Heap-allocated `Send` future returned by [`DomainDataMigrationRunner`].
pub type DomainMigrationFuture<'a> = Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

/// Hook supplied by higher-level crates (`ou-app` / `oneuptime`) so the 9
/// domain-engine-backed `17.x` data migrations run through the canonical Rust
/// domain crates (`ou-domain-core`, `ou-domain-incidents`,
/// `ou-domain-platform`, `ou-telemetry-jobs`) without introducing a circular
/// dependency from `ou-setup`.
pub trait DomainDataMigrationRunner: Send + Sync + std::fmt::Debug {
    /// Runs one domain-engine-backed data migration by name.
    fn run_domain_migration<'a>(&'a self, name: &'a str) -> DomainMigrationFuture<'a>;
}

/// The 9 `17.x` data migrations backed by canonical Rust domain engines.
pub const DOMAIN_DATA_MIGRATIONS_17X: &[&str] = &[
    "MoveMonitorsOffRetiredCloudMetrics",
    "MoveChartsAndSlosOffRetiredCloudMetrics",
    "UpgradeLibraryRuleCopies",
    "UpgradeLibraryRuleCopiesForHashedAddresses",
    "AddSensitiveFileRuleToScannersPolicies",
    "WorkOutMonitorsPausedByIncidents",
    "AddSensitiveFileServedToRecommendedRules",
    "MergeBackExceptionsSplitByFailedLookups",
    "LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime",
];

/// All 29 `17.x` data migrations (in their relative `18.7.6` `Index.ts` order).
pub const MIGRATIONS_17X: &[&str] = &[
    "BackfillSecurityCaseNextStepCheckAt",
    "AddSecurityCaseStepRegressedNotificationSettingsForUsers",
    "AddAmortizedAndNetCostColumnsToCloudCost",
    "LinkMonitorsToTheirNetworkDevices",
    "AddAuditLogWorkflowRunAsColumns",
    "MoveMonitorsOffRetiredCloudMetrics",
    "MoveChartsAndSlosOffRetiredCloudMetrics",
    "RequireTokenToAcknowledgeOnCallPages",
    "KeepManagedDeviceCheckInMonitorsOnAndroid",
    "CopyAuditLogWorkflowRunAsGiverColumns",
    "RedactDataSecurityIssueExplanationLogs",
    "MaterializeSecurityEventCreatedAtIndex",
    "UpgradeLibraryRuleCopies",
    "WithholdAuditRecordNamesInSecurityEvents",
    "AddSecurityCaseAiHandOffNotificationSettingsForUsers",
    "RestoreContainerAppRequestMonitorTotals",
    "UpgradeLibraryRuleCopiesForHashedAddresses",
    "AddSensitiveFileRuleToScannersPolicies",
    "DeleteStatusPageResourcesThatShowNothing",
    "MetricScrubRulesMatchTheirPatternType",
    "EndOnCallTimeLogsOfDeletedPolicies",
    "WorkOutMonitorsPausedByIncidents",
    "AddSensitiveFileServedToRecommendedRules",
    "MergeBackExceptionsSplitByFailedLookups",
    "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType",
    "LeaveTimeOfMonitorsPausedForMaintenanceOutOfUptime",
    "RepairScheduleLayerRestrictionTypes",
    "MoveWeeklyWindowsOntoTheirDays",
    "BackfillIncidentCallTranscriptSignInAccount",
];

/// Runs one `17.x` data migration by name, returning `None` if `name` is not a
/// `17.x` data migration.
pub async fn run_17x_data_migration(
    name: &str,
    pool: &PgPool,
    ch: Option<ClickHouseMigrationContext<'_>>,
    domain_runner: Option<&dyn DomainDataMigrationRunner>,
) -> Option<Result<(), String>> {
    match name {
        "BackfillSecurityCaseNextStepCheckAt" => {
            Some(postgres_simple::backfill_security_case_next_step_check_at(pool).await)
        }
        "AddSecurityCaseStepRegressedNotificationSettingsForUsers" => Some(
            postgres_simple::add_security_case_notification_settings_for_members(
                pool,
                "AddSecurityCaseStepRegressedNotificationSettingsForUsers",
            )
            .await,
        ),
        "AddSecurityCaseAiHandOffNotificationSettingsForUsers" => Some(
            postgres_simple::add_security_case_notification_settings_for_members(
                pool,
                "AddSecurityCaseAiHandOffNotificationSettingsForUsers",
            )
            .await,
        ),
        "AddAmortizedAndNetCostColumnsToCloudCost" => Some(match ch {
            Some(ctx) => clickhouse::add_amortized_and_net_cost_columns_to_cloud_cost(ctx).await,
            None => Err(missing_ch(name)),
        }),
        "LinkMonitorsToTheirNetworkDevices" => {
            Some(postgres_devices::link_monitors_to_their_network_devices(pool).await)
        }
        "AddAuditLogWorkflowRunAsColumns" => Some(match ch {
            Some(ctx) => clickhouse::add_audit_log_workflow_run_as_columns(ctx).await,
            None => Err(missing_ch(name)),
        }),
        "RequireTokenToAcknowledgeOnCallPages" => {
            Some(postgres_simple::require_token_to_acknowledge_on_call_pages())
        }
        "KeepManagedDeviceCheckInMonitorsOnAndroid" => {
            Some(postgres_simple::keep_managed_device_check_in_monitors_on_android(pool).await)
        }
        "CopyAuditLogWorkflowRunAsGiverColumns" => Some(match ch {
            Some(ctx) => clickhouse::copy_audit_log_workflow_run_as_giver_columns(ctx).await,
            None => Err(missing_ch(name)),
        }),
        "RedactDataSecurityIssueExplanationLogs" => {
            Some(postgres_simple::redact_data_security_issue_explanation_logs(pool).await)
        }
        "MaterializeSecurityEventCreatedAtIndex" => Some(match ch {
            Some(ctx) => clickhouse::materialize_security_event_created_at_index(ctx).await,
            None => Err(missing_ch(name)),
        }),
        "WithholdAuditRecordNamesInSecurityEvents" => Some(
            audit_record_names::withhold_audit_record_names_in_security_events(pool, ch).await,
        ),
        "RestoreContainerAppRequestMonitorTotals" => {
            Some(postgres_simple::restore_container_app_request_monitor_totals(pool).await)
        }
        "DeleteStatusPageResourcesThatShowNothing" => {
            Some(postgres_simple::delete_status_page_resources_that_show_nothing(pool).await)
        }
        "MetricScrubRulesMatchTheirPatternType" => {
            Some(postgres_simple::metric_scrub_rules_match_their_pattern_type(pool).await)
        }
        "EndOnCallTimeLogsOfDeletedPolicies" => {
            Some(postgres_oncall::end_on_call_time_logs_of_deleted_policies(pool, ch).await)
        }
        "MetricScrubRulesOfPhoneAndSsnMatchTheirPatternType" => Some(
            postgres_simple::metric_scrub_rules_of_phone_and_ssn_match_their_pattern_type(pool)
                .await,
        ),
        "RepairScheduleLayerRestrictionTypes" => {
            Some(postgres_oncall::repair_schedule_layer_restriction_types(pool).await)
        }
        "MoveWeeklyWindowsOntoTheirDays" => {
            Some(postgres_oncall::move_weekly_windows_onto_their_days(pool).await)
        }
        "BackfillIncidentCallTranscriptSignInAccount" => {
            Some(postgres_simple::backfill_incident_call_transcript_sign_in_account(pool).await)
        }
        other if DOMAIN_DATA_MIGRATIONS_17X.contains(&other) => Some(match domain_runner {
            Some(runner) => runner.run_domain_migration(other).await,
            None => Err(format!(
                "data migration \"{other}\" requires a domain migration runner, which was not provided"
            )),
        }),
        _ => None,
    }
}

fn missing_ch(name: &str) -> String {
    format!("data migration \"{name}\" requires a ClickHouse connection, which was not provided")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_config::UPDATE_GLOBAL_CONFIG_FROM_ENV;
    use crate::migrations_18x::MIGRATIONS_18X;
    use crate::migrations_pre17::MIGRATIONS_PRE17;
    use std::collections::BTreeSet;

    #[test]
    fn migrations_pre17_17x_and_18x_cover_every_release_data_migration_without_duplicates() {
        let mut combined: BTreeSet<&str> = BTreeSet::new();
        for name in MIGRATIONS_PRE17 {
            assert!(combined.insert(*name), "duplicate pre-17 migration {name}");
        }
        for name in MIGRATIONS_17X {
            assert!(combined.insert(*name), "duplicate 17.x migration {name}");
        }
        for name in MIGRATIONS_18X {
            assert!(combined.insert(*name), "duplicate 18.x migration {name}");
        }
        assert!(combined.insert(UPDATE_GLOBAL_CONFIG_FROM_ENV));

        let release: BTreeSet<&str> = ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
            .iter()
            .copied()
            .collect();
        assert_eq!(combined, release);
        assert_eq!(
            combined.len(),
            ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE.len(),
            "duplicate entries in DATA_MIGRATIONS_RUN_BY_THIS_RELEASE"
        );
    }

    #[test]
    fn every_domain_migration_is_listed_in_migrations_17x() {
        for name in DOMAIN_DATA_MIGRATIONS_17X {
            assert!(
                MIGRATIONS_17X.contains(name),
                "domain migration {name} missing from MIGRATIONS_17X"
            );
        }
    }
}
