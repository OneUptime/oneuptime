//! A record's values as a run over PostgreSQL hands them on: its IDs, dates, names, email addresses
//! and colours with their types, as Node's `toJSON` writes them, so that the `.value` of a saved
//! workflow and of a script reads what it read there (#16935). And what is not there: a field that
//! the step does not pass on, and a custom field that the record does not hold (#17944).

use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;

use async_trait::async_trait;
use axum::extract::State;
use axum::{Json, Router};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_sandbox::{DnsLookup, SandboxError};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, PgBaseModelStore,
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph, WorkflowLogRecord,
    WorkflowNode, WorkflowRunAs, WorkflowStatus,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use tokio::net::TcpListener;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const WORKFLOW: &str = "wf-typed-values";

/// Every name is this machine.
#[derive(Debug)]
struct Loopback;

#[async_trait]
impl DnsLookup for Loopback {
    async fn lookup(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, SandboxError> {
        Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
    }
}

/// The IDs of rows, by table.
type Ids = BTreeMap<&'static str, String>;

/// Stores rows, each a table, its columns and their values, where `{Table}` is the ID of the last
/// row of that table.
async fn store(pool: &PgPool, ids: &mut Ids, rows: &[(&'static str, &str, &str)]) -> Fallible<()> {
    for &(table, columns, values) in rows {
        let id = Uuid::new_v4().to_string();
        let mut insert = format!(
            "INSERT INTO \"{table}\" (\"_id\", version, {columns}) VALUES ('{id}', 1, {values})"
        );
        for (table, id) in &*ids {
            insert = insert.replace(&format!("{{{table}}}"), id);
        }
        sqlx::query(sqlx::AssertSqlSafe(insert))
            .execute(pool)
            .await?;
        ids.insert(table, id);
    }
    Ok(())
}

/// An incident Ann declared, with a public note on it.
async fn seed(pool: &PgPool) -> Fallible<Ids> {
    let mut ids = Ids::new();
    let rows = [
        ("Project", "name, slug", "'Records', 'records'"),
        (
            "User",
            "name, slug, email",
            "'Ann Fox', 'ann-fox', 'ann@example.com'",
        ),
        (
            "IncidentState",
            "\"projectId\", name, slug, color, \"order\"",
            "'{Project}', 'Investigating', 'investigating', '#ff0000', 1",
        ),
        (
            "IncidentSeverity",
            "\"projectId\", name, slug, color, \"order\"",
            "'{Project}', 'Critical Incident', 'critical', '#b70400', 1",
        ),
        (
            "Incident",
            "\"projectId\", title, slug, \"currentIncidentStateId\", \"incidentSeverityId\", \
             \"createdByUserId\", \"createdAt\"",
            "'{Project}', 'The database is down', 'down', '{IncidentState}', \
             '{IncidentSeverity}', '{User}', '2026-12-23T13:52:44.018935Z'",
        ),
        (
            "IncidentPublicNote",
            "\"projectId\", \"incidentId\", note",
            "'{Project}', '{Incident}', 'We are on it.'",
        ),
    ];
    store(pool, &mut ids, &rows).await?;
    Ok(ids)
}

/// The bodies a service was sent, and its address.
async fn service() -> Fallible<(Arc<Mutex<Vec<Value>>>, String)> {
    async fn keep(State(sent): State<Arc<Mutex<Vec<Value>>>>, body: String) -> Json<Value> {
        let body = serde_json::from_str(&body).unwrap_or(Value::String(body));
        sent.lock().push(body);
        Json(json!({ "ok": true }))
    }
    let sent = Arc::new(Mutex::new(Vec::new()));
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://service.test:{}/", listener.local_addr()?.port());
    let app = Router::new().fallback(keep).with_state(Arc::clone(&sent));
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok((sent, address))
}

/// A step's id, its component and its settings.
type Step = (&'static str, &'static str, Value);

/// On Create Public Note, Find One Incident, JavaScript and API Post, as somebody saved them with
/// the paths Node's picker and pages gave them.
fn saved_workflow(address: &str) -> Vec<Step> {
    let found = "local.components.find-1.returnValues.model";
    vec![
        (
            "note-1",
            "incident-public-note-on-create",
            json!({ "select": { "incidentId": true } }),
        ),
        (
            "find-1",
            "incident-find-one",
            json!({
                "query": "{\"_id\": \"{{local.components.note-1.returnValues.model.incidentId.value}}\"}",
                "select": {
                    "title": true, "createdAt": true, "projectId": true,
                    "incidentSeverity": { "name": true, "color": true },
                    "createdByUser": { "name": true, "email": true }
                }
            }),
        ),
        (
            "script-1",
            "javascript",
            json!({
                "code": "const m = args.m;\n\
                    return { ms: Date.parse(m.createdAt.value), by: m.createdByUser.name.value };",
                "arguments": format!("{{\"m\": {{{{{found}}}}}}}")
            }),
        ),
        (
            "post-1",
            "api-post",
            json!({
                "url": address,
                "request-body": format!(
                    "{{\"at\": \"{{{{{found}.createdAt.value}}}}\", \
                      \"plain\": \"since {{{{{found}.createdAt}}}}\", \
                      \"project\": \"{{{{{found}.projectId.value}}}}\", \
                      \"color\": \"{{{{{found}.incidentSeverity.color.value}}}}\", \
                      \"email\": \"{{{{{found}.createdByUser.email.value}}}}\", \
                      \"script\": {{{{local.components.script-1.returnValues.returnValue}}}}}}"
                )
            }),
        ),
    ]
}

/// The steps one after the other, the first of them the trigger.
fn graph(steps: Vec<Step>) -> WorkflowGraph {
    let edges = steps
        .windows(2)
        .map(|pair| WorkflowEdge {
            source_node_id: pair[0].0.to_string(),
            source_port_id: "success".to_string(),
            target_node_id: pair[1].0.to_string(),
        })
        .collect();
    let nodes = steps
        .into_iter()
        .map(|(id, component_id, arguments)| WorkflowNode {
            id: id.to_string(),
            component_id: component_id.to_string(),
            is_trigger: component_id.ends_with("-on-create"),
            arguments: arguments.as_object().cloned().unwrap_or_default(),
            title: None,
        })
        .collect();
    WorkflowGraph { nodes, edges }
}

/// Runs a workflow of the project for the record `id`, on PostgreSQL.
async fn run(
    pool: &PgPool,
    project: &str,
    steps: Vec<Step>,
    id: &str,
) -> Fallible<WorkflowLogRecord> {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(WorkflowDefinition {
        id: WORKFLOW.to_string(),
        project_id: project.to_string(),
        name: "Tell the service desk".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: steps.first().map(|(_, component, _)| component.to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: graph(steps),
    });
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(store as _, queue as _);
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let records = Arc::new(PgService::new(executor, PgServiceConfig::default()));
    engine.model_store = Arc::new(PgBaseModelStore::new(pool.clone(), records));
    engine.dns_lookup = Arc::new(Loopback);
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("service.test".to_string())],
        ..SsrfPolicy::default()
    };
    let request = ExecuteWorkflowRequest {
        workflow_id: WORKFLOW.to_string(),
        workflow_log_id: None,
        data: json!({ "_id": id }).into(),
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
    };
    Ok(engine.execute(request).await?)
}

#[tokio::test]
async fn a_saved_workflow_reads_the_value_of_a_records_dates_ids_emails_and_colours() -> Fallible<()>
{
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let ids = seed(&pool).await?;
    let (sent, address) = service().await?;
    let steps = saved_workflow(&address);
    let log = run(&pool, &ids["Project"], steps, &ids["IncidentPublicNote"]).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);

    assert_eq!(
        *sent.lock(),
        [json!({
            "at": "2026-12-23T13:52:44.018Z",
            "plain": "since 2026-12-23T13:52:44.018Z",
            "project": ids["Project"],
            "color": "#b70400",
            "email": "ann@example.com",
            "script": { "ms": 1_798_033_964_018_i64, "by": "Ann Fox" }
        })],
        "{}",
        log.logs
    );
    // What the run's page shows of the steps, and what the picker offers from it.
    let typed = |kind: &str, value: &str| json!({ "_type": kind, "value": value });
    let handed_on = |step: &str| {
        let step = log.step_trace.iter().find(|ran| ran.node_id == step);
        step.map(|step| Value::from(step.return_values["model"].clone()))
    };
    assert_eq!(
        handed_on("note-1"),
        Some(json!({
            "_id": ids["IncidentPublicNote"],
            "incidentId": typed("ObjectID", &ids["Incident"])
        }))
    );
    assert_eq!(
        handed_on("find-1"),
        Some(json!({
            "_id": ids["Incident"],
            "title": "The database is down",
            "createdAt": typed("DateTime", "2026-12-23T13:52:44.018Z"),
            "projectId": typed("ObjectID", &ids["Project"]),
            "incidentSeverity": {
                "_id": ids["IncidentSeverity"],
                "name": "Critical Incident",
                "color": typed("Color", "#b70400")
            },
            "createdByUser": {
                "_id": ids["User"],
                "name": typed("Name", "Ann Fox"),
                "email": typed("Email", "ann@example.com")
            }
        }))
    );
    Ok(())
}

/// The rows of a project with an alert that its monitor raised.
const ALERT_OF_A_MONITOR: [(&str, &str, &str); 6] = [
    ("Project", "name, slug", "'Alerts', 'alerts'"),
    (
        "AlertState",
        "\"projectId\", name, color, \"order\"",
        "'{Project}', 'Identified', '#ff0000', 1",
    ),
    (
        "AlertSeverity",
        "\"projectId\", name, slug, color, \"order\"",
        "'{Project}', 'High', 'high', '#b70400', 1",
    ),
    (
        "MonitorStatus",
        "\"projectId\", name, slug, color, priority",
        "'{Project}', 'Offline', 'offline', '#b70400', 1",
    ),
    (
        "Monitor",
        "\"projectId\", name, slug, \"monitorType\", \"currentMonitorStatusId\"",
        "'{Project}', 'Checkout API', 'checkout-api', 'Manual', '{MonitorStatus}'",
    ),
    (
        "Alert",
        "\"projectId\", title, description, \"currentAlertStateId\", \"alertSeverityId\", \
         \"monitorId\", \"customFields\", \"createdAt\"",
        "'{Project}', 'Latency high', 'Over 2 s', '{AlertState}', '{AlertSeverity}', '{Monitor}', \
         '{\"Region\": \"eu\"}', '2026-12-25T10:00:00Z'",
    ),
];

/// An alert like the one an SLO raises: without a monitor, and nobody filled in a custom field.
const ALERT_OF_NO_MONITOR: [(&str, &str, &str); 1] = [(
    "Alert",
    "\"projectId\", title, \"currentAlertStateId\", \"alertSeverityId\", \"createdAt\"",
    "'{Project}', 'Burn rate high', '{AlertState}', '{AlertSeverity}', '2026-12-25T11:00:00Z'",
)];

/// The warnings on a step of a run.
fn warnings(log: &WorkflowLogRecord, step: &str) -> Vec<String> {
    let steps = log.step_trace.iter().filter(|ran| ran.node_id == step);
    let warnings = steps.flat_map(|ran| &ran.warnings);
    warnings.map(|warning| warning.message.clone()).collect()
}

#[tokio::test]
async fn a_field_that_is_not_there_comes_through_empty_and_its_step_says_what_to_add(
) -> Fallible<()> {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let mut ids = Ids::new();
    store(&pool, &mut ids, &ALERT_OF_A_MONITOR).await?;
    let of_a_monitor = ids["Alert"].clone();
    store(&pool, &mut ids, &ALERT_OF_NO_MONITOR).await?;
    let of_no_monitor = ids["Alert"].clone();
    let (sent, address) = service().await?;

    let alert = "local.components.alert-1.returnValues.model";
    let select = json!({ "title": true, "customFields": true, "monitor": { "name": true } });
    let on_create = ("alert-1", "alert-on-create", json!({ "select": select }));
    let steps = || {
        vec![
            on_create.clone(),
            (
                "post-1",
                "api-post",
                json!({
                    "url": address,
                    "request-body": format!(
                        "{{\"text\": \"{{{{{alert}.title}}}} on {{{{{alert}.monitor.name}}}}, \
                          impact {{{{{alert}.customFields.Impact}}}}. {{{{{alert}.description}}}}\", \
                          \"impact\": {{{{{alert}.customFields.Impact}}}}, \
                          \"region\": {{{{{alert}.customFields.Region}}}}, \
                          \"monitor\": {{{{{alert}.monitor.name}}}}, \
                          \"typo\": \"{{{{{alert}.titel}}}}\"}}"
                    )
                }),
            ),
            (
                "find-1",
                "alert-find-many",
                json!({ "query": {}, "select": { "title": true, "customFields": true } }),
            ),
            (
                "post-2",
                "api-post",
                json!({
                    "url": address,
                    "request-body": {
                        "text": "{{#each local.components.find-1.returnValues.models}}\
                            [{{title}}, region {{customFields.Region}}. {{description}}]{{/each}}"
                    }
                }),
            ),
        ]
    };
    let both = json!({
        "text": "[Burn rate high, region . ][Latency high, region eu. ]"
    });
    let typo = format!("{{{{{alert}.titel}}}}");
    for (id, message) in [
        (
            &of_a_monitor,
            json!({
                "text": "Latency high on Checkout API, impact . ",
                "impact": null, "region": "eu", "monitor": "Checkout API", "typo": typo
            }),
        ),
        (
            &of_no_monitor,
            json!({
                "text": "Burn rate high on , impact . ",
                "impact": null, "region": null, "monitor": null, "typo": typo
            }),
        ),
    ] {
        let log = run(&pool, &ids["Project"], steps(), id).await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
        assert_eq!(std::mem::take(&mut *sent.lock()), [message, both.clone()]);
        assert_eq!(
            warnings(&log, "post-1"),
            [
                format!("{typo} in \"Request Body\" did not resolve to anything and was left as literal text. \"On Create Alert\" returns no field called titel. Check its spelling."),
                format!("{{{{{alert}.description}}}} in \"Request Body\" came through empty: \"On Create Alert\" does not pass on description. Add it to that step's Fields to pass on."),
            ]
        );
        assert_eq!(
            warnings(&log, "post-2"),
            ["{{description}} in \"Request Body\" came through empty: \"Find Many Alerts\" does not pass on description. Add it to that step's Fields to pass on."]
        );
        let impact = format!("{{{{{alert}.customFields.Impact}}}} in \"Request Body\" has no value in this run, so it came through empty.");
        assert_eq!(log.logs.matches(&impact).count(), 1, "{}", log.logs);
    }

    // A step that reads records does not take an empty value: it would find those of no monitor.
    let monitor = format!("{{{{{alert}.monitorId}}}}");
    let find = json!({ "query": { "monitorId": monitor }, "select": { "title": true } });
    let steps = vec![on_create, ("find-1", "alert-find-one", find)];
    let log = run(&pool, &ids["Project"], steps, &of_a_monitor).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Error, "{}", log.logs);
    assert_eq!(
        warnings(&log, "find-1"),
        [format!("{monitor} in \"Query\" did not resolve to anything and was left as literal text. \"On Create Alert\" does not pass on monitorId. Add it to that step's Fields to pass on.")]
    );
    let found = log.step_trace.iter().find(|ran| ran.node_id == "find-1");
    assert_eq!(found.map(|ran| ran.execute_port.as_str()), Some("error"));
    Ok(())
}
