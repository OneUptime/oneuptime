//! Rust ports of all 199 remaining pre-`17.0.0` (plus baseline-covered
//! `AddAuditLogMcpClientColumns`) OneUptime data migrations so any existing
//! OneUptime database from `InitialMigration1717605043663` (including `12.x`)
//! can upgrade directly to the Rust release.
//!
//! Partition across the 199 migrations:
//! - 69 `NOOP` / ClickHouse-baseline-covered markers (recorded as executed)
//! - 18 active ClickHouse / PG+CH migrations ([`clickhouse`])
//! - 32 early PostgreSQL migrations ([`postgres_early`])
//! - 24 access, notifications, files, keys, and rules migrations ([`postgres_access_files`], [`postgres_keys_and_links`])
//! - 16 network, monitor, dashboard, and measurement migrations ([`postgres_network`], [`postgres_monitors`])
//! - 10 platform, runbook, milestone, and list-order migrations ([`postgres_platform`])
//! - 30 domain-engine-backed migrations dispatched via [`DomainDataMigrationRunner`]

#[cfg(test)]
mod ch_tests;
mod clickhouse;
#[cfg(test)]
mod pg_access_keys_tests;
#[cfg(test)]
mod pg_early_tests;
#[cfg(test)]
mod pg_monitors_network_tests;
#[cfg(test)]
mod pg_platform_tests;
mod postgres_access_files;
mod postgres_early;
mod postgres_keys_and_links;
mod postgres_monitors;
mod postgres_network;
mod postgres_platform;
mod url_scrubber_sql;

use crate::migrations_17x::DomainDataMigrationRunner;
use crate::migrations_18x::ClickHouseMigrationContext;
use sqlx::PgPool;

/// The 30 pre-`17.0.0` data migrations backed by canonical Rust domain crates
/// (`ou-app` / `ou-domain-*` / `ou-workers` / `ou-monitor` / `ou-billing` /
/// `ou-notifications` / `ou-model-hooks`), dispatched through
/// [`DomainDataMigrationRunner`].
pub const DOMAIN_DATA_MIGRATIONS_PRE17: &[&str] = &[
    // Wave 2 (5)
    "MigrateDefaultUserNotificationRule",
    "MigrateToMeteredSubscription",
    "UpdateActiveMonitorCountToBillingProvider",
    "GenerateNewCertsForStatusPage",
    "RefreshOnCallSchedulesToAddCurrentUserOnRoster",
    // Wave 3 (6)
    "AddScheduledMaintenanceTemplateOwnerPermissions",
    "AcceptPendingTeamInvitationsOfProjectMembers",
    "AddTelemetryServiceMetricsPermissions",
    "NotifyOwnersOfStoppedApiKeysAndScim",
    "RedactLatestIncomingRequests",
    "MaskWebhookAddressesInLogs",
    // Wave 4 (8)
    "CloseOrphanedMonitorStatusTimelineRows",
    "BackfillMonitorBackedDeviceStatus",
    "BackfillMonitorBackedDeviceReachability",
    "NormalizeMonitoringInterval",
    "RecordMonitoringOffOnStatusTimelines",
    "RestampDevicesOfMonitorsNotChecked",
    "ResolveWhatMonitorsTurnedOffWouldHaveResolved",
    "BackfillNetworkDeviceManufacturer",
    // Wave 5 (11)
    "MoveGoogleSecOpsConnectionsToSecurityEventConnections",
    "ScheduleRemindersMissedByReminderRuleLookup",
    "SetWorkspaceSummaryTimezones",
    "MoveHuntressConnectionsToWorkflows",
    "BackfillLabelNameSortKeys",
    "SettleOnCallNotificationsStuckBeforeUpgrade",
    "MoveRunbookSecretsAndCredentialsToVariables",
    "RemoveRunbookCredentials",
    "NoteTestPagesAcknowledgedBeforeFirstSteps",
    "BackfillDataObservabilityAttentionColumns",
    "BackfillProductAnalyticsFromKeptSessions",
];

/// The 69 pre-`17.0.0` (and `runsInClusterMode() == false`) data migrations
/// that are either intentional `18.7.6` no-ops (including the 7 deferred
/// `#9266` `Encrypt*` markers whose recorded timestamp starts the 24-hour
/// settle timer for `CredentialsAtRest:EncryptInPlace`) or ClickHouse DDL
/// migrations already reconciled by `apply_clickhouse_baseline` before data
/// migrations run.
pub const NOOP_OR_BASELINE_MIGRATIONS_PRE17: &[&str] = &[
    "MoveEnableSubscribersToEnableEmailSubscribersOnStatusPage",
    "AddDurationColumnToSpanTable",
    "ChangeLogSeverityColumnTypeFromTextToNumber",
    "AddAttributeColumnToSpanAndLog",
    "MoveGreenlockCertsToAcmeCerts",
    "AddUnitColumnToMetricsTable",
    "ChangeMetricColumnTypeToDecimal",
    "AddAggregationTemporalityToMetric",
    "AddPointTypeToMetric",
    "AddIsMonotonicToMetric",
    "DeleteOldTelemetryTable",
    "MoveTelemetryServiceTokenToTelemetryIngestionKey",
    "AddServiceTypeColumnToMetricsTable",
    "AddAttributesColumnToTelemetryAttribute",
    "DeleteAllTelemetryAttributes",
    "DropDescriptionAndUnitColumnFromMetrics",
    "AddAttributeKeysColumnToTelemetryTables",
    "AddColumnsToExceptionInstance",
    "AddTraceIdAndSpanIdToMetricTable",
    "AddIsRootSpanToSpanTable",
    "AddHistogramProjectionToSpanTable",
    "AddExponentialHistogramAndSummaryColumnsToMetric",
    "ChangeExplicitBoundsToFloat64",
    "AddMetricMinuteAggregateMaterializedView",
    "RebuildMetricMinuteAggregateMaterializedView",
    "AddAttributeKeysSkipIndexToTelemetryTables",
    "AddMetricMinuteAggregateByHostMaterializedView",
    "AddMetricBaselineHourlyMV",
    "AddIdAndTimestampsToMVTargetTables",
    "ExtendMetricBaselineHourlyTTL",
    "AddServiceTypeColumnToTelemetryTables",
    "AddTelemetryStorageCompression",
    "MigrateTelemetryToV3PrimaryEntityId",
    "AddTtlOnlyDropPartsToTelemetryV3",
    "AddGorillaCodecToMetricValues",
    "AddUInt64TimestampsToTelemetryV3",
    "AddUInt64ToRemainingTelemetryColumns",
    "DropUpdatedAtFromTelemetryTables",
    "AddEntityKeysToTelemetryTables",
    "AddScalarEntityKeysToTelemetryTables",
    "MaterializeEntityKeysIndexOnTelemetryTables",
    "AddZstdCodecToTelemetryIdColumns",
    "AddTelemetryV3ColumnCodecs",
    "RebuildMetricBaselineHourlyWithBFloat16Quantiles",
    "AddDedupWindowToTelemetryTables",
    "RebuildMetricAggTablesMissingPrimaryEntityId",
    "AddAttributeKeysToExceptionInstance",
    "AddMutableMetricTable",
    "AddInterfaceIndexColumnsToNetworkFlow",
    "AddShipmentColumnsToKubernetesCostAllocation",
    "AddRightSizingColumnsToKubernetesCostAllocation",
    "AddSessionIdToTelemetryTables",
    "AddSessionReplayEngagementColumns",
    "AddSessionReplayVisitorIdColumn",
    "AddAuditLogWorkflowColumns",
    "EncryptProjectCallSMSConfigTwilioAuthToken",
    "AddProcessColumnsToSecurityEvent",
    "AddTagsColumnToCloudCost",
    "AddRequestColumnsToSecurityEvent",
    "AddUserIdToExceptionInstance",
    "AddNetworkTrafficUsageUplinkHealthColumns",
    "AddSessionReplayCustomSignalColumns",
    "EncryptGlobalConfigCredentials",
    "EncryptUploadedCertificateKeys",
    "EncryptLetsEncryptKeys",
    "EncryptProjectCredentials",
    "EncryptWebhookAddresses",
    "EncryptSnmpCredentials",
    "AddAuditLogMcpClientColumns",
];

/// All 199 pre-`17.0.0` (and baseline-covered) data migrations handled by this
/// module, in their exact `18.7.6` `DataMigrations/Index.ts` order.
pub const MIGRATIONS_PRE17: &[&str] = &[
    "MigrateDefaultUserNotificationRule",
    "AddOwnerInfoToProjects",
    "MigrateDefaultUserNotificationSetting",
    "MigrateToMeteredSubscription",
    "UpdateActiveMonitorCountToBillingProvider",
    "AddMonitoringDatesToMonitor",
    "AddEndedState",
    "AddDefaultGlobalConfig",
    "AddPostedAtToPublicNotes",
    "MoveEnableSubscribersToEnableEmailSubscribersOnStatusPage",
    "AddDowntimeMonitorStatusToStatusPage",
    "AddEndDateToMonitorStatusTimeline",
    "AddEndDateToScheduledEventsStateTimeline",
    "AddEndDateToIncidentStateTimeline",
    "AddStartDateToIncidentStateTimeline",
    "AddStartDateToMonitorStatusTimeline",
    "AddStartDateToScheduledEventsStateTimeline",
    "AddDurationColumnToSpanTable",
    "ChangeLogSeverityColumnTypeFromTextToNumber",
    "AddAttributeColumnToSpanAndLog",
    "AddSecretKeyToIncomingRequestMonitor",
    "AddTelemetryServiceColor",
    "MoveGreenlockCertsToAcmeCerts",
    "GenerateNewCertsForStatusPage",
    "AddEndDateToMonitorStatusTimelineWhereEndDateIsMissing",
    "RemoveCanFromPermissions",
    "AddUnitColumnToMetricsTable",
    "ChangeMetricColumnTypeToDecimal",
    "AddAggregationTemporalityToMetric",
    "AddPointTypeToMetric",
    "AddIsMonotonicToMetric",
    "MigrateServiceLanguageToTechStack",
    "DeleteOldTelemetryTable",
    "MoveTelemetryServiceTokenToTelemetryIngestionKey",
    "AddDefaultAlertSeverityAndStateToExistingProjects",
    "RefreshDefaultUserNotificationSetting",
    "AddServiceTypeColumnToMetricsTable",
    "AddIsSubscriptionConfirmedToSubscribers",
    "AddIncidentNumber",
    "RenameRuleTypeInUserNotificationRule",
    "AddSubscriberFooterTextToStatusPage",
    "AddAlertNumber",
    "AddScheduledMaintenanceNumber",
    "UpdateRemiderDateInScheduledEvent",
    "AddAttributesColumnToTelemetryAttribute",
    "DeleteAllTelemetryAttributes",
    "DropDescriptionAndUnitColumnFromMetrics",
    "RefreshOnCallSchedulesToAddCurrentUserOnRoster",
    "AddOnCallNotificationForUsers",
    "StartOnCallUserTimeLog",
    "LowercaseDomains",
    "AddAttributeKeysColumnToTelemetryTables",
    "AddDefaultIncidentRolesToExistingProjects",
    "AddDefaultIconsToIncidentRoles",
    "UpdateObserverRoleToAllowMultipleUsers",
    "AddColumnsToExceptionInstance",
    "AddTraceIdAndSpanIdToMetricTable",
    "AddIsRootSpanToSpanTable",
    "AddHistogramProjectionToSpanTable",
    "AddExponentialHistogramAndSummaryColumnsToMetric",
    "ChangeExplicitBoundsToFloat64",
    "AddMetricMinuteAggregateMaterializedView",
    "RebuildMetricMinuteAggregateMaterializedView",
    "AddAttributeKeysSkipIndexToTelemetryTables",
    "AddMetricMinuteAggregateByHostMaterializedView",
    "AddMetricBaselineHourlyMV",
    "AddIdAndTimestampsToMVTargetTables",
    "ExtendMetricBaselineHourlyTTL",
    "AddServiceTypeColumnToTelemetryTables",
    "AddTelemetryStorageCompression",
    "MigrateTelemetryToV3PrimaryEntityId",
    "AddTtlOnlyDropPartsToTelemetryV3",
    "AddGorillaCodecToMetricValues",
    "AddUInt64TimestampsToTelemetryV3",
    "AddUInt64ToRemainingTelemetryColumns",
    "DropUpdatedAtFromTelemetryTables",
    "AddEntityKeysToTelemetryTables",
    "AddScalarEntityKeysToTelemetryTables",
    "MaterializeEntityKeysIndexOnTelemetryTables",
    "AddZstdCodecToTelemetryIdColumns",
    "AddTelemetryV3ColumnCodecs",
    "RebuildMetricBaselineHourlyWithBFloat16Quantiles",
    "AddDedupWindowToTelemetryTables",
    "DropUnusedTelemetryTables",
    "RebuildMetricAggTablesMissingPrimaryEntityId",
    "AddAttributeKeysToExceptionInstance",
    "DropPreclusteredAnalyticsBackupTables",
    "AddMutableMetricTable",
    "AddInstanceIdToGlobalConfig",
    "ConvertAnalyticsTablesToCluster",
    "AddMetricEntityMinuteAggregateMaterializedViews",
    "CloseOrphanedMonitorStatusTimelineRows",
    "MigrateMetricAggregatesToStrictSchema",
    "AddInterfaceIndexColumnsToNetworkFlow",
    "MoveNetworkDeviceMonitorCollectionToDevices",
    "BackfillNetworkSiteTypes",
    "AddShipmentColumnsToKubernetesCostAllocation",
    "AddRightSizingColumnsToKubernetesCostAllocation",
    "AddSessionIdToTelemetryTables",
    "AddScheduledMaintenanceTemplateOwnerPermissions",
    "RepairEpisodeNotificationRuleSeverity",
    "BackfillMonitorBackedDeviceStatus",
    "AddShiftReminderNotificationSettingsForUsers",
    "BackfillNetworkDeviceRoles",
    "BackfillNetworkSiteTypeParents",
    "BackfillMonitorBackedDeviceReachability",
    "NormalizeNetworkDeviceMonitoringMethod",
    "AddSessionReplayEngagementColumns",
    "AddSessionReplayVisitorIdColumn",
    "RepairHashedStringEnvelopeSecrets",
    "MoveGoogleSecOpsConnectionsToSecurityEventConnections",
    "BackfillAuditLogRootResource",
    "RepairGoogleSecOpsDetectionSeverity",
    "NormalizeMonitoringInterval",
    "ScheduleRemindersMissedByReminderRuleLookup",
    "RepairKubernetesDashboardClusterCpuTile",
    "BackfillStatusPageSubscriberUnsubscribeColumns",
    "BackfillIncidentCustomFieldVariableKeys",
    "AcceptPendingTeamInvitationsOfProjectMembers",
    "DropTtlOnlyDropPartsFromMixedRetentionTables",
    "RoundTtlToDayOnMixedRetentionTables",
    "AddIncomingCallMissedNotificationSettingsForUsers",
    "NormalizeListOrder",
    "RewriteMeasurementPointsInTheirUnit",
    "SetFileVisibilityFromPublishedRecords",
    "SetWorkspaceSummaryTimezones",
    "AddTelemetryServiceMetricsPermissions",
    "HideImagesOfPrivateIncidents",
    "HideImagesOfHiddenRecordNotes",
    "AddAuditLogWorkflowColumns",
    "RemoveNotificationSettingsOfFormerMembers",
    "NotifyOwnersOfStoppedApiKeysAndScim",
    "HideImagesOfScheduledAnnouncements",
    "RemoveProjectAccessOfFormerMembers",
    "AddMissingIdsToMonitorSteps",
    "EncryptProjectCallSMSConfigTwilioAuthToken",
    "MaterializeAttributeValuesIndex",
    "RemoveChatAccountLinksNotMadeBySignIn",
    "RemoveNotificationSettingsOfNonMembers",
    "RecordContainerPercentMetricUnits",
    "MoveHuntressConnectionsToWorkflows",
    "DropLegacyHuntressTables",
    "BackfillFirstPagedAt",
    "AddSecurityCaseNotificationSettingsForUsers",
    "AddSecurityCaseTargetAndTaskNotificationSettingsForUsers",
    "AddProcessColumnsToSecurityEvent",
    "AddTagsColumnToCloudCost",
    "AddDefaultPostmortemStatusesToExistingProjects",
    "BackfillLabelNameSortKeys",
    "FillSyntheticMonitorBrowsersAndScreenSizes",
    "AddIncidentSlaBreachedNotificationSettingsForUsers",
    "RewriteFeedAttachmentLinks",
    "AddRequestColumnsToSecurityEvent",
    "AddIsEntrySpanToSpanTable",
    "AddSecurityHuntNotificationSettingsForUsers",
    "AddUserIdToExceptionInstance",
    "BindInfrastructureMonitorSteps",
    "AddNetworkTrafficUsageUplinkHealthColumns",
    "RecordApproversAskedAboutWaitingPublicNotes",
    "RestoreNamespaceMetricMonitorTotals",
    "AddSessionReplayCustomSignalColumns",
    "RedactLatestIncomingRequests",
    "ClearMonitorGroupOnMonitorStatusPageResources",
    "BackfillProjectMilestones",
    "RecordMonitoringOffOnStatusTimelines",
    "SettleOnCallNotificationsStuckBeforeUpgrade",
    "RestampDevicesOfMonitorsNotChecked",
    "EncryptGlobalConfigCredentials",
    "HashMasterApiKey",
    "HashProjectApiKeys",
    "BackfillNetworkEndpointCoarseLastSeenAt",
    "MoveRunbookApprovalsBeforeTheirSteps",
    "MoveRunbookSecretsAndCredentialsToVariables",
    "RemoveRunbookCredentials",
    "RedactPersonalDataInProductAnalyticsPages",
    "ReadHashRoutesInProductAnalyticsEntryPages",
    "ScrubProductAnalyticsAddresses",
    "ScrubSessionReplayAddresses",
    "ResolveWhatMonitorsTurnedOffWouldHaveResolved",
    "EncryptUploadedCertificateKeys",
    "EncryptLetsEncryptKeys",
    "BackfillMonitorFirstMeasuredAt",
    "BackfillMonitorFirstMeasuredAtForUptimeHistory",
    "EncryptProjectCredentials",
    "SwitchOffRulesLimitedOnlyToDeletedRecords",
    "EncryptWebhookAddresses",
    "EncryptSnmpCredentials",
    "MoveLegacySnmpV3AuthToColumns",
    "MaskWebhookAddressesInLogs",
    "HashPresentedKeysForLookup",
    "RestoreCutMicrosoftTeamsChatIds",
    "BackfillNetworkDeviceManufacturer",
    "NoteTestPagesAcknowledgedBeforeFirstSteps",
    "BackfillTelemetryMilestonesFromClickhouse",
    "BackfillDataObservabilityAttentionColumns",
    "ReadWebAppVersionsInProductAnalyticsSessions",
    "KeepProductAnalyticsForTheLongestRetention",
    "BackfillProductAnalyticsFromKeptSessions",
    "AddAuditLogMcpClientColumns",
];

/// Runs one pre-`17.0.0` data migration by name, returning `None` if `name` is
/// not handled by this module.
pub async fn run_pre17_data_migration(
    name: &str,
    pool: &PgPool,
    encryption_secret: &str,
    ch: Option<ClickHouseMigrationContext<'_>>,
    domain_runner: Option<&dyn DomainDataMigrationRunner>,
) -> Option<Result<(), String>> {
    if NOOP_OR_BASELINE_MIGRATIONS_PRE17.contains(&name) {
        return Some(Ok(()));
    }

    if DOMAIN_DATA_MIGRATIONS_PRE17.contains(&name) {
        return Some(match domain_runner {
            Some(runner) => runner.run_domain_migration(name).await,
            None => Err(format!(
                "data migration \"{name}\" requires a domain migration runner, which was not provided"
            )),
        });
    }

    if let Some(res) = postgres_early::run_early_pg_migration(name, pool, encryption_secret).await {
        return Some(res);
    }

    match name {
        // Wave 3 self-contained PG (24)
        "RemoveCanFromPermissions" => {
            Some(postgres_access_files::remove_can_from_permissions(pool).await)
        }
        "AddOnCallNotificationForUsers" => {
            Some(postgres_access_files::add_on_call_notification_for_users(pool).await)
        }
        "AddShiftReminderNotificationSettingsForUsers" => Some(
            postgres_access_files::add_shift_reminder_notification_settings_for_users(pool).await,
        ),
        "RepairHashedStringEnvelopeSecrets" => {
            Some(postgres_access_files::repair_hashed_string_envelope_secrets(pool).await)
        }
        "AddIncomingCallMissedNotificationSettingsForUsers" => Some(
            postgres_access_files::add_incoming_call_missed_notification_settings_for_users(pool)
                .await,
        ),
        "SetFileVisibilityFromPublishedRecords" => {
            Some(postgres_access_files::set_file_visibility_from_published_records(pool).await)
        }
        "HideImagesOfPrivateIncidents" => {
            Some(postgres_access_files::hide_images_of_private_incidents(pool).await)
        }
        "HideImagesOfHiddenRecordNotes" => {
            Some(postgres_access_files::hide_images_of_hidden_record_notes(pool).await)
        }
        "RemoveNotificationSettingsOfFormerMembers" => Some(
            postgres_access_files::remove_notification_settings_of_former_members(
                pool,
                "RemoveNotificationSettingsOfFormerMembers",
            )
            .await,
        ),
        "HideImagesOfScheduledAnnouncements" => {
            Some(postgres_access_files::hide_images_of_scheduled_announcements(pool).await)
        }
        "RemoveProjectAccessOfFormerMembers" => {
            Some(postgres_access_files::remove_project_access_of_former_members(pool).await)
        }
        "RemoveChatAccountLinksNotMadeBySignIn" => {
            Some(postgres_access_files::remove_chat_account_links_not_made_by_sign_in(pool).await)
        }
        "RemoveNotificationSettingsOfNonMembers" => Some(
            postgres_access_files::remove_notification_settings_of_former_members(
                pool,
                "RemoveNotificationSettingsOfNonMembers",
            )
            .await,
        ),
        "AddSecurityCaseNotificationSettingsForUsers" => Some(
            postgres_access_files::add_security_case_notification_settings_pre17(
                pool,
                "AddSecurityCaseNotificationSettingsForUsers",
            )
            .await,
        ),
        "AddSecurityCaseTargetAndTaskNotificationSettingsForUsers" => Some(
            postgres_access_files::add_security_case_notification_settings_pre17(
                pool,
                "AddSecurityCaseTargetAndTaskNotificationSettingsForUsers",
            )
            .await,
        ),
        "AddIncidentSlaBreachedNotificationSettingsForUsers" => Some(
            postgres_access_files::add_incident_sla_breached_notification_settings_for_users(pool)
                .await,
        ),
        "RewriteFeedAttachmentLinks" => {
            Some(postgres_keys_and_links::rewrite_feed_attachment_links(pool).await)
        }
        "AddSecurityHuntNotificationSettingsForUsers" => Some(
            postgres_access_files::add_security_hunt_notification_settings_for_users(pool).await,
        ),
        "RecordApproversAskedAboutWaitingPublicNotes" => Some(
            postgres_keys_and_links::record_approvers_asked_about_waiting_public_notes(pool).await,
        ),
        "HashMasterApiKey" => {
            Some(postgres_keys_and_links::hash_master_api_key(pool, encryption_secret).await)
        }
        "HashProjectApiKeys" => {
            Some(postgres_keys_and_links::hash_project_api_keys(pool, encryption_secret).await)
        }
        "SwitchOffRulesLimitedOnlyToDeletedRecords" => Some(
            postgres_keys_and_links::switch_off_rules_limited_only_to_deleted_records(pool).await,
        ),
        "MoveLegacySnmpV3AuthToColumns" => {
            Some(postgres_keys_and_links::move_legacy_snmp_v3_auth_to_columns(pool).await)
        }
        "HashPresentedKeysForLookup" => Some(
            postgres_keys_and_links::hash_presented_keys_for_lookup(pool, encryption_secret).await,
        ),

        // Wave 4 self-contained PG (16)
        "MoveNetworkDeviceMonitorCollectionToDevices" => {
            Some(postgres_network::move_network_device_monitor_collection_to_devices(pool).await)
        }
        "BackfillNetworkSiteTypes" => {
            Some(postgres_network::backfill_network_site_types(pool).await)
        }
        "BackfillNetworkDeviceRoles" => {
            Some(postgres_network::backfill_network_device_roles(pool).await)
        }
        "BackfillNetworkSiteTypeParents" => {
            Some(postgres_network::backfill_network_site_type_parents(pool).await)
        }
        "NormalizeNetworkDeviceMonitoringMethod" => {
            Some(postgres_network::normalize_network_device_monitoring_method(pool).await)
        }
        "RepairKubernetesDashboardClusterCpuTile" => {
            Some(postgres_monitors::repair_kubernetes_dashboard_cluster_cpu_tile(pool).await)
        }
        "RewriteMeasurementPointsInTheirUnit" => {
            Some(postgres_monitors::rewrite_measurement_points_in_their_unit(pool).await)
        }
        "AddMissingIdsToMonitorSteps" => {
            Some(postgres_monitors::add_missing_ids_to_monitor_steps(pool).await)
        }
        "RecordContainerPercentMetricUnits" => {
            Some(postgres_monitors::record_container_percent_metric_units(pool).await)
        }
        "FillSyntheticMonitorBrowsersAndScreenSizes" => {
            Some(postgres_monitors::fill_synthetic_monitor_browsers_and_screen_sizes(pool).await)
        }
        "BindInfrastructureMonitorSteps" => {
            Some(postgres_monitors::bind_infrastructure_monitor_steps(pool).await)
        }
        "RestoreNamespaceMetricMonitorTotals" => {
            Some(postgres_monitors::restore_namespace_metric_monitor_totals(pool).await)
        }
        "ClearMonitorGroupOnMonitorStatusPageResources" => Some(
            postgres_monitors::clear_monitor_group_on_monitor_status_page_resources(pool).await,
        ),
        "BackfillNetworkEndpointCoarseLastSeenAt" => {
            Some(postgres_monitors::backfill_network_endpoint_coarse_last_seen_at(pool).await)
        }
        "BackfillMonitorFirstMeasuredAt" => {
            Some(postgres_monitors::backfill_monitor_first_measured_at(pool).await)
        }
        "BackfillMonitorFirstMeasuredAtForUptimeHistory" => Some(
            postgres_monitors::backfill_monitor_first_measured_at_for_uptime_history(pool).await,
        ),

        // Wave 5 self-contained PG (10)
        "RepairEpisodeNotificationRuleSeverity" => {
            Some(postgres_platform::repair_episode_notification_rule_severity(pool).await)
        }
        "BackfillStatusPageSubscriberUnsubscribeColumns" => Some(
            postgres_platform::backfill_status_page_subscriber_unsubscribe_columns(
                pool,
                encryption_secret,
            )
            .await,
        ),
        "BackfillIncidentCustomFieldVariableKeys" => {
            Some(postgres_platform::backfill_incident_custom_field_variable_keys(pool).await)
        }
        "NormalizeListOrder" => Some(postgres_platform::normalize_list_order(pool).await),
        "DropLegacyHuntressTables" => {
            Some(postgres_platform::drop_legacy_huntress_tables(pool).await)
        }
        "BackfillFirstPagedAt" => Some(postgres_platform::backfill_first_paged_at(pool).await),
        "AddDefaultPostmortemStatusesToExistingProjects" => Some(
            postgres_platform::add_default_postmortem_statuses_to_existing_projects(pool).await,
        ),
        "BackfillProjectMilestones" => {
            Some(postgres_platform::backfill_project_milestones(pool).await)
        }
        "MoveRunbookApprovalsBeforeTheirSteps" => {
            Some(postgres_platform::move_runbook_approvals_before_their_steps(pool).await)
        }
        "RestoreCutMicrosoftTeamsChatIds" => {
            Some(postgres_platform::restore_cut_microsoft_teams_chat_ids(pool).await)
        }

        // ClickHouse & PG+CH pre-17 (18)
        "DropUnusedTelemetryTables"
        | "DropPreclusteredAnalyticsBackupTables"
        | "ConvertAnalyticsTablesToCluster"
        | "AddMetricEntityMinuteAggregateMaterializedViews"
        | "MigrateMetricAggregatesToStrictSchema"
        | "BackfillAuditLogRootResource"
        | "RepairGoogleSecOpsDetectionSeverity"
        | "DropTtlOnlyDropPartsFromMixedRetentionTables"
        | "RoundTtlToDayOnMixedRetentionTables"
        | "MaterializeAttributeValuesIndex"
        | "AddIsEntrySpanToSpanTable"
        | "RedactPersonalDataInProductAnalyticsPages"
        | "ReadHashRoutesInProductAnalyticsEntryPages"
        | "ScrubProductAnalyticsAddresses"
        | "ScrubSessionReplayAddresses"
        | "BackfillTelemetryMilestonesFromClickhouse"
        | "ReadWebAppVersionsInProductAnalyticsSessions"
        | "KeepProductAnalyticsForTheLongestRetention" => match ch {
            Some(ctx) => clickhouse::run_pre17_clickhouse_migration(name, pool, ctx).await,
            None => Some(Err(format!(
                "data migration \"{name}\" requires a ClickHouse connection, which was not provided"
            ))),
        },

        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::global_config::UPDATE_GLOBAL_CONFIG_FROM_ENV;
    use crate::migrations_17x::{DomainMigrationFuture, MIGRATIONS_17X};
    use crate::migrations_18x::migrations_18x_tests::mock_ch::MockClickHouse;
    use crate::migrations_18x::MIGRATIONS_18X;
    use crate::test_support::{migrated, TestResult};
    use ou_db_ch::{ClickHouseBaseline, ClusterTarget};
    use std::collections::BTreeSet;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[test]
    fn pre17_17x_and_18x_cover_every_embedded_baseline_data_migration_in_exact_order(
    ) -> Result<(), ou_db_pg::PgError> {
        assert_eq!(MIGRATIONS_PRE17.len(), 199);
        assert_eq!(NOOP_OR_BASELINE_MIGRATIONS_PRE17.len(), 69);
        assert_eq!(DOMAIN_DATA_MIGRATIONS_PRE17.len(), 30);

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

        // Every domain and noop pre-17 migration must appear in MIGRATIONS_PRE17.
        for name in DOMAIN_DATA_MIGRATIONS_PRE17 {
            assert!(
                MIGRATIONS_PRE17.contains(name),
                "domain pre-17 migration {name} missing from MIGRATIONS_PRE17"
            );
            assert!(
                !NOOP_OR_BASELINE_MIGRATIONS_PRE17.contains(name),
                "migration {name} listed in both domain and noop"
            );
        }
        for name in NOOP_OR_BASELINE_MIGRATIONS_PRE17 {
            assert!(
                MIGRATIONS_PRE17.contains(name),
                "noop pre-17 migration {name} missing from MIGRATIONS_PRE17"
            );
        }

        // Combined set equals DATA_MIGRATIONS_RUN_BY_THIS_RELEASE and the full
        // non-worker-marker baseline data_migrations.txt in exact order.
        let release: BTreeSet<&str> = ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE
            .iter()
            .copied()
            .collect();
        assert_eq!(combined, release);
        assert_eq!(
            ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE.len(),
            254,
            "expected all 254 non-marker data migrations"
        );

        let baseline = ou_db_pg::Baseline::embedded()?;
        let baseline_required: Vec<&str> = baseline
            .data_migrations()
            .iter()
            .map(String::as_str)
            .filter(|name| !name.contains(':'))
            .collect();
        assert_eq!(
            ou_db_pg::DATA_MIGRATIONS_RUN_BY_THIS_RELEASE,
            baseline_required.as_slice(),
            "DATA_MIGRATIONS_RUN_BY_THIS_RELEASE must match baseline/data_migrations.txt verbatim"
        );
        Ok(())
    }

    #[derive(Debug, Default)]
    struct RecordingDomainRunner {
        dispatched: Arc<Mutex<Vec<String>>>,
    }

    impl DomainDataMigrationRunner for RecordingDomainRunner {
        fn run_domain_migration<'a>(&'a self, name: &'a str) -> DomainMigrationFuture<'a> {
            let dispatched = Arc::clone(&self.dispatched);
            let name = name.to_string();
            Box::pin(async move {
                dispatched.lock().await.push(name);
                Ok(())
            })
        }
    }

    #[tokio::test]
    async fn every_pre17_migration_dispatches_at_runtime() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(migrated().await?);
        let baseline = ClickHouseBaseline::embedded()?;
        let target = ClusterTarget::new("oneuptime", "oneuptime", None)?;
        let mock_ch = MockClickHouse::start(|_path, sql| {
            if sql.contains("FROM system.tables") {
                return (200, "{\"found\":0}\n".to_string());
            }
            (200, String::new())
        })
        .await?;
        let ctx = ClickHouseMigrationContext {
            client: &mock_ch.client,
            baseline,
            target: &target,
        };
        let runner = RecordingDomainRunner::default();

        // Execute every single one of the 199 pre-17 data migrations through
        // the real runtime dispatcher against a migrated PostgreSQL database,
        // mock ClickHouse server, and recording domain runner.
        for &name in MIGRATIONS_PRE17 {
            let outcome = run_pre17_data_migration(
                name,
                &pool,
                "dispatch-test-secret",
                Some(ctx),
                Some(&runner),
            )
            .await;
            let result = outcome.ok_or_else(|| {
                format!("pre-17 migration {name} returned None from run_pre17_data_migration")
            })?;
            result.map_err(|err| {
                format!("pre-17 migration {name} failed during runtime dispatch: {err}")
            })?;
        }

        // Verify all 30 domain-backed migrations were actually routed to the
        // domain runner, and fail explicitly when no runner is provided.
        let dispatched: BTreeSet<String> = runner.dispatched.lock().await.iter().cloned().collect();
        let expected_domain: BTreeSet<String> = DOMAIN_DATA_MIGRATIONS_PRE17
            .iter()
            .map(|name| (*name).to_string())
            .collect();
        assert_eq!(dispatched, expected_domain);
        for &name in DOMAIN_DATA_MIGRATIONS_PRE17 {
            let missing_runner =
                run_pre17_data_migration(name, &pool, "dispatch-test-secret", Some(ctx), None)
                    .await
                    .ok_or("expected Some for domain migration")?;
            assert!(
                missing_runner.is_err(),
                "domain migration {name} must fail when no domain runner is provided"
            );
        }

        // Unknown migration names must return None (never silently succeed).
        assert!(run_pre17_data_migration(
            "NoSuchPre17Migration",
            &pool,
            "dispatch-test-secret",
            Some(ctx),
            Some(&runner),
        )
        .await
        .is_none());
        Ok(())
    }
}
