//! Shared canonical table lists held directly to the compiled Schema IR (`#21821`).
//!
//! Placing these lists once in `ou-schema-ir` prevents sibling crates (`ou-app`, `ou-codegen`,
//! `ou-cli`, `ou-telemetry-jobs`, `ou-analytics-api`) from maintaining duplicate hand-kept copies
//! that drift when a new model is added.

/// Resource tables carrying per-resource telemetry retention columns
/// (`retainTelemetryDataForDays` / `telemetryRetentionConfig`).
pub const TELEMETRY_RETENTION_RESOURCE_TABLES: &[&str] = &[
    "CephCluster",
    "CloudResource",
    "DatabaseServer",
    "DockerHost",
    "DockerSwarmCluster",
    "Host",
    "IoTFleet",
    "KubernetesCluster",
    "OpenStackCloud",
    "PodmanHost",
    "ProxmoxCluster",
    "RumApplication",
    "ServerlessFunction",
    "Service",
    "StorageArray",
    "VMwareVCenter",
    "XcpNgPool",
];

/// Tables whose services refuse `POST <path>/count-by-group`
/// (Node 18.7.6 `DeveloperDocs/CountByGroupFacts.ts`).
pub const COUNT_BY_GROUP_REFUSED_TABLES: &[&str] = &[
    "AIAgentTaskPullRequest",
    "AIConversation",
    "AIConversationMessage",
    "AIRun",
    "AIRunEvent",
    "Alert",
    "AlertEpisode",
    "AlertEpisodeFeed",
    "AlertEpisodeInternalNote",
    "AlertEpisodeMember",
    "AlertEpisodeOwnerTeam",
    "AlertEpisodeOwnerUser",
    "AlertEpisodeStateTimeline",
    "AlertFeed",
    "AlertInternalNote",
    "AlertMeasurementValue",
    "AlertOwnerTeam",
    "AlertOwnerUser",
    "AlertStateTimeline",
    "AlertVideoCall",
    "ApiKey",
    "AutoRemediationDecision",
    "AutoRemediationSuggestion",
    "BackupSetting",
    "BillingInvoice",
    "BillingPaymentMethod",
    "CallLog",
    "DataAlert",
    "EmailLog",
    "File",
    "GlobalConfig",
    "IncidentAlert",
    "IncidentEpisode",
    "IncidentEpisodeFeed",
    "IncidentEpisodeInternalNote",
    "IncidentEpisodeMember",
    "IncidentEpisodeOwnerTeam",
    "IncidentEpisodeOwnerUser",
    "IncidentEpisodePublicNote",
    "IncidentEpisodeRoleMember",
    "IncidentEpisodeStateTimeline",
    "IncidentFeed",
    "IncidentInternalNote",
    "IncidentMeasurementValue",
    "IncidentMember",
    "IncidentOwnerTeam",
    "IncidentOwnerUser",
    "IncidentPostmortemActionItem",
    "IncidentPostmortemComment",
    "IncidentPostmortemVersion",
    "IncidentPublicNote",
    "IncidentSla",
    "IncidentStateTimeline",
    "IncidentVideoCall",
    "LlmLog",
    "MetricType",
    "OnCallDutyPolicyExecutionLog",
    "OnCallDutyPolicyExecutionLogTimeline",
    "Project",
    "PushNotificationLog",
    "RunbookExecution",
    "RunnerJob",
    "SecurityBlocklistFeed",
    "SmsLog",
    "TableView",
    "TelegramLog",
    "TelemetryExceptionActivity",
    "UserTotpAuth",
    "VercelMarketplaceInstallation",
    "WebhookLog",
    "WhatsAppLog",
    "WorkspaceNotificationLog",
    "WorkspaceUserAuthToken",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{find_pg_table, pg_tables};
    use std::collections::BTreeSet;

    #[test]
    fn telemetry_retention_resource_tables_match_every_schema_table_with_retention_column() {
        // Every table carrying `retainTelemetryDataForDays` is a telemetry-retention resource
        // except the billing ledger record `TelemetryUsageBilling`.
        const NON_RESOURCE_RETENTION_TABLES: &[&str] = &["TelemetryUsageBilling"];

        let schema_tables: BTreeSet<&str> = pg_tables()
            .iter()
            .filter(|t| t.find_column("retainTelemetryDataForDays").is_some())
            .map(|t| t.table_name)
            .filter(|t| !NON_RESOURCE_RETENTION_TABLES.contains(t))
            .collect();
        let listed: BTreeSet<&str> = TELEMETRY_RETENTION_RESOURCE_TABLES
            .iter()
            .copied()
            .collect();

        assert_eq!(
            listed.len(),
            TELEMETRY_RETENTION_RESOURCE_TABLES.len(),
            "duplicate entries in TELEMETRY_RETENTION_RESOURCE_TABLES"
        );
        assert_eq!(
            listed, schema_tables,
            "TELEMETRY_RETENTION_RESOURCE_TABLES is out of step with tables having retainTelemetryDataForDays"
        );
    }

    #[test]
    fn count_by_group_refused_tables_are_valid_sorted_and_cover_private_record_parts() {
        let mut sorted = COUNT_BY_GROUP_REFUSED_TABLES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(
            sorted, COUNT_BY_GROUP_REFUSED_TABLES,
            "COUNT_BY_GROUP_REFUSED_TABLES must stay sorted and deduplicated"
        );

        for &table_name in COUNT_BY_GROUP_REFUSED_TABLES {
            assert!(
                find_pg_table(table_name).is_some(),
                "{table_name} in COUNT_BY_GROUP_REFUSED_TABLES is not in pg_tables()"
            );
        }

        // Every table whose `@CanAccessIfCanReadOn` targets a private-record table must refuse
        // count-by-group so callers cannot infer private records through grouped counts.
        const PRIVATE_RECORDS: &[&str] = &["Incident", "Alert", "IncidentEpisode", "AlertEpisode"];
        let listed: BTreeSet<&str> = COUNT_BY_GROUP_REFUSED_TABLES.iter().copied().collect();
        for table in pg_tables() {
            let Some(rel_name) = table.can_access_if_can_read_on else {
                continue;
            };
            let points_to_private = table
                .relations()
                .iter()
                .any(|r| r.property_name == rel_name && PRIVATE_RECORDS.contains(&r.target_table));
            if points_to_private {
                assert!(
                    listed.contains(table.table_name),
                    "private-record part {} must be in COUNT_BY_GROUP_REFUSED_TABLES",
                    table.table_name
                );
            }
        }
    }
}
