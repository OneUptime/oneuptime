//! The order the records' tools are listed in: Node's, the order of its models. A program that
//! keeps or shows only the first tools goes on keeping the same ones.

/// The tables whose records have tools, in that order.
const TABLES_IN_ORDER: [&str; 77] = [
    "Team",
    "Label",
    "SecurityCase",
    "SecurityCaseNote",
    "SecurityCaseTask",
    "SecurityCaseEvidence",
    "SecurityCasePriority",
    "SecurityCaseStatus",
    "SecurityDetection",
    "SecurityPlaybook",
    "DataStore",
    "DataStoreFinding",
    "DataStoreAccess",
    "DataSecurityIdentity",
    "DataSecurityFlow",
    "DataSecurityIssue",
    "DataSecurityScan",
    "DataSecurityCustomDataType",
    "DataSecurityCheckSetting",
    "DataSecurityComplianceSetting",
    "DataSecurityResidencyRule",
    "DataSecuritySetting",
    "DataAsset",
    "DataCheck",
    "DataPipeline",
    "DataProduct",
    "DataBiConnection",
    "DataDashboard",
    "DataWarehouseJob",
    "DataReconciliation",
    "DataObservabilitySetting",
    "StatusPage",
    "OnCallDutyPolicy",
    "Monitor",
    "MonitorStatus",
    "IncidentState",
    "Incident",
    "IncidentStateTimeline",
    "IncidentInternalNote",
    "IncidentPublicNote",
    "IncidentSeverity",
    "IncidentPostmortemStatus",
    "IncidentPostmortemActionItem",
    "IncidentPostmortemComment",
    "IncidentPostmortemVersion",
    "AlertState",
    "Alert",
    "AlertStateTimeline",
    "AlertInternalNote",
    "AlertSeverity",
    "IncidentAlert",
    "ServiceLevelObjective",
    "MonitorStatusTimeline",
    "StatusPageAnnouncement",
    "ScheduledMaintenanceState",
    "ScheduledMaintenance",
    "ScheduledMaintenanceStateTimeline",
    "Workflow",
    "Runbook",
    "OnCallDutyPolicySchedule",
    "Service",
    "Host",
    "CloudBudget",
    "CloudCostView",
    "CloudCostGroup",
    "CloudCostLineItem",
    "CloudRequiredTag",
    "CloudCostReport",
    "LogItemV3",
    "SpanItemV3",
    "MetricItemV3",
    "ExceptionItemV3",
    "MonitorLogV4",
    "KubernetesCostAllocationV1",
    "SecurityEventItemV1",
    "ChangeEventV1",
    "ThreatIntelIndicatorItemV1",
];

/// Where the tools of `table` come. A table the list does not name comes after all it names.
pub(crate) fn place_of(table: &str) -> usize {
    TABLES_IN_ORDER
        .iter()
        .position(|name| *name == table)
        .unwrap_or(TABLES_IN_ORDER.len())
}

#[cfg(test)]
mod tests {
    use super::TABLES_IN_ORDER;
    use ou_schema_ir::{ch_tables, pg_tables};

    #[test]
    fn every_table_with_tools_has_its_place() {
        let records = pg_tables()
            .iter()
            .filter(|table| table.enable_mcp && table.crud_api_path.is_some())
            .map(|table| table.table_name);
        let telemetry = ch_tables()
            .iter()
            .filter(|table| table.enable_mcp && table.crud_api_path.is_some())
            .map(|table| table.table_name);
        let mut with_tools: Vec<&str> = records.chain(telemetry).collect();
        let mut in_order = TABLES_IN_ORDER.to_vec();
        with_tools.sort_unstable();
        in_order.sort_unstable();
        assert_eq!(
            with_tools, in_order,
            "put a new table where its tools should be listed"
        );
    }
}
