//! Complete OneUptime AI tool metadata catalog (106 catalog tools + 8 run-only tools).

use super::*;
use crate::data_security_actions::{
    DATA_SECURITY_ACTIONS, DRAFT_RULE_DESCRIPTION, QUERY_PROPOSALS_DESCRIPTION,
};
use crate::llm::LLMToolDefinition;
use crate::record_actions::RECORD_ACTIONS;
use crate::workflow_reads::QUERY_WORKFLOWS;
use serde_json::json;

/// The files a commit writes (`FileChangesSchema`).
fn file_changes_schema() -> Value {
    json!({
        "type": "array",
        "description": "The files to write. Each entry replaces that file's ENTIRE contents, so send the complete new file, not a diff or a fragment. Read the file with read_code_file first so you do not destroy code you never saw.",
        "items": {
            "type": "object",
            "properties": {
                "filePath": {"type": "string", "description": "Repository-relative path, e.g. 'src/billing/charge.ts'. A path that does not exist yet creates a new file."},
                "content": {"type": "string", "description": "The complete new contents of the file."}
            },
            "required": ["filePath", "content"]
        }
    })
}

fn observability_and_ops_read_tools() -> Vec<AiToolMetadata> {
    vec![
        read_tool("lookup_context", "Discover what exists in this project so other tools can be called with exact identifiers: telemetry services (name \u{2192} ID), metric names, and attribute keys for logs/traces/metrics \u{2014} for one metric too, to know what query_metrics can filter or group it by. ALWAYS resolve a service name to its ID here before filtering other tools by service.", json!({
            "type": {"type": "string", "enum": ["services", "metricNames", "attributeKeys"], "description": "What to look up (required)."},
            "nameSearch": {"type": "string", "description": "Filter results whose name contains this text."},
            "telemetryType": {"type": "string", "enum": ["Log", "Trace", "Metric", "Exception"], "description": "For attributeKeys lookups: which signal's attribute keys to list."},
            "metricName": {"type": "string", "description": "For attributeKeys lookups of telemetryType Metric: only the keys of this metric (e.g. state and cpu for system.cpu.utilization)."}
        }), &["type"]),
        read_tool("query_incidents", "List or inspect incidents in this project with current state, severity, affected monitors, and owners.", json!({
            "incidentId": {"type": "string"},
            "state": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "skip": {"type": "integer", "minimum": 0}
        }), &[]),
        read_tool("search_incidents", "Search past and active incidents across title, description, root cause, and postmortem notes.", json!({
            "searchText": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100}
        }), &["searchText"]),
        read_tool("get_incident_timeline", "Read chronological state transitions, internal/public notes, and feed events for one incident.", json!({
            "incidentId": {"type": "string"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 200}
        }), &["incidentId"]),
        read_tool("get_alert_timeline", "Read chronological state transitions, internal notes, and feed events for one alert.", json!({
            "alertId": {"type": "string"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 200}
        }), &["alertId"]),
        read_tool("query_alerts", "List or inspect alerts in this project with current state, severity, monitor, and owners.", json!({
            "alertId": {"type": "string"},
            "state": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "skip": {"type": "integer", "minimum": 0}
        }), &[]),
        read_tool("search_alerts", "Search past and active alerts across title, description, root cause, and notes.", json!({
            "searchText": {"type": "string"},
            "createdWithinHours": {"type": "number"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100}
        }), &["searchText"]),
        read_tool("query_monitors", "List monitors with current status, operational state, and recent status transitions.", json!({
            "monitorId": {"type": "string"},
            "nameSearch": {"type": "string"},
            "monitorStatusName": {"type": "string"},
            "problemsOnly": {"type": "boolean"},
            "limit": {"type": "integer", "minimum": 1, "maximum": 100},
            "skip": {"type": "integer", "minimum": 0}
        }), &[]),
        read_tool("query_rum_applications", "Discover Real User Monitoring (RUM) applications and their IDs in this project.", json!({
            "rumApplicationId": {"type": "string"},
            "nameSearch": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_rum_web_vitals", "Summarize RUM p75 Core Web Vitals (LCP, INP, CLS, FCP, TTFB) for a RUM application.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "rumApplicationId": {"type": "string"},
            "vital": {"type": "string"}
        }), &[]),
        read_tool("query_telemetry_resources", "Discover monitored infrastructure resources (hosts, Kubernetes clusters, Docker/Podman hosts, Swarm, Proxmox, VMware, Ceph, OpenStack, XCP-ng, databases, cloud resources, network devices, storage arrays, serverless, IoT).", json!({
            "resourceType": {"type": "string"},
            "resourceId": {"type": "string"},
            "search": {"type": "string"},
            "includeArchived": {"type": "boolean"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_resource_telemetry", "Query metrics, log severity volume or trace operation/error/latency summaries for one accessible infrastructure resource. Safely includes secondary resource membership. Metrics without metricName discover names seen in this resource/time window; with a name return a bounded trend (default) or whole-window summary. Filter metrics by attribute with attributes, and read one series per attribute value with groupBy. Host metrics split by an attribute (system.cpu.utilization and system.memory.* by state, system.filesystem.* by mountpoint) are read one series per value automatically. No raw log messages.", json!({
            "resourceType": {"type": "string", "enum": ["Host", "DockerHost", "PodmanHost", "KubernetesCluster", "DockerSwarmCluster", "ProxmoxCluster", "OpenStackCloud", "VMwareVCenter", "XcpNgPool", "CephCluster", "StorageArray", "ServerlessFunction", "CloudResource", "IoTFleet", "NetworkDevice", "DatabaseServer"]},
            "resourceId": {"type": "string"},
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "signal": {"type": "string", "enum": ["metrics", "logs", "traces"]},
            "metricName": {"type": "string"},
            "aggregationType": {"type": "string", "enum": ["Avg", "Min", "Max", "Sum", "Count", "P50", "P75", "P90", "P95", "P99"]},
            "attributes": {"type": "object"},
            "groupBy": {"type": "array", "items": {"type": "string"}},
            "mode": {"type": "string", "enum": ["trend", "summary"]},
            "severityText": {"type": "string"},
            "rootOnly": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &["resourceType", "resourceId", "signal"]),
        read_tool("query_containers", "List containers running or recently stopped on a Docker or Podman host with CPU/memory usage.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "resourceType": {"type": "string"},
            "resourceId": {"type": "string"},
            "sortBy": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_network_transceivers", "Inspect port-by-port SFP/QSFP optical transceiver health, rx power trends, and thresholds.", json!({
            "networkDeviceId": {"type": "string"},
            "interfaceName": {"type": "string"},
            "problemsOnly": {"type": "boolean"}
        }), &["networkDeviceId"]),
        read_tool("query_cloud_resource", "Inspect cloud provider metadata, tags, status, and relationships for one CloudResource.", json!({
            "cloudResourceId": {"type": "string"}
        }), &["cloudResourceId"]),
        read_tool("query_cloud_accounts", "List connected AWS, Azure, and GCP CloudAccount rows and their sync health.", json!({
            "cloudAccountRecordId": {"type": "string"},
            "provider": {"type": "string"},
            "search": {"type": "string"}
        }), &[]),
        read_tool("query_scheduled_maintenance", "List past, ongoing, and upcoming scheduled maintenance windows.", json!({
            "scheduledMaintenanceId": {"type": "string"},
            "pastDays": {"type": "number"},
            "upcomingDays": {"type": "number"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_on_call_policies", "List on-call duty policies and their escalation rules.", json!({
            "onCallPolicyId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("get_on_call_status", "Check who is currently on call for a schedule or on-call duty policy.", json!({
            "scheduleId": {"type": "string"},
            "onCallPolicyId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_on_call_pages", "List recent on-call duty policy executions and user page notifications.", json!({
            "onCallPolicyId": {"type": "string"},
            "incidentId": {"type": "string"},
            "alertId": {"type": "string"},
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_status_pages", "List status pages, attached resources, and subscriber counts.", json!({
            "statusPageId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_status_page_announcements", "List recent announcements published on status pages.", json!({
            "statusPageId": {"type": "string"},
            "withinDays": {"type": "number"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_slos", "List Service Level Objectives with target attainment, current compliance, and error budget burn.", json!({
            "sloId": {"type": "string"},
            "sloStatus": {"type": "string"},
            "includeArchived": {"type": "boolean"},
            "nameSearch": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("query_runbooks", "List operational runbooks and their recent execution history.", json!({
            "runbookId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool(QUERY_WORKFLOWS, "Query automation workflows in this project. List mode returns each workflow (name, description, enabled) with its recent run outcomes \u{2014} last run status/time and how many of the recent runs failed. Archived workflows are left out of the list, as they never run. Pass workflowId (from the list mode `id` field) to get detail mode: the workflow plus its most recent runs (status, startedAt, completedAt, duration) including the tail of the run log for failed runs \u{2014} use that to answer 'why did this workflow fail?'. A run marked testRun was started by a person from the Builder while the workflow was turned off, not by its trigger. With includeSteps, detail mode also gives the workflow's steps and connections, as update_workflow takes them. A saved secret reads [hidden].", json!({
            "workflowId": {"type": "string", "description": "Get one workflow by its ID, with its recent runs and failure logs."},
            "runsLimit": {"type": "number", "description": "Detail mode only: maximum recent runs to return (default 10, max 20)."},
            "includeSteps": {"type": "boolean", "description": "Detail mode only: also give the workflow's steps and connections, to change them with update_workflow."},
            "limit": {"type": "number", "description": "Maximum workflows to return (default 10, max 25)."},
            "skip": {"type": "number", "description": "List mode pagination: how many workflows to skip (default 0, max 500)."}
        }), &[]),
        workflow_read_tool(crate::setup_actions::workflow::FIND_WORKFLOW_COMPONENTS),
        workflow_read_tool(crate::setup_actions::workflow::CHECK_WORKFLOW_DRAFT),
        read_tool("query_probes", "List monitoring probes, connection statuses, versions, and assigned monitors.", json!({
            "limit": {"type": "integer"},
            "includeGlobalProbes": {"type": "boolean"}
        }), &[]),
        read_tool("query_teams", "List teams in this project and their members.", json!({
            "teamId": {"type": "string"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("who_is_told", "Who is told when a monitor goes down, and where that breaks: for each of the monitor's criteria, what it opens and the title it opens it with, who it emails, the on-call rules that match it, which on-call policies it pages and what runs each, who their first level reaches right now and by what (SMS, call, email, push) or why someone can't be paged, and each break in the chain (a policy no rule runs, a person a page can't reach, SMS switched off, ...). The same answer as the monitor's 'When this goes down'. Use it for 'who is told when example.com goes down?', 'will anyone get paged?', and after setting a monitor up. Name the monitor by its name, its address or its id.", json!({
            "monitor": {"type": "string", "description": "The monitor, by its name ('example.com'), its address ('https://example.com') or its id."}
        }), &["monitor"]),
        read_tool("get_setup_health", "This project's Setup health: what in its setup would stop the right people from being told when something breaks - a monitor that pages nobody, alerts while only incidents have on-call rules, an on-call policy nothing runs or that reaches nobody, a responder who cannot be paged, SMS or calls switched off, an empty balance, a server that cannot send email, the project's own Twilio config or mail server failing, a Slack or Microsoft Teams connection or a notification rule's channel that refuses OneUptime's posts, a schedule with nobody on call, an owner the Created email of an incident or alert cannot reach (someone who left the project, a team with nobody in it, a team of another project), a status page that shows no monitor, a custom domain whose CNAME or SSL certificate keeps its status page, dashboard, or form from opening, an ingestion key no data has arrived with - worst first, each with the page that fixes it. Answers \"is my setup OK?\" and \"why was nobody paged?\". Levels: pages_will_not_arrive, worth_fixing, suggestion. Findings the team dismissed on purpose are left out unless includeDismissed is true. The citation of this result opens the Setup Health page: cite it when you answer from it.", json!({
            "includeDismissed": {"type": "boolean", "description": "Also list the findings the team dismissed on purpose, with their reasons."}
        }), &[]),
        read_tool("search_docs", "Search OneUptime product documentation pages.", json!({
            "query": {"type": "string"},
            "language": {"type": "string"},
            "limit": {"type": "integer"}
        }), &["query"]),
        read_tool("read_docs", "Read a OneUptime documentation page or section.", json!({
            "page": {"type": "string"},
            "section": {"type": "string"},
            "language": {"type": "string"}
        }), &["page"]),
        read_tool("find_dashboard_page", "Locate the exact OneUptime Dashboard URL path for a task or record.", json!({
            "query": {"type": "string"},
            "place": {"type": "string"},
            "recordType": {"type": "string"},
            "recordId": {"type": "string"}
        }), &[]),
        read_tool("get_ai_investigation", "Read an existing AI investigation run, TL;DR summary, confidence, and evidence events.", json!({
            "incidentId": {"type": "string"},
            "alertId": {"type": "string"},
            "investigationId": {"type": "string"}
        }), &[]),
        read_tool("query_ai_insights", "List recent preventive AI Insights and anomaly detections for this project.", json!({
            "insightId": {"type": "string"},
            "serviceId": {"type": "string"},
            "status": {"type": "string"},
            "lookbackDays": {"type": "number"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
    ]
}

fn security_data_and_telemetry_read_tools() -> Vec<AiToolMetadata> {
    vec![
        read_tool("query_data_stores", "List Data Security data stores with sensitivity, exposure, and findings counts.", json!({
            "dataStoreId": {"type": "string"},
            "sensitivity": {"type": "string"},
            "dataType": {"type": "string"},
            "exposure": {"type": "string"},
            "provider": {"type": "string"},
            "name": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_data_security_issues", "List Data Security posture issues by status, severity, check, or data store.", json!({
            "dataSecurityIssueId": {"type": "string"},
            "status": {"type": "string"},
            "severity": {"type": "string"},
            "dataStoreId": {"type": "string"},
            "checkId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_data_store_access", "Inspect principals with access to Data Security data stores.", json!({
            "dataStoreId": {"type": "string"},
            "principal": {"type": "string"},
            "externalOnly": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("query_data_security_proposals", QUERY_PROPOSALS_DESCRIPTION, json!({
            "which": {"type": "string", "enum": ["waiting", "data-types"], "description": "Which proposals: \"waiting\" (default) or \"data-types\" (the data types found that scans do not look for yet)."},
            "dataSecurityIssueId": {"type": "string", "description": "Only the proposals of this issue."},
            "limit": {"type": "number", "description": "Maximum proposals to list (default 10, max 25)."}
        }), &[]),
        read_tool("draft_data_security_rule", DRAFT_RULE_DESCRIPTION, json!({
            "sentence": {"type": "string", "description": "The rule, in the person's own words (required)."}
        }), &["sentence"]),
        read_tool("get_data_table_freshness", "Check data warehouse/database table freshness vs learned schedule and open data alerts.", json!({
            "table": {"type": "string"}
        }), &["table"]),
        read_tool("get_data_table_lineage", "Inspect upstream and downstream lineage for a Data Observability table asset.", json!({
            "table": {"type": "string"},
            "depth": {"type": "integer"}
        }), &["table"]),
        read_tool("top_exceptions", "List top recurring telemetry exceptions ordered by occurrence count.", json!({
            "serviceId": {"type": "string"},
            "lastSeenWithinHours": {"type": "number"},
            "includeResolved": {"type": "boolean"},
            "limit": {"type": "integer"},
            "skip": {"type": "integer"}
        }), &[]),
        read_tool("search_logs", "Search raw structured OpenTelemetry logs in ClickHouse by severity, body substring, traceId, serviceId, and time window.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "severityTexts": {"type": "array", "items": {"type": "string"}},
            "bodySearchText": {"type": "string"},
            "traceId": {"type": "string"},
            "serviceId": {"type": "string"},
            "attributes": {"type": "object"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("search_security_events", "Search OCSF SIEM security events by severity, class, message, user, host, observable, or process.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "severityNames": {"type": "array", "items": {"type": "string"}},
            "classNames": {"type": "array", "items": {"type": "string"}},
            "messageSearchText": {"type": "string"},
            "principalUser": {"type": "string"},
            "principalHost": {"type": "string"},
            "observable": {"type": "string"},
            "processName": {"type": "string"},
            "commandLineSearchText": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("security_event_summary", "Aggregate SIEM security event counts grouped by class and severity.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "observable": {"type": "string"}
        }), &[]),
        read_tool("query_security_cases", "List and inspect Security Cases and their linked detections.", json!({
            "securityCaseId": {"type": "string"},
            "status": {"type": "string"},
            "entity": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("lookup_threat_intel", "Look up IPs, domains, URLs, or file hashes against ClickHouse threat intelligence indicators.", json!({
            "values": {"type": "array", "items": {"type": "string"}}
        }), &["values"]),
        read_tool("security_entity_activity", "Summarize recent SIEM activity for specific users, hosts, or IP addresses.", json!({
            "values": {"type": "array", "items": {"type": "string"}},
            "hours": {"type": "number"}
        }), &["values"]),
        read_tool("query_security_playbooks", "List available security response playbooks and their step definitions.", json!({}), &[]),
        read_tool("log_histogram", "Bucket telemetry log counts over time split by severity to spot error spikes.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "severityTexts": {"type": "array", "items": {"type": "string"}},
            "bodySearchText": {"type": "string"},
            "serviceId": {"type": "string"}
        }), &[]),
        read_tool("query_metrics", "Query and aggregate time-series metrics from ClickHouse (Avg, Max, Min, Sum, Count, P50-P99).", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "metricName": {"type": "string"},
            "aggregationType": {"type": "string"},
            "entityId": {"type": "string"},
            "attributes": {"type": "object"},
            "groupBy": {"type": "array", "items": {"type": "string"}}
        }), &[]),
        read_tool("baseline_anomaly", "Compare recent metric values against the learned hour-of-week baseline to detect anomalies.", json!({
            "metricName": {"type": "string"},
            "entityId": {"type": "string"},
            "atTime": {"type": "string"},
            "sensitivity": {"type": "string"},
            "windowDays": {"type": "integer"}
        }), &["metricName"]),
        read_tool("query_traces", "Aggregate distributed trace latency and error rates across spans grouped by operation, service, or status.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "groupBy": {"type": "string"},
            "metric": {"type": "string"},
            "nameSearchText": {"type": "string"},
            "serviceId": {"type": "string"},
            "hasException": {"type": "boolean"},
            "rootOnly": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("get_trace", "Fetch the complete span waterfall tree for a specific distributed traceId.", json!({
            "traceId": {"type": "string"}
        }), &["traceId"]),
        read_tool(
            "query_feature_flag_impact",
            "Analyze OpenTelemetry feature_flag.* telemetry across spans, span events, exceptions, and RUM sessions to compare error rate, p99 latency, and exception rate by flag variant and pinpoint feature-flag-induced regressions.",
            json!({
                "startTime": {"type": "string"},
                "endTime": {"type": "string"},
                "serviceId": {"type": "string"},
                "flagKey": {"type": "string"},
                "onlyRegressions": {"type": "boolean"},
                "limit": {"type": "integer"}
            }),
            &[],
        ),
        read_tool("get_profile_hotspots", "Retrieve top CPU or memory hotspot functions from continuous profiling data.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "serviceId": {"type": "string"},
            "profileType": {"type": "string"},
            "onlyOwnCode": {"type": "boolean"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("compare_profiles", "Diff continuous profiling hotspots before vs after a deployment or incident timestamp.", json!({
            "serviceId": {"type": "string"},
            "profileType": {"type": "string"},
            "changeTime": {"type": "string"},
            "windowMinutes": {"type": "integer"},
            "beforeStartTime": {"type": "string"},
            "beforeEndTime": {"type": "string"},
            "afterStartTime": {"type": "string"},
            "afterEndTime": {"type": "string"},
            "limit": {"type": "integer"}
        }), &[]),
        read_tool("get_profile_function", "Inspect self/total CPU or allocation samples and callers for one profiled function.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "functionName": {"type": "string"},
            "fileName": {"type": "string"},
            "serviceId": {"type": "string"},
            "profileType": {"type": "string"},
            "beforeStartTime": {"type": "string"},
            "beforeEndTime": {"type": "string"}
        }), &["functionName"]),
        read_tool("recent_changes", "List recent deployments, Kubernetes rollouts, config changes, monitor transitions, maintenance windows, and new exceptions.", json!({
            "startTime": {"type": "string"},
            "endTime": {"type": "string"},
            "serviceId": {"type": "string"},
            "cloudResourceId": {"type": "string"},
            "cloudAccountId": {"type": "string"},
            "limitPerSource": {"type": "integer"}
        }), &[]),
        read_tool("get_change_details", "Inspect full commit, rollout, and diff metadata for one ChangeEventV1 record.", json!({
            "changeId": {"type": "string"}
        }), &["changeId"]),
        read_tool("list_code_repositories", "List connected GitHub, GitLab, Forgejo, or Gitea repositories in this project.", json!({}), &[]),
        read_tool("find_code_for_exception", "Map an exception's stack trace frames to connected code repositories and candidate source files.", json!({
            "exceptionId": {"type": "string"}
        }), &["exceptionId"]),
        read_tool("search_code", "Search file paths in a connected code repository.", json!({
            "query": {"type": "string"},
            "repositoryId": {"type": "string"},
            "limit": {"type": "integer"}
        }), &["query"]),
        read_tool("read_code_file", "Read source lines from a file in a connected code repository.", json!({
            "filePath": {"type": "string"},
            "repositoryId": {"type": "string"},
            "startLine": {"type": "integer"},
            "endLine": {"type": "integer"},
            "aroundLine": {"type": "integer"},
            "branchName": {"type": "string"},
            "commitSha": {"type": "string"}
        }), &["filePath"]),
    ]
}

fn write_and_setup_tools() -> Vec<AiToolMetadata> {
    let mut tools: Vec<AiToolMetadata> = RECORD_ACTIONS
        .iter()
        .map(|action| setup_tool(action))
        .collect();
    tools.extend(
        DATA_SECURITY_ACTIONS
            .iter()
            .map(|action| setup_tool(action)),
    );
    tools.extend([
        write_tool("open_code_pull_request", "Create a branch, commit code changes, and open a pull request on a connected repository.", false, false, json!({
            "title": {"type": "string"},
            "description": {"type": "string"},
            "changes": file_changes_schema(),
            "commitMessage": {"type": "string"},
            "repositoryId": {"type": "string"}
        }), &["title", "changes"]),
        write_tool("commit_code_to_branch", "Commit code changes to an existing non-protected branch.", false, false, json!({
            "branchName": {"type": "string"},
            "commitMessage": {"type": "string"},
            "changes": file_changes_schema(),
            "repositoryId": {"type": "string"}
        }), &["branchName", "changes"]),
        setup_tool(&crate::setup_actions::workflow::CreateWorkflow),
        setup_tool(&crate::setup_actions::workflow_change::UpdateWorkflow),
        setup_tool(&crate::setup_actions::invite::InvitePeople),
        setup_tool(&crate::setup_actions::paging::SetUpPaging),
        setup_tool(&crate::setup_actions::paging::AddToOnCallPolicy),
        setup_tool(&crate::setup_actions::health_fix::ApplySetupHealthFix),
        setup_tool(&crate::setup_actions::ladder::SetHowToReachMe),
        setup_tool(&crate::setup_actions::website::SetUpWebsiteMonitoring),
        setup_tool(&crate::setup_actions::monitor::SetUpMonitor),
        setup_tool(&crate::setup_actions::service_monitor::SetUpServiceMonitor),
        setup_tool(&crate::setup_actions::slo::SetUpSlo),
        setup_tool(&crate::setup_actions::status_page::PublishStatusPage),
        setup_tool(&crate::setup_actions::status_page::AddMonitorsToStatusPage),
    ]);
    tools
}

fn run_only_tools() -> Vec<AiToolMetadata> {
    let rationale = json!({
        "type": "string",
        "description": "One sentence on what you expect this command to tell you \u{2014} shown to humans on the timeline."
    });
    let timeout = json!({
        "type": "integer",
        "description": format!(
            "Timeout in milliseconds (default {DEFAULT_AI_COMMAND_TIMEOUT_MS}, max {MAX_AI_COMMAND_TIMEOUT_MS}). Shortened automatically when the investigation's time limit is close."
        )
    });
    vec![
        run_only_tool("run_kubectl", "Run ONE read-only kubectl command on a linked cluster and get its output. Allowed: get, describe, logs, events, top, rollout status/history, api-resources, explain, auth can-i, cluster-info. Anything that changes the cluster (delete, scale, patch, apply, exec, ...) is refused here \u{2014} this is an investigation. Reading Secrets is refused too, and credential-looking values (Secret data, passwords, tokens, keys) are redacted from every output before you see it, so do not spend commands on them. Always pass -n <namespace> for namespaced objects. Output is never cut off: a long output shows its first page and tells you how to read the rest with read_tool_output. Run as many commands as the investigation needs.", false, false, json!({
            "clusterId": {
                "type": "string",
                "description": "The clusterId of the linked cluster to inspect (from the context or list_command_targets)."
            },
            "command": {
                "type": "string",
                "description": "The kubectl command, e.g. \"kubectl describe pod web-7d9f-abc -n web\" or \"kubectl get events -n web --sort-by=.lastTimestamp\". One line, no shell operators."
            },
            "rationale": rationale,
            "timeoutInMs": timeout
        }), &["clusterId", "command", "rationale"]),
        run_only_tool("run_infrastructure_command", "Run ONE read-only command on a linked infrastructure resource through its AI agent and get its output. list_command_targets names the resources and the programs each one runs. One command per call, written as the program followed by its arguments \u{2014} never a shell line: pipes, redirects, ;, &&, $( ) and sudo are refused. Anything that changes a resource is refused here \u{2014} this is an investigation \u{2014} and so is anything that would read credentials; credential-looking values (passwords, tokens, keys, connection strings) are redacted from every output before you see it, so do not spend commands on them. Output is never cut off: a long output shows its first page and tells you how to read the rest with read_tool_output. Run as many commands as the investigation needs.", false, false, json!({
            "resourceId": {
                "type": "string",
                "description": "The resourceId of the linked resource to inspect (from the context or list_command_targets)."
            },
            "resourceType": {
                "type": "string",
                "description": "Its resourceType, as list_command_targets names it."
            },
            "command": {
                "type": "string",
                "description": "The command, starting with one of the resource's programs, e.g. \"docker ps -a\", \"docker logs --tail 100 web\", \"systemctl status nginx --no-pager\", \"pvesh get /cluster/resources\", \"ceph health detail\", \"openstack compute service list\", \"xo-cli rest get vms fields=name_label,power_state\" or \"db sessions --limit 20\". One line, no shell operators."
            },
            "rationale": rationale,
            "timeoutInMs": timeout
        }), &["resourceId", "command", "rationale"]),
        run_only_tool("read_tool_output", "Read more of a long command output. When a command's output is longer than one page, you are shown its first 40,000 characters and an outputId; call this with that outputId and an offset to read the rest. Nothing is ever cut off \u{2014} read further whenever the part you need was not in the first page (for example the Capacity, Allocatable and Conditions sections of kubectl describe node, or the end of a log). A negative offset reads from the end (e.g. -8000 for the last 8000 characters).", false, false, json!({
            "outputId": {
                "type": "string",
                "description": "The outputId named at the end of a long output, e.g. \"out-2\"."
            },
            "offset": {
                "type": "integer",
                "description": "Character offset to start reading from. Use the offset the output's note gives to continue; negative counts back from the end."
            },
            "length": {
                "type": "integer",
                "description": "How many characters to read (default 40000, max 60000)."
            }
        }), &["outputId"]),
        run_only_tool("roll_back_change", "Synthesize and schedule a rollback of a recorded deployment ChangeEventV1.", true, false, json!({
            "changeId": {"type": "string"},
            "reason": {"type": "string"}
        }), &["changeId", "reason"]),
        run_only_tool("list_command_targets", "List connected Runners, Kubernetes AI Agents, and Resource AI Agents available for remediation commands.", false, false, json!({}), &[]),
        run_only_tool("list_mcp_tools", "List tools exposed by connected External MCP Servers allowed for this project.", false, false, json!({
            "server": {"type": "string"}
        }), &[]),
        run_only_tool("call_mcp_tool", "Invoke a read-only tool on a connected External MCP Server.", false, false, json!({
            "server": {"type": "string"},
            "tool": {"type": "string"},
            "arguments": {"type": "object"},
            "rationale": {"type": "string"}
        }), &["server", "tool"]),
        run_only_tool("call_mcp_tool_with_approval", "Request human approval and invoke a mutating tool on a connected External MCP Server.", true, true, json!({
            "server": {"type": "string"},
            "tool": {"type": "string"},
            "arguments": {"type": "object"},
            "rationale": {"type": "string"}
        }), &["server", "tool"]),
    ]
}

/// Builds the complete metadata catalog of all 106 toolbox tools + 8 run-only tools (114 total).
pub fn build_all_tool_metadata() -> Vec<AiToolMetadata> {
    let mut tools = observability_and_ops_read_tools();
    tools.extend(security_data_and_telemetry_read_tools());
    tools.extend(write_and_setup_tools());
    tools.extend(run_only_tools());
    tools
}

/// Returns `LLMToolDefinition`s for the requested slices of the unified 114-tool registry.
pub fn build_full_toolbox_definitions(
    include_mutations: bool,
    include_run_only: bool,
) -> Vec<LLMToolDefinition> {
    build_all_tool_metadata()
        .into_iter()
        .filter(|m| (include_mutations || !m.is_mutation) && (include_run_only || !m.run_only))
        .map(|m| m.to_llm_definition())
        .collect()
}
