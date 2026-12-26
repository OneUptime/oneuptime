//! Rust ports of all 25 OneUptime `18.0.0`..`18.7.0` data migrations (12
//! PostgreSQL + 13 ClickHouse) so any `18.x` database can upgrade straight to
//! the Rust release without an intermediate Node `18.7.x` hop.

pub mod clickhouse;
#[cfg(test)]
pub(crate) mod migrations_18x_tests;
mod postgres_dashboards;
mod postgres_hosts;
pub(crate) mod postgres_simple;
pub(crate) mod postgres_working_hours;

pub use clickhouse::ClickHouseMigrationContext;
pub use postgres_dashboards::scope_template_variables_passed_over;

use sqlx::PgPool;

/// All 25 `18.0.0`..`18.7.0` data migrations in the exact execution order of
/// `18.7.6`'s `Workers/DataMigrations/Index.ts`.
pub const MIGRATIONS_18X: &[&str] = &[
    "RecordWhatPausedMonitorsOnStatusTimelines",
    "ArchiveHostsRegisteredFromNonHostTelemetry",
    "ScopeTemplateDashboardVariablesToTheirResources",
    "GroupHostsDashboardChartsByHost",
    "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType",
    "RecordPoliciesMonitorsWereLetGoFrom",
    "MoveWorkingAndActiveHoursOntoTheirDays",
    "AddMonitorStepIdToMetricTable",
    "LeaveStaleMarkersOutOfMetricRollups",
    "ClearServiceOnProviderLlmCostBudgets",
    "SwitchNextOnCallTo24HourShiftReminder",
    "UnpinDayPartitionsFromLongestRetention",
    "UnpinMonthPartitionsFromLongestRetention",
    "DropReplacedHistogramProjections",
    "RoundTtlToDayOnNetworkTrafficTables",
    "MaterializeSecurityScanArrivalIndexes",
    "DefaultAttributeKeysToMapKeys",
    "AddIconsToNetworkDeviceRoles",
    "TightenRumSessionIdBloomFilter",
    "DropTraceByIdAndExceptionGroupProjections",
    "LetLightweightDeletesRebuildProjections",
    "SetMeasuredCodecsOnTelemetryColumns",
    "BackfillInventoryCoarseLastSeenAt",
    "MaterializeAttributeMapKeysIndex",
    "AddCustomCertificateExpiresAt",
];

/// Runs one `18.0.0`..`18.7.0` data migration by name.
pub async fn run_18x_data_migration(
    name: &str,
    pool: &PgPool,
    ch: Option<ClickHouseMigrationContext<'_>>,
) -> Result<(), String> {
    match name {
        "RecordWhatPausedMonitorsOnStatusTimelines" => {
            postgres_simple::record_what_paused_monitors_on_status_timelines(pool).await
        }
        "ArchiveHostsRegisteredFromNonHostTelemetry" => {
            postgres_hosts::archive_hosts_registered_from_non_host_telemetry(pool).await
        }
        "ScopeTemplateDashboardVariablesToTheirResources" => {
            postgres_dashboards::scope_template_dashboard_variables_to_their_resources(pool).await
        }
        "GroupHostsDashboardChartsByHost" => {
            postgres_dashboards::group_hosts_dashboard_charts_by_host(pool).await
        }
        "ScrubRulesOfPostalCodesAndCoordinatesUseTheirPatternType" => {
            postgres_simple::scrub_rules_of_postal_codes_and_coordinates_use_their_pattern_type(
                pool,
            )
            .await
        }
        "RecordPoliciesMonitorsWereLetGoFrom" => {
            postgres_simple::record_policies_monitors_were_let_go_from(pool).await
        }
        "MoveWorkingAndActiveHoursOntoTheirDays" => {
            postgres_working_hours::move_working_and_active_hours_onto_their_days(pool).await
        }
        "ClearServiceOnProviderLlmCostBudgets" => {
            postgres_simple::clear_service_on_provider_llm_cost_budgets(pool).await
        }
        "SwitchNextOnCallTo24HourShiftReminder" => {
            postgres_simple::switch_next_on_call_to_24_hour_shift_reminder(pool).await
        }
        "AddIconsToNetworkDeviceRoles" => {
            postgres_simple::add_icons_to_network_device_roles(pool).await
        }
        "BackfillInventoryCoarseLastSeenAt" => {
            postgres_simple::backfill_inventory_coarse_last_seen_at(pool).await
        }
        "AddCustomCertificateExpiresAt" => {
            postgres_simple::add_custom_certificate_expires_at(pool).await
        }
        other => {
            let ctx = ch.ok_or_else(|| {
                format!(
                    "data migration \"{other}\" requires a ClickHouse connection, which was not provided"
                )
            })?;
            match clickhouse::run_clickhouse_18x_migration(other, ctx).await {
                Some(result) => result,
                None => Err(format!("unknown 18.x data migration \"{other}\"")),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_config::UPDATE_GLOBAL_CONFIG_FROM_ENV;

    #[test]
    fn migrations_18x_appear_in_baseline_constant_in_order() {
        let positions: Vec<Option<usize>> = MIGRATIONS_18X
            .iter()
            .map(|name| {
                ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
                    .iter()
                    .position(|entry| entry == name)
            })
            .collect();
        assert!(
            positions.iter().all(Option::is_some),
            "every 18.x migration must be in DATA_MIGRATIONS_RUN_BY_THIS_RELEASE"
        );
        let unwrapped: Vec<usize> = positions.into_iter().flatten().collect();
        assert!(
            unwrapped.windows(2).all(|w| w[0] < w[1]),
            "18.x migrations must preserve exact Index.ts order"
        );
        let add_default_pos = ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
            .iter()
            .position(|entry| *entry == "AddDefaultGlobalConfig");
        let update_env_pos = ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
            .iter()
            .position(|entry| *entry == UPDATE_GLOBAL_CONFIG_FROM_ENV);
        assert!(
            matches!((add_default_pos, update_env_pos), (Some(a), Some(u)) if u == a + 1),
            "UpdateGlobalConfigFromEnv must immediately follow AddDefaultGlobalConfig"
        );
        assert_eq!(
            ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
                .last()
                .copied(),
            Some("AddAuditLogMcpClientColumns")
        );
    }
}
