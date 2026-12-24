//! The tools OneUptime AI alone has: Ask AI and the chat read with them as the person who asks,
//! an investigation as OneUptime itself ([`super::shared`]). No MCP client is offered them, as in
//! Node: `tools.json` does not hold them.

mod clouds;
mod maintenance;
mod probes;
mod security_cases;
mod status_pages;
mod teams;

use ou_db_pg::server_products::ProductKey;
use serde_json::{Map, Value};

use super::serialize::{HIDE_ALL, KEEP_OBSERVABLES};
use super::{Gate, Tool};
pub use status_pages::StatusPageAddresses;

/// A tool OneUptime AI alone has.
pub(super) struct AiOnlyTool {
    pub(super) tool: Tool,
    /// The arguments it takes: any other is dropped before it reads one.
    arguments: &'static [&'static str],
}

impl AiOnlyTool {
    /// What of `given` the tool takes.
    pub(super) fn taken(&self, given: &Map<String, Value>) -> Map<String, Value> {
        given
            .iter()
            .filter(|(key, _)| self.arguments.contains(&key.as_str()))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect()
    }
}

/// The tool `name`, when it is one of these.
pub(super) fn named(name: &str) -> Option<&'static AiOnlyTool> {
    TOOLS.iter().find(|own| own.tool.name == name)
}

static TOOLS: &[AiOnlyTool] = &[
    AiOnlyTool {
        tool: Tool {
            name: "query_probes",
            gate: Gate::ReadsTable("Probe"),
            products: &[],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(probes::query_probes(read, args)),
        },
        arguments: &["includeGlobalProbes", "limit", "skip"],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_status_pages",
            gate: Gate::ReadsTable("StatusPage"),
            products: &[ProductKey::StatusPages],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(status_pages::query_status_pages(read, args)),
        },
        arguments: &["statusPageId", "limit", "skip"],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_status_page_announcements",
            gate: Gate::ReadsTable("StatusPageAnnouncement"),
            products: &[ProductKey::StatusPages],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(status_pages::query_announcements(read, args)),
        },
        arguments: &["statusPageId", "withinDays", "limit", "skip"],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_scheduled_maintenance",
            gate: Gate::ReadsTable("ScheduledMaintenance"),
            products: &[ProductKey::ScheduledMaintenance],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(maintenance::query_scheduled_maintenance(read, args)),
        },
        arguments: &[
            "scheduledMaintenanceId",
            "pastDays",
            "upcomingDays",
            "limit",
            "skip",
        ],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_teams",
            gate: Gate::ReadsTable("Team"),
            products: &[],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(teams::query_teams(read, args)),
        },
        arguments: &["teamId", "limit", "skip"],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_cloud_resource",
            gate: Gate::ReadsTable("CloudResource"),
            products: &[ProductKey::Cloud],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(clouds::query_cloud_resource(read, args)),
        },
        arguments: &["cloudResourceId"],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_cloud_accounts",
            gate: Gate::ReadsTable("CloudAccount"),
            products: &[ProductKey::Cloud],
            redaction: HIDE_ALL,
            run: |read, args| Box::pin(clouds::query_cloud_accounts(read, args)),
        },
        arguments: &[
            "cloudAccountRecordId",
            "provider",
            "search",
            "limit",
            "skip",
        ],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_security_cases",
            gate: Gate::ReadsTable("SecurityCase"),
            products: &[ProductKey::SecurityEvents],
            redaction: KEEP_OBSERVABLES,
            run: |read, args| Box::pin(security_cases::query_security_cases(read, args)),
        },
        arguments: &["securityCaseId", "status", "entity", "limit", "skip"],
    },
    AiOnlyTool {
        tool: Tool {
            name: "query_security_playbooks",
            gate: Gate::ReadsTable("SecurityPlaybook"),
            products: &[ProductKey::SecurityEvents],
            redaction: KEEP_OBSERVABLES,
            run: |read, args| Box::pin(security_cases::query_security_playbooks(read, args)),
        },
        arguments: &["limit", "skip"],
    },
];

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::read::object;
    use super::*;

    #[test]
    fn no_mcp_client_is_offered_a_tool_of_oneuptime_ai_s_own() {
        let offered: Vec<String> = super::super::descriptors()
            .into_iter()
            .map(|tool| tool.name)
            .collect();
        for own in TOOLS {
            let name = own.tool.name;
            assert!(!offered.iter().any(|offered| offered == name), "{name}");
            assert!(
                !super::super::TOOLS.iter().any(|tool| tool.name == name),
                "{name}"
            );
            assert_eq!(
                TOOLS.iter().filter(|tool| tool.tool.name == name).count(),
                1,
                "{name}"
            );
        }
    }

    #[test]
    fn a_tool_reads_only_the_arguments_it_takes() {
        let teams = named("query_teams").map(|own| {
            own.taken(&object(
                json!({ "teamId": "a", "skip": 5, "projectId": "b" }),
            ))
        });
        assert_eq!(teams, Some(object(json!({ "teamId": "a", "skip": 5 }))));
        assert!(named("query_monitors").is_none());
    }
}
