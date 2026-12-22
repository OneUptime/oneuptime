//! Exhaustive behavioral unit tests covering `ask_ai/prompt.rs`.

use chrono::{TimeZone, Utc};

use super::super::page_context::{PageContext, Subresource};
use super::*;

const ALL_READ_TOOLS: &[&str] = &[
    "query_incidents",
    "get_ai_investigation",
    "get_incident_timeline",
    "search_incidents",
    "query_alerts",
    "get_alert_timeline",
    "search_alerts",
    "query_monitors",
    "query_scheduled_maintenance",
    "query_traces",
    "get_trace",
    "search_logs",
    "log_histogram",
    "query_metrics",
    "baseline_anomaly",
    "lookup_context",
    "query_rum_applications",
    "query_rum_web_vitals",
    "top_exceptions",
    "find_code_for_exception",
    "query_ai_insights",
    "recent_changes",
    "query_cloud_accounts",
    "query_cloud_resource",
    "query_workflows",
    "query_status_pages",
    "query_status_page_announcements",
    "query_on_call_policies",
    "query_on_call_pages",
    "get_on_call_status",
    "query_teams",
    "query_runbooks",
    "query_slos",
    "query_telemetry_resources",
    "query_resource_telemetry",
    "query_network_transceivers",
    "query_containers",
    "find_dashboard_page",
    "who_is_told",
];

fn all_tools_vec() -> Vec<String> {
    ALL_READ_TOOLS.iter().map(|s| (*s).to_string()).collect()
}

fn fixed_time() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 1, 14, 30, 0)
        .single()
        .unwrap_or_default()
}

#[test]
fn covers_every_entity_area_and_resource_page_context_variant() {
    let offered = all_tools_vec();
    let entity_kinds = [
        "Incident",
        "Alert",
        "Monitor",
        "ScheduledMaintenanceEvent",
        "TelemetryService",
        "RumApplication",
        "Trace",
        "Exception",
        "AIInsight",
        "CloudAccount",
        "Workflow",
        "StatusPage",
        "OnCallPolicy",
        "OnCallSchedule",
        "Team",
        "Runbook",
        "Slo",
        "Dashboard",
        "SecurityCase",
        "DataStore",
        "DataSecurityIssue",
        "DataTable",
        "IncomingCallPolicy",
        "Form",
    ];
    for kind in entity_kinds {
        let page = PageContext {
            kind: kind.to_string(),
            entity_id: Some("11111111-1111-1111-1111-111111111111".to_string()),
            entity_title: Some("Sample".to_string()),
            resource_type: None,
            subresource: None,
            page: Some(format!("/dashboard/:projectId/{kind}")),
        };
        let text = build_system_prompt(&PromptInputs {
            now: fixed_time(),
            offered_tools: &offered,
            offered_actions: &[],
            page_context: Some(&page),
            language: None,
            permission_mode: PermissionMode::AskForApproval,
            timezone: None,
            chat_app: None,
        });
        assert!(
            text.contains("## Current page context"),
            "missing section for entity kind {kind}"
        );
        assert!(text.contains(&format!("/dashboard/:projectId/{kind}")));
    }

    let area_kinds = [
        "Home",
        "IncidentsList",
        "AlertsList",
        "MonitorsList",
        "ScheduledMaintenanceList",
        "LogsExplorer",
        "TracesExplorer",
        "MetricsExplorer",
        "ExceptionsList",
        "RumApplications",
        "TelemetryServicesList",
        "AIInsightsList",
        "OnCall",
        "StatusPagesList",
        "CloudAccountsList",
        "ProjectSettings",
        "UserSettings",
        "CreateForm",
        "ProfilesExplorer",
        "SecurityEvents",
        "DataSecurity",
    ];
    for kind in area_kinds {
        let page = PageContext {
            kind: kind.to_string(),
            entity_id: None,
            entity_title: None,
            resource_type: None,
            subresource: None,
            page: None,
        };
        let text = build_system_prompt(&PromptInputs {
            now: fixed_time(),
            offered_tools: &offered,
            offered_actions: &[],
            page_context: Some(&page),
            language: None,
            permission_mode: PermissionMode::AskForApproval,
            timezone: None,
            chat_app: None,
        });
        assert!(
            text.contains("## Current page context"),
            "missing section for area kind {kind}"
        );
    }

    // Resource contexts: NetworkDevice, CloudResource, DockerHost, PodmanHost (with & without entity_id, plus subresource).
    for rtype in ["NetworkDevice", "CloudResource", "DockerHost", "PodmanHost"] {
        for with_id in [true, false] {
            let page = PageContext {
                kind: if with_id { "Resource" } else { "ResourcesList" }.to_string(),
                entity_id: with_id.then(|| "22222222-2222-2222-2222-222222222222".to_string()),
                entity_title: with_id.then(|| "edge-01".to_string()),
                resource_type: Some(rtype.to_string()),
                subresource: with_id.then(|| Subresource {
                    kind: "Pod".to_string(),
                    key: Some("web-1".to_string()),
                    namespace: Some("prod".to_string()),
                }),
                page: None,
            };
            let text = build_system_prompt(&PromptInputs {
                now: fixed_time(),
                offered_tools: &offered,
                offered_actions: &[],
                page_context: Some(&page),
                language: None,
                permission_mode: PermissionMode::AskForApproval,
                timezone: None,
                chat_app: None,
            });
            assert!(text.contains("query_telemetry_resources"), "{rtype}");
            if with_id {
                assert!(text.contains("Child names are UI hints"), "{rtype}");
            }
        }
    }

    // Unknown entity kind and unknown resource_type produce no page context section.
    for unknown in [
        PageContext {
            kind: "UnknownKind".to_string(),
            entity_id: None,
            entity_title: None,
            resource_type: None,
            subresource: None,
            page: None,
        },
        PageContext {
            kind: "Resource".to_string(),
            entity_id: Some("1".to_string()),
            entity_title: None,
            resource_type: Some("NotAResource".to_string()),
            subresource: None,
            page: None,
        },
    ] {
        let text = build_system_prompt(&PromptInputs {
            now: fixed_time(),
            offered_tools: &offered,
            offered_actions: &[],
            page_context: Some(&unknown),
            language: None,
            permission_mode: PermissionMode::AskForApproval,
            timezone: None,
            chat_app: None,
        });
        assert!(!text.contains("## Current page context"));
    }
}

#[test]
fn covers_action_list_setup_workflows_language_timezone_and_run_prompt() {
    let offered = all_tools_vec();
    let all_actions: Vec<String> = [
        "set_up_website_monitoring",
        "set_up_monitor",
        "set_up_paging",
        "add_to_on_call_policy",
        "set_how_to_reach_me",
        "invite_people",
        "create_slo",
        "create_workflow",
        "update_workflow",
        "check_workflow_draft",
        "unknown_action",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();

    let prompt = build_system_prompt(&PromptInputs {
        now: fixed_time(),
        offered_tools: &offered,
        offered_actions: &all_actions,
        page_context: None,
        language: Some("fr"),
        permission_mode: PermissionMode::AskForApproval,
        timezone: Some("America/New_York"),
        chat_app: None,
    });
    assert!(prompt.contains("French"));
    assert!(prompt.contains("America/New_York"));
    assert!(prompt.contains("update_workflow"));
    assert!(prompt.contains("set_how_to_reach_me"));
    assert!(prompt.contains("invite_people"));
    assert!(prompt.contains("create_slo"));

    // Empty offered tools -> tells the model no read tool is offered.
    let empty_prompt = build_system_prompt(&PromptInputs {
        now: fixed_time(),
        offered_tools: &[],
        offered_actions: &[],
        page_context: None,
        language: None,
        permission_mode: PermissionMode::AskForApproval,
        timezone: None,
        chat_app: None,
    });
    assert!(empty_prompt.contains("No tool that reads this project's data is offered"));

    // action_list with 0, 1, 2, and 3 categories (workflows, operational, setup).
    assert_eq!(action_list(&[]), "");
    assert!(!action_list(&["set_up_slo".to_string()]).contains(" and "));
    assert!(
        action_list(&["create_workflow".to_string(), "set_up_slo".to_string()]).contains(" and ")
    );
    assert!(action_list(&[
        "create_workflow".to_string(),
        "update_workflow".to_string(),
        "acknowledge_incident".to_string(),
        "set_up_slo".to_string()
    ])
    .contains(", and "));

    // Autonomous run system prompt is read-only.
    let run_prompt = build_run_system_prompt(fixed_time(), &offered);
    assert!(run_prompt.contains("You are READ-ONLY in this run"));
}
