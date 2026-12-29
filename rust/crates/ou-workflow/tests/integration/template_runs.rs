//! Every workflow template the Dashboard ships, run once on the event it is made for, in a project
//! held in memory and against another tool of this test's own: each run ends in Success by way of
//! every step the event leads to, and nothing it sends, writes or logs holds a `{{...}}` of its
//! own. The events are those of Node's template suites
//! (`Common/Tests/Types/Workflow/*TemplateFixtures.ts`).

use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::http::{Method, Uri};
use axum::{Json, Router};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::workflow_store::workflow_graph;
use ou_workflow::{
    BaseModelStore, ComponentRunContext, ComponentRunOutcome, ExecuteWorkflowRequest,
    InMemoryBaseModelStore, InMemoryWorkflowQueue, InMemoryWorkflowStore, IntegrationBackend,
    LiveIntegrationBackend, RunPrincipal, WorkflowDefinition, WorkflowEngine, WorkflowError,
    WorkflowLogRecord, WorkflowRunAs, WorkflowStatus, WorkflowVariable, WorkflowVariableType,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use tokio::net::TcpListener;

use crate::templates::{shipped_template, shipped_templates};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "00000000-0000-4000-8000-000000000001";
const WORKFLOW: &str = "wf-template";
const TOOL_HOST: &str = "tool.test";
/// The burn rate rule the SLO templates are set up with.
const BURN_RATE_RULE: &str = "6ba7b810-9dad-41d1-80b4-00c04fd430c8";
const CASE: &str = "4f7e6c3a-1b2d-4e5f-8a9b-0c1d2e3f4a5b";
const CASE_NOTE: &str = "9a8b7c6d-5e4f-4a3b-8c2d-1e0f9a8b7c6d";
const ACTION_ITEMS: &str = "IncidentPostmortemActionItem";
/// The action items of the project: one nobody tracks yet, and two that link to the issue OPS-7,
/// of which the team dropped one.
const NEW_ACTION_ITEM: u32 = 300;
const LINKED_ACTION_ITEM: u32 = 301;
const DROPPED_ACTION_ITEM: u32 = 302;
/// The address of OPS-7 on the site the templates are set up with.
const ISSUE_ADDRESS: &str = "https://your-company.atlassian.net/browse/OPS-7";

fn uid(n: u32) -> String {
    format!("00000000-0000-4000-8000-{n:012}")
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// Incidents or alerts, and the project's records of the kind: one that is resolved, and one still
/// open, which the other tool's issue or case is linked to.
struct Kind {
    name: &'static str,
    resolved: u32,
    open: u32,
}

const INCIDENT: Kind = Kind {
    name: "incident",
    resolved: 100,
    open: 101,
};
const ALERT: Kind = Kind {
    name: "alert",
    resolved: 200,
    open: 201,
};

impl Kind {
    fn of(template_id: &str) -> &'static Self {
        match template_id.contains("alert") || template_id.starts_with("openstack") {
            true => &ALERT,
            false => &INCIDENT,
        }
    }

    /// `Incident` or `Alert`, as the tables and columns of the kind have it.
    fn table(&self) -> &'static str {
        match self.name {
            "incident" => "Incident",
            _ => "Alert",
        }
    }

    /// How the other tool's issue or case names the open record.
    fn link(&self) -> String {
        format!("oneuptime-{}-{}", self.name, uid(self.open))
    }
}

/// The records the templates start on and read, with every field they ask for.
fn seed(store: &InMemoryBaseModelStore) {
    let seed = |table: &str, id: &str, fields: Value| {
        store.seed_record(table, PROJECT, id, object(fields), false);
    };
    let author = json!({ "_id": uid(9), "name": "Ann Fox", "email": "ann@example.com" });
    for (kind, prefix) in [(&INCIDENT, "INC"), (&ALERT, "ALT")] {
        let (name, table) = (kind.name, kind.table());
        let severity = |order: u32, word: &str| {
            json!({
                "_id": uid(kind.resolved + 10 + order), "name": format!("{word} {table}"),
                "order": order, "color": "#b70400"
            })
        };
        let state = |order: u32, word: &str| {
            json!({
                "_id": uid(kind.resolved + 20 + order), "name": word, "order": order,
                "isCreatedState": order == 1, "isAcknowledgedState": order == 2,
                "isResolvedState": order == 3
            })
        };
        let severities = [
            severity(1, "Critical"),
            severity(2, "Major"),
            severity(3, "Minor"),
        ];
        let states = [
            state(1, "Created"),
            state(2, "Acknowledged"),
            state(3, "Resolved"),
        ];
        for (table, rows) in [("Severity", &severities), ("State", &states)] {
            for row in rows {
                let id = row["_id"].as_str().unwrap_or_default();
                seed(&format!("{}{table}", kind.table()), id, row.clone());
            }
        }
        for (id, number, state) in [(kind.resolved, 12, &states[2]), (kind.open, 13, &states[0])] {
            let mut record = json!({
                "title": "[OpenStack] Compute Service Down on db-1",
                "description": "Nothing can be saved.",
                "rootCause": "The disk is full.",
                "remediationNotes": "Make room on the disk.",
                "isPrivate": false,
                "customFields": { "zabbixEventId": (number * 1000).to_string() },
                "seriesLabels": { "hostname": "db-1" },
                "monitors": [{ "_id": uid(8), "name": "Checkout" }]
            });
            record[format!("{name}Number")] = json!(number);
            record[format!("{name}NumberWithPrefix")] = json!(format!("{prefix}-{number}"));
            record[format!("{name}SeverityId")] = severities[0]["_id"].clone();
            record[format!("{name}Severity")] = severities[0].clone();
            record[format!("current{table}StateId")] = state["_id"].clone();
            record[format!("current{table}State")] = state.clone();
            seed(table, &uid(id), record);
        }
        let mut note = json!({ "note": "The disk is full again.", "createdByUser": author });
        note[format!("{name}Id")] = json!(uid(kind.resolved));
        note[name] = json!({ "_id": uid(kind.resolved), "isPrivate": false });
        note[name][format!("{name}NumberWithPrefix")] = json!(format!("{prefix}-12"));
        for table in [format!("{table}InternalNote"), format!("{table}PublicNote")] {
            seed(&table, &uid(kind.resolved + 30), note.clone());
        }
    }
    let issue = json!(ISSUE_ADDRESS);
    for (id, title, status, link) in [
        (
            NEW_ACTION_ITEM,
            "Make room on the disk",
            "Open",
            &Value::Null,
        ),
        (LINKED_ACTION_ITEM, "Watch the disk", "Open", &issue),
        (DROPPED_ACTION_ITEM, "Buy a disk", "WontDo", &issue),
    ] {
        let item = json!({
            "title": title, "description": "Before the next sale.", "status": status,
            "priority": "High", "dueDate": "2027-01-14T23:00:00.000Z", "link": link,
            "ownerUser": author, "incidentId": uid(INCIDENT.resolved),
            "incident": {
                "_id": uid(INCIDENT.resolved), "title": "Checkout is down",
                "incidentNumberWithPrefix": "INC-12"
            }
        });
        seed(ACTION_ITEMS, &uid(id), item);
    }
    let named = |name: &str| json!({ "_id": uid(7), "name": name });
    for (table, fields) in [
        (
            "MonitorStatusTimeline",
            json!({
                "monitor": named("Checkout"),
                "monitorStatus": { "_id": uid(6), "name": "Offline", "isOfflineState": true }
            }),
        ),
        (
            "ServiceLevelObjectiveBurnRateRule",
            json!({
                "name": "Fast burn",
                "serviceLevelObjective": named("Checkout is up"),
                "lastAlertCreatedAt": "2026-12-23T13:52:44.018935+00:00",
                "lastIncidentCreatedAt": null
            }),
        ),
        (
            "OnCallDutyPolicyExecutionLog",
            json!({
                "status": "Executing", "statusMessage": "Paging Ann Fox.",
                "onCallDutyPolicy": named("Database team")
            }),
        ),
        (
            "StatusPageSubscriber",
            json!({
                "subscriberEmail": "bob@example.com", "isSubscriptionConfirmed": true,
                "statusPage": named("Example status")
            }),
        ),
        (
            "ScheduledMaintenance",
            json!({
                "title": "New disks", "scheduledMaintenanceNumberWithPrefix": "SM-3",
                "startsAt": "2026-12-24T22:00:00.250935+00:00", "endsAt": "2026-12-25T01:00:00+01:00"
            }),
        ),
    ] {
        seed(table, BURN_RATE_RULE, fields);
    }
}

/// What starts a run of the template: the record its trigger is about, or what the tool posts.
fn event(template_id: &str, trigger: &str) -> Value {
    let kind = Kind::of(template_id);
    let record = match trigger {
        "manual" | "schedule" => return json!({}),
        "webhook" => return json!({ "request-body": posted(template_id, kind) }),
        "huntress-incident-report" => {
            return json!({
                "event": "created", "report-id": "1234", "severity": "critical",
                "organization": "Example Corp", "affected": "DESKTOP-01",
                "summary": "Suspicious task found on the host."
            })
        }
        _ if trigger.contains("-note-on-") => uid(kind.resolved + 30),
        _ if trigger.contains("-action-item-on-") => uid(NEW_ACTION_ITEM),
        _ if trigger.starts_with("incident-on") || trigger.starts_with("alert-on") => {
            uid(kind.resolved)
        }
        _ => BURN_RATE_RULE.to_string(),
    };
    json!({ "data": { "_id": record }, "what-happened": "created" })
}

/// What the tool a webhook template is for posts to it.
fn posted(template_id: &str, kind: &Kind) -> Value {
    let person = json!({ "displayName": "Ada Lovelace" });
    let issue = json!({
        "key": "OPS-7", "self": "https://jira.example.com/rest/api/3/issue/10007",
        "fields": {
            "summary": "Checkout is slow", "description": "It takes a minute.",
            "priority": { "name": "High" }, "reporter": person, "labels": []
        }
    });
    let mut linked_issue = issue.clone();
    linked_issue["fields"]["labels"] = json!(["oneuptime", kind.link()]);
    linked_issue["fields"]["status"] =
        json!({ "name": "Done", "statusCategory": { "key": "done" } });
    let dynamics = |message: &str, table: &str, id: &str| json!({ "MessageName": message, "PrimaryEntityName": table, "PrimaryEntityId": id });
    match template_id {
        id if id.starts_with("jira-comment-to") => json!({
            "webhookEvent": "comment_created", "issue": linked_issue,
            "comment": { "body": "It is the disk.", "author": person }
        }),
        "jira-status-to-action-item" => moved_to(("Done", "done"), Some("Fixed")),
        id if id.starts_with("jira-status-to") || id.starts_with("jira-issue-changes-to") => {
            json!({
                "webhookEvent": "jira:issue_updated", "user": person, "issue": linked_issue,
                "changelog": { "items": [
                    { "fieldId": "priority", "field": "priority", "fromString": "Low", "toString": "High" },
                    { "fieldId": "status", "field": "status", "fromString": "To Do", "toString": "Done" }
                ] }
            })
        }
        id if id.starts_with("jira") => {
            json!({ "webhookEvent": "jira:issue_created", "user": person, "issue": issue })
        }
        id if id.starts_with("dynamics-case-note") => dynamics("Create", "annotation", CASE_NOTE),
        id if id.starts_with("dynamics-case-status") => dynamics("Update", "incident", CASE),
        id if id.starts_with("dynamics") => dynamics("Create", "incident", CASE),
        id if id.starts_with("zabbix") => json!({
            "source": "zabbix", "event": "problem", "status": "1", "event_id": "67890",
            "trigger_id": "23456", "severity_number": "5", "severity": "Disaster",
            "name": "The disk is full", "host": "db-1"
        }),
        id if id.starts_with("datadog") => json!({
            "transition": "Triggered", "alert_cycle_key": "7151157925468446720",
            "alert_priority": "P1", "title": "[P1] [Triggered on {host:web-1}] High CPU on web-1",
            "body": "CPU has been above 90% for 5 minutes.", "host": "web-1",
            "scope": "host:web-1",
            "link": "https://app.datadoghq.com/event/event?id=7151157925468446720"
        }),
        id if id.starts_with("new-relic") => json!({
            "id": "7d4a2e1c-3b5f-4c8e-9a1d-2f6b8c0e4a71", "state": "ACTIVATED",
            "priority": "CRITICAL", "title": "High CPU", "isAcknowledged": false,
            "issueUrl": "https://radar-api.service.newrelic.com/accounts/1/issues/2",
            "impactedEntities": ["web-1"], "alertPolicyNames": ["Golden signals"],
            "alertConditionNames": ["CPU"]
        }),
        _ => json!({
            "environment": "production", "title": "The disk is full", "message": "No room on db-1"
        }),
    }
}

/// Jira telling that OPS-7, which was filed for an action item, moved to a status, by its name and
/// its category, and how it was resolved.
fn moved_to((status, category): (&str, &str), resolution: Option<&str>) -> Value {
    json!({
        "webhookEvent": "jira:issue_updated",
        "issue": {
            "key": "OPS-7", "self": "https://jira.example.com/rest/api/3/issue/10007",
            "fields": {
                "labels": ["oneuptime"],
                "status": { "name": status, "statusCategory": { "key": category } },
                "resolution": resolution.map(|name| json!({ "name": name }))
            }
        },
        "changelog": { "items": [
            { "fieldId": "resolution", "field": "resolution", "toString": resolution },
            { "fieldId": "status", "field": "status", "fromString": "To Do", "toString": status }
        ] }
    })
}

/// The other tool: what it was asked, and the record its issue and its case are linked to.
#[derive(Default)]
struct Tool {
    link: Option<String>,
    asked: Mutex<Vec<String>>,
}

/// Answers as a Jira with the issue OPS-7 and a Dynamics 365 with the case CAS-01002 do, and takes
/// whatever else it is sent.
async fn answer(
    State(tool): State<Arc<Tool>>,
    method: Method,
    uri: Uri,
    body: String,
) -> Json<Value> {
    tool.asked.lock().push(format!("{method} {uri} {body}"));
    let (path, reads) = (uri.path(), method == Method::GET);
    let case = |statecode: u8| {
        json!({
            "incidentid": CASE, "ticketnumber": "CAS-01002", "title": "Checkout is slow",
            "description": "It takes a minute.", "prioritycode": 1, "statecode": statecode,
            "statuscode": 5, "new_oneuptimelink": tool.link
        })
    };
    Json(if path.ends_with("/search/jql") {
        json!({ "issues": [{
            "key": "OPS-7",
            "fields": {
                "summary": "Checkout is slow",
                "status": { "name": "To Do", "statusCategory": { "key": "new" } }
            },
            "transitions": [{
                "id": "31", "to": { "name": "Done", "statusCategory": { "key": "done" } }
            }]
        }] })
    } else if path == "/rest/api/3/issue" {
        json!({
            "id": "10007", "key": "OPS-7",
            "self": "https://jira.example.com/rest/api/3/issue/10007"
        })
    } else if reads && path.starts_with("/rest/api/3/issue/") {
        let labels: Vec<&str> = tool.link.iter().map(String::as_str).collect();
        json!({ "key": "OPS-7", "fields": { "labels": labels } })
    } else if reads && path.ends_with("/incidents") {
        json!({ "value": [case(0)] })
    } else if reads && path.contains("/incidents(") {
        case(u8::from(tool.link.is_some()))
    } else if reads && path.contains("/annotations(") {
        json!({
            "annotationid": CASE_NOTE, "subject": "Note", "notetext": "The disk is full.",
            "objecttypecode": "incident", "objectid_incident": case(0)
        })
    } else {
        json!({ "ok": true })
    })
}

/// Every name is this machine.
#[derive(Debug)]
struct Loopback;

#[async_trait]
impl DnsLookup for Loopback {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// The steps that write to somebody, page somebody or ask an AI, as they were asked to; Incident
/// and Alert From Another Tool work on the project's records.
#[derive(Debug)]
struct Outbox {
    records: LiveIntegrationBackend,
    sent: Mutex<Vec<String>>,
}

#[async_trait]
impl IntegrationBackend for Outbox {
    async fn execute_integration(
        &self,
        component_id: &str,
        _project_id: &str,
        args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let asked = Value::Object(args.clone());
        self.sent.lock().push(format!("{component_id} {asked}"));
        Ok(json!({ "response": "The database is down, and Ann is on it." }))
    }

    async fn execute_step(
        &self,
        component_id: &str,
        args: &Map<String, Value>,
        ctx: &mut ComponentRunContext<'_>,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        if component_id.ends_with("-from-another-tool") {
            return self.records.execute_step(component_id, args, ctx).await;
        }
        let project_id = ctx.project_id;
        let answer = self
            .execute_integration(component_id, project_id, args)
            .await?;
        Ok(ComponentRunOutcome::ok("success", answer))
    }
}

/// A run of a template: how it ended, and what it sent and wrote.
struct Run {
    log: WorkflowLogRecord,
    sent: Vec<String>,
}

/// A setting of the template, as somebody fills it in: the settings a step calls lead to the tool.
fn setting(variable: &Value, tool: &str) -> String {
    let name = variable["name"].as_str().unwrap_or_default();
    let placeholder = variable["placeholder"].as_str().unwrap_or("a-secret");
    match name {
        "jiraBaseUrl" | "dynamicsUrl" | "unleashUrl" | "zabbixUrl" => tool.to_string(),
        "forwardUrl" | "crmWebhookUrl" | "targetUrl" | "apiUrl" | "heartbeatUrl" => {
            format!("{tool}/{name}")
        }
        _ => placeholder.to_string(),
    }
}

/// A run of the template on the event it is made for.
async fn run(template: &Value) -> Fallible<Run> {
    run_on(template, None).await
}

/// A run of the template on `data`, or on the event it is made for.
async fn run_on(template: &Value, data: Option<Value>) -> Fallible<Run> {
    let id = template["id"].as_str().unwrap_or_default();
    let kind = Kind::of(id);
    let is_new = id.contains("-declare-") || id.contains("-create-alert-from-");
    let tool = Arc::new(Tool {
        link: (!is_new).then(|| kind.link()),
        ..Tool::default()
    });
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{TOOL_HOST}:{}", listener.local_addr()?.port());
    let app = Router::new().fallback(answer).with_state(Arc::clone(&tool));
    tokio::spawn(axum::serve(listener, app).into_future());

    let graph = template["graph"]
        .to_string()
        .replace("https://app.launchdarkly.com", &address);
    let graph = workflow_graph(&serde_json::from_str(&graph)?);
    let trigger = graph.nodes.iter().find(|node| node.is_trigger);
    let trigger = trigger.ok_or("no trigger")?.component_id.clone();
    let store = Arc::new(InMemoryWorkflowStore::default());
    let settings = ["variables", "oauth2Variables"]
        .into_iter()
        .filter_map(|list| template[list].as_array())
        .flatten();
    for variable in settings {
        let name = variable["name"].as_str().unwrap_or_default().to_string();
        store.upsert_variable(WorkflowVariable {
            id: name.clone(),
            project_id: PROJECT.to_string(),
            workflow_id: Some(WORKFLOW.to_string()),
            name,
            content: setting(variable, &address),
            is_secret: false,
            variable_type: WorkflowVariableType::Text,
            oauth_access_token: None,
            oauth_client_secret: None,
            oauth_refresh_token: None,
            oauth_token_expires_at: None,
        });
    }
    store.upsert_workflow(WorkflowDefinition {
        id: WORKFLOW.to_string(),
        project_id: PROJECT.to_string(),
        name: id.to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some(trigger.clone()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph,
    });
    let records = Arc::new(InMemoryBaseModelStore::default());
    seed(&records);
    let outbox = Arc::new(Outbox {
        records: LiveIntegrationBackend::new(),
        sent: Mutex::new(Vec::new()),
    });
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(store as _, queue as _);
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost(TOOL_HOST.to_string())],
        ..SsrfPolicy::default()
    };
    engine.dns_lookup = Arc::new(Loopback);
    engine.model_store = Arc::clone(&records) as _;
    engine.integration_backend = Arc::clone(&outbox) as _;
    let log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: WORKFLOW.to_string(),
            workflow_log_id: None,
            data: data.unwrap_or_else(|| event(id, &trigger)).into(),
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
            record_trigger_chain: Vec::new(),
        })
        .await?;

    let mut sent = std::mem::take(&mut *tool.asked.lock());
    sent.append(&mut outbox.sent.lock());
    let principal = RunPrincipal {
        project_id: PROJECT.to_string(),
        ..RunPrincipal::default()
    };
    let tables = ["", "InternalNote", "StateTimeline"];
    let tables = tables.map(|table| format!("{}{table}", kind.table()));
    for table in tables.into_iter().chain([ACTION_ITEMS.to_string()]) {
        let rows = records
            .find_many(&table, &principal, &Map::new(), None, 100)
            .await?;
        let seeded = InMemoryBaseModelStore::default();
        seed(&seeded);
        let before = seeded
            .find_many(&table, &principal, &Map::new(), None, 100)
            .await?;
        let written = rows.into_iter().filter(|row| !before.contains(row));
        sent.extend(written.map(|row| format!("{table} {row}")));
    }
    Ok(Run { log, sent })
}

/// The steps on the other ways through a template, which its event does not lead to.
fn other_ways(template_id: &str) -> &'static [&'static str] {
    match template_id {
        "webhook-branch" => &["log-other"],
        "webhook-switch" => &["log-staging", "log-other"],
        "incident-severity-slack" => &["slack-major", "log-other-severity"],
        "incident-severity-page" => &["page-team-1"],
        "scheduled-check-alert-slack" => &["slack-failed"],
        _ => &[],
    }
}

#[tokio::test]
async fn every_shipped_template_runs_to_its_end_and_sends_no_reference_of_its_own() -> Fallible<()>
{
    let mut wrong = Vec::new();
    for template in shipped_templates()? {
        let id = template["id"].as_str().unwrap_or_default();
        let run = run(&template)
            .await
            .map_err(|error| format!("{id}: {error}"))?;
        let steps = template["graph"]["nodes"].as_array();
        let not_run: Vec<&str> = steps
            .into_iter()
            .flatten()
            .filter_map(|node| node["data"]["id"].as_str())
            .filter(|step| !run.log.step_trace.iter().any(|ran| ran.node_id == *step))
            .collect();
        let said = run.sent.join("\n") + &run.log.logs;
        if run.log.workflow_status != WorkflowStatus::Success
            || not_run != other_ways(id)
            || said.contains("{{")
        {
            wrong.push(format!(
                "{id}: {:?}, not run: {not_run:?}\n{said}",
                run.log.workflow_status
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n\n"));
    Ok(())
}

/// Their script checks the address of the site, in whatever language its name is, with `\p{L}` and
/// `\p{Nd}`; an address it does not take is no link.
#[tokio::test]
async fn the_jira_and_zabbix_templates_link_to_what_they_write_about() -> Fallible<()> {
    let issue = "[OPS-7](https://your-company.atlassian.net/browse/OPS-7)";
    let problem = "/tr_events.php?triggerid=23456&eventid=67890)";
    for (id, link) in [
        ("jira-declare-incident-from-issue", issue),
        ("jira-create-alert-from-issue", issue),
        ("jira-comment-to-incident-private-note", issue),
        ("jira-comment-to-alert-private-note", issue),
        ("jira-issue-changes-to-incident-private-note", issue),
        ("jira-issue-changes-to-alert-private-note", issue),
        ("zabbix-declare-incident-from-problem", problem),
        ("zabbix-create-alert-from-problem", problem),
    ] {
        let run = run(&shipped_template(id)?).await?;
        let sent = run.sent.join("\n");
        assert!(
            sent.contains(link),
            "{id} has no link {link}: {sent}\n{}",
            run.log.logs
        );
    }
    Ok(())
}

/// The action items a run changed: each one's id, link and status.
fn changed_action_items(run: &Run) -> Fallible<Vec<(String, String, String)>> {
    let rows = run
        .sent
        .iter()
        .filter_map(|sent| sent.strip_prefix(ACTION_ITEMS));
    rows.map(|row| {
        let row: Value = serde_json::from_str(row)?;
        let text = |column: &str| row[column].as_str().unwrap_or_default().to_string();
        Ok((text("_id"), text("link"), text("status")))
    })
    .collect()
}

/// An action item and its Jira issue know each other by the item's link, both ways: a new item gets
/// the address of the issue filed for it, and an issue that is done closes the open items that have
/// its address.
#[tokio::test]
async fn an_action_item_and_its_jira_issue_are_joined_by_the_items_link() -> Fallible<()> {
    let files = shipped_template("jira-create-issue-for-action-item")?;
    let filed = run(&files).await?;
    let issue = filed
        .sent
        .iter()
        .find_map(|sent| sent.strip_prefix("POST /rest/api/3/issue "))
        .ok_or("no issue was filed")?;
    let issue: Value = serde_json::from_str(issue)?;
    let fields = &issue["fields"];
    assert_eq!(fields["summary"], "Make room on the disk");
    // What keeps the template that declares incidents for new issues away from it.
    assert_eq!(fields["labels"], json!(["oneuptime"]));
    let [about, back] = [0_usize, 1].map(|n| &fields["description"]["content"][n]["content"][0]);
    assert_eq!(
        about["text"],
        "Action item from the postmortem of INC-12: Checkout is down.\nPriority: High\n\
         Owner: Ann Fox\nDue: 2027-01-15\n\nBefore the next sale."
    );
    let postmortem = format!(
        "https://oneuptime.com/dashboard/{PROJECT}/incidents/{}/postmortem",
        uid(INCIDENT.resolved)
    );
    assert_eq!(back["marks"][0]["attrs"]["href"], postmortem);
    let item = |id: u32, status: &str| (uid(id), ISSUE_ADDRESS.to_string(), status.to_string());
    assert_eq!(
        changed_action_items(&filed)?,
        [item(NEW_ACTION_ITEM, "Open")]
    );

    // An item that says where it is tracked gets no second issue.
    let added = json!({ "data": { "_id": uid(LINKED_ACTION_ITEM) }, "what-happened": "created" });
    let left = run_on(&files, Some(added)).await?;
    assert_eq!(left.log.workflow_status, WorkflowStatus::Success);
    assert!(left.sent.is_empty(), "{:?}", left.sent);
    assert!(
        left.log.logs.contains("has a link already"),
        "{}",
        left.log.logs
    );

    // The dropped item has the same link, and stays dropped.
    let closes = shipped_template("jira-status-to-action-item")?;
    let done = ("Done", "done");
    let mut another = moved_to(done, None);
    another["issue"]["key"] = json!("OPS-70");
    for (moved, status) in [
        (moved_to(done, Some("Fixed")), Some("Done")),
        (moved_to(done, None), Some("Done")),
        (moved_to(done, Some("Won't Do")), Some("WontDo")),
        (moved_to(("Cancelled", "done"), None), Some("WontDo")),
        (moved_to(("In Progress", "indeterminate"), None), None),
        (another, None),
    ] {
        let told = moved.to_string();
        let run = run_on(&closes, Some(json!({ "request-body": moved }))).await?;
        assert_eq!(run.log.workflow_status, WorkflowStatus::Success, "{told}");
        let closed: Vec<_> = status
            .into_iter()
            .map(|status| item(LINKED_ACTION_ITEM, status))
            .collect();
        assert_eq!(changed_action_items(&run)?, closed, "{told}");
    }
    Ok(())
}

#[tokio::test]
async fn the_templates_that_read_a_value_of_a_record_send_what_it_holds() -> Fallible<()> {
    let (incident, alert) = (uid(INCIDENT.resolved), uid(ALERT.resolved));
    let jira = "POST /rest/api/3/issue/OPS-7/comment";
    let dynamics = "POST /api/data/v9.2/annotations";
    let private =
        |number: &str| format!("Synced from OneUptime: private note on {number} by Ann Fox");
    let public = "Synced from OneUptime: public note on INC-12 by Ann Fox".to_string();
    let searched = |kind: &str, id: &str| format!("oneuptime-{kind}-{id}");
    let maintenance = [
        "2026-12-24T22:00:00.250Z".to_string(),
        "2026-12-25T00:00:00.000Z".to_string(),
    ];
    for (id, pieces) in [
        (
            "zabbix-message-from-incident-private-note",
            vec!["\"event-id\":\"12000\"".to_string(), private("INC-12")],
        ),
        (
            "zabbix-message-from-alert-private-note",
            vec!["\"event-id\":\"12000\"".to_string(), private("ALT-12")],
        ),
        (
            "jira-comment-from-incident-private-note",
            vec![
                searched("incident", &incident),
                jira.to_string(),
                private("INC-12"),
            ],
        ),
        (
            "jira-comment-from-incident-public-note",
            vec![
                searched("incident", &incident),
                jira.to_string(),
                public.clone(),
            ],
        ),
        (
            "jira-comment-from-alert-private-note",
            vec![
                searched("alert", &alert),
                jira.to_string(),
                private("ALT-12"),
            ],
        ),
        (
            "dynamics-note-from-incident-private-note",
            vec![
                searched("incident", &incident),
                dynamics.to_string(),
                private("INC-12"),
            ],
        ),
        (
            "dynamics-note-from-incident-public-note",
            vec![
                searched("incident", &incident),
                dynamics.to_string(),
                public,
            ],
        ),
        (
            "dynamics-note-from-alert-private-note",
            vec![
                searched("alert", &alert),
                dynamics.to_string(),
                private("ALT-12"),
            ],
        ),
        ("maintenance-scheduled-slack", maintenance.to_vec()),
        ("maintenance-scheduled-mattermost", maintenance.to_vec()),
        // Their script reads the email address, so nobody was told of a new subscriber.
        (
            "subscriber-added-slack",
            vec!["bob@example.com".to_string()],
        ),
        (
            "subscriber-added-forward",
            vec!["bob@example.com".to_string()],
        ),
    ] {
        let template = shipped_templates()?;
        let template = template.iter().find(|template| template["id"] == id);
        let run = run(template.ok_or(id)?).await?;
        assert_eq!(
            run.log.workflow_status,
            WorkflowStatus::Success,
            "{id}: {}",
            run.log.logs
        );
        let sent = run.sent.join("\n");
        for piece in pieces {
            assert!(
                sent.contains(&piece),
                "{id} sends no {piece:?}: {sent}\n{}",
                run.log.logs
            );
        }
    }
    Ok(())
}
