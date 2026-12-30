//! What an incident or alert that a workflow opens is linked to over PostgreSQL: the resources its
//! setting **Affected Resources** names, as Node finds them, and never a monitor, whose checks
//! the incident would pause (#17600).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_column, find_table, join_table_columns, PermissionScope, PgService, PgServiceConfig,
    RbacEngine, SqlxPgExecutor, UserPermission,
};
use ou_testkit::TestPgDatabase;
use ou_workflow::components::{BaseModelStore, CalledAnyOf};
use ou_workflow::principal::{RunAsGrant, RunAsKind, RunPrincipal};
use ou_workflow::{
    ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore, PgBaseModelStore,
    WorkflowDefinition, WorkflowEdge, WorkflowEngine, WorkflowError, WorkflowGraph,
    WorkflowLogRecord, WorkflowNode, WorkflowRunAs, WorkflowStatus,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

/// A record's links: the IDs of what each of its lists holds.
type Links = BTreeMap<String, BTreeSet<String>>;

/// What Node's own code answers for the same rows and settings.
const NODE: &str = include_str!("../fixtures/affected_resources.json");

/// The columns, besides its name, some tables cannot do without.
const NEEDED: [&str; 8] = [
    "slug",
    "hostIdentifier",
    "hostname",
    "clusterIdentifier",
    "poolIdentifier",
    "databaseIdentifier",
    "dbSystem",
    "resourceIdentifier",
];

/// Writes a row, giving the columns its table needs, and answers its ID.
async fn insert(pool: &PgPool, table: &str, row: Value) -> Fallible<String> {
    let described = find_table(table).ok_or(table)?;
    let mut row = object(&row);
    let id = match row.get("_id").and_then(Value::as_str) {
        Some(id) => id.to_string(),
        None => Uuid::new_v4().to_string(),
    };
    row.insert("_id".to_string(), json!(id));
    row.insert("version".to_string(), json!(1));
    for column in NEEDED {
        if find_column(described, column).is_some_and(|column| !column.nullable) {
            row.entry(column).or_insert_with(|| json!(id));
        }
    }
    let columns: Vec<String> = row.keys().map(|column| format!("\"{column}\"")).collect();
    let columns = columns.join(", ");
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"{table}\" ({columns}) \
         SELECT {columns} FROM jsonb_populate_record(NULL::\"{table}\", $1)"
    )))
    .bind(sqlx::types::Json(row))
    .execute(pool)
    .await?;
    Ok(id)
}

/// Links a record of `table` to one of its list `relation`.
async fn link(pool: &PgPool, table: &str, relation: &str, ids: [&str; 2]) -> Fallible<()> {
    let described = find_table(table).ok_or("table")?;
    let relation = ou_db_pg::find_relation(described, relation).ok_or("relation")?;
    let (record, linked) = join_table_columns(described, relation);
    let join_table = relation.join_table.ok_or("join table")?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "INSERT INTO \"{join_table}\" (\"{record}\", \"{linked}\") VALUES ($1::uuid, $2::uuid)"
    )))
    .bind(ids[0])
    .bind(ids[1])
    .execute(pool)
    .await?;
    Ok(())
}

fn object(value: &Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn texts(value: &Value) -> Vec<String> {
    let items = value.as_array().into_iter().flatten();
    items
        .filter_map(|item| Some(item.as_str()?.to_string()))
        .collect()
}

/// The ID of the record a [`Place::run`] that went well opened.
fn opened_by(run: &WorkflowLogRecord) -> Fallible<String> {
    assert_eq!(run.workflow_status, WorkflowStatus::Success, "{}", run.logs);
    let step = run.step_trace.iter().find(|step| step.node_id == "open");
    let step = step.ok_or("the step did not run")?;
    let id = step.return_values["model"]["_id"].as_str();
    Ok(id
        .ok_or_else(|| format!("no record: {}", run.logs))?
        .to_string())
}

/// A project, and an engine whose steps act on it.
struct Place {
    _database: TestPgDatabase,
    pool: PgPool,
    records: Arc<PgBaseModelStore>,
    workflows: Arc<InMemoryWorkflowStore>,
    engine: WorkflowEngine,
    project: String,
    /// What JSON Object gives a new record of each table besides its lists.
    given: BTreeMap<&'static str, Map<String, Value>>,
}

async fn start(rbac: RbacEngine) -> Fallible<Option<Place>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let project = insert(&pool, "Project", json!({ "name": "Network" })).await?;
    let mut given = BTreeMap::new();
    for (table, id_prefix) in [("Incident", "incident"), ("Alert", "alert")] {
        let row = json!({ "projectId": project, "name": "First", "color": "#ff0000", "order": 1 });
        let state = insert(&pool, &format!("{table}State"), row.clone()).await?;
        let severity = insert(&pool, &format!("{table}Severity"), row).await?;
        let fields = [
            ("title".to_string(), json!("The router is down")),
            (format!("current{table}StateId"), json!(state)),
            (format!("{id_prefix}SeverityId"), json!(severity)),
        ];
        given.insert(table, Map::from_iter(fields));
    }
    let config = PgServiceConfig {
        rbac,
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, config));
    let records = Arc::new(PgBaseModelStore::new(pool.clone(), service));
    let workflows = Arc::new(InMemoryWorkflowStore::default());
    let queue = Arc::new(InMemoryWorkflowQueue::default());
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&workflows) as _, queue as _);
    engine.model_store = Arc::clone(&records) as _;
    Ok(Some(Place {
        _database: database,
        pool,
        records,
        workflows,
        engine,
        project,
        given,
    }))
}

impl Place {
    /// The rows of Node's fixture: monitors, another project's and a deleted one too.
    async fn seed(&self, rows: &Value) -> Fallible<()> {
        let elsewhere = insert(&self.pool, "Project", json!({ "name": "Other" })).await?;
        let status = json!({
            "projectId": self.project, "name": "Up", "color": "#00ff00", "priority": 1
        });
        let status = insert(&self.pool, "MonitorStatus", status).await?;
        for row in rows.as_array().ok_or("rows")? {
            let mut row = object(row);
            let table = row.remove("table").ok_or("table")?;
            let is_elsewhere = row.remove("isElsewhere").is_some();
            let project = if is_elsewhere {
                &elsewhere
            } else {
                &self.project
            };
            row.insert("projectId".to_string(), json!(project));
            if row.remove("isDeleted").is_some() {
                row.insert("deletedAt".to_string(), json!("2026-12-24T00:00:00Z"));
            }
            if table == "Monitor" {
                row.insert("monitorType".to_string(), json!("Manual"));
                row.insert("currentMonitorStatusId".to_string(), json!(status));
            }
            insert(&self.pool, table.as_str().ok_or("table")?, row.into()).await?;
        }
        Ok(())
    }

    /// Declares an incident template with these lists.
    async fn template(&self, lists: &Value) -> Fallible<String> {
        let template = json!({
            "projectId": self.project, "title": "Outage", "templateName": "Outage",
            "templateDescription": "Everything is down"
        });
        let template = insert(&self.pool, "IncidentTemplate", template).await?;
        for (list, ids) in object(lists) {
            for id in texts(&ids) {
                link(&self.pool, "IncidentTemplate", &list, [&template, &id]).await?;
            }
        }
        Ok(template)
    }

    /// Runs a workflow whose one step is the table's Create One.
    async fn run(
        &self,
        table: &str,
        lists: &Value,
        mut settings: Map<String, Value>,
    ) -> Fallible<WorkflowLogRecord> {
        let mut record = self.given.get(table).cloned().ok_or("table")?;
        record.extend(object(lists));
        settings.insert("json".to_string(), Value::Object(record));
        let node = |id: &str, component: String, arguments| WorkflowNode {
            id: id.to_string(),
            is_trigger: component == "manual",
            component_id: component,
            arguments,
            title: None,
        };
        let workflow = Uuid::new_v4().to_string();
        self.workflows.upsert_workflow(WorkflowDefinition {
            id: workflow.clone(),
            project_id: self.project.clone(),
            name: "Open what another tool reports".to_string(),
            is_enabled: true,
            is_archived: false,
            trigger_id: Some("manual".to_string()),
            trigger_arguments: Map::new(),
            webhook_secret_key: None,
            webhook_signing_secret: None,
            incoming_email_secret_key: None,
            run_as: WorkflowRunAs::Default,
            graph: WorkflowGraph {
                nodes: vec![
                    node("start", "manual".to_string(), Map::new()),
                    node(
                        "open",
                        format!("{}-create-one", table.to_lowercase()),
                        settings,
                    ),
                ],
                edges: vec![WorkflowEdge {
                    source_node_id: "start".to_string(),
                    source_port_id: "success".to_string(),
                    target_node_id: "open".to_string(),
                }],
            },
        });
        let run = self
            .engine
            .execute(ExecuteWorkflowRequest {
                workflow_id: workflow,
                workflow_log_id: None,
                data: json!({}).into(),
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
        Ok(run)
    }

    /// The record a [`Self::run`] opened: what it is linked to, and what the run's log says of
    /// it.
    async fn create(
        &self,
        table: &str,
        lists: &Value,
        settings: Map<String, Value>,
    ) -> Fallible<(Links, Vec<String>)> {
        let run = self.run(table, lists, settings).await?;
        let id = opened_by(&run)?;
        let said = run.logs.lines().filter_map(|line| {
            let start = line.find("Affected Resources:")?;
            Some(line[start..].to_string())
        });
        Ok((self.links(table, &id).await?, said.collect()))
    }

    /// Everything a record is linked to, monitors too.
    async fn links(&self, table: &str, id: &str) -> Fallible<Links> {
        let described = find_table(table).ok_or("table")?;
        let mut links = Links::new();
        for relation in described.relations() {
            let Some(join_table) = relation
                .join_table
                .filter(|_| relation.relation_type == "many-to-many")
            else {
                continue;
            };
            let (record, linked) = join_table_columns(described, relation);
            let ids: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
                "SELECT \"{linked}\"::text FROM \"{join_table}\" WHERE \"{record}\" = $1::uuid"
            )))
            .bind(id)
            .fetch_all(&self.pool)
            .await?;
            if !ids.is_empty() {
                links.insert(relation.property_name.to_string(), BTreeSet::from_iter(ids));
            }
        }
        if table == "Alert" {
            let monitors: i64 = sqlx::query_scalar(
                "SELECT COUNT(\"monitorId\") FROM \"Alert\" WHERE \"_id\" = $1::uuid",
            )
            .bind(id)
            .fetch_one(&self.pool)
            .await?;
            assert_eq!(monitors, 0, "the alert is about a monitor");
        }
        Ok(links)
    }
}

/// Every case Node's code was asked, as whole runs on PostgreSQL: the same links on the record
/// and the same lines in the run's log. The links that an incident's template alone gives it are
/// made by the incident's own hooks, which `ou-app` runs (`workflow_incidents`).
#[tokio::test]
async fn a_workflows_incident_or_alert_is_linked_to_what_node_links_it_to() -> Fallible<()> {
    let Some(place) = start(RbacEngine::new()).await? else {
        return Ok(());
    };
    let node: Value = serde_json::from_str(NODE)?;
    place.seed(&node["rows"]).await?;
    let mut ran = 0;
    for one in node["cases"].as_array().ok_or("cases")? {
        // What a run may not read is asked of the store below.
        if one["refused"].is_array() {
            continue;
        }
        let setting = &one["setting"];
        let mut settings = Map::from_iter([("affectedResources".to_string(), setting.clone())]);
        if one["template"].is_object() {
            let template = place.template(&one["template"]).await?;
            settings.insert("incidentTemplateId".to_string(), json!(template));
        }
        let linked: Links = object(&one["linked"])
            .into_iter()
            .filter(|(list, ids)| one["template"].get(list) != Some(ids))
            .map(|(list, ids)| (list, BTreeSet::from_iter(texts(&ids))))
            .collect();
        for table in texts(&one["tables"]) {
            let (links, said) = place.create(&table, &one["json"], settings.clone()).await?;
            assert_eq!(links, linked, "{table}: {setting}");
            assert_eq!(json!(said), one["log"], "{table}: {setting}");
            ran += 1;
        }
    }
    assert!(ran > 50, "{ran} runs");
    Ok(())
}

/// Entries are compared in the database, so the oldest of more hosts than a read answers is
/// found like the newest.
#[tokio::test]
async fn a_resource_is_found_among_any_number_of_others() -> Fallible<()> {
    let Some(place) = start(RbacEngine::new()).await? else {
        return Ok(());
    };
    sqlx::query(
        "INSERT INTO \"Host\" (version, \"projectId\", name, slug, \"hostIdentifier\", \
         \"hostIpAddresses\", \"createdAt\") \
         SELECT 1, $1::uuid, 'host ' || n, 'host-' || n, 'agent-' || n, \
         '172.17.0.1, 10.1.' || n / 256 || '.' || n % 256, now() - make_interval(mins => n) \
         FROM generate_series(1, 1001) n",
    )
    .bind(&place.project)
    .execute(&place.pool)
    .await?;
    let settings = object(&json!({ "affectedResources": "Host 1001, 10.1.3.232" }));
    let (links, said) = place.create("Incident", &json!({}), settings).await?;
    assert_eq!(
        said,
        ["Affected Resources: linked host host 1000, host host 1001."]
    );
    assert_eq!(links["hosts"].len(), 2);
    Ok(())
}

/// An entry of a list that names no record by its ID links nothing, and the incident is opened
/// all the same (#17668). An ID that is none still stops it.
#[tokio::test]
async fn an_entry_without_an_id_stops_no_incident() -> Fallible<()> {
    let Some(place) = start(RbacEngine::new()).await? else {
        return Ok(());
    };
    let host = json!({ "projectId": place.project, "name": "Core-01" });
    let host = insert(&place.pool, "Host", host).await?;
    let lists = json!({
        "hosts": [host, { "name": "Core-01" }, { "_id": null }, { "_id": host }],
        "monitors": ["Checkout"],
    });
    let run = place.run("Incident", &lists, Map::new()).await?;
    let links = place.links("Incident", &opened_by(&run)?).await?;
    assert_eq!(
        links,
        Links::from([("hosts".to_string(), BTreeSet::from([host]))])
    );
    for said in [
        "hosts: 3 entries name no record by their ID and were left out.",
        "monitors: 1 entry names no record by its ID and was left out.",
    ] {
        assert!(run.logs.contains(said), "{}", run.logs);
    }

    let lists = json!({ "hosts": [{ "_id": "Core-01" }] });
    let run = place.run("Incident", &lists, Map::new()).await?;
    assert_eq!(run.workflow_status, WorkflowStatus::Error, "{}", run.logs);
    let opened: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"Incident\"")
        .fetch_one(&place.pool)
        .await?;
    assert_eq!(opened, 1);
    Ok(())
}

/// A step looks up only what its workflow may read: hosts with its role's label, no databases,
/// and nothing for a project whose subscription is unpaid.
#[tokio::test]
async fn a_look_up_keeps_to_what_the_workflow_may_read() -> Fallible<()> {
    let rbac = RbacEngine::new().with_billing_enabled(true);
    let Some(place) = start(rbac).await? else {
        return Ok(());
    };
    let (pool, project) = (&place.pool, &place.project);
    let label = json!({ "projectId": project, "name": "Core", "color": "#0000ff" });
    let label = insert(pool, "Label", label).await?;
    let row = json!({ "projectId": project, "name": "Core-01" });
    let labelled = insert(pool, "Host", row.clone()).await?;
    link(pool, "Host", "labels", [&labelled, &label]).await?;
    insert(pool, "Host", row.clone()).await?;
    insert(pool, "DatabaseServer", row).await?;

    let default = RunPrincipal {
        project_id: project.clone(),
        workflow_id: Uuid::new_v4().to_string(),
        ..RunPrincipal::default()
    };
    let limited = RunPrincipal {
        grant: Some(RunAsGrant {
            run_as: RunAsKind::CustomRole,
            role_permissions: vec![UserPermission {
                label_ids: vec![label.clone()],
                scope: Some(PermissionScope::Labels),
                ..UserPermission::allow("ReadHost")
            }],
            ..RunAsGrant::default()
        }),
        ..default.clone()
    };
    let unpaid = RunPrincipal {
        is_subscription_unpaid: true,
        ..default.clone()
    };
    let names = ["core-01".to_string()];
    let called = CalledAnyOf {
        ids: &[],
        names: &names,
        texts: &["name"],
        lists: &[],
    };
    let found = async |table: &str, run: &RunPrincipal| {
        let rows = place.records.find_called(table, run, &called).await?;
        let ids = rows.iter().map(|row| row["_id"].clone());
        Ok::<Vec<Value>, WorkflowError>(ids.collect())
    };
    assert_eq!(found("Host", &default).await?.len(), 2);
    assert_eq!(found("DatabaseServer", &default).await?.len(), 1);
    assert_eq!(found("Host", &limited).await?, [json!(labelled)]);
    for (table, run) in [("DatabaseServer", &limited), ("Host", &unpaid)] {
        let refused = found(table, run).await;
        assert!(
            matches!(refused, Err(WorkflowError::NotAuthorized(_))),
            "{refused:?}"
        );
    }
    Ok(())
}
