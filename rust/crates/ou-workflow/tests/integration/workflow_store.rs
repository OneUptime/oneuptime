//! The workflows, variables and runs the engine reads and writes, on Node's tables: what
//! Node's builder and services wrote is read as Node's runner reads it, and what a run
//! writes is what Node's dashboard reads.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{Duration, Utc};
use ou_db_pg::presented_keys::{write_down_holders, PRESENTED_KEY_COLUMNS};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PermissionScope, PgService, PgServiceConfig, SqlxPgExecutor,
    UserPermission,
};
use ou_testkit::TestPgDatabase;
use ou_workflow::components::IntegrationBackend;
use ou_workflow::engine::{enqueue_workflow_run, EnqueuedWorkflowRun, WorkflowStore};
use ou_workflow::types::{
    ExecuteWorkflowRequest, WorkflowError, WorkflowLogRecord, WorkflowRunAs, WorkflowStatus,
    WorkflowVariableType,
};
use ou_workflow::workflow_store::{status_text, workflow_graph};
use ou_workflow::{
    ApprovalStore, InMemoryBaseModelStore, InMemoryWorkflowQueue, NoopOAuth2Refresher,
    PgWorkflowStore, RecordingIntegrationBackend, WorkflowEngine, WorkflowEngineConfig,
    WorkflowEngineParts, WorkflowStepTrace, WorkflowStepTraceEntry,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::workflow_engine_suite::lines_of;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

pub(crate) const SECRET: &str = concat!("workflow-store", "-encryption");
const PREVIOUS_SECRET: &str = concat!("workflow-store", "-previous");

pub(crate) struct Store {
    _database: TestPgDatabase,
    pub(crate) pool: PgPool,
    service: Arc<PgService>,
    pub(crate) store: PgWorkflowStore,
}

pub(crate) async fn start() -> Fallible<Option<Store>> {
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

pub(crate) async fn seed_project(pool: &PgPool) -> Fallible<String> {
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
pub(crate) async fn seed_workflow(
    pool: &PgPool,
    project: &str,
    columns: Value,
) -> Fallible<String> {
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
pub(crate) async fn write_key(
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
    let label = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Label\" (\"_id\", version, \"projectId\", name, slug, color) VALUES ($1::uuid, 1, $2::uuid, 'production', 'production', '#ffffff')",
    )
    .bind(&label)
    .bind(&project)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"CustomRolePermissionLabel\" (\"customRolePermissionId\", \"labelId\") SELECT \"_id\", $1::uuid FROM \"CustomRolePermission\" WHERE \"customRoleId\" = $2::uuid AND permission = 'EditIncident'",
    )
    .bind(&label)
    .bind(&role)
    .execute(pool)
    .await?;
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
                // Each with the records it is for: every one, or those of its labels.
                permissions: vec![
                    UserPermission::allow("CreateIncident"),
                    UserPermission::allow("EditIncident")
                        .with_labels([label.as_str()])
                        .with_scope(PermissionScope::Labels),
                ],
            },
        ),
        (
            json!({ "runAs": "CustomRole", "runAsCustomRoleId": theirs }),
            WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: Vec::new(),
            },
        ),
        (
            json!({ "runAs": "CustomRole" }),
            WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: Vec::new(),
            },
        ),
        (
            json!({ "runAs": "Superuser" }),
            WorkflowRunAs::CustomRole {
                role_id: String::new(),
                role_name: None,
                permissions: Vec::new(),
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
                permissions: Vec::new(),
            },
            _ => expected,
        };
        assert!(read.graph.nodes.is_empty());
        let mut run_as = read.run_as;
        if let WorkflowRunAs::CustomRole { permissions, .. } = &mut run_as {
            permissions.sort_by(|one, other| one.permission.cmp(&other.permission));
        }
        assert_eq!(run_as, expected, "{columns}");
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

/// The workflows of an older release that have one key, each stored in its own way. What is sent with
/// it starts the one that was made last, as it did until now, whatever an older one is: archived,
/// turned off or another project's. When that one is gone, what its senders go on sending is the next
/// one's in its project, and never the other project's.
#[tokio::test]
async fn a_key_that_workflows_share_is_the_newests() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let (ours, theirs) = (seed_project(pool).await?, seed_project(pool).await?);
    let (current, rotated) = (Some(SECRET), Some(PREVIOUS_SECRET));
    for column in PRESENTED_KEY_COLUMNS
        .iter()
        .filter(|listed| listed.table == "Workflow")
    {
        let is_webhook = column.column == "webhookSecretKey";
        // What the key of each is kept under, from the newest. The database lets no two addresses
        // have the same hash, or be the same as they were written.
        let stored: &[&[Option<&str>]] = match is_webhook {
            true => &[
                &[current; 4],
                &[rotated, current, None, current],
                &[None; 4],
            ],
            false => &[&[rotated, current, None], &[None, current, rotated]],
        };
        for secrets in stored {
            let key = Uuid::new_v4().to_string();
            let mut workflows = Vec::new();
            let on = json!({ "isEnabled": true });
            // One day after the other.
            for (age, ((project, mut columns), secret)) in (0..).zip(
                [
                    (&ours, on.clone()),
                    (&theirs, on),
                    (&ours, json!({ "isArchived": true })),
                    (&ours, json!({ "isEnabled": false })),
                ]
                .into_iter()
                .zip(*secrets),
            ) {
                let (kept, hash) = match secret {
                    Some(secret) => (
                        ou_crypto::encrypt(&key, secret),
                        Some(ou_crypto::legacy_hash_bare(&key, secret)),
                    ),
                    None => (key.clone(), None),
                };
                columns["createdAt"] = json!(Utc::now() - Duration::days(age));
                columns[column.column] = json!(kept);
                columns[format!("{}Hash", column.column)] = json!(hash);
                workflows.push(seed_workflow(pool, project, columns).await?);
            }
            let found = || async {
                let found = match is_webhook {
                    true => store.store.find_workflow_by_webhook_key(&key).await,
                    false => store.store.find_workflow_by_incoming_email_key(&key).await,
                };
                found.map(|found| found.map(|workflow| workflow.id))
            };
            assert_eq!(found().await?.as_ref(), workflows.first(), "{column:?}");

            let given = [(key.clone(), Uuid::parse_str(&theirs)?)];
            write_down_holders(pool, column, &given, (SECRET, rotated)).await?;
            let of_ours = workflows.iter().take(1).chain(workflows.iter().skip(2));
            for holder in of_ours {
                assert_eq!(found().await?.as_ref(), Some(holder), "{column:?}");
                sqlx::query("DELETE FROM \"Workflow\" WHERE \"_id\" = $1::uuid")
                    .bind(holder)
                    .execute(pool)
                    .await?;
            }
            assert_eq!(found().await?, None, "the other project's: {column:?}");
        }
    }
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
        step_trace: WorkflowStepTrace::default(),
        trigger_values: values.into(),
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
        permissions: Vec::new(),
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
        ou_crypto::decrypt_strict(&kept, SECRET).ok_or("not encrypted with this secret")?,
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
            permissions: Vec::new(),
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
    running.step_trace.push(WorkflowStepTraceEntry {
        node_id: "sleep-1".to_string(),
        component_id: "sleep".to_string(),
        title: "Sleep".to_string(),
        status: "Success".to_string(),
        started_at: now,
        completed_at: now,
        execute_port: "out".to_string(),
        ..WorkflowStepTraceEntry::default()
    });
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
    // One whose values were not kept.
    assert_eq!(read.trigger_values, Value::Null);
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

/// A run may name the variables that are kept for its project's runbooks. It does not go on as if
/// there were none while they cannot be read, and has them as soon as they can be.
#[tokio::test]
async fn a_run_does_not_go_on_without_its_runbook_variables() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    sqlx::query(
        "INSERT INTO \"RunbookVariable\" (\"_id\", version, \"projectId\", name, \"isSecret\", value) \
         VALUES ($1::uuid, 1, $2::uuid, 'REGION', false, 'eu-west-1')",
    )
    .bind(Uuid::new_v4().to_string())
    .bind(&project)
    .execute(pool)
    .await?;
    let graph = json!({
        "nodes": [
            built_step("start", "manual", json!({})),
            built_step("say", "log", json!({ "value": "{{global.variables.REGION}}" })),
        ],
        "edges": [{ "source": "start", "sourceHandle": "success", "target": "say" }],
    });
    let workflow = seed_workflow(pool, &project, json!({ "graph": graph })).await?;
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let recording = Arc::new(ou_workflow::RecordingIntegrationBackend::default());
    let engine = engine_on(&store, &queue, recording);
    let request = start_of(&workflow, json!({}));
    let queued = enqueue_workflow_run(&store.store, queue.as_ref(), request, None).await?;
    let EnqueuedWorkflowRun::Scheduled { workflow_log_id } = queued else {
        return Err(format!("not queued: {queued:?}").into());
    };
    let job = queue.pop_front().ok_or("no job")?;

    sqlx::query("ALTER TABLE \"RunbookVariable\" RENAME TO \"RunbookVariable away\"")
        .execute(pool)
        .await?;
    let read = store.store.list_variables(&project, &workflow).await;
    assert!(read.is_err(), "{read:?}");
    let ran = engine.execute(job.request.clone()).await;
    assert!(ran.is_err(), "{ran:?}");
    let row = RunRow::read(pool, &workflow_log_id).await?;
    assert_eq!(row.workflow_status, "Scheduled", "{}", row.logs);

    sqlx::query("ALTER TABLE \"RunbookVariable away\" RENAME TO \"RunbookVariable\"")
        .execute(pool)
        .await?;
    engine.execute(job.request).await?;
    let row = RunRow::read(pool, &workflow_log_id).await?;
    assert_eq!(row.workflow_status, "Success", "{}", row.logs);
    assert!(row.logs.contains("eu-west-1"), "{}", row.logs);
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
        permissions: Vec::new(),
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
            permissions: Vec::new(),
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

/// Regression test for `#21371`: `PgWorkspaceAuthLoader` never returns raw undecryptable
/// ciphertext as a bearer token, and defaults to `DEFAULT_ENCRYPTION_SECRET` when
/// `ENCRYPTION_SECRET` is unset.
#[tokio::test]
async fn pg_workspace_auth_loader_rejects_undecryptable_ciphertext_and_uses_default_secret(
) -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;

    let wrong_cipher = ou_crypto::encrypt_with_salt(
        "xoxb-secret-under-old-key",
        "old-unrotated-secret",
        b"ws-pg-01",
    );
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceProjectId", "workspaceType", "authToken", "miscData", "version")
           VALUES ($1, $2::uuid, 'T-BAD', 'Slack', $3, '{"teamId":"T-BAD"}'::jsonb, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&project)
    .bind(&wrong_cipher)
    .execute(pool)
    .await?;

    let wrong_loader = ou_workflow::PgWorkspaceAuthLoader::new(pool.clone())
        .with_secrets("different-current-secret", None);
    assert_eq!(
        ou_workflow::WorkspaceAuthLoader::load_auth_token(&wrong_loader, &project, "Slack").await?,
        None
    );
    assert!(
        ou_workflow::WorkspaceAuthLoader::load_auth_record(&wrong_loader, &project, "Slack")
            .await?
            .is_none()
    );

    // MicrosoftTeams rows with undecryptable authToken stay connected via Bot Framework,
    // with an empty Graph token rather than raw ciphertext.
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceProjectId", "workspaceType", "authToken", "miscData", "version")
           VALUES ($1, $2::uuid, 'tenant-bad', 'MicrosoftTeams', $3, '{"teamId":"team-bad"}'::jsonb, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&project)
    .bind(&wrong_cipher)
    .execute(pool)
    .await?;
    assert_eq!(
        ou_workflow::WorkspaceAuthLoader::load_auth_token(
            &wrong_loader,
            &project,
            "MicrosoftTeams"
        )
        .await?,
        None
    );
    let teams_record = ou_workflow::WorkspaceAuthLoader::load_auth_record(
        &wrong_loader,
        &project,
        "MicrosoftTeams",
    )
    .await?
    .ok_or("MicrosoftTeams row should still load without Graph token")?;
    assert!(teams_record.auth_token.is_empty());

    // An installation without ENCRYPTION_SECRET decrypts tokens encrypted with DEFAULT_ENCRYPTION_SECRET.
    let project_default = seed_project(pool).await?;
    let default_cipher = ou_crypto::encrypt(
        "xoxb-default-secret-tok",
        ou_config::DEFAULT_ENCRYPTION_SECRET,
    );
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken"
           ("_id", "projectId", "workspaceProjectId", "workspaceType", "authToken", "miscData", "version")
           VALUES ($1, $2::uuid, 'T-DEF', 'Slack', $3, '{"teamId":"T-DEF"}'::jsonb, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(&project_default)
    .bind(&default_cipher)
    .execute(pool)
    .await?;

    let default_loader =
        ou_workflow::PgWorkspaceAuthLoader::from_env(pool.clone(), &ou_config::EnvSource::new());
    assert_eq!(
        ou_workflow::WorkspaceAuthLoader::load_auth_token(
            &default_loader,
            &project_default,
            "Slack"
        )
        .await?,
        Some("xoxb-default-secret-tok".to_owned())
    );
    Ok(())
}

/// A run's row as the dashboard reads it.
#[derive(Debug, Clone)]
pub(crate) struct RunRow {
    pub(crate) workflow_status: String,
    pub(crate) logs: String,
    pub(crate) step_trace: Value,
    pub(crate) resume_data: Option<Value>,
    can_run_again: bool,
    pub(crate) trigger_values: Option<String>,
}

impl RunRow {
    pub(crate) async fn read(pool: &PgPool, run: &str) -> Result<Self, sqlx::Error> {
        let (workflow_status, logs, step_trace, resume_data, can_run_again, trigger_values) =
            sqlx::query_as(
                "SELECT \"workflowStatus\", \"logs\", \"stepTrace\", \"resumeData\", \
                 \"canRunAgain\", \"triggerValues\" FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid",
            )
            .bind(run)
            .fetch_one(pool)
            .await?;
        Ok(Self {
            workflow_status,
            logs,
            step_trace,
            resume_data,
            can_run_again,
            trigger_values,
        })
    }

    fn steps(&self) -> &[Value] {
        self.step_trace["steps"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }
}

/// An integration that reads the row of the run it is a step of, as a person looking at the run
/// while it goes on does.
#[derive(Debug)]
struct Onlooker {
    pool: PgPool,
    run: Mutex<String>,
    saw: Mutex<Option<RunRow>>,
}

#[async_trait]
impl IntegrationBackend for Onlooker {
    async fn execute_integration(
        &self,
        _component_id: &str,
        _project_id: &str,
        _args: &Map<String, Value>,
    ) -> Result<Value, WorkflowError> {
        let run = self.run.lock().clone();
        let row = RunRow::read(&self.pool, &run)
            .await
            .map_err(|error| WorkflowError::Internal(error.to_string()))?;
        *self.saw.lock() = Some(row);
        Ok(json!({}))
    }
}

/// An engine on `store`'s own tables, whose integrations are `backend`.
pub(crate) fn engine_on(
    store: &Store,
    queue: &Arc<InMemoryWorkflowQueue>,
    backend: Arc<dyn IntegrationBackend>,
) -> WorkflowEngine {
    engine_of(store.store.clone(), queue, backend)
}

/// [`engine_on`], of a server that keeps its workflows in `store`.
pub(crate) fn engine_of(
    store: PgWorkflowStore,
    queue: &Arc<InMemoryWorkflowQueue>,
    backend: Arc<dyn IntegrationBackend>,
) -> WorkflowEngine {
    WorkflowEngine::new(WorkflowEngineParts {
        config: WorkflowEngineConfig::default(),
        store: Arc::new(store),
        queue: Arc::clone(queue) as _,
        model_store: Arc::new(InMemoryBaseModelStore::default()),
        integration_backend: backend,
        oauth_refresher: Arc::new(NoopOAuth2Refresher),
        approval_store: Arc::new(ApprovalStore::default()),
    })
}

pub(crate) fn start_of(workflow: &str, data: Value) -> ExecuteWorkflowRequest {
    ExecuteWorkflowRequest {
        workflow_id: workflow.to_string(),
        workflow_log_id: None,
        data: data.into(),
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
    }
}

/// A step as the builder saves it.
pub(crate) fn built_step(id: &str, component: &str, arguments: Value) -> Value {
    let kind = match component {
        "manual" | "webhook" => "Trigger",
        _ => "Component",
    };
    json!({
        "id": id,
        "type": "node",
        "data": {
            "id": id,
            "metadataId": component,
            "componentType": kind,
            "nodeType": "Node",
            "arguments": arguments,
        }
    })
}

/// What a run logged and did before it waited stays on its row while it goes on, for whoever
/// looks at it then and if its worker stops, and after it ends: every step as it was written, the
/// shape of a value too large to keep whole among them.
#[tokio::test]
async fn what_a_run_did_before_it_waited_stays_on_its_row() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let graph = json!({
        "nodes": [
            built_step("start", "manual", json!({})),
            built_step("before", "log", json!({ "value": "before it waits" })),
            built_step("wait", "sleep", json!({ "seconds": 1 })),
            built_step("after", "send-email", json!({ "subject": "after" })),
        ],
        "edges": [
            { "source": "start", "sourceHandle": "success", "target": "before" },
            { "source": "before", "sourceHandle": "out", "target": "wait" },
            { "source": "wait", "sourceHandle": "out", "target": "after" },
        ],
    });
    let workflow = seed_workflow(pool, &project, json!({ "graph": graph })).await?;
    let onlooker = Arc::new(Onlooker {
        pool: pool.clone(),
        run: Mutex::default(),
        saw: Mutex::default(),
    });
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = engine_on(&store, &queue, Arc::clone(&onlooker) as _);

    let delivery = json!({ "value": { "title": "Disk full", "log": "x".repeat(9_000) } });
    let run = engine.execute(start_of(&workflow, delivery)).await?.id;
    let waiting = RunRow::read(pool, &run).await?;
    assert_eq!(waiting.workflow_status, "Waiting");
    assert!(waiting.logs.contains("before it waits"));
    assert!(waiting.resume_data.is_some());
    assert_eq!(waiting.steps().len(), 3);
    let sample = waiting
        .step_trace
        .pointer("/steps/0/returnValueSamples/value/title");
    assert_eq!(sample, Some(&json!("Disk full")));

    *onlooker.run.lock() = run.clone();
    let resume = queue.pop_front().ok_or("no resume job")?;
    engine.execute(resume.request).await?;

    let running = onlooker.saw.lock().clone().ok_or("nobody looked")?;
    assert_eq!(running.workflow_status, "Running");
    assert_eq!(running.logs, waiting.logs);
    assert_eq!(running.steps(), waiting.steps());
    // With what it goes on with, for the server that has to take it up again.
    assert_eq!(running.resume_data, waiting.resume_data);

    let ended = RunRow::read(pool, &run).await?;
    assert_eq!(ended.workflow_status, "Success");
    assert!(ended.logs.starts_with(&waiting.logs), "{}", ended.logs);
    let (kept, new) = ended.steps().split_at(waiting.steps().len());
    assert_eq!(kept, waiting.steps());
    assert_eq!(new.len(), 1);
    assert_eq!(new[0]["componentId"], json!("after"));
    Ok(())
}

/// Of all that would take a waiting run at once - its resume jobs and the sweeper - one gets it,
/// and what the run logged is kept whichever that is.
#[tokio::test]
async fn a_waiting_run_is_taken_off_its_wait_once() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let workflow = seed_workflow(pool, &project, json!({})).await?;
    let state = json!({ "pendingStack": ["after"] });
    for _ in 0..20 {
        let mut waiting = run(&project, &workflow, json!({}));
        waiting.workflow_status = WorkflowStatus::Waiting;
        waiting.resume_data = Some(state.clone());
        waiting.resume_at = Some(Utc::now());
        store.store.save_log(waiting.clone()).await?;
        let sweeper = store.store.mark_timed_out_atomic(
            &waiting.id,
            WorkflowStatus::Waiting,
            "Timed out.",
            true,
            Utc::now(),
        );
        let take = || store.store.take_waiting_run(&waiting.id, Utc::now());
        let (first, second, swept, third) = tokio::join!(take(), take(), sweeper, take());
        let taken: Vec<WorkflowLogRecord> =
            [first?, second?, third?].into_iter().flatten().collect();
        assert_eq!(taken.len() + usize::from(swept?), 1);

        let row = RunRow::read(pool, &waiting.id).await?;
        assert_eq!(row.resume_data, taken.first().map(|_| state.clone()));
        assert!(row.logs.starts_with("Workflow Scheduled."), "{}", row.logs);
        for run in &taken {
            assert_eq!(row.workflow_status, "Running");
            assert_eq!(run.logs, waiting.logs);
            assert_eq!(run.resume_data, Some(state.clone()));
        }
        // It waits no longer.
        assert!(take().await?.is_none());
    }
    // Nor does a run that has not started, or is none.
    let scheduled = run(&project, &workflow, json!({}));
    store.store.save_log(scheduled.clone()).await?;
    for id in [scheduled.id.as_str(), "nope", &Uuid::new_v4().to_string()] {
        let taken = store.store.take_waiting_run(id, Utc::now()).await?;
        assert!(taken.is_none(), "{id}");
    }
    let row = RunRow::read(pool, &scheduled.id).await?;
    assert_eq!(row.workflow_status, "Scheduled");
    Ok(())
}

/// A run can be run again with what it started with, nothing included. A test of one step and a
/// run that started with more than its row keeps cannot: run again, they would start with nothing
/// and do something else than they did.
#[tokio::test]
async fn a_run_can_be_run_again_only_with_what_it_started_with() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let graph = json!({
        "nodes": [
            built_step("start", "manual", json!({})),
            built_step("say", "log", json!({ "value": "hi" })),
        ],
        "edges": [{ "source": "start", "sourceHandle": "success", "target": "say" }],
    });
    let workflow = seed_workflow(pool, &project, json!({ "graph": graph })).await?;
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let recording = Arc::new(ou_workflow::RecordingIntegrationBackend::default());
    let engine = engine_on(&store, &queue, recording);

    let one_step = ExecuteWorkflowRequest {
        run_only_component_id: Some("say".to_string()),
        ..start_of(&workflow, json!({ "a": 1 }))
    };
    let too_large = json!({ "a": "x".repeat(1024 * 1024) });
    let mut kept = Vec::new();
    for request in [
        start_of(&workflow, json!({ "a": 1 })),
        start_of(&workflow, Value::Null),
        start_of(&workflow, too_large),
        one_step,
    ] {
        // Written by the run itself, and by the queue before the run.
        let ran = engine.execute(request.clone()).await?;
        let queued = enqueue_workflow_run(&store.store, queue.as_ref(), request, None).await?;
        let EnqueuedWorkflowRun::Scheduled { workflow_log_id } = queued else {
            return Err(format!("not queued: {queued:?}").into());
        };
        for run in [ran.id, workflow_log_id] {
            let row = RunRow::read(pool, &run).await?;
            let read = store.store.get_log(&run).await?.ok_or("the run is gone")?;
            assert_eq!(row.trigger_values.is_some(), row.can_run_again);
            kept.push((row.can_run_again, Value::from(read.trigger_values)));
        }
    }
    let with_values = (true, json!({ "a": 1 }));
    let with_none = (true, json!({}));
    let not_again = (false, Value::Null);
    assert_eq!(
        kept,
        [
            with_values.clone(),
            with_values,
            with_none.clone(),
            with_none,
            not_again.clone(),
            not_again.clone(),
            not_again.clone(),
            not_again,
        ]
    );
    Ok(())
}

/// The log of a test run opens with who started it, in the queue as after the run. The name is
/// theirs to choose, so it stays on that one line.
#[tokio::test]
async fn a_test_runs_log_opens_with_who_started_it() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;
    let graph = json!({ "nodes": [built_step("start", "manual", json!({}))], "edges": [] });
    let columns = json!({ "graph": graph, "isEnabled": false });
    let workflow = seed_workflow(pool, &project, columns).await?;
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = engine_on(
        &store,
        &queue,
        Arc::new(RecordingIntegrationBackend::default()),
    );
    for (email, name, started_by) in [
        ("ann@example.com", Some("Ann\n  Fox"), "Ann Fox"),
        ("ben@example.com", None, "ben@example.com"),
    ] {
        let person = Uuid::new_v4().to_string();
        sqlx::query(
            "INSERT INTO \"User\" (\"_id\", version, email, slug, name) VALUES ($1::uuid, 1, $2, $2, $3)",
        )
        .bind(&person)
        .bind(email)
        .bind(name)
        .execute(pool)
        .await?;
        let request = ExecuteWorkflowRequest {
            is_test_run: true,
            started_by_user_id: Some(person),
            ..start_of(&workflow, json!({}))
        };
        let queued = enqueue_workflow_run(&store.store, queue.as_ref(), request, None).await?;
        let EnqueuedWorkflowRun::Scheduled { workflow_log_id } = queued else {
            return Err(format!("not queued: {queued:?}").into());
        };
        let first = format!("Test run, started by {started_by} while this workflow is turned off.");
        let waiting = RunRow::read(pool, &workflow_log_id).await?;
        assert_eq!(
            lines_of(&waiting.logs),
            [&first, &format!("Workflow {workflow} Scheduled.")]
        );

        let job = queue.pop_front().ok_or("no job")?;
        engine.execute(job.request).await?;
        let ended = RunRow::read(pool, &workflow_log_id).await?;
        assert_eq!(
            lines_of(&ended.logs)[..2],
            [first.as_str(), "Executing Component: start"]
        );
    }
    Ok(())
}

/// A Run Workflow step given an uppercase UUID for itself or an ancestor in `call_chain`
/// takes its `error` port immediately and queues zero child runs on live Postgres.
#[tokio::test]
async fn run_workflow_rejects_self_execution_and_cycles_regardless_of_uuid_case() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let project = seed_project(pool).await?;

    // Guarantee each workflow UUID has hex letters (a-f) so `.to_uppercase()` genuinely differs.
    let mut wf_a = seed_workflow(pool, &project, json!({})).await?;
    while wf_a == wf_a.to_uppercase() {
        wf_a = seed_workflow(pool, &project, json!({})).await?;
    }
    let wf_a_upper = wf_a.to_uppercase();
    let wf_a_graph = json!({
        "nodes": [
            built_step("start", "manual", json!({})),
            built_step("call-self", "workflow-run", json!({ "workflowId": wf_a_upper })),
            built_step("ok-branch", "log", json!({ "value": "unexpected-out-branch" })),
            built_step("err-branch", "log", json!({ "value": "caught-self-upper" })),
        ],
        "edges": [
            { "source": "start", "sourceHandle": "success", "target": "call-self" },
            { "source": "call-self", "sourceHandle": "out", "target": "ok-branch" },
            { "source": "call-self", "sourceHandle": "error", "target": "err-branch" },
        ],
    });
    sqlx::query("UPDATE \"Workflow\" SET graph = $1 WHERE \"_id\" = $2::uuid")
        .bind(&wf_a_graph)
        .bind(&wf_a)
        .execute(pool)
        .await?;

    let wf_b_graph = json!({
        "nodes": [
            built_step("start", "manual", json!({})),
            built_step("call-ancestor", "workflow-run", json!({ "workflowId": wf_a_upper })),
            built_step("ok-branch", "log", json!({ "value": "unexpected-out-branch" })),
            built_step("err-branch", "log", json!({ "value": "caught-cycle-upper" })),
        ],
        "edges": [
            { "source": "start", "sourceHandle": "success", "target": "call-ancestor" },
            { "source": "call-ancestor", "sourceHandle": "out", "target": "ok-branch" },
            { "source": "call-ancestor", "sourceHandle": "error", "target": "err-branch" },
        ],
    });
    let wf_b = seed_workflow(pool, &project, json!({ "graph": wf_b_graph })).await?;

    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let engine = engine_on(
        &store,
        &queue,
        Arc::new(RecordingIntegrationBackend::default()),
    );

    // 1. Self-execution with uppercase UUID goes to error port and enqueues no child run.
    let self_log = engine.execute(start_of(&wf_a, json!({}))).await?;
    assert_eq!(self_log.workflow_status, WorkflowStatus::Success);
    assert!(
        self_log
            .logs
            .contains("A workflow cannot execute itself. Use a different workflow ID."),
        "logs: {}",
        self_log.logs
    );
    assert!(self_log.logs.contains("caught-self-upper"));
    assert!(!self_log.logs.contains("unexpected-out-branch"));
    assert!(queue.queued_jobs().is_empty());

    let wf_a_log_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM \"WorkflowLog\" WHERE \"workflowId\" = $1::uuid")
            .bind(&wf_a)
            .fetch_one(pool)
            .await?;
    assert_eq!(wf_a_log_count, 1);

    // 2. Calling an ancestor in call_chain using an uppercase UUID goes to error port
    //    and enqueues zero child WorkflowLog rows.
    let cycle_req = ExecuteWorkflowRequest {
        call_chain: vec![wf_a.clone()],
        ..start_of(&wf_b, json!({}))
    };
    let cycle_log = engine.execute(cycle_req).await?;
    assert_eq!(cycle_log.workflow_status, WorkflowStatus::Success);
    assert!(
        cycle_log.logs.contains("Workflow cycle detected:"),
        "logs: {}",
        cycle_log.logs
    );
    assert!(cycle_log.logs.contains("caught-cycle-upper"));
    assert!(!cycle_log.logs.contains("unexpected-out-branch"));
    assert!(queue.queued_jobs().is_empty());

    let wf_a_log_count_after: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM \"WorkflowLog\" WHERE \"workflowId\" = $1::uuid")
            .bind(&wf_a)
            .fetch_one(pool)
            .await?;
    assert_eq!(wf_a_log_count_after, 1);

    // 3. assert_run_may_start rejects an uppercase ancestor in call_chain directly.
    let start_err = engine
        .execute(ExecuteWorkflowRequest {
            call_chain: vec![wf_a_upper],
            ..start_of(&wf_a, json!({}))
        })
        .await;
    assert!(
        matches!(start_err, Err(WorkflowError::CyclicWorkflow(_))),
        "expected CyclicWorkflow, got {start_err:?}"
    );
    Ok(())
}
