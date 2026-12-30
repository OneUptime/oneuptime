//! What an entry of the audit log holds, stored and exported.
//!
//! No secret is in one, and none leaves in an export (#17164): not what somebody typed into a step
//! of a workflow, not what a step of a runbook signs in with (#17741) or printed, and not what an
//! older server wrote into an entry in clear. An entry says where a large setting or a long text
//! was changed (#17388), is called by whom or what it is about (#17004), and names the records a
//! new one was made with (#18525). No change is without one (#18868).

#[path = "support/audit_queue.rs"]
mod audit_queue;
#[path = "support/clickhouse.rs"]
mod clickhouse;

use async_trait::async_trait;
use audit_queue::store_queued_entries;
use axum::extract::State;
use axum::routing::post;
use axum::Router;
use chrono::{Duration as ChronoDuration, Utc};
use ou_analytics_api::audit_log_access::get_audit_log_resource_types_of_model;
use ou_cache::redis_semaphore::Semaphore;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{
    find_table, AuditEmitter, AuditEvent, AuditUpdate, InteractionProps, PgRow, PgService,
    PgServiceConfig, SqlxPgExecutor, ToldChange,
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

/// A project with audit logs, and a webhook to export them to.
struct Audited {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    project_id: Uuid,
    /// A write by Alice, who is on a team of the project.
    alice: InteractionProps,
    webhook: String,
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
        let webhook = format!("http://{}/audit", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        Ok(Self {
            pool,
            clickhouse,
            project_id,
            alice: InteractionProps::for_user(alice.to_string(), None::<String>).on_behalf_of(),
            webhook,
            received,
        })
    }

    fn recorder(&self) -> Arc<PgAuditLogRecorder> {
        self.recorder_on(&self.clickhouse)
    }

    fn recorder_on(&self, clickhouse: &ClickHouseClient) -> Arc<PgAuditLogRecorder> {
        let license = LicenseProvider::new(
            Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
                enterprise_edition_first_seen_at: Some(Utc::now() - ChronoDuration::days(1)),
                ..LicenseInputs::default()
            })),
            TrustedLicenseKeyRing::empty(),
        );
        Arc::new(PgAuditLogRecorder::new(
            self.pool.clone(),
            clickhouse.clone(),
            Arc::new(license),
            false,
        ))
    }

    /// The database service, whose writes the audit log records.
    fn service(&self) -> PgService {
        self.service_with(self.recorder())
    }

    fn service_with(&self, recorder: Arc<dyn AuditEmitter>) -> PgService {
        let config = PgServiceConfig {
            audit_emitter: Some(recorder),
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
        self.exported_as(2).await
    }

    /// Exports every entry there is as records of this version, and answers what the webhook was
    /// sent of them.
    async fn exported_as(&self, version: i32) -> Result<Vec<Value>, Problem> {
        store_queued_entries(&self.pool, &self.clickhouse).await?;
        self.received.lock().clear();
        sqlx::query(r#"DELETE FROM "AuditLogExport""#)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"INSERT INTO "AuditLogExport" (_id, version, "projectId", name, "destinationType", config, secrets, "isEnabled", "schemaVersion", "startsAt")
               VALUES ($1, 1, $2, 'SIEM', 'webhook', $3, '{}', true, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id)
        .bind(json!({ "url": self.webhook, "bodyFormat": "ndjson" }))
        .bind(version)
        .bind(Utc::now() - ChronoDuration::hours(1))
        .execute(&self.pool)
        .await?;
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

/// An entry about a runbook holds its steps, and tells as set what a step signs in to another server
/// with: in its address, and in its headers and its body, which are each one text.
#[tokio::test]
async fn what_a_step_signs_in_with_is_in_no_entry() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let (service, alice) = (audited.service(), &audited.alice);
    let runbook = find_table("Runbook").ok_or("no such table")?;

    let restart = |shop: &str, secret: &str| {
        json!([{
            "id": "restart",
            "order": 1,
            "type": "HttpRequest",
            "title": "Restart the shop",
            "config": {
                "url": format!("https://ops:{secret}@example.com/{shop}/restart?key={secret}"),
                "method": "POST",
                "headersJson": format!(r#"{{ "Accept": "text/html", "X-Functions-Key": "{secret}" }}"#),
                "body": format!(r#"{{ "pass": "{secret}", "shop": "{shop}" }}"#),
            },
        }])
    };
    let row = json!({
        "projectId": audited.project_id.to_string(),
        "name": "Restart",
        "steps": restart("berlin", SECRET),
    });
    let row = serde_json::from_value(row)?;
    let created = service.create(runbook, row, alice, vec![]).await?;
    let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
    for (shop, secret) in [
        ("berlin", format!("{SECRET}-2")),
        ("paris", format!("{SECRET}-2")),
    ] {
        let change = serde_json::from_value(json!({ "steps": restart(shop, &secret) }))?;
        service
            .update_one_by_id(runbook, id, change, None, alice)
            .await?;
    }

    let told = |shop: &str| {
        json!([{
            "id": "restart",
            "order": 1,
            "type": "HttpRequest",
            "title": "Restart the shop",
            "config": {
                "url": format!("https://ops:[REDACTED]@example.com/{shop}/restart?key=[REDACTED]"),
                "method": "POST",
                "headersJson": r#"{"Accept":"text/html","X-Functions-Key":"[REDACTED]"}"#,
                "body": format!(r#"{{"pass":"[REDACTED]","shop":"{shop}"}}"#),
            },
        }])
    };
    let changed = |settings: &[&str]| -> Vec<String> {
        let lines = settings.iter();
        lines
            .map(|it| format!("Changed restart › config › {it}"))
            .collect()
    };
    let expected = [
        json!(["Create", null, told("berlin"), null]),
        json!([
            "Update",
            told("berlin"),
            told("berlin"),
            changed(&["body", "headersJson", "url"])
        ]),
        json!([
            "Update",
            told("berlin"),
            told("paris"),
            changed(&["body", "url"])
        ]),
    ];
    for entries in [audited.stored().await?, audited.exported().await?] {
        assert!(!format!("{entries:?}").contains(SECRET), "{entries:?}");
        let steps = entries.iter().map(|entry| {
            let change = &only("steps", entry)["changes"][0];
            json!([
                entry["action"],
                change["oldValue"],
                change["newValue"],
                change["summary"]
            ])
        });
        assert_eq!(steps.collect::<Vec<_>>(), expected);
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

/// The changes of each update among `entries`.
fn updates(entries: &[Value]) -> Vec<Value> {
    let updates = entries.iter().filter(|entry| entry["action"] == "Update");
    updates.map(|entry| entry["changes"].clone()).collect()
}

/// An entry says what was changed where a setting or a text is too long to show (#17388): the
/// place in a layout, the end of a stylesheet. No line quotes a value, and what is a secret by its
/// name, or by the name beside it, is told as set. An export has the lines from version 2 of its
/// records on, and a name that was changed is one change in every version (#17004).
#[tokio::test]
async fn an_entry_says_where_a_long_value_was_changed() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let service = audited.service();

    let layout = |titles: &[&str], secret: &str| {
        let widgets = titles.iter().enumerate().map(|(at, title)| {
            json!({
                "componentId": { "_type": "ObjectID", "value": format!("widget-{at}") },
                "arguments": {
                    "chartTitle": title,
                    "requestHeaders": { "Authorization": secret, "Accept": "text/html" },
                    "variables": [{ "key": "apiKey", "value": secret }],
                },
            })
        });
        json!({ "components": widgets.collect::<Vec<_>>() })
    };
    let mut titles = ["CPU"; 100];
    let large = layout(&titles, SECRET);
    titles[41] = "Memory";
    let changed_large = layout(&titles, SECRET);
    assert!(large.to_string().len() > 16 * 1024);
    let small = |title: &str, secret: &str| layout(&[title], &format!("{SECRET}-{secret}"));
    let css = |end: &str| json!(format!("{}{end}", "a".repeat(50_000)));
    for (table, name, field, before, after) in [
        (
            "Dashboard",
            "Large",
            "dashboardViewConfig",
            large.clone(),
            changed_large.clone(),
        ),
        (
            "Dashboard",
            "Small",
            "dashboardViewConfig",
            small("CPU", "old"),
            small("Memory", "new"),
        ),
        ("StatusPage", "Shop", "customCSS", css("old"), css("new")),
        (
            "Label",
            "Checkout",
            "name",
            json!("Checkout"),
            json!("Checkout 2"),
        ),
    ] {
        let table = find_table(table).ok_or(table)?;
        let mut row = Map::new();
        row.insert("projectId".to_string(), json!(audited.project_id));
        row.insert("name".to_string(), json!(name));
        if table.find_column("color").is_some() {
            row.insert("color".to_string(), json!("#ff0000"));
        }
        row.insert(field.to_string(), before);
        let created = service.create(table, row, &audited.alice, vec![]).await?;
        let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
        let change = Map::from_iter([(field.to_string(), after)]);
        service
            .update_one_by_id(table, id, change, None, &audited.alice)
            .await?;
    }

    let change = |field: &str, [before, after]: [Value; 2], lines: Value| json!([{ "field": field, "oldValue": before, "newValue": after, "summary": lines }]);
    let size = |layout: &Value| {
        let tenths = (layout.to_string().len() * 10 + 512) / 1024;
        json!(format!("[{}.{} KB of JSON]", tenths / 10, tenths % 10))
    };
    let end = |end: &str| {
        let before = "a".repeat(200);
        json!(format!("[… 49,800 characters] {before}{end}"))
    };
    let told = [
        change(
            "dashboardViewConfig",
            [size(&large), size(&changed_large)],
            json!(["Changed components › 42 › arguments › chartTitle"]),
        ),
        change(
            "dashboardViewConfig",
            ["CPU", "Memory"].map(|title| layout(&[title], AUDIT_LOG_REDACTED_VALUE)),
            json!([
                "Changed components › 1 › arguments › chartTitle",
                "Changed components › 1 › arguments › requestHeaders › Authorization",
                "Changed components › 1 › arguments › variables › apiKey › value",
            ]),
        ),
        change("customCSS", ["old", "new"].map(end), Value::Null),
        change(
            "name",
            [json!("Checkout"), json!("Checkout 2")],
            Value::Null,
        ),
    ];
    let without_lines = |left_out: fn(&Value) -> bool| {
        let mut told = told.to_vec();
        let changes = told.iter_mut().filter_map(|it| it[0].as_object_mut());
        for change in changes {
            change.retain(|key, lines| key != "summary" || !left_out(lines));
        }
        told
    };

    let stored = audited.stored().await?;
    assert_eq!(updates(&stored), without_lines(Value::is_null));
    for (version, told) in [
        (1, without_lines(|_| true)),
        (2, told.to_vec()),
        (3, told.to_vec()),
    ] {
        let sent = audited.exported_as(version).await?;
        assert_eq!(updates(&sent), told, "version {version}");
        assert!(!format!("{sent:?}").contains(SECRET), "{sent:?}");
        // One entry for each record that was made, and one for each that was changed.
        assert_eq!(sent.len(), 8);
    }
    assert!(!format!("{stored:?}").contains(SECRET), "{stored:?}");
    Ok(())
}

/// Who was invited, what a team may do and who owns a policy is said by the name of the person or
/// the team, from a record's first entry to its last (#17004), and what kind of a record it is by
/// the name the audit log has always had for it (#17388).
#[tokio::test]
async fn an_entry_is_called_by_whom_it_is_about() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let service = audited.service();
    let [bob, team, policy] = [(); 3].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "User" (_id, version, name, email, slug)
           VALUES ($1, 1, 'Bob', 'bob@example.com', 'bob')"#,
    )
    .bind(bob)
    .execute(&audited.pool)
    .await?;
    for (sql, id) in [
        (
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug)
               VALUES ($1, 1, $2, 'Night', 'night')"#,
            team,
        ),
        (
            r#"INSERT INTO "OnCallDutyPolicy" (_id, version, "projectId", name, slug)
               VALUES ($1, 1, $2, 'Weekends', 'weekends')"#,
            policy,
        ),
    ] {
        sqlx::query(sql)
            .bind(id)
            .bind(audited.project_id)
            .execute(&audited.pool)
            .await?;
    }

    let owner = json!({ "onCallDutyPolicyId": policy, "userId": bob });
    let member = json!({
        "teamId": team,
        "userId": bob,
        "inviteeEmail": "bob.at.work@example.com",
        "hasAcceptedInvitation": false,
    });
    let permission = json!({ "teamId": team, "permission": "ReadProjectLabel" });
    // As the server writes for her: a service of the test's own would refuse a person who is not in
    // the project yet.
    let mut by_alice = audited.alice.clone();
    by_alice.ignore_hooks = true;
    for (table, mut row, change) in [
        (
            "TeamMember",
            member,
            Some(("hasAcceptedInvitation", json!(true))),
        ),
        (
            "TeamPermission",
            permission,
            Some(("isBlockPermission", json!(true))),
        ),
        ("OnCallDutyPolicyOwnerUser", owner, None),
    ] {
        let table = find_table(table).ok_or(table)?;
        row["projectId"] = json!(audited.project_id);
        let row = serde_json::from_value(row)?;
        let created = service.create(table, row, &by_alice, vec![]).await?;
        let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
        if let Some((field, value)) = change {
            let change = Map::from_iter([(field.to_string(), value)]);
            service
                .update_one_by_id(table, id, change, None, &by_alice)
                .await?;
        }
        service
            .delete_one_by_id(table, id, false, &by_alice)
            .await?;
    }

    let sent = audited.exported().await?;
    let called = sent.iter().map(|entry| {
        let fields = [
            "action",
            "resourceType",
            "resourceName",
            "rootResourceType",
            "rootResourceId",
        ];
        fields.map(|field| entry[field].as_str().unwrap_or("nothing"))
    });
    let (team, policy) = (team.to_string(), policy.to_string());
    let of_team = |action, kind, name| [action, kind, name, "Team", team.as_str()];
    let of_policy = |action| {
        let kind = "OnCallDutyPolicy User Owner";
        [action, kind, "Bob", "On-Call Policy", policy.as_str()]
    };
    assert_eq!(
        called.collect::<Vec<_>>(),
        [
            // Until he joins, the project knows him by the address it invited him at.
            of_team("Create", "Team Member", "bob.at.work@example.com"),
            of_team("Update", "Team Member", "Bob"),
            of_team("Delete", "Team Member", "Bob"),
            of_team("Create", "Team Permission", "Night"),
            of_team("Update", "Team Permission", "Night"),
            of_team("Delete", "Team Permission", "Night"),
            of_policy("Create"),
            of_policy("Delete"),
        ]
    );
    Ok(())
}

/// A new record's entry names the records it was made with (#18525): the labels a permission is
/// limited to, and an incident's monitors, on-call policies and labels, each by its id and its
/// name, as the entry of its delete does.
#[tokio::test]
async fn an_entry_of_a_new_record_names_what_it_was_made_with() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let service = audited.service();
    let project = audited.project_id;
    let [team, label, status, monitor, policy] = [(); 5].map(|()| Uuid::new_v4());
    let [state, severity] = [(); 2].map(|()| Uuid::new_v4());
    let records = format!(
        r##"
        INSERT INTO "Team" (_id, version, "projectId", name, slug)
        VALUES ('{team}', 1, '{project}', 'Night', 'night');
        INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
        VALUES ('{label}', 1, '{project}', 'Payments', 'payments', '#0000ff');
        INSERT INTO "MonitorStatus" (_id, version, "projectId", name, slug, color, priority)
        VALUES ('{status}', 1, '{project}', 'Operational', 'operational', '#00ff00', 1);
        INSERT INTO "Monitor" (_id, version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
        VALUES ('{monitor}', 1, '{project}', 'Checkout', 'checkout', 'API', '{status}');
        INSERT INTO "OnCallDutyPolicy" (_id, version, "projectId", name, slug)
        VALUES ('{policy}', 1, '{project}', 'Weekends', 'weekends');
        INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order")
        VALUES ('{state}', 1, '{project}', 'Identified', 'identified', '#ff0000', 1);
        INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order")
        VALUES ('{severity}', 1, '{project}', 'Critical', 'critical', '#ff0000', 1);
        "##
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(records))
        .execute(&audited.pool)
        .await?;

    let permission = json!({
        "projectId": project,
        "teamId": team,
        "permission": "ReadProjectIncident",
        "labels": [{ "_id": label }],
    });
    let incident = json!({
        "projectId": project,
        "title": "Checkout is down",
        "currentIncidentStateId": state,
        "incidentSeverityId": severity,
        "monitors": [{ "_id": monitor }],
        "onCallDutyPolicies": [{ "_id": policy }],
        "labels": [{ "_id": label }],
        "hosts": [],
    });
    for (table, row) in [("TeamPermission", permission), ("Incident", incident)] {
        let table = find_table(table).ok_or(table)?;
        let row = serde_json::from_value(row)?;
        let created = service.create(table, row, &audited.alice, vec![]).await?;
        let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
        service
            .delete_one_by_id(table, id, false, &audited.alice)
            .await?;
    }

    let payments = ("labels", json!([{ "_id": label, "name": "Payments" }]));
    let checkout = ("monitors", json!([{ "_id": monitor, "name": "Checkout" }]));
    let weekends = (
        "onCallDutyPolicies",
        json!([{ "_id": policy, "name": "Weekends" }]),
    );
    for entries in [audited.stored().await?, audited.exported().await?] {
        assert_eq!(entries.len(), 4, "{entries:?}");
        for (of, (field, records)) in [
            (&entries[..2], &payments),
            (&entries[2..], &payments),
            (&entries[2..], &checkout),
            (&entries[2..], &weekends),
        ] {
            let mut told: Vec<Value> = of.iter().map(|entry| only(field, entry)).collect();
            // An export says of each change that no line explains it.
            for told in &mut told {
                let changes = told["changes"].as_array_mut().into_iter().flatten();
                for change in changes.filter_map(Value::as_object_mut) {
                    change.retain(|key, value| key != "summary" || !value.is_null());
                }
            }
            assert_eq!(
                told,
                [
                    json!({ "action": "Create", "changes": [{ "field": field, "newValue": records }] }),
                    json!({ "action": "Delete", "changes": [{ "field": field, "oldValue": records }] }),
                ]
            );
        }
        // A list it was given empty names nothing.
        assert_eq!(only("hosts", &entries[2])["changes"], json!([]));
    }
    Ok(())
}

/// Where the queue does not take an entry, the change it tells of stores it itself (#17261).
#[tokio::test]
async fn an_entry_that_the_queue_does_not_take_is_stored_at_once() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    sqlx::query("DROP TABLE ou_jobs")
        .execute(&audited.pool)
        .await?;
    let label = json!({
        "projectId": audited.project_id.to_string(),
        "name": "Payments",
        "color": "#0000ff",
    });
    let table = find_table("Label").ok_or("no such table")?;
    let service = audited.service();
    let label = serde_json::from_value(label)?;
    service.create(table, label, &audited.alice, vec![]).await?;
    let sql =
        format!("SELECT action, resourceType, resourceName, userName FROM {AUDIT_LOG_CH_TABLE}");
    let stored: Vec<Value> = audited.clickhouse.query_json_rows(&sql).await?;
    assert_eq!(
        stored,
        [json!({
            "action": "Create",
            "resourceType": "Label",
            "resourceName": "Payments",
            "userName": "Alice",
        })]
    );
    Ok(())
}

/// A recorder whose database is altered once a change is made, and again when it is recorded.
struct Altered {
    recorder: Arc<PgAuditLogRecorder>,
    pool: PgPool,
    once_made: &'static str,
    once_recorded: &'static str,
}

#[async_trait]
impl AuditEmitter for Altered {
    async fn emit_audit(&self, event: AuditEvent) {
        self.recorder.emit_audit(event).await;
    }

    async fn keeps_entry_of(&self, event: &AuditEvent) -> bool {
        self.recorder.keeps_entry_of(event).await
    }

    async fn owed_entry(&self, change: &ToldChange, row: Option<&PgRow>) -> Option<JobWithRecord> {
        self.recorder.owed_entry(change, row).await
    }

    async fn record(&self, change: ToldChange, owed: Option<JobWithRecord>) {
        let made = sqlx::query(self.once_made).execute(&self.pool).await;
        assert!(made.is_ok(), "{made:?}");
        self.recorder.record(change, owed).await;
        let recorded = sqlx::query(self.once_recorded).execute(&self.pool).await;
        assert!(recorded.is_ok(), "{recorded:?}");
    }
}

/// The entry of a change is queued with the change (#18868): the queue and ClickHouse both fail
/// right after it, and the entry is stored all the same, once.
#[tokio::test]
async fn a_change_has_its_entry_though_nothing_answers_right_after_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool.clone(), clickhouse).await?;
    let nowhere = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let loses_both = Altered {
        recorder: audited.recorder_on(&nowhere),
        pool: pool.clone(),
        once_made: r#"ALTER TABLE "ou_jobs" RENAME TO "ou_jobs_away""#,
        once_recorded: r#"ALTER TABLE "ou_jobs_away" RENAME TO "ou_jobs""#,
    };
    let label = find_table("Label").ok_or("no such table")?;

    // How many of its entries still wait for the server that made the change.
    for (service, waiting) in [
        (audited.service(), 0),
        (audited.service_with(Arc::new(loses_both)), 3),
    ] {
        let row = json!({ "projectId": audited.project_id, "name": "Shop", "color": "#0000ff" });
        let row = serde_json::from_value(row)?;
        let created = service.create(label, row, &audited.alice, vec![]).await?;
        let id = created.record["_id"].as_str().ok_or("no id")?.parse()?;
        let renamed = serde_json::from_value(json!({ "name": "Store" }))?;
        service
            .update_one_by_id(label, id, renamed, None, &audited.alice)
            .await?;
        service
            .delete_one_by_id(label, id, false, &audited.alice)
            .await?;

        let held: i64 =
            sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "available_at" > NOW()"#)
                .fetch_one(&pool)
                .await?;
        assert_eq!(held, waiting);
        store_queued_entries(&pool, &audited.clickhouse).await?;
        let sql = format!(
            "SELECT action, resourceName AS name, userName AS person, changes
             FROM {AUDIT_LOG_CH_TABLE} WHERE resourceId = '{id}' ORDER BY _id"
        );
        let stored: Vec<Value> = audited.clickhouse.query_json_rows(&sql).await?;
        let mut told = Vec::new();
        for entry in &stored {
            let changes: Value = serde_json::from_str(entry["changes"].as_str().ok_or("none")?)?;
            let name = only(
                "name",
                &json!({ "action": entry["action"], "changes": changes }),
            );
            told.push(json!([entry["name"], entry["person"], name]));
        }
        let expected = [
            json!(["Shop", "Alice", { "action": "Create", "changes": [
                { "field": "name", "newValue": "Shop" },
            ] }]),
            // By the name it had: whoever looks for "Shop" learns here what it is called now.
            json!(["Shop", "Alice", { "action": "Update", "changes": [
                { "field": "name", "oldValue": "Shop", "newValue": "Store" },
            ] }]),
            json!(["Store", "Alice", { "action": "Delete", "changes": [
                { "field": "name", "oldValue": "Store" },
            ] }]),
        ];
        assert_eq!(told, expected);
    }
    Ok(())
}

/// A server that has never read what a project records, and cannot as somebody makes a change
/// there, makes the change all the same. Its entry is worked out right after it.
#[tokio::test]
async fn an_entry_that_could_not_be_foreseen_is_recorded_after_the_change() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool.clone(), clickhouse).await?;
    let service = audited.service_with(Arc::new(Altered {
        recorder: audited.recorder(),
        pool: pool.clone(),
        once_made: r#"ALTER TABLE "ProjectAway" RENAME TO "Project""#,
        once_recorded: "SELECT 1",
    }));
    sqlx::query(r#"ALTER TABLE "Project" RENAME TO "ProjectAway""#)
        .execute(&pool)
        .await?;
    let label = find_table("Label").ok_or("no such table")?;
    let row = json!({ "projectId": audited.project_id, "name": "Shop", "color": "#0000ff" });
    let row = serde_json::from_value(row)?;
    service.create(label, row, &audited.alice, vec![]).await?;
    let stored = audited.stored().await?;
    let names: Vec<Value> = stored.iter().map(|entry| only("name", entry)).collect();
    let named = json!([{ "field": "name", "newValue": "Shop" }]);
    assert_eq!(names, [json!({ "action": "Create", "changes": named })]);
    Ok(())
}

/// The entry that is queued with a change says in the end what the change came to. One that came
/// to nothing has none, so nobody reads of a change that was not made; one whose record nobody
/// could read has one all the same.
#[tokio::test]
async fn an_entry_says_what_became_of_its_change() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool.clone(), clickhouse).await?;
    let recorder = audited.recorder();
    let (label, project) = (Uuid::new_v4().to_string(), audited.project_id.to_string());
    let event = |made: &str| {
        AuditEvent::made_by(&audited.alice, "Label", made, &label, Some(project.clone()))
    };
    let named = |name: &str| Map::from_iter([("name".to_string(), json!(name))]);
    let renamed = |to: &str| {
        ToldChange::Update(AuditUpdate {
            event: event("update"),
            before: named("Shop"),
            after: named(to),
            include_columns: Vec::new(),
        })
    };
    let deleted = ToldChange::Made(event("delete"));
    for (foreseen, came_to) in [
        (renamed("Store"), renamed("Shop")),
        (deleted.clone(), deleted),
    ] {
        let owed = recorder.owed_entry(&foreseen, None).await;
        let owed = owed.ok_or("no entry is queued with the change")?;
        owed.queue_on(&mut *pool.acquire().await?).await?;
        recorder.record(came_to, Some(owed)).await;
    }
    let told = json!({ "action": "Delete", "changes": [] });
    assert_eq!(audited.stored().await?, [told]);
    Ok(())
}

/// The log of a project tells what is done in it. A probe that the server offers every project is
/// in none, and what is still changed in a project that is deleted is for nobody to read.
#[tokio::test]
async fn what_is_done_in_no_project_has_no_entry() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool.clone(), clickhouse).await?;
    let [probe, label] = [(); 2].map(|()| Uuid::new_v4());
    sqlx::query(
        r#"WITH "global" AS (
               INSERT INTO "Probe" (_id, version, key, name, slug, "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, 'key', 'Europe', 'europe', '1.0.0', true)
           )
           INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
           VALUES ($2, 1, $3, 'Europe', 'europe', '#0000ff')"#,
    )
    .bind(probe)
    .bind(label)
    .bind(audited.project_id)
    .execute(&pool)
    .await?;
    let rename = async |table: &str, id: Uuid| {
        let table = find_table(table).ok_or("no such table")?;
        let name = Map::from_iter([("name".to_string(), json!("Asia"))]);
        let renamed = audited
            .service()
            .update_one_by_id(table, id, name, None, &audited.alice)
            .await;
        renamed.map_err(Problem::from)
    };
    rename("Probe", probe).await?;
    assert_eq!(audited.stored().await?.len(), 0);
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NOW()"#)
        .execute(&pool)
        .await?;
    rename("Label", label).await?;
    assert_eq!(audited.stored().await?.len(), 0);
    sqlx::query(r#"UPDATE "Project" SET "deletedAt" = NULL"#)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "Label" SET name = 'Europe'"#)
        .execute(&pool)
        .await?;
    rename("Label", label).await?;
    assert_eq!(
        audited.stored().await?.len(),
        1,
        "a project that is there has it"
    );
    Ok(())
}

/// What a project records is known from when it was last read, for as long as it cannot be read
/// (#18868).
#[tokio::test]
async fn a_change_is_recorded_though_its_project_cannot_be_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse::fresh_audit_clickhouse().await?);
    let audited = Audited::new(pool, clickhouse).await?;
    let project = Some(audited.project_id.to_string());
    let label = Uuid::new_v4().to_string();
    let made = AuditEvent::made_by(&audited.alice, "Label", "create", &label, project);
    let recorder = audited.recorder();
    let now = Utc::now();
    assert!(recorder.record_event(&made, now).await?);

    sqlx::query(r#"ALTER TABLE "Project" RENAME TO "ProjectAway""#)
        .execute(&audited.pool)
        .await?;
    let later = now + ChronoDuration::minutes(5);
    assert!(recorder.record_event(&made, later).await?);
    // One that never read them cannot say, and says so.
    assert!(audited.recorder().record_event(&made, later).await.is_err());
    assert_eq!(audited.stored().await?.len(), 2);
    Ok(())
}
