//! No secret is in an entry of the audit log, and none leaves in an export of it (#17164): not what
//! somebody typed into a step of a workflow, not what a step of a runbook printed, and not what an
//! older server wrote into an entry in clear.

#[path = "support/audit_queue.rs"]
mod audit_queue;
#[path = "support/clickhouse.rs"]
mod clickhouse;

use audit_queue::store_queued_entries;
use axum::extract::State;
use axum::routing::post;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_analytics_api::audit_log_access::get_audit_log_resource_types_of_model;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    find_table, AuditEvent, AuditUpdate, InteractionProps, PgService, PgServiceConfig,
    SqlxPgExecutor,
};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::pg_governance::{
    AuditLogExportRunOptions, PgAuditLogRecorder, PgGovernanceStore, AUDIT_LOG_CH_TABLE,
    AUDIT_LOG_REDACTED_VALUE,
};
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_schema_ir::{pg_tables, PgColumnDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

type Problem = Box<dyn std::error::Error>;
type TestResult = Result<(), Problem>;

/// Stands for whatever nobody may read: where it is found, a secret got out.
const SECRET: &str = "a-secret-nobody-may-read";

/// What a webhook was sent, an entry on each line.
type Received = Arc<Mutex<String>>;

async fn receive(State(received): State<Received>, body: String) {
    let mut received = received.lock();
    received.push_str(&body);
    received.push('\n');
}

/// A project with audit logs, which are exported to a webhook.
struct Audited {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    project_id: Uuid,
    /// A write by Alice, who is on a team of the project.
    alice: InteractionProps,
    received: Received,
}

impl Audited {
    async fn new(pool: PgPool, clickhouse: ClickHouseClient) -> Result<Self, Problem> {
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "enableAuditLogs", "auditLogsRetentionInDays")
               VALUES ($1, 1, 'Audited', 'audited', true, 30)"#,
        )
        .bind(project_id)
        .execute(&pool)
        .await?;
        let alice = Uuid::new_v4();
        sqlx::query(
            r#"WITH "alice" AS (
                   INSERT INTO "User" (_id, version, name, email, slug)
                   VALUES ($1, 1, 'Alice', 'alice@example.com', 'alice')
                   RETURNING _id
               )
               INSERT INTO "TeamMember" (_id, version, "projectId", "userId", "hasAcceptedInvitation")
               SELECT gen_random_uuid(), 1, $2, "alice"._id, true FROM "alice""#,
        )
        .bind(alice)
        .bind(project_id)
        .execute(&pool)
        .await?;

        let received = Received::default();
        let app = Router::new()
            .route("/audit", post(receive))
            .with_state(Arc::clone(&received));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/audit", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        sqlx::query(
            r#"INSERT INTO "AuditLogExport" (_id, version, "projectId", name, "destinationType", config, secrets, "isEnabled", "schemaVersion", "startsAt")
               VALUES ($1, 1, $2, 'SIEM', 'webhook', $3, '{}', true, 2, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(json!({ "url": url, "bodyFormat": "ndjson" }))
        .bind(Utc::now() - ChronoDuration::hours(1))
        .execute(&pool)
        .await?;
        Ok(Self {
            pool,
            clickhouse,
            project_id,
            alice: InteractionProps::for_user(alice.to_string(), None::<String>).on_behalf_of(),
            received,
        })
    }

    fn recorder(&self) -> Arc<PgAuditLogRecorder> {
        let license = LicenseProvider::new(
            Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
                enterprise_edition_first_seen_at: Some(Utc::now() - ChronoDuration::days(1)),
                ..LicenseInputs::default()
            })),
            TrustedLicenseKeyRing::empty(),
        );
        Arc::new(PgAuditLogRecorder::new(
            self.pool.clone(),
            self.clickhouse.clone(),
            Arc::new(license),
            false,
        ))
    }

    /// The database service, whose writes the audit log records.
    fn service(&self) -> PgService {
        let config = PgServiceConfig {
            audit_emitter: Some(self.recorder()),
            ..PgServiceConfig::default()
        };
        let executor = SqlxPgExecutor::new(self.pool.clone(), None);
        PgService::new(Arc::new(executor), config)
    }

    /// The changes every entry holds, as it is stored: each with its action.
    async fn stored(&self) -> Result<Vec<Value>, Problem> {
        store_queued_entries(&self.pool, &self.clickhouse).await?;
        let sql = format!("SELECT action, changes FROM {AUDIT_LOG_CH_TABLE} ORDER BY _id");
        let rows: Vec<Value> = self.clickhouse.query_json_rows(&sql).await?;
        let entries = rows.iter().map(|row| {
            let changes = row["changes"].as_str().unwrap_or_default();
            let changes: Value = serde_json::from_str(changes)?;
            Ok(json!({ "action": row["action"], "changes": changes }))
        });
        entries.collect()
    }

    /// Exports every entry there is, and answers what the webhook was sent of them.
    async fn exported(&self) -> Result<Vec<Value>, Problem> {
        store_queued_entries(&self.pool, &self.clickhouse).await?;
        let store = PgGovernanceStore::new(self.pool.clone(), self.clickhouse.clone(), None);
        store.set_webhook_ssrf_policy(SsrfPolicy {
            allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
            ..SsrfPolicy::default()
        });
        let options = AuditLogExportRunOptions {
            is_exporting_active: true,
            is_billing_enabled: false,
            semaphore: &Semaphore::in_process(),
            run_budget: Duration::from_secs(60),
            retry_delay: Duration::from_millis(10),
            lock_timeout: Duration::from_secs(60),
            dashboard_url: "https://oneuptime.test",
            host: "oneuptime.test",
        };
        // An entry is timed as it is stored, and sent once nothing older can still come.
        let settled = Utc::now() + ChronoDuration::minutes(5);
        store.run_pending_audit_exports(options, settled).await?;
        let received = self.received.lock().clone();
        let records = received.lines().filter(|line| !line.is_empty());
        Ok(records
            .map(serde_json::from_str)
            .collect::<Result<_, _>>()?)
    }
}

/// The fields of an entry that `field` is among, without the others.
fn only(field: &str, entry: &Value) -> Value {
    let changes = entry["changes"].as_array().into_iter().flatten();
    let changes = changes.filter(|change| change["field"] == *field).cloned();
    json!({ "action": entry["action"], "changes": changes.collect::<Vec<_>>() })
}

/// A workflow as its builder saves it, with a secret wherever somebody types one: in an address, in
/// headers and a body that are each one text, and in a script. `which` tells one graph's from
/// another's.
fn graph(which: &str) -> Value {
    let secret = format!("{SECRET}-{which}");
    let step = |id: &str, component: &str, arguments: Value| {
        json!({
            "id": id,
            "type": "node",
            "position": { "x": 100, "y": 100 },
            "data": {
                "id": id,
                "nodeType": "Node",
                "metadataId": component,
                "arguments": arguments,
            },
        })
    };
    json!({
        "nodes": [
            step("manual-1", "manual", json!({})),
            step("api-1", "api-post", json!({
                "url": format!("https://example.com/charge?key={secret}"),
                "request-headers": format!("{{ \"Authorization\": \"Bearer {secret}\" }}"),
                "request-body": format!("{{ \"login\": \"{secret}\" }}"),
            })),
            step("script-1", "javascript", json!({ "code": format!("return '{secret}';") })),
        ],
        "edges": [
            { "id": "e1", "source": "manual-1", "sourceHandle": "out", "target": "api-1", "targetHandle": "in" },
            { "id": "e2", "source": "api-1", "sourceHandle": "success", "target": "script-1", "targetHandle": "in" },
        ],
    })
}

/// An entry about a workflow says which steps it holds and what was done to them, and nothing of
/// what somebody typed into one. A card that was only moved is no change of the workflow.
#[tokio::test]
async fn what_is_typed_into_a_workflow_is_in_no_entry() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let service = audited.service();
    let alice = &audited.alice;
    let workflow = find_table("Workflow").ok_or("no such table")?;

    let row = json!({
        "projectId": audited.project_id.to_string(),
        "name": "Charge",
        "graph": graph("first"),
    });
    let row = serde_json::from_value(row)?;
    let created = service.create(workflow, row, alice, vec![]).await?;
    let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
    let mut moved = graph("second");
    moved["nodes"][0]["position"] = json!({ "x": 400, "y": 0 });
    for graph in [graph("second"), moved] {
        let change = serde_json::from_value(json!({ "graph": graph }))?;
        service
            .update_one_by_id(workflow, id, change, None, alice)
            .await?;
    }
    service.delete_one_by_id(workflow, id, false, alice).await?;

    let size = "3 steps and 2 connections";
    let steps = [
        "\"API Post (JSON)\" (api-1)",
        "\"Manual\" (manual-1)",
        "\"Run Custom JavaScript\" (script-1)",
    ];
    let told = [
        json!({ "action": "Create", "changes": [
            { "field": "graph", "newValue": size, "summary": steps },
        ] }),
        json!({ "action": "Update", "changes": [
            { "field": "graph", "oldValue": size, "newValue": size, "summary": [
                "Changed \"JavaScript Code\" in \"Run Custom JavaScript\" (script-1)",
                "Changed \"Request Body\", \"Request Headers\" and \"URL\" in \"API Post (JSON)\" (api-1)",
            ] },
        ] }),
        json!({ "action": "Delete", "changes": [
            { "field": "graph", "oldValue": size, "summary": steps },
        ] }),
    ];
    for entries in [audited.stored().await?, audited.exported().await?] {
        assert!(!format!("{entries:?}").contains(SECRET), "{entries:?}");
        let graphs: Vec<Value> = entries.iter().map(|entry| only("graph", entry)).collect();
        assert_eq!(graphs, told);
    }
    Ok(())
}

/// An entry about a run of a runbook says where its steps stand and what somebody did to them,
/// and neither the script of a step, nor what it printed, nor the note somebody left with it.
#[tokio::test]
async fn what_a_step_of_a_runbook_printed_is_in_no_entry() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let service = audited.service();
    let alice = &audited.alice;
    let runbook_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runbook" (_id, version, "projectId", name, slug)
           VALUES ($1, 1, $2, 'Rotate keys', 'rotate-keys')"#,
    )
    .bind(runbook_id)
    .bind(audited.project_id)
    .execute(&audited.pool)
    .await?;

    let step = |id: &str, title: &str, status: &str| {
        json!({
            "step": { "id": id, "title": title, "type": "Bash", "script": format!("rotate {SECRET}") },
            "status": status,
            "output": format!("the new key is {SECRET}"),
            "errorMessage": SECRET,
        })
    };
    let waiting = json!([
        step("rotate", "Rotate the key", "Completed"),
        step("restart", "Restart the API", "WaitingForUser"),
    ]);
    let run = find_table("RunbookExecution").ok_or("no such table")?;
    let row = json!({
        "projectId": audited.project_id.to_string(),
        "runbookId": runbook_id.to_string(),
        "runbookNameSnapshot": "Rotate keys",
        "status": "WaitingForManualStep",
        "stepExecutions": waiting,
    });
    let row = serde_json::from_value(row)?;
    let created = service.create(run, row, alice, vec![]).await?;
    let id = created.record["_id"].as_str().ok_or("no id")?;

    // Somebody approves the step that waits, with a note.
    let mut approved = waiting.clone();
    approved[1]["status"] = json!("Pending");
    approved[1]["approvedAt"] = json!("2026-11-08T10:00:00.000Z");
    approved[1]["notes"] = json!(format!("used {SECRET}"));
    let steps = |steps: &Value| Map::from_iter([("stepExecutions".to_string(), steps.clone())]);
    let approval = AuditUpdate {
        event: AuditEvent {
            table_name: run.table_name.to_string(),
            operation: "update".to_string(),
            record_id: id.to_string(),
            tenant_id: Some(audited.project_id.to_string()),
            user_id: alice.user_id.clone(),
            actor_type: "User".to_string(),
            actor_id: None,
            api_key_name: None,
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: None,
        },
        before: steps(&waiting),
        after: steps(&approved),
        include_columns: Vec::new(),
    };
    let recorder = audited.recorder();
    assert!(recorder.record_update_event(&approval, Utc::now()).await?);

    let size = "2 steps: 1 done, 1 waiting for a person";
    let told = [
        json!({ "action": "Create", "changes": [
            { "field": "stepExecutions", "newValue": size, "summary": [
                "\"Rotate the key\" (step 1): done",
                "\"Restart the API\" (step 2): waiting for a person",
            ] },
        ] }),
        json!({ "action": "Update", "changes": [
            {
                "field": "stepExecutions",
                "oldValue": size,
                "newValue": "2 steps: 1 done, 1 pending",
                "summary": ["Approved \"Restart the API\" (step 2)"],
            },
        ] }),
    ];
    for entries in [audited.stored().await?, audited.exported().await?] {
        assert!(!format!("{entries:?}").contains(SECRET), "{entries:?}");
        let steps = entries.iter().map(|entry| only("stepExecutions", entry));
        assert_eq!(steps.collect::<Vec<_>>(), told);
    }
    Ok(())
}

/// Whether no entry may hold the value of `column`, as its model declares it: it is a secret, it is
/// kept encrypted or hashed, or nobody may read it.
fn is_redacted(column: &PgColumnDescriptor) -> bool {
    column.secret
        || column.encrypted
        || column.hashed
        || column
            .declared_read_permissions()
            .is_some_and(<[_]>::is_empty)
}

/// What an older server wrote into an entry in clear stays in the audit log until the entry is
/// deleted, and leaves as set: of every kind of record, whichever of its names the entry has, each
/// column that is a secret or that nobody may read, and every graph and every step of a run.
#[tokio::test]
async fn a_secret_that_was_stored_in_clear_does_not_leave() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;

    let mut kinds: Vec<(String, Vec<&str>)> = Vec::new();
    for table in pg_tables().iter().filter(|table| table.enable_audit_log) {
        let columns = table.columns().iter().filter(|it| is_redacted(it));
        let columns: Vec<&str> = columns.map(|it| it.name).collect();
        for kind in get_audit_log_resource_types_of_model(table) {
            kinds.push((kind, columns.clone()));
        }
    }
    // Those that were found in clear, by the names their entries have.
    for (kind, column) in [
        ("Probe", "key"),
        ("SMTP Config", "password"),
        ("Telemetry Ingestion Key", "secretKey"),
        ("Ingestion Key", "secretKey"),
        ("Monitor", "incomingRequestSecretKey"),
    ] {
        let mut known = kinds.iter();
        let is_known = known.any(|(name, columns)| name == kind && columns.contains(&column));
        assert!(is_known, "{kind}: {column}");
    }
    let mut entries: Vec<(&str, Value)> = Vec::new();
    for (kind, columns) in &kinds {
        let was_and_is = |column: &&str| {
            json!({
                "field": column,
                "oldValue": format!("{SECRET}-old"),
                "newValue": { "value": format!("{SECRET}-new") },
            })
        };
        entries.push((kind, columns.iter().map(was_and_is).collect()));
    }
    let steps =
        |status: &str| json!([{ "status": status, "output": SECRET, "step": { "id": "a" } }]);
    entries.extend([
        (
            "Workflow",
            json!([{ "field": "graph", "oldValue": graph("first"), "newValue": graph("second") }]),
        ),
        (
            "Workflow",
            json!([{ "field": "graph", "newValue": graph("first").to_string() }]),
        ),
        (
            "Runbook Execution",
            json!([{ "field": "stepExecutions", "oldValue": steps("Running"), "newValue": steps("Failed") }]),
        ),
    ]);

    let at = Utc::now() - ChronoDuration::minutes(10);
    let mut stored = String::new();
    for (kind, changes) in &entries {
        let row = json!({
            "_id": Uuid::now_v7().to_string(),
            "projectId": audited.project_id.to_string(),
            "resourceType": kind,
            "resourceId": Uuid::new_v4().to_string(),
            "action": "Update",
            "userType": "User",
            "changes": changes.to_string(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "retentionDate": (at + ChronoDuration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        stored.push_str(&format!("{row}\n"));
    }
    audited
        .clickhouse
        .insert_json_each_row_bytes(AUDIT_LOG_CH_TABLE, stored.as_bytes())
        .await?;

    let exported = audited.exported().await?;
    assert_eq!(exported.len(), entries.len());
    for entry in &exported {
        assert!(!entry.to_string().contains(SECRET), "{entry}");
    }
    let of_kind = |kind: &str| -> Vec<&Value> {
        let entries = exported.iter().filter(|it| it["resourceType"] == *kind);
        entries
            .flat_map(|it| it["changes"].as_array())
            .flatten()
            .collect()
    };
    for (kind, columns) in &kinds {
        let left = of_kind(kind);
        for column in columns {
            let of_column = left.iter().filter(|change| change["field"] == **column);
            for change in of_column.clone() {
                assert_eq!(
                    change["oldValue"], *AUDIT_LOG_REDACTED_VALUE,
                    "{kind}: {column}"
                );
                assert_eq!(
                    change["newValue"], *AUDIT_LOG_REDACTED_VALUE,
                    "{kind}: {column}"
                );
            }
            assert!(of_column.count() > 0, "{kind}: {column} is not named");
        }
    }
    let size = "3 steps and 2 connections";
    let of_workflows = of_kind("Workflow");
    let graphs = of_workflows.iter().filter(|it| it["field"] == "graph");
    assert_eq!(
        graphs
            .map(|it| [&it["oldValue"], &it["newValue"]])
            .collect::<Vec<_>>(),
        [[&json!(size), &json!(size)], [&Value::Null, &json!(size)]]
    );
    let of_runs = of_kind("Runbook Execution");
    let steps = of_runs.iter().find(|it| it["field"] == "stepExecutions");
    let steps = steps.ok_or("the steps are not named")?;
    assert_eq!(
        steps["summary"],
        json!(["Step 1 went from running to failed"])
    );
    Ok(())
}
