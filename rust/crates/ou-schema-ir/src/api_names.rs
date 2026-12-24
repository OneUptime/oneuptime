//! The names a model keeps in the API when its name on the screen changes (Node's
//! `ModelApiName`).
//!
//! The OpenAPI description tags a model with the singular name, and Terraform names its resource
//! after the tag. The MCP server names its tools after both. People wrote these names into
//! configurations, scripts and the lists of tools their agents may use, so they stay.

use crate::PgTableDescriptor;

/// The tables whose name on the screen changed, each with the singular and the plural name the
/// API keeps.
const KEPT_NAMES: [(&str, &str, &str); 21] = [
    (
        "DockerSwarmCluster",
        "DockerSwarm Cluster",
        "DockerSwarm Clusters",
    ),
    (
        "DockerSwarmClusterLabelRule",
        "DockerSwarm Cluster Label Rule",
        "DockerSwarm Cluster Label Rules",
    ),
    (
        "DockerSwarmClusterOwnerRule",
        "DockerSwarm Cluster Owner Rule",
        "DockerSwarm Cluster Owner Rules",
    ),
    (
        "DockerSwarmClusterOwnerTeam",
        "DockerSwarm Cluster Team Owner",
        "DockerSwarm Cluster Team Owners",
    ),
    (
        "DockerSwarmClusterOwnerUser",
        "DockerSwarm Cluster User Owner",
        "DockerSwarm Cluster User Owners",
    ),
    (
        "OnCallDutyPolicy",
        "On-Call Policy",
        "On-Call Duty Policies",
    ),
    (
        "OnCallDutyPolicyEscalationRuleSchedule",
        "Schedule's On-Call Duty Escalation Rule",
        "Schedule's On-Call Duty Escalation Rules",
    ),
    (
        "OnCallDutyPolicyEscalationRuleTeam",
        "Team On-Call Duty Escalation Rule",
        "Team On-Call Duty Escalation Rules",
    ),
    (
        "OnCallDutyPolicyEscalationRuleUser",
        "User's On-Call Duty Escalation Rule",
        "User's On-Call Duty Escalation Rules",
    ),
    (
        "OnCallDutyPolicyExecutionLog",
        "On-Call Duty Execution Log",
        "On-Call Duty Execution Log",
    ),
    (
        "OnCallDutyPolicyExecutionLogTimeline",
        "On-Call Duty Execution Log Timeline",
        "On-Call Duty Execution Log Timeline",
    ),
    (
        "OnCallDutyPolicyFeed",
        "On Call Duty Policy Feed",
        "On Call Duty Policy Feeds",
    ),
    (
        "OnCallDutyPolicyOwnerTeam",
        "OnCallDutyPolicy Team Owner",
        "OnCallDutyPolicy Team Owners",
    ),
    (
        "OnCallDutyPolicyOwnerUser",
        "OnCallDutyPolicy User Owner",
        "OnCallDutyPolicy User Owners",
    ),
    (
        "OnCallDutyPolicySchedule",
        "On-Call Policy Schedule",
        "On-Call Duty Policy Schedules",
    ),
    (
        "OnCallDutyPolicyTimeLog",
        "On Call Time Log",
        "On Call Time Logs",
    ),
    (
        "ScheduledMaintenance",
        "Scheduled Maintenance Event",
        "Scheduled Maintenance Events",
    ),
    (
        "ScheduledMaintenanceInternalNote",
        "Scheduled Event Internal Note",
        "Scheduled Event Internal Notes",
    ),
    (
        "ScheduledMaintenancePublicNote",
        "Scheduled Event Public Note",
        "Scheduled Event Public Notes",
    ),
    (
        "TelemetryIngestionKey",
        "Telemetry Ingestion Key",
        "Telemetry Ingestion Keys",
    ),
    (
        "TelemetryIngestionKeyRefusal",
        "Telemetry Ingestion Key Refusal",
        "Telemetry Ingestion Key Refusals",
    ),
];

/// The singular and the plural name the API keeps for `table`, if its name on the screen changed.
fn kept_names(table: &PgTableDescriptor) -> Option<(&'static str, &'static str)> {
    KEPT_NAMES
        .iter()
        .find(|(name, _, _)| *name == table.table_name)
        .map(|(_, singular, plural)| (*singular, *plural))
}

/// The singular name the API, Terraform and the MCP server use for `table`.
pub fn api_singular_name(table: &PgTableDescriptor) -> &'static str {
    match kept_names(table) {
        Some((singular, _)) => singular,
        None if table.singular_name.is_empty() => table.table_name,
        None => table.singular_name,
    }
}

/// The plural name the MCP server's list and count tools use for `table`.
pub fn api_plural_name(table: &PgTableDescriptor) -> &'static str {
    kept_names(table).map_or(table.plural_name, |(_, plural)| plural)
}

#[cfg(test)]
mod tests {
    use super::{api_plural_name, api_singular_name, KEPT_NAMES};
    use crate::{find_pg_table, PG_TABLES};

    #[test]
    fn a_renamed_table_keeps_its_names_and_the_others_have_those_of_the_screen() {
        for (name, singular, plural) in KEPT_NAMES {
            let table = find_pg_table(name);
            assert_eq!(table.map(api_singular_name), Some(singular));
            assert_eq!(table.map(api_plural_name), Some(plural));
        }
        let monitor = find_pg_table("Monitor");
        assert_eq!(monitor.map(api_singular_name), Some("Monitor"));
        assert_eq!(monitor.map(api_plural_name), Some("Monitors"));
        // A table without a name for people goes by its own.
        let mut nameless = PG_TABLES[0];
        nameless.singular_name = "";
        assert_eq!(api_singular_name(&nameless), PG_TABLES[0].table_name);
    }
}
