//! A record's values as a run over PostgreSQL hands them on: its IDs, dates, names, email addresses
//! and colours with their types, as Node's `toJSON` writes them, so that the `.value` of a saved
//! workflow and of a script reads what it read there (#16935).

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
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowGraph, WorkflowNode, WorkflowRunAs,
    WorkflowStatus,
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

/// An incident Ann declared, with a public note on it; the IDs of its rows, by table.
async fn seed(pool: &PgPool) -> Fallible<BTreeMap<&'static str, String>> {
    let mut ids: BTreeMap<&'static str, String> = BTreeMap::new();
    for (table, columns, values) in [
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
    ] {
        let id = Uuid::new_v4().to_string();
        let mut insert = format!(
            "INSERT INTO \"{table}\" (\"_id\", version, {columns}) VALUES ('{id}', 1, {values})"
        );
        for (table, id) in &ids {
            insert = insert.replace(&format!("{{{table}}}"), id);
        }
        sqlx::query(sqlx::AssertSqlSafe(insert))
            .execute(pool)
            .await?;
        ids.insert(table, id);
    }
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

/// On Create Public Note, Find One Incident, JavaScript and API Post, as somebody saved them with
/// the paths Node's picker and pages gave them.
fn saved_workflow(address: &str) -> WorkflowGraph {
    let found = "local.components.find-1.returnValues.model";
    let steps = [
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
    ];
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

#[tokio::test]
async fn a_saved_workflow_reads_the_value_of_a_records_dates_ids_emails_and_colours() -> Fallible<()>
{
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let ids = seed(&pool).await?;
    let (sent, address) = service().await?;
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(WorkflowDefinition {
        id: WORKFLOW.to_string(),
        project_id: ids["Project"].clone(),
        name: "Tell the service desk".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("incident-public-note-on-create".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: saved_workflow(&address),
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
    let log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: WORKFLOW.to_string(),
            workflow_log_id: None,
            data: json!({ "_id": ids["IncidentPublicNote"] }).into(),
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
        })
        .await?;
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
