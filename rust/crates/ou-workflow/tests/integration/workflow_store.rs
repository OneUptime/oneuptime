//! The workflows, variables and runs the engine reads and writes, on Node's tables: what
//! Node's builder and services wrote is read as Node's runner reads it, and what a run
//! writes is what Node's dashboard reads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::TestPgDatabase;
use ou_workflow::components::{BaseModelStore, IntegrationBackend};
use ou_workflow::engine::WorkflowStore;
use ou_workflow::types::{
    ExecuteWorkflowRequest, WorkflowError, WorkflowLogRecord, WorkflowRunAs, WorkflowStatus,
    WorkflowStepTraceEntry, WorkflowVariableType,
};
use ou_workflow::workflow_store::{status_text, workflow_graph};
use ou_workflow::{
    ApprovalStore, InMemoryBaseModelStore, InMemoryWorkflowQueue, NoopOAuth2Refresher,
    PgWorkflowStore, WorkflowEngine, WorkflowEngineConfig, WorkflowEngineParts,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("workflow-store", "-encryption");
const PREVIOUS_SECRET: &str = concat!("workflow-store", "-previous");

struct Store {
    _database: TestPgDatabase,
    pool: PgPool,
    service: Arc<PgService>,
    store: PgWorkflowStore,
}

async fn start() -> Fallible<Option<Store>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let config = PgServiceConfig {
        encryption_secret: SECRET.to_string(),
        previous_encryption_secret: Some(PREVIOUS_SECRET.to_string()),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, config));
    let store = PgWorkflowStore::new(
        pool.clone(),
        service.clone(),
        SECRET,
        Some(PREVIOUS_SECRET.to_string()),
    );
    Ok(Some(Store {
        _database: database,
        pool,
        service,
        store,
    }))
}

async fn seed_project(pool: &PgPool) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Project\" (\"_id\", version, name, slug) VALUES ($1::uuid, 1, 'Store', $2)",
    )
    .bind(&id)
    .bind(format!("store-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

/// A workflow as Node's services write it: `columns` over its defaults.
async fn seed_workflow(pool: &PgPool, project: &str, columns: Value) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    let mut row = json!({
        "_id": id,
        "version": 1,
        "projectId": project,
        "name": "Workflow",
        "slug": format!("workflow-{id}"),
        "isEnabled": true,
        "isArchived": false,
    });
    for (column, value) in columns.as_object().cloned().unwrap_or_default() {
        row[column] = value;
    }
    // Only the columns given: the others keep their defaults.
    let names: Vec<String> = row
        .as_object()
        .map(|row| row.keys().map(|column| format!("\"{column}\"")).collect())
        .unwrap_or_default();
    let names = names.join(", ");
    let sql = format!(
        "INSERT INTO \"Workflow\" ({names}) SELECT {names} FROM jsonb_populate_record(NULL::\"Workflow\", $1)"
    );
    sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(&row)
        .execute(pool)
        .await?;
    Ok(id)
}

async fn seed_role(pool: &PgPool, project: &str) -> Fallible<String> {
    let role = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"CustomRole\" (\"_id\", version, \"projectId\", name, slug) VALUES ($1::uuid, 1, $2::uuid, 'Responders', $3)",
    )
    .bind(&role)
    .bind(project)
    .bind(format!("responders-{role}"))
    .execute(pool)
    .await?;
    Ok(role)
}

/// Writes `key` to `workflow`'s `column` through the database layer (encrypted), and its
/// lookup hash under `secret`.
async fn write_key(
    store: &Store,
    workflow: &str,
    (column, key): (&str, &str),
    hash: Option<&str>,
) -> TestResult {
    let mut data = Map::new();
    data.insert(column.to_string(), json!(key));
    if let Some(hash) = hash {
        data.insert(format!("{column}Hash"), json!(hash));
    }
    let props = InteractionProps {
        ignore_hooks: true,
        ..InteractionProps::root()
    };
    store
        .service
        .update_one_by_id(
            find_table("Workflow").ok_or("Workflow")?,
            Uuid::parse_str(workflow)?,
            data,
            None,
            &props,
        )
        .await?;
    Ok(())
}

/// The builder's graph: a webhook trigger, an If / Else, a log on each branch, and a
/// placeholder.
fn builder_graph() -> Value {
    json!({
        "nodes": [
            { "id": "rf-1", "data": { "id": "webhook-1", "metadataId": "webhook", "componentType": "Trigger", "nodeType": "Node", "arguments": {} } },
            { "id": "rf-2", "data": { "id": "if-else-1", "metadataId": "if-else", "componentType": "Component", "nodeType": "Node", "arguments": { "input-1": "{{local.components.webhook-1.returnValues.request-body.ok}}", "operator": "==", "input-2": "true" } } },
            { "id": "rf-3", "data": { "id": "log-1", "metadataId": "log", "componentType": "Component", "nodeType": "Node", "arguments": { "value": "yes" } } },
            { "id": "rf-4", "data": { "id": "log-2", "metadataId": "log", "componentType": "Component", "nodeType": "Node" } },
            { "id": "rf-5", "data": { "id": "placeholder", "nodeType": "PlaceholderNode", "componentType": "Trigger" } },
            { "id": "rf-6", "data": { "metadataId": "log" } }
        ],
        "edges": [
            { "source": "rf-1", "sourceHandle": "out", "target": "rf-2" },
            { "source": "rf-2", "sourceHandle": "yes", "target": "rf-3" },
            { "source": "rf-2", "sourceHandle": "no", "target": "rf-4" },
            { "source": "rf-2", "sourceHandle": "no", "target": "rf-gone" },
            { "source": "rf-3", "target": "rf-4" }
        ]
    })
}

#[test]
fn the_builders_graph_is_read_as_nodes_runner_reads_it() {
    let graph = workflow_graph(&builder_graph());
    let nodes: Vec<(&str, &str, bool)> = graph
        .nodes
        .iter()
        .map(|node| {
            (
                node.id.as_str(),
                node.component_id.as_str(),
                node.is_trigger,
            )
        })
        .collect();
    assert_eq!(
        nodes,
        [
            ("webhook-1", "webhook", true),
            ("if-else-1", "if-else", false),
            ("log-1", "log", false),
            ("log-2", "log", false),
        ]
    );
    assert_eq!(
        graph.trigger_node().map(|node| node.id.as_str()),
        Some("webhook-1")
    );
    assert_eq!(graph.outgoing_targets("webhook-1", "out"), ["if-else-1"]);
    assert_eq!(graph.outgoing_targets("if-else-1", "yes"), ["log-1"]);
    assert_eq!(graph.outgoing_targets("if-else-1", "no"), ["log-2"]);
    assert!(graph.outgoing_targets("log-1", "out").is_empty());
    assert_eq!(
        graph.find_node("log-1").map(|node| node.arguments.clone()),
        Some(
            json!({ "value": "yes" })
                .as_object()
                .cloned()
                .unwrap_or_default()
        )
    );
    assert!(workflow_graph(&Value::Null).nodes.is_empty());
    assert!(workflow_graph(&json!({ "nodes": [] })).edges.is_empty());
}

/// A workflow is read with its graph and settings, and with what it runs as: a custom role's
/// name and the permissions it gives a workflow.
#[tokio::test]
async fn a_workflow_is_read_as_nodes_runner_reads_it() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let plain = seed_workflow(
        pool,
        &project,
        json!({
            "name": "Page on errors",
            "triggerId": "webhook",
            "triggerArguments": { "listen-on": { "name": true } },
            "graph": builder_graph(),
            "runAs": "Default",
        }),
    )
    .await?;
    let workflow = store
        .store
        .get_workflow(&plain)
        .await?
        .ok_or("the workflow")?;
    assert_eq!(workflow.id, plain);
    assert_eq!(workflow.project_id, project);
    assert_eq!(workflow.name, "Page on errors");
    assert!(workflow.is_enabled && !workflow.is_archived);
    assert_eq!(workflow.trigger_id.as_deref(), Some("webhook"));
    assert_eq!(
        Value::Object(workflow.trigger_arguments),
        json!({ "listen-on": { "name": true } })
    );
    assert_eq!(workflow.graph.nodes.len(), 4);
    assert_eq!(workflow.run_as, WorkflowRunAs::Default);

    let role = seed_role(pool, &project).await?;
    // A role of another project gives a workflow of this one nothing.
    let elsewhere = seed_project(pool).await?;
    let theirs = seed_role(pool, &elsewhere).await?;
    for (permission, scope) in [
        ("CreateIncident", "All"),
        ("EditIncident", "Labels"),
        ("DeleteIncident", "Owned"),
    ] {
        sqlx::query(
            "INSERT INTO \"CustomRolePermission\" (version, \"projectId\", \"customRoleId\", permission, scope) VALUES (1, $1::uuid, $2::uuid, $3, $4)",
        )
        .bind(&project)
        .bind(&role)
        .bind(permission)
        .bind(scope)
        .execute(pool)
        .await?;
    }
    let cases = [
        (
            json!({ "runAs": "ProjectOwner" }),
            WorkflowRunAs::ProjectOwner,
        ),
        (json!({ "runAs": "" }), WorkflowRunAs::Default),
        (
            json!({ "runAs": "CustomRole", "runAsCustomRoleId": role }),
            WorkflowRunAs::CustomRole {
                role_id: role.clone(),
                role_name: Some("Responders".to_string()),
                permissions: ["CreateIncident", "EditIncident"].map(String::from).into(),
            },
        ),
        (
            json!({ "runAs": "CustomRole", "runAsCustomRoleId": theirs }),
            WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: BTreeSet::new(),
            },
        ),
        (
            json!({ "runAs": "CustomRole" }),
            WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: BTreeSet::new(),
            },
        ),
        (
            json!({ "runAs": "Superuser" }),
            WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: BTreeSet::new(),
            },
        ),
    ];
    for (columns, expected) in cases {
        let id = seed_workflow(pool, &project, columns.clone()).await?;
        let read = store.store.get_workflow(&id).await?.ok_or("the workflow")?;
        // A role that is not there keeps its id: the run's refusal names it.
        let expected = match (&expected, columns.get("runAsCustomRoleId")) {
            (
                WorkflowRunAs::CustomRole {
                    role_name: None, ..
                },
                Some(gone),
            ) => WorkflowRunAs::CustomRole {
                role_id: gone.as_str().unwrap_or_default().to_string(),
                role_name: None,
                permissions: BTreeSet::new(),
            },
            _ => expected,
        };
        assert_eq!(read.run_as, expected, "{columns}");
        assert!(read.graph.nodes.is_empty());
    }

    let deleted = seed_workflow(
        pool,
        &project,
        json!({ "deletedAt": Utc::now().to_rfc3339() }),
    )
    .await?;
    assert!(store.store.get_workflow(&deleted).await?.is_none());
    assert!(store
        .store
        .get_workflow(&Uuid::new_v4().to_string())
        .await?
        .is_none());
    assert!(store.store.get_workflow("not-an-id").await?.is_none());
    Ok(())
}

/// A workflow is found by the key it is started with: by its lookup hash, under this
/// `ENCRYPTION_SECRET` or the one before it, or by itself when it was kept as written.
#[tokio::test]
async fn a_workflow_is_found_by_the_key_presented() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let key = concat!("webhook", "-key-", "6f1c");
    let hooked = seed_workflow(pool, &project, json!({ "triggerId": "webhook" })).await?;
    let hash = ou_crypto::legacy_hash_bare(key, SECRET);
    write_key(&store, &hooked, ("webhookSecretKey", key), Some(&hash)).await?;
    let stored: String = sqlx::query_scalar(
        "SELECT \"webhookSecretKey\" FROM \"Workflow\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&hooked)
    .fetch_one(pool)
    .await?;
    assert_ne!(stored, key);
    let found = store
        .store
        .find_workflow_by_webhook_key(key)
        .await?
        .ok_or("found")?;
    assert_eq!(found.id, hooked);
    assert_eq!(found.webhook_secret_key.as_deref(), Some(key));
    assert!(store
        .store
        .find_workflow_by_webhook_key("other")
        .await?
        .is_none());
    assert!(store
        .store
        .find_workflow_by_webhook_key("")
        .await?
        .is_none());

    // Hashed under the secret before this one, during a rotation.
    let rotated_key = concat!("rotated", "-key-", "77aa");
    let rotated = seed_workflow(pool, &project, json!({})).await?;
    let previous_hash = ou_crypto::legacy_hash_bare(rotated_key, PREVIOUS_SECRET);
    write_key(
        &store,
        &rotated,
        ("webhookSecretKey", rotated_key),
        Some(&previous_hash),
    )
    .await?;
    let found = store
        .store
        .find_workflow_by_webhook_key(rotated_key)
        .await?
        .ok_or("found")?;
    assert_eq!(found.id, rotated);

    // A hash that names a workflow holding another key finds nothing.
    let liar = seed_workflow(pool, &project, json!({})).await?;
    let claimed = concat!("claimed", "-key");
    write_key(
        &store,
        &liar,
        ("webhookSecretKey", concat!("held", "-key")),
        Some(&ou_crypto::legacy_hash_bare(claimed, SECRET)),
    )
    .await?;
    assert!(store
        .store
        .find_workflow_by_webhook_key(claimed)
        .await?
        .is_none());

    // A key kept as it was written, before keys were encrypted.
    let legacy_key = concat!("legacy", "-key-", "0b9e");
    let legacy = seed_workflow(pool, &project, json!({ "webhookSecretKey": legacy_key })).await?;
    let found = store
        .store
        .find_workflow_by_webhook_key(legacy_key)
        .await?
        .ok_or("found")?;
    assert_eq!(found.id, legacy);

    // An incoming email key is an id: presented in any case, with spaces around it.
    let email_key = Uuid::new_v4().to_string();
    let mailed = seed_workflow(pool, &project, json!({ "triggerId": "incoming-email" })).await?;
    write_key(
        &store,
        &mailed,
        ("incomingEmailSecretKey", &email_key),
        Some(&ou_crypto::legacy_hash_bare(&email_key, SECRET)),
    )
    .await?;
    let presented = format!("  {}  ", email_key.to_uppercase());
    let found = store
        .store
        .find_workflow_by_incoming_email_key(&presented)
        .await?
        .ok_or("found")?;
    assert_eq!(found.id, mailed);
    assert!(store
        .store
        .find_workflow_by_incoming_email_key("not-an-id")
        .await?
        .is_none());
    assert!(store
        .store
        .find_workflow_by_incoming_email_key(&Uuid::new_v4().to_string())
        .await?
        .is_none());
    let legacy_email = Uuid::new_v4().to_string();
    let legacy_mailed = seed_workflow(
        pool,
        &project,
        json!({ "incomingEmailSecretKey": legacy_email }),
    )
    .await?;
    let found = store
        .store
        .find_workflow_by_incoming_email_key(&legacy_email)
        .await?
        .ok_or("found")?;
    assert_eq!(found.id, legacy_mailed);

    // Once the installation records every key as protected, none is looked up as written.
    sqlx::query(
        "INSERT INTO \"DataMigrations\" (version, name, executed, \"executedAt\") VALUES (1, 'ProtectPresentedKeysAtRest', true, now())",
    )
    .execute(pool)
    .await?;
    let protected = PgWorkflowStore::new(pool.clone(), store.service.clone(), SECRET, None);
    assert!(protected
        .find_workflow_by_webhook_key(legacy_key)
        .await?
        .is_none());
    assert!(protected
        .find_workflow_by_webhook_key(legacy_key)
        .await?
        .is_none());
    let found = protected.find_workflow_by_webhook_key(key).await?;
    assert_eq!(found.map(|workflow| workflow.id), Some(hooked));
    // A database that cannot say whether they are: they are looked up as written too.
    sqlx::query("ALTER TABLE \"DataMigrations\" RENAME TO \"DataMigrationsElsewhere\"")
        .execute(pool)
        .await?;
    let unsure = PgWorkflowStore::new(pool.clone(), store.service.clone(), SECRET, None);
    let found = unsure.find_workflow_by_webhook_key(legacy_key).await?;
    assert_eq!(found.map(|workflow| workflow.id), Some(legacy));
    Ok(())
}

/// The enabled workflows of a project that are not archived and listen on a trigger.
#[tokio::test]
async fn the_workflows_listening_on_a_trigger_are_read() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let other = seed_project(pool).await?;
    let listening =
        seed_workflow(pool, &project, json!({ "triggerId": "label-on-create" })).await?;
    let either = seed_workflow(
        pool,
        &project,
        json!({ "triggerId": "label-on-create-or-update" }),
    )
    .await?;
    for columns in [
        json!({ "triggerId": "label-on-create", "isEnabled": false }),
        json!({ "triggerId": "label-on-create", "isArchived": true }),
        json!({ "triggerId": "label-on-delete" }),
    ] {
        seed_workflow(pool, &project, columns).await?;
    }
    seed_workflow(pool, &other, json!({ "triggerId": "label-on-create" })).await?;
    let triggers = ["label-on-create", "label-on-create-or-update"].map(String::from);
    let found: BTreeSet<String> = store
        .store
        .find_workflows_by_triggers(&project, &triggers)
        .await?
        .into_iter()
        .map(|workflow| workflow.id)
        .collect();
    assert_eq!(found, BTreeSet::from([listening, either]));
    assert!(store
        .store
        .find_workflows_by_triggers(&project, &[])
        .await?
        .is_empty());
    assert!(store
        .store
        .find_workflows_by_triggers("not-an-id", &triggers)
        .await?
        .is_empty());
    Ok(())
}

/// A run reads its workflow's own variables and the project's global ones, decrypted, an
/// OAuth 2.0 variable with its access token.
#[tokio::test]
async fn a_runs_variables_are_its_workflows_and_its_projects() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({})).await?;
    let sibling = seed_workflow(pool, &project, json!({})).await?;
    let table = find_table("WorkflowVariable").ok_or("WorkflowVariable")?;
    let expires = (Utc::now() + Duration::hours(1)).to_rfc3339();
    let token = concat!("access", "-token-", "9d1");
    let variables = [
        json!({ "name": "region", "content": "eu", "workflowId": workflow }),
        json!({ "name": "apiToken", "content": concat!("s3", "cr3t"), "isSecret": true }),
        json!({ "name": "crm", "content": "", "variableType": "OAuth 2.0", "workflowId": workflow, "oauthAccessToken": token, "oauthAccessTokenExpiresAt": expires, "isSecret": true }),
        json!({ "name": "theirs", "content": "x", "workflowId": sibling }),
    ];
    for mut variable in variables {
        variable["projectId"] = json!(project);
        store
            .service
            .create(
                table,
                variable.as_object().cloned().unwrap_or_default(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
    }
    let mut read = store.store.list_variables(&project, &workflow).await?;
    read.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<(&str, Option<&str>, &str, bool)> = read
        .iter()
        .map(|variable| {
            (
                variable.name.as_str(),
                variable.workflow_id.as_deref(),
                variable.effective_value(),
                variable.is_secret,
            )
        })
        .collect();
    assert_eq!(
        names,
        [
            ("apiToken", None, concat!("s3", "cr3t"), true),
            ("crm", Some(workflow.as_str()), token, true),
            ("region", Some(workflow.as_str()), "eu", false),
        ]
    );
    let crm = read
        .iter()
        .find(|variable| variable.name == "crm")
        .ok_or("crm")?;
    assert_eq!(crm.variable_type, WorkflowVariableType::OAuth2);
    assert!(crm.oauth_token_expires_at.is_some());
    assert!(read.iter().all(|variable| variable.project_id == project));
    assert!(store
        .store
        .list_variables("not-an-id", "not-an-id")
        .await?
        .is_empty());
    Ok(())
}

fn run(project: &str, workflow: &str, values: Value) -> WorkflowLogRecord {
    let now = Utc::now();
    WorkflowLogRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project.to_string(),
        workflow_id: workflow.to_string(),
        workflow_status: WorkflowStatus::Scheduled,
        logs: "Workflow Scheduled.".to_string(),
        step_trace: Vec::new(),
        trigger_values: values,
        resume_data: None,
        resume_at: None,
        created_at: now,
        started_at: None,
        updated_at: now,
        completed_at: None,
        started_by_user_id: None,
        run_as: WorkflowRunAs::Default,
        run_as_given_by_user_id: None,
        run_as_given_by_api_key_id: None,
        run_as_given_by_api_key_name: None,
        is_test_run: false,
        is_dry_run: false,
    }
}

/// A run is written to `WorkflowLog` as Node's dashboard reads it, and read back.
#[tokio::test]
async fn a_run_is_written_where_nodes_dashboard_reads_it() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({})).await?;
    let user = Uuid::new_v4().to_string();
    let mut log = run(&project, &workflow, json!({ "data": { "ok": true } }));
    log.is_test_run = true;
    log.started_by_user_id = Some(user.clone());
    log.run_as = WorkflowRunAs::CustomRole {
        role_id: Uuid::new_v4().to_string(),
        role_name: Some("Responders".to_string()),
        permissions: BTreeSet::new(),
    };
    store.store.save_log(log.clone()).await?;
    let (can_run_again, kept, run_as, role): (bool, Option<String>, String, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\", \"runAs\", \"runAsCustomRoleName\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&log.id)
    .fetch_one(pool)
    .await?;
    assert!(can_run_again);
    let kept = kept.ok_or("kept values")?;
    assert!(kept.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX));
    assert_eq!(
        ou_crypto::decrypt(&kept, SECRET)?,
        "{\"data\":{\"ok\":true}}"
    );
    assert_eq!(
        (run_as.as_str(), role.as_deref()),
        ("CustomRole", Some("Responders"))
    );

    let read = store.store.get_log(&log.id).await?.ok_or("the run")?;
    assert_eq!(read.workflow_status, WorkflowStatus::Scheduled);
    assert_eq!(read.trigger_values, json!({ "data": { "ok": true } }));
    assert!(read.is_test_run);
    assert_eq!(read.started_by_user_id.as_deref(), Some(user.as_str()));
    assert_eq!(
        read.run_as,
        WorkflowRunAs::CustomRole {
            role_id: String::new(),
            role_name: Some("Responders".to_string()),
            permissions: BTreeSet::new(),
        }
    );

    // Run on: started, a step done, parked until later, then done.
    let now = Utc::now();
    let mut running = read.clone();
    running.workflow_status = WorkflowStatus::Waiting;
    running.logs.push_str("\nSleeping.");
    running.started_at = Some(now);
    running.resume_at = Some(now + Duration::minutes(5));
    running.resume_data = Some(json!({ "pendingStack": ["log-1"] }));
    running.step_trace = vec![WorkflowStepTraceEntry {
        node_id: "sleep-1".to_string(),
        component_id: "sleep".to_string(),
        status: "Waiting".to_string(),
        execute_port: "out".to_string(),
        arguments: json!({}),
        return_values: json!({}),
        warnings: Vec::new(),
        error_message: None,
        finished_at: now,
    }];
    store.store.save_log(running).await?;
    let read = store.store.get_log(&log.id).await?.ok_or("the run")?;
    assert_eq!(read.workflow_status, WorkflowStatus::Waiting);
    assert_eq!(read.logs, "Workflow Scheduled.\nSleeping.");
    assert_eq!(read.step_trace.len(), 1);
    assert_eq!(read.resume_data, Some(json!({ "pendingStack": ["log-1"] })));
    assert!(read.resume_at.is_some() && read.started_at.is_some());
    // What it started with is kept as it was.
    assert_eq!(read.trigger_values, json!({ "data": { "ok": true } }));

    // A run started with more than its row keeps cannot be run again; others in order.
    let large = run(
        &project,
        &workflow,
        json!({ "data": "x".repeat(1024 * 1024) }),
    );
    store.store.save_log(large.clone()).await?;
    let (can_run_again, kept): (bool, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&large.id)
    .fetch_one(pool)
    .await?;
    assert!(!can_run_again && kept.is_none());
    let bare = run(&project, &workflow, Value::Null);
    store.store.save_log(bare.clone()).await?;
    let read = store.store.get_log(&bare.id).await?.ok_or("the run")?;
    // A5-T6-07: Value::Null disables canRunAgain and persists triggerValues = NULL.
    assert_eq!(read.trigger_values, Value::Null);
    let (bare_can_run_again, bare_kept): (bool, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&bare.id)
    .fetch_one(pool)
    .await?;
    assert!(!bare_can_run_again && bare_kept.is_none());
    assert_eq!(read.run_as, WorkflowRunAs::Default);
    // A run first written as it ends: started and done.
    let mut owner = run(&project, &workflow, json!({}));
    owner.run_as = WorkflowRunAs::ProjectOwner;
    owner.workflow_status = WorkflowStatus::Success;
    owner.started_at = Some(now);
    owner.completed_at = Some(now);
    store.store.save_log(owner.clone()).await?;
    let ended = store.store.get_log(&owner.id).await?.ok_or("the run")?;
    assert_eq!(ended.workflow_status, WorkflowStatus::Success);
    assert!(ended.started_at.is_some() && ended.completed_at.is_some());
    let newest: Vec<String> = store
        .store
        .list_logs_for_workflow(&workflow, 2)
        .await?
        .into_iter()
        .map(|log| log.id)
        .collect();
    assert_eq!(newest, [owner.id.clone(), bare.id.clone()]);
    assert_eq!(
        store.store.get_log(&owner.id).await?.map(|log| log.run_as),
        Some(WorkflowRunAs::ProjectOwner)
    );
    assert!(store
        .store
        .list_logs_for_workflow(&workflow, 0)
        .await?
        .is_empty());
    assert!(store
        .store
        .list_logs_for_workflow("nope", 5)
        .await?
        .is_empty());
    assert!(store.store.get_log("nope").await?.is_none());
    assert!(store
        .store
        .get_log(&Uuid::new_v4().to_string())
        .await?
        .is_none());

    // A run Node wrote, in statuses and a trace shape of its own.
    for status in [
        "Workflow Count Exceeded",
        "Not Scheduled",
        "Success",
        "Timeout",
        "Running",
        "Error",
        "Unknown",
    ] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO \"WorkflowLog\" (\"_id\", version, \"projectId\", \"workflowId\", logs, \"workflowStatus\", \"stepTrace\") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, '', $4, '{\"steps\": 1}'::jsonb)",
        )
        .bind(&id)
        .bind(&project)
        .bind(&workflow)
        .bind(status)
        .execute(pool)
        .await?;
        let read = store.store.get_log(&id).await?.ok_or("the run")?;
        let expected = match status {
            "Unknown" => "Error",
            other => other,
        };
        assert_eq!(status_text(read.workflow_status), expected);
        assert!(read.step_trace.is_empty());
    }
    let error = store
        .store
        .save_log(WorkflowLogRecord {
            id: "not-an-id".to_string(),
            ..run(&project, &workflow, json!({}))
        })
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(error.to_string(), "A run's id is not an id: not-an-id");
    Ok(())
}

/// The runs `Workflow:TimeoutJobs` ends: found by what each status is stuck by, a page at a
/// time, and ended only from the status they were found in.
#[tokio::test]
async fn stuck_runs_are_found_and_ended_once() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({})).await?;
    let now = Utc::now();
    let old = now - Duration::hours(2);
    let cutoff = now - Duration::hours(1);
    let mut ids = Vec::new();
    for (status, created, updated, resume, logs) in [
        ("Scheduled", old, now, None, ""),
        ("Scheduled", now, now, None, ""),
        ("Running", old, old, None, "Started."),
        ("Running", old, now, None, ""),
        ("Waiting", old, old, Some(old), "Sleeping."),
        ("Waiting", old, old, Some(now), ""),
        ("Success", old, old, None, ""),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            "INSERT INTO \"WorkflowLog\" (\"_id\", version, \"projectId\", \"workflowId\", logs, \"workflowStatus\", \"createdAt\", \"updatedAt\", \"resumeAt\", \"resumeData\") VALUES ($1, 1, $2::uuid, $3::uuid, $4, $5, $6, $7, $8, '{\"a\":1}'::jsonb)",
        )
        .bind(id)
        .bind(&project)
        .bind(&workflow)
        .bind(logs)
        .bind(status)
        .bind(created)
        .bind(updated)
        .bind(resume)
        .execute(pool)
        .await?;
        ids.push(id.to_string());
    }
    let found = |status| store.store.find_stuck_log_ids(status, cutoff, None, 10);
    assert_eq!(found(WorkflowStatus::Scheduled).await?, [ids[0].clone()]);
    assert_eq!(found(WorkflowStatus::Running).await?, [ids[2].clone()]);
    assert_eq!(found(WorkflowStatus::Waiting).await?, [ids[4].clone()]);
    assert!(found(WorkflowStatus::Success).await?.is_empty());
    let after = store
        .store
        .find_stuck_log_ids(WorkflowStatus::Scheduled, now + Duration::hours(1), None, 1)
        .await?;
    let rest = store
        .store
        .find_stuck_log_ids(
            WorkflowStatus::Scheduled,
            now + Duration::hours(1),
            after.first().map(String::as_str),
            10,
        )
        .await?;
    let mut both: Vec<String> = after.into_iter().chain(rest).collect();
    both.sort();
    let mut scheduled = vec![ids[0].clone(), ids[1].clone()];
    scheduled.sort();
    assert_eq!(both, scheduled);

    let line = "Timed out.";
    assert!(
        store
            .store
            .mark_timed_out_atomic(&ids[0], WorkflowStatus::Scheduled, line, false, now)
            .await?
    );
    assert!(
        !store
            .store
            .mark_timed_out_atomic(&ids[0], WorkflowStatus::Scheduled, line, false, now)
            .await?
    );
    assert!(
        store
            .store
            .mark_timed_out_atomic(&ids[2], WorkflowStatus::Running, line, true, now)
            .await?
    );
    assert!(
        !store
            .store
            .mark_timed_out_atomic("nope", WorkflowStatus::Running, line, true, now)
            .await?
    );
    let first = store.store.get_log(&ids[0]).await?.ok_or("the run")?;
    assert_eq!(
        (first.workflow_status, first.logs.as_str()),
        (WorkflowStatus::Error, line)
    );
    assert!(first.resume_data.is_some() && first.completed_at.is_none());
    let second = store.store.get_log(&ids[2]).await?.ok_or("the run")?;
    assert_eq!(second.logs, "Started.\nTimed out.");
    assert!(second.resume_data.is_none() && second.resume_at.is_none());
    assert!(second.completed_at.is_some());
    Ok(())
}

/// A store whose database is gone says so.
#[tokio::test]
async fn a_store_that_cannot_reach_its_database_says_so() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let project = seed_project(&store.pool).await?;
    let workflow = seed_workflow(&store.pool, &project, json!({})).await?;
    store.pool.close().await;
    let id = Uuid::new_v4().to_string();
    assert!(store.store.get_workflow(&id).await.is_err());
    assert!(store
        .store
        .find_workflow_by_webhook_key("key")
        .await
        .is_err());
    assert!(store
        .store
        .save_log(run(&project, &workflow, json!({})))
        .await
        .is_err());
    assert!(store
        .store
        .find_stuck_log_ids(WorkflowStatus::Scheduled, Utc::now(), None, 1)
        .await
        .is_err());
    assert!(store
        .store
        .mark_timed_out_atomic(&id, WorkflowStatus::Scheduled, "x", false, Utc::now())
        .await
        .is_err());
    assert_eq!(format!("{:?}", store.store), "PgWorkflowStore { .. }");
    Ok(())
}

/// Regression for A4-T6-14: `PgWorkflowStore::list_variables` exposes project-global
/// `RunbookVariable` entries (`runbookId IS NULL`) not shadowed by a global `WorkflowVariable`,
/// decrypting secret values and marking them `is_secret = true` for log/trace redaction.
#[tokio::test]
async fn list_variables_includes_unshadowed_global_runbook_variables_and_redacts_secrets(
) -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({})).await?;

    // Global WorkflowVariable named `SHARED_NAME` shadows RunbookVariable of the same name.
    let wf_var_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"WorkflowVariable\" (\"_id\", version, \"projectId\", \"workflowId\", name, content, \"isSecret\") \
         VALUES ($1::uuid, 1, $2::uuid, NULL, 'SHARED_NAME', 'from-workflow', false)",
    )
    .bind(&wf_var_id)
    .bind(&project)
    .execute(pool)
    .await?;

    // Seed three RunbookVariable rows:
    // 1. Project-global plain variable (`SHARED_PLAIN`) -> exposed!
    // 2. Project-global secret variable (`SHARED_SECRET`) -> decrypted & marked is_secret!
    // 3. Project-global shadowed variable (`SHARED_NAME`) -> ignored because WorkflowVariable wins!
    // 4. Runbook-scoped variable (`LOCAL_ONLY`, runbookId IS NOT NULL) -> NOT exposed!
    let plain_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"RunbookVariable\" (\"_id\", version, \"projectId\", \"runbookId\", name, \"isSecret\", value) \
         VALUES ($1::uuid, 1, $2::uuid, NULL, 'SHARED_PLAIN', false, 'plain-rb-val')",
    )
    .bind(&plain_id)
    .bind(&project)
    .execute(pool)
    .await?;

    let secret_id = Uuid::new_v4().to_string();
    let encrypted_secret = ou_crypto::encrypt("rb-super-secret-value", SECRET);
    sqlx::query(
        "INSERT INTO \"RunbookVariable\" (\"_id\", version, \"projectId\", \"runbookId\", name, \"isSecret\", \"secretValue\") \
         VALUES ($1::uuid, 1, $2::uuid, NULL, 'SHARED_SECRET', true, $3)",
    )
    .bind(&secret_id)
    .bind(&project)
    .bind(&encrypted_secret)
    .execute(pool)
    .await?;

    let shadowed_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"RunbookVariable\" (\"_id\", version, \"projectId\", \"runbookId\", name, \"isSecret\", value) \
         VALUES ($1::uuid, 1, $2::uuid, NULL, 'SHARED_NAME', false, 'from-runbook-should-lose')",
    )
    .bind(&shadowed_id)
    .bind(&project)
    .execute(pool)
    .await?;

    let rb_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Runbook\" (\"_id\", version, \"projectId\", name, slug) \
         VALUES ($1::uuid, 1, $2::uuid, 'RB', $3)",
    )
    .bind(&rb_id)
    .bind(&project)
    .bind(format!("rb-{rb_id}"))
    .execute(pool)
    .await?;

    let local_rb_var_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"RunbookVariable\" (\"_id\", version, \"projectId\", \"runbookId\", name, \"isSecret\", value) \
         VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'LOCAL_ONLY', false, 'private-to-runbook')",
    )
    .bind(&local_rb_var_id)
    .bind(&project)
    .bind(&rb_id)
    .execute(pool)
    .await?;

    let vars = store.store.list_variables(&project, &workflow).await?;
    let by_name: std::collections::HashMap<&str, &ou_workflow::WorkflowVariable> =
        vars.iter().map(|v| (v.name.as_str(), v)).collect();

    assert_eq!(by_name["SHARED_NAME"].content, "from-workflow");
    assert_eq!(by_name["SHARED_PLAIN"].content, "plain-rb-val");
    assert!(!by_name["SHARED_PLAIN"].is_secret);
    assert!(by_name["SHARED_PLAIN"].workflow_id.is_none());

    assert_eq!(by_name["SHARED_SECRET"].content, "rb-super-secret-value");
    assert!(by_name["SHARED_SECRET"].is_secret);
    assert!(by_name["SHARED_SECRET"].workflow_id.is_none());

    assert!(!by_name.contains_key("LOCAL_ONLY"));
    Ok(())
}

/// Regression for A4-T6-15: `PgWorkflowStore::save_log` persists `runAs`, `runAsCustomRoleName`,
/// `runAsGivenByUserId`, `runAsGivenByApiKeyId`, and `runAsGivenByApiKeyName` on both INSERT
/// and UPDATE, and `get_log` reads them back.
#[tokio::test]
async fn save_log_persists_run_as_and_giver_audit_columns_on_update() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({})).await?;

    // 1. Insert initial Scheduled log as Default.
    let mut rec = run(&project, &workflow, json!({}));
    rec.workflow_status = WorkflowStatus::Scheduled;
    store.store.save_log(rec.clone()).await?;

    // 2. Update log with CustomRole granted by a User.
    let giver_user_id = Uuid::new_v4().to_string();
    rec.workflow_status = WorkflowStatus::Running;
    rec.run_as = WorkflowRunAs::CustomRole {
        role_id: Uuid::new_v4().to_string(),
        role_name: Some("Incident Responder".to_string()),
        permissions: BTreeSet::new(),
    };
    rec.run_as_given_by_user_id = Some(giver_user_id.clone());
    rec.run_as_given_by_api_key_id = None;
    rec.run_as_given_by_api_key_name = None;
    store.store.save_log(rec.clone()).await?;

    let read_user = store
        .store
        .get_log(&rec.id)
        .await?
        .ok_or("missing log after user update")?;
    assert_eq!(
        read_user.run_as,
        WorkflowRunAs::CustomRole {
            role_id: String::new(),
            role_name: Some("Incident Responder".to_string()),
            permissions: BTreeSet::new(),
        }
    );
    assert_eq!(
        read_user.run_as_given_by_user_id.as_deref(),
        Some(giver_user_id.as_str())
    );
    assert_eq!(read_user.run_as_given_by_api_key_id, None);
    assert_eq!(read_user.run_as_given_by_api_key_name, None);

    // 3. Update log with ProjectOwner granted by a Project API key.
    let api_key_id = Uuid::new_v4().to_string();
    rec.workflow_status = WorkflowStatus::Success;
    rec.run_as = WorkflowRunAs::ProjectOwner;
    rec.run_as_given_by_user_id = None;
    rec.run_as_given_by_api_key_id = Some(api_key_id.clone());
    rec.run_as_given_by_api_key_name = Some("CI Automation Key".to_string());
    store.store.save_log(rec.clone()).await?;

    let read_key = store
        .store
        .get_log(&rec.id)
        .await?
        .ok_or("missing log after api key update")?;
    assert_eq!(read_key.run_as, WorkflowRunAs::ProjectOwner);
    assert_eq!(read_key.run_as_given_by_user_id, None);
    assert_eq!(
        read_key.run_as_given_by_api_key_id.as_deref(),
        Some(api_key_id.as_str())
    );
    assert_eq!(
        read_key.run_as_given_by_api_key_name.as_deref(),
        Some("CI Automation Key")
    );
    Ok(())
}

/// Regression test for `A4-T6-06`: `PgWorkspaceAuthLoader::load_auth_record` must still return
/// a connected `MicrosoftTeams` row when `authToken` is NULL or empty, and populate `tenantId`
/// from `workspaceProjectId`.
#[tokio::test]
async fn pg_workspace_auth_loader_allows_empty_graph_token_for_microsoft_teams() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let row_id = Uuid::new_v4();
    let tenant_id = "11111111-2222-4333-8444-555555555555";
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceProjectId", "workspaceType", "authToken", "miscData", "version")
           VALUES ($1, $2::uuid, $3, 'MicrosoftTeams', '', $4::jsonb, 1)"#,
    )
    .bind(row_id)
    .bind(&project)
    .bind(tenant_id)
    .bind(json!({ "teamId": "team-xyz", "serviceUrl": "https://smba.trafficmanager.net/amer/" }))
    .execute(pool)
    .await?;

    let loader = ou_workflow::PgWorkspaceAuthLoader::new(pool.clone()).with_secrets(SECRET, None);
    let record =
        ou_workflow::WorkspaceAuthLoader::load_auth_record(&loader, &project, "MicrosoftTeams")
            .await?
            .ok_or("MicrosoftTeams row with NULL authToken must still be loaded")?;
    assert!(record.auth_token.is_empty());
    let misc = record.misc_data.ok_or("miscData must be present")?;
    assert_eq!(misc["teamId"], json!("team-xyz"));
    assert_eq!(misc["tenantId"], json!(tenant_id));
    Ok(())
}

/// Regression for `A5-T6-06`: resuming a suspended workflow run MUST preserve existing
/// `WorkflowLog.logs` and `WorkflowLog.stepTrace` in PostgreSQL while the resumed portion runs
/// (including during `initialize` and raised `RunAs` `save_log` writes).
#[tokio::test]
async fn resume_suspended_workflow_preserves_existing_logs_and_step_trace_mid_run() -> TestResult {
    #[derive(Debug)]
    struct MidRunLogInspector {
        pool: PgPool,
        log_id: Mutex<Option<String>>,
        observed: Mutex<Option<(String, String, Value)>>,
    }

    #[async_trait]
    impl IntegrationBackend for MidRunLogInspector {
        async fn execute_integration(
            &self,
            _component_id: &str,
            _project_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            let log_id = self
                .log_id
                .lock()
                .clone()
                .ok_or_else(|| WorkflowError::Internal("missing log_id".to_string()))?;
            let row: (String, String, Value) = sqlx::query_as(
                "SELECT \"workflowStatus\", COALESCE(\"logs\", ''), COALESCE(\"stepTrace\", '[]'::jsonb) \
                 FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
            )
            .bind(&log_id)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| WorkflowError::Internal(e.to_string()))?;
            *self.observed.lock() = Some(row);
            Ok(json!({ "delivered": true }))
        }
    }

    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;

    // Graph: manual -> log("before-sleep") -> sleep(10ms) -> send-email (inspects PG mid-run!)
    let graph = json!({
        "nodes": [
            {
                "id": "trig",
                "type": "node",
                "data": {
                    "id": "trig",
                    "metadataId": "manual",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            },
            {
                "id": "log-before",
                "type": "node",
                "data": {
                    "id": "log-before",
                    "metadataId": "log",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": { "value": "BEFORE_SLEEP_MARKER" }
                }
            },
            {
                "id": "sleep-step",
                "type": "node",
                "data": {
                    "id": "sleep-step",
                    "metadataId": "sleep",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": { "seconds": 1 }
                }
            },
            {
                "id": "after-step",
                "type": "node",
                "data": {
                    "id": "after-step",
                    "metadataId": "send-email",
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": { "to": "ops@example.com", "from": "a@example.com", "subject": "ok", "email-body": "hi" }
                }
            }
        ],
        "edges": [
            { "id": "e1", "source": "trig", "sourceHandle": "out", "target": "log-before" },
            { "id": "e2", "source": "log-before", "sourceHandle": "out", "target": "sleep-step" },
            { "id": "e3", "source": "sleep-step", "sourceHandle": "out", "target": "after-step" }
        ]
    });
    let workflow_id = seed_workflow(
        pool,
        &project,
        json!({ "triggerId": "manual", "runAs": "Default", "graph": graph }),
    )
    .await?;

    let inspector = Arc::new(MidRunLogInspector {
        pool: pool.clone(),
        log_id: Mutex::new(None),
        observed: Mutex::new(None),
    });
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let model_store: Arc<dyn BaseModelStore> = Arc::new(InMemoryBaseModelStore::default());
    let engine = WorkflowEngine::new(WorkflowEngineParts {
        config: WorkflowEngineConfig::default(),
        store: Arc::new(store.store.clone()),
        queue: Arc::clone(&queue) as _,
        model_store,
        integration_backend: Arc::clone(&inspector) as Arc<dyn IntegrationBackend>,
        oauth_refresher: Arc::new(NoopOAuth2Refresher),
        approval_store: Arc::new(ApprovalStore::default()),
    });

    let first = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: workflow_id.clone(),
            data: json!({ "k": "v" }),
            workflow_log_id: None,
            is_test_run: false,
            is_dry_run: false,
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            call_chain: Vec::new(),
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?;
    assert_eq!(
        first.workflow_status,
        WorkflowStatus::Waiting,
        "logs: {}",
        first.logs
    );
    assert!(first.logs.contains("BEFORE_SLEEP_MARKER"));
    assert!(first.step_trace.len() >= 2);
    *inspector.log_id.lock() = Some(first.id.clone());

    let resumed_job = queue.pop_front().ok_or("expected queued resume job")?;
    let final_log = engine.execute(resumed_job.request).await?;
    assert_eq!(final_log.workflow_status, WorkflowStatus::Success);

    // Crucial A5-T6-06 assertion: WHILE the resumed run was executing (`Running`), PG still had
    // the pre-sleep logs and pre-sleep stepTrace entries intact!
    let (mid_status, mid_logs, mid_trace) = inspector
        .observed
        .lock()
        .clone()
        .ok_or("inspector step must have observed mid-run PG state")?;
    assert_eq!(mid_status, "Running");
    assert!(
        mid_logs.contains("BEFORE_SLEEP_MARKER"),
        "pre-sleep logs were wiped during resume! mid_logs={mid_logs:?}"
    );
    let mid_trace_entries = ou_workflow::deserialize_step_trace(&mid_trace);
    assert!(
        mid_trace_entries
            .steps
            .iter()
            .any(|entry| entry.node_id == "log-before"),
        "pre-sleep stepTrace was wiped during resume! mid_trace={mid_trace}"
    );

    // Final persisted log contains both pre-sleep and post-sleep steps without losing history.
    let persisted = store
        .store
        .get_log(&first.id)
        .await?
        .ok_or("missing final log")?;
    assert!(persisted.logs.contains("BEFORE_SLEEP_MARKER"));
    assert!(persisted
        .step_trace
        .iter()
        .any(|s| s.node_id == "log-before"));
    assert!(persisted
        .step_trace
        .iter()
        .any(|s| s.node_id == "after-step"));
    Ok(())
}

/// Regression for `A5-T6-07`: `PgWorkflowStore::new_log_row` must persist `canRunAgain = false`
/// and `triggerValues = NULL` whenever `trigger_values` is `Value::Null` (single-step test runs
/// and >1 MiB oversized trigger payloads), while preserving `canRunAgain = true` for normal runs.
#[tokio::test]
async fn null_trigger_values_disables_can_run_again_in_postgres() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let graph = json!({
        "nodes": [
            {
                "id": "trig",
                "type": "node",
                "data": { "id": "trig", "metadataId": "manual", "componentType": "Trigger", "arguments": {} }
            },
            {
                "id": "step1",
                "type": "node",
                "data": { "id": "step1", "metadataId": "log", "componentType": "Component", "arguments": { "value": "hi" } }
            }
        ],
        "edges": [
            { "id": "e1", "source": "trig", "sourceHandle": "out", "target": "step1" }
        ]
    });
    let workflow_id = seed_workflow(pool, &project, json!({ "graph": graph })).await?;

    // 1. Direct save_log with trigger_values = Value::Null -> canRunAgain = false, triggerValues = NULL.
    let null_rec = run(&project, &workflow_id, Value::Null);
    store.store.save_log(null_rec.clone()).await?;
    let (can_run_null, tv_null): (bool, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&null_rec.id)
    .fetch_one(pool)
    .await?;
    assert!(
        !can_run_null,
        "Value::Null must persist canRunAgain = false"
    );
    assert!(
        tv_null.is_none(),
        "Value::Null must persist triggerValues = NULL"
    );

    // 2. End-to-end engine: single-step test run AND oversized (>1 MiB) payload run both disable canRunAgain.
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = WorkflowEngine::new(WorkflowEngineParts {
        config: WorkflowEngineConfig::default(),
        store: Arc::new(store.store.clone()),
        queue: Arc::clone(&queue) as _,
        model_store: Arc::new(InMemoryBaseModelStore::default()),
        integration_backend: Arc::new(ou_workflow::RecordingIntegrationBackend::default()),
        oauth_refresher: Arc::new(NoopOAuth2Refresher),
        approval_store: Arc::new(ApprovalStore::default()),
    });

    let single_step = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: workflow_id.clone(),
            data: json!({ "ok": true }),
            workflow_log_id: None,
            is_test_run: true,
            is_dry_run: false,
            run_only_component_id: Some("step1".to_string()),
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            call_chain: Vec::new(),
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?;
    let (can_run_single, tv_single): (bool, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&single_step.id)
    .fetch_one(pool)
    .await?;
    assert!(
        !can_run_single && tv_single.is_none(),
        "single-step test run must set canRunAgain=false and triggerValues=NULL"
    );

    let oversized = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: workflow_id.clone(),
            data: json!({ "blob": "x".repeat(1_050_000) }),
            workflow_log_id: None,
            is_test_run: false,
            is_dry_run: false,
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            call_chain: Vec::new(),
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?;
    let (can_run_big, tv_big): (bool, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&oversized.id)
    .fetch_one(pool)
    .await?;
    assert!(
        !can_run_big && tv_big.is_none(),
        "oversized (>1 MiB) trigger payload must set canRunAgain=false and triggerValues=NULL"
    );

    // 3. Normal run with small object payload keeps canRunAgain = true.
    let normal = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id,
            data: json!({ "small": 1 }),
            workflow_log_id: None,
            is_test_run: false,
            is_dry_run: false,
            run_only_component_id: None,
            pinned_step_outputs: BTreeMap::new(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            call_chain: Vec::new(),
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?;
    let (can_run_normal, tv_normal): (bool, Option<String>) = sqlx::query_as(
        "SELECT \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&normal.id)
    .fetch_one(pool)
    .await?;
    assert!(can_run_normal);
    assert!(tv_normal.is_some());
    Ok(())
}
