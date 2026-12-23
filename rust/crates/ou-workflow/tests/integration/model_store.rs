//! A run's database steps on Node's tables, as Node's `WorkflowPrincipal`: what the run's
//! caller reads, creates, changes and deletes, and what it never reaches.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    DbError, InteractionProps, PermissionScope, PgHooks, PgRow, PgService, PgServiceConfig,
    PlanType, RbacEngine, SqlxPgExecutor, UserPermission, UserType,
};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::TestPgDatabase;
use ou_workflow::components::{BaseModelStore, CustomFieldMergeUpdate};
use ou_workflow::principal::{RunAsAudit, RunAsGrant, RunAsKind, RunPrincipal, StepWrite};
use ou_workflow::types::{
    ExecuteWorkflowRequest, WorkflowDefinition, WorkflowEdge, WorkflowGraph, WorkflowNode,
    WorkflowRunAs, WorkflowStatus,
};
use ou_workflow::{
    InMemoryWorkflowQueue, PgBaseModelStore, PgWorkflowStore, WorkflowEngine, WorkflowQueue,
    WorkflowStore,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

struct Store {
    _database: TestPgDatabase,
    pool: PgPool,
    store: PgBaseModelStore,
    project: String,
    run: RunPrincipal,
}

async fn start() -> Fallible<Option<Store>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let config = PgServiceConfig {
        encryption_secret: concat!("model-store", "-secret").to_string(),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, config));
    let store = PgBaseModelStore::new(pool.clone(), service);
    let project = seed_project(&pool).await?;
    let run = RunPrincipal {
        project_id: project.clone(),
        workflow_id: Uuid::new_v4().to_string(),
        workflow_name: Some("Tidy labels".to_string()),
        ..RunPrincipal::default()
    };
    Ok(Some(Store {
        _database: database,
        pool,
        store,
        project,
        run,
    }))
}

async fn seed_project(pool: &PgPool) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Project\" (\"_id\", version, name, slug) VALUES ($1::uuid, 1, 'Steps', $2)",
    )
    .bind(&id)
    .bind(format!("steps-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_label(pool: &PgPool, project: &str, name: &str) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Label\" (\"_id\", version, \"projectId\", name, slug, color) \
         VALUES ($1::uuid, 1, $2::uuid, $3, $4, '#000000')",
    )
    .bind(&id)
    .bind(project)
    .bind(name)
    .bind(format!("{name}-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

/// An incident of `project`, private or not, deleted or not; its state and severity with it.
async fn seed_incident(
    pool: &PgPool,
    project: &str,
    title: &str,
    is_private: bool,
    is_deleted: bool,
) -> Fallible<String> {
    let mut ids = Vec::new();
    for table in ["IncidentState", "IncidentSeverity"] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO \"{table}\" (\"_id\", version, \"projectId\", name, slug, color, \"order\") \
             VALUES ($1::uuid, 1, $2::uuid, 'x', $3, '#000000', 1)"
        )))
        .bind(&id)
        .bind(project)
        .bind(format!("x-{id}"))
        .execute(pool)
        .await?;
        ids.push(id);
    }
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Incident\" (\"_id\", version, \"projectId\", title, slug, \
         \"currentIncidentStateId\", \"incidentSeverityId\", \"isPrivate\", \"deletedAt\") \
         VALUES ($1::uuid, 1, $2::uuid, $3, $4, $5::uuid, $6::uuid, $7, \
         CASE WHEN $8 THEN now() END)",
    )
    .bind(&id)
    .bind(project)
    .bind(title)
    .bind(format!("incident-{id}"))
    .bind(&ids[0])
    .bind(&ids[1])
    .bind(is_private)
    .bind(is_deleted)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_note(pool: &PgPool, project: &str, incident: &str, note: &str) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"IncidentInternalNote\" (\"_id\", version, \"projectId\", \"incidentId\", note) \
         VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4)",
    )
    .bind(&id)
    .bind(project)
    .bind(incident)
    .bind(note)
    .execute(pool)
    .await?;
    Ok(id)
}

fn query(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn names(rows: &[Value], column: &str) -> BTreeSet<String> {
    rows.iter()
        .filter_map(|row| row.get(column).and_then(Value::as_str).map(str::to_string))
        .collect()
}

fn raised(run: &RunPrincipal, grant: RunAsGrant) -> RunPrincipal {
    RunPrincipal {
        run_as: WorkflowRunAs::ProjectOwner,
        grant: Some(grant),
        ..run.clone()
    }
}

/// A run reads its project's records, and not another project's, nor a private incident or a
/// part of one, nor a part of a deleted one.
#[tokio::test]
async fn a_run_reads_what_its_caller_reaches() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project, run) = (&store.pool, store.project.as_str(), &store.run);
    let other = seed_project(pool).await?;
    seed_label(pool, project, "a").await?;
    seed_label(pool, project, "bb").await?;
    seed_label(pool, &other, "theirs").await?;
    let labels = store
        .store
        .find_many("Label", run, &Map::new(), None, 10)
        .await?;
    assert_eq!(names(&labels, "name"), ["a", "bb"].map(String::from).into());
    assert!(labels.iter().all(|label| label.get("color").is_some()));
    let one = store
        .store
        .find_many("Label", run, &query(json!({ "name": "a" })), None, 10)
        .await?;
    assert_eq!(names(&one, "name"), ["a"].map(String::from).into());
    assert!(store
        .store
        .find_many("Label", run, &Map::new(), None, 0)
        .await?
        .is_empty());

    let open = seed_incident(pool, project, "open", false, false).await?;
    let secret = seed_incident(pool, project, "secret", true, false).await?;
    let gone = seed_incident(pool, project, "gone", false, true).await?;
    let incidents = store
        .store
        .find_many("Incident", run, &Map::new(), None, 10)
        .await?;
    assert_eq!(
        names(&incidents, "title"),
        ["open"].map(String::from).into()
    );
    seed_note(pool, project, &open, "on the open one").await?;
    seed_note(pool, project, &secret, "on the secret one").await?;
    seed_note(pool, project, &gone, "on the deleted one").await?;
    let notes = store
        .store
        .find_many("IncidentInternalNote", run, &Map::new(), None, 10)
        .await?;
    assert_eq!(
        names(&notes, "note"),
        ["on the open one"].map(String::from).into()
    );

    // Read a page at a time: the newest note is out of reach, the next one is read.
    seed_note(pool, project, &secret, "newest, secret").await?;
    let first = store
        .store
        .find_many("IncidentInternalNote", run, &Map::new(), None, 1)
        .await?;
    assert_eq!(
        names(&first, "note"),
        ["on the open one"].map(String::from).into()
    );

    assert!(store.store.is_private_record("Incident", &secret).await);
    assert!(!store.store.is_private_record("Incident", &open).await);
    assert!(!store.store.is_private_record("NoSuchTable", &open).await);
    Ok(())
}

/// A run creates records as its caller, and adds nothing to a private incident.
#[tokio::test]
async fn a_run_creates_as_its_caller() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project, run) = (&store.pool, store.project.as_str(), &store.run);
    let created = store
        .store
        .create_one(
            "Label",
            run,
            query(json!({ "name": "made", "color": "#ffffff", "projectId": project })),
        )
        .await?;
    assert_eq!(created["name"], json!("made"));
    let made: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"Label\" WHERE name = 'made'")
        .fetch_one(pool)
        .await?;
    assert_eq!(made, 1);

    let open = seed_incident(pool, project, "open", false, false).await?;
    let secret = seed_incident(pool, project, "secret", true, false).await?;
    let note = |incident: &str| {
        query(json!({ "incidentId": incident, "note": "from a workflow", "projectId": project }))
    };
    store
        .store
        .create_one("IncidentInternalNote", run, note(&open))
        .await?;
    let refused = store
        .store
        .create_one("IncidentInternalNote", run, note(&secret))
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "You do not have permission to create Incident Internal Note. The incident it belongs to is private, so it is changed only with the permissions of the teams that own that incident and of the people named as its owners, and none of them lets you do this. Ask a Project Admin to give one of the teams that own it this permission, or to add you as an owner."
    );
    let notes: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"IncidentInternalNote\"")
        .fetch_one(pool)
        .await?;
    assert_eq!(notes, 1);

    let unknown = store
        .store
        .create_one("NoSuchTable", run, Map::new())
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        unknown.to_string(),
        "NoSuchTable is not a table OneUptime has."
    );
    // What the database refuses, the step is told.
    let refused = store
        .store
        .create_one("Label", run, query(json!({ "projectId": project })))
        .await;
    assert!(refused.is_err());
    Ok(())
}

/// A run changes and deletes only what its caller reaches.
#[tokio::test]
async fn a_run_changes_and_deletes_what_it_reaches() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project, run) = (&store.pool, store.project.as_str(), &store.run);
    seed_incident(pool, project, "open", false, false).await?;
    let secret = seed_incident(pool, project, "secret", true, false).await?;
    let renamed = store
        .store
        .update_many(
            "Incident",
            run,
            &Map::new(),
            &query(json!({ "title": "renamed" })),
            10,
        )
        .await?;
    assert_eq!(
        names(&renamed, "title"),
        ["renamed"].map(String::from).into()
    );
    let title: String =
        sqlx::query_scalar("SELECT title FROM \"Incident\" WHERE \"_id\" = $1::uuid")
            .bind(&secret)
            .fetch_one(pool)
            .await?;
    assert_eq!(title, "secret");
    let none = store
        .store
        .update_many(
            "Incident",
            run,
            &query(json!({ "title": "nothing" })),
            &query(json!({ "title": "x" })),
            1,
        )
        .await?;
    assert!(none.is_empty());

    seed_label(pool, project, "a").await?;
    seed_label(pool, project, "bb").await?;
    assert_eq!(
        store
            .store
            .delete_many("Label", run, &query(json!({ "name": "a" })), 1)
            .await?,
        1
    );
    assert_eq!(
        store
            .store
            .delete_many("Label", run, &query(json!({ "name": "a" })), 1)
            .await?,
        0
    );
    assert_eq!(
        store
            .store
            .delete_many("Incident", run, &Map::new(), 10)
            .await?,
        1
    );
    let left: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM \"Incident\" WHERE \"deletedAt\" IS NULL")
            .fetch_one(pool)
            .await?;
    assert_eq!(left, 1);
    let refused = store
        .store
        .update_many(
            "Label",
            run,
            &Map::new(),
            &query(json!({ "name": null })),
            1,
        )
        .await;
    assert!(refused.is_err());
    Ok(())
}

/// A run never changes the project's sign-in settings; by default, neither who has access nor
/// the project's secrets; and a workflow given more acts with nothing until its run's grant
/// is checked.
#[tokio::test]
async fn a_run_keeps_to_what_its_workflow_runs_as() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (project, run) = (store.project.as_str(), &store.run);
    let team = || query(json!({ "name": "Responders", "projectId": project }));
    let refused = store
        .store
        .create_one("Team", run, team())
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "Workflows that run with the default permissions don't change who has access to this project, so this step can't create Teams. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Create Team."
    );
    let refused = store
        .store
        .delete_many("MonitorSecret", run, &Map::new(), 1)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "Workflows that run with the default permissions don't change the project's secrets, where OneUptime sends them, or what its runbooks run, so this step can't delete Monitor Secrets. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Delete Monitor Secret."
    );
    let owner = raised(
        run,
        RunAsGrant {
            run_as: RunAsKind::ProjectOwner,
            given_by_user_id: Some(Uuid::new_v4().to_string()),
            ..RunAsGrant::default()
        },
    );
    let made = store.store.create_one("Team", &owner, team()).await?;
    assert_eq!(made["name"], json!("Responders"));
    let refused = store
        .store
        .update_many("ApiKey", &owner, &Map::new(), &Map::new(), 1)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "Workflow steps never change the project's API keys, single sign-on or SCIM settings, whatever the workflow runs as, so they can't change API Keys. A person who manages them has to make this change."
    );

    let unchecked = RunPrincipal {
        run_as: WorkflowRunAs::CustomRole {
            role_id: Uuid::new_v4().to_string(),
            role_name: Some("Responders".to_string()),
            permissions: BTreeSet::new(),
        },
        ..run.clone()
    };
    let refused = store
        .store
        .find_many("Label", &unchecked, &Map::new(), None, 1)
        .await
        .err()
        .ok_or("refused")?;
    assert_eq!(
        refused.to_string(),
        "This workflow runs as the custom role Responders, and who gave it those permissions was not checked when this run started, so this step can't act with them."
    );
    Ok(())
}

/// A store whose database is gone keeps every record it cannot tell apart from the run.
#[tokio::test]
async fn a_store_that_cannot_reach_its_database_says_so() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let incident = seed_incident(&store.pool, &store.project, "open", false, false).await?;
    store.pool.close().await;
    assert!(store.store.is_private_record("Incident", &incident).await);
    assert!(store
        .store
        .find_many("IncidentInternalNote", &store.run, &Map::new(), None, 1)
        .await
        .is_err());
    let note = query(json!({ "incidentId": incident, "note": "x" }));
    assert!(store
        .store
        .create_one("IncidentInternalNote", &store.run, note)
        .await
        .is_err());
    assert_eq!(format!("{:?}", store.store), "PgBaseModelStore { .. }");
    Ok(())
}

/// The caller a run's steps are, as `WorkflowPrincipal.getProps` builds it.
#[test]
fn a_runs_caller_is_nodes_workflow_principal() {
    let run = RunPrincipal {
        project_id: "6C7B0E1A-0000-4000-8000-000000000001".to_string(),
        workflow_id: "WF-1".to_string(),
        workflow_name: Some("Tidy".to_string()),
        plan: Some(PlanType::Growth),
        is_subscription_unpaid: true,
        ..RunPrincipal::default()
    };
    let project = "6c7b0e1a-0000-4000-8000-000000000001";
    let rows_of = |grant: &RunAsGrant| -> Vec<(String, Vec<String>, Option<PermissionScope>)> {
        let props = run.props(grant);
        props
            .user_tenant_access_permission
            .get(project)
            .map(|tenant| {
                tenant
                    .permissions
                    .iter()
                    .map(|row| (row.permission.clone(), row.label_ids.clone(), row.scope))
                    .collect()
            })
            .unwrap_or_default()
    };
    let member = |extra: &[(&str, &[&str], Option<PermissionScope>)]| {
        let mut rows: Vec<(String, Vec<String>, Option<PermissionScope>)> =
            ["CurrentUser", "UnAuthorizedSsoUser", "ProjectUser"]
                .iter()
                .map(|permission| (permission.to_string(), Vec::new(), None))
                .collect();
        rows.extend(extra.iter().map(|(permission, labels, scope)| {
            (
                permission.to_string(),
                labels.iter().map(|label| label.to_string()).collect(),
                *scope,
            )
        }));
        rows
    };
    let default = RunAsGrant::default();
    assert_eq!(rows_of(&default), member(&[("ProjectAdmin", &[], None)]));
    let owner = RunAsGrant {
        run_as: RunAsKind::ProjectOwner,
        ..RunAsGrant::default()
    };
    assert_eq!(rows_of(&owner), member(&[("ProjectOwner", &[], None)]));
    let role = RunAsGrant {
        run_as: RunAsKind::CustomRole,
        custom_role_id: Some("role".to_string()),
        custom_role_name: Some("Responders".to_string()),
        role_permissions: vec![
            UserPermission::allow("CreateIncident"),
            UserPermission {
                label_ids: vec!["label-1".to_string()],
                scope: Some(PermissionScope::Labels),
                is_block_permission: true,
                ..UserPermission::allow("EditIncident")
            },
        ],
        ..RunAsGrant::default()
    };
    assert_eq!(
        rows_of(&role),
        member(&[
            ("CreateIncident", &[], Some(PermissionScope::All)),
            ("EditIncident", &["label-1"], Some(PermissionScope::Labels)),
        ])
    );
    let props = run.props(&role);
    assert!(props
        .user_tenant_access_permission
        .values()
        .flat_map(|tenant| tenant.permissions.iter())
        .all(|row| !row.is_block_permission));
    assert_eq!(props.tenant_id.as_deref(), Some(project));
    assert_eq!(props.user_type, UserType::Workflow);
    assert_eq!(props.workflow_id.as_deref(), Some("wf-1"));
    assert_eq!(props.workflow_name.as_deref(), Some("Tidy"));
    assert_eq!(props.current_plan, Some(PlanType::Growth));
    assert!(props.is_subscription_unpaid && !props.is_root);
    let global = props.user_global_access_permission.unwrap_or_default();
    assert_eq!(global.project_ids, [project]);
    assert_eq!(
        global.global_permissions,
        ["Public", "User", "CurrentUser", "AuthenticatedRequest"]
    );
    assert!(role.is_raised() && !default.is_raised());
}

/// A run with the default permissions writes nothing a code repository's Runner runs: no
/// command, no Runner, not even a clear of one. A workflow given more goes on to a person's
/// checks.
#[test]
fn a_default_run_writes_nothing_a_repositorys_runner_runs() {
    let default = RunAsGrant::default();
    let owner = RunAsGrant {
        run_as: RunAsKind::ProjectOwner,
        ..RunAsGrant::default()
    };
    let data = |value: Value| value.as_object().cloned().unwrap_or_default();
    let refusal = |write: StepWrite, grant: &RunAsGrant, written: &Map<String, Value>| {
        ou_workflow::principal::runner_work_refusal("CodeRepository", write, grant, written)
    };
    assert_eq!(
        refusal(StepWrite::Create, &default, &data(json!({ "setupCommand": "./install.sh" }))),
        Some("Workflows that run with the default permissions don't change what the project's Runners run, so this step can't create a code repository's setup, build or test commands or its Runner. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Edit Runbook or Runbook Admin as well as the repository's own permissions.".to_string())
    );
    assert!(refusal(
        StepWrite::Update,
        &default,
        &data(json!({ "runnerId": null }))
    )
    .is_some_and(|refused| refused.contains("this step can't change a code repository's")));
    assert_eq!(
        refusal(
            StepWrite::Create,
            &default,
            &data(json!({ "name": "api", "testCommand": "" }))
        ),
        None
    );
    assert_eq!(
        refusal(StepWrite::Update, &default, &data(json!({ "name": "api" }))),
        None
    );
    assert_eq!(
        refusal(
            StepWrite::Create,
            &owner,
            &data(json!({ "buildCommand": "make" }))
        ),
        None
    );
    assert_eq!(
        ou_workflow::principal::runner_work_refusal(
            "Runbook",
            StepWrite::Create,
            &default,
            &data(json!({ "setupCommand": "make" }))
        ),
        None
    );
}

/// Which writes a run's steps may not make, in Node's words.
#[test]
fn a_run_is_refused_the_writes_node_refuses_workflows() {
    let default = RunAsGrant::default();
    let owner = RunAsGrant {
        run_as: RunAsKind::ProjectOwner,
        ..RunAsGrant::default()
    };
    let refusal = |table: &str, write: StepWrite, grant: &RunAsGrant| {
        RunPrincipal::write_refusal(table, write, grant).unwrap_or_default()
    };
    assert_eq!(
        refusal("TeamMember", StepWrite::Update, &default),
        "Workflows that run with the default permissions don't change who has access to this project, so this step can't change Team Members. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Invite New Members or Edit Team or Logged in User."
    );
    let sso = ou_db_pg::find_table("ProjectSSO").map(|table| table.plural_name);
    assert_eq!(
        refusal("ProjectSSO", StepWrite::Create, &owner),
        format!(
            "Workflow steps never change the project's API keys, single sign-on or SCIM settings, whatever the workflow runs as, so they can't create {}. A person who manages them has to make this change.",
            sso.unwrap_or_default()
        )
    );
    assert!(
        refusal("ThreatIntelFeed", StepWrite::Create, &default).ends_with(
            "a custom role that has Security Admin or Security Member or Create Threat Intel Feed."
        )
    );
    for table in ["Team", "MonitorSecret", "DataBiConnection", "Label"] {
        assert_eq!(
            RunPrincipal::write_refusal(table, StepWrite::Delete, &owner),
            None
        );
    }
    assert_eq!(
        RunPrincipal::write_refusal("Label", StepWrite::Create, &default),
        None
    );
    let unnamed_role = RunPrincipal {
        run_as: WorkflowRunAs::CustomRole {
            role_id: String::new(),
            role_name: None,
            permissions: BTreeSet::new(),
        },
        ..RunPrincipal::default()
    };
    assert!(unnamed_role
        .grant()
        .err()
        .unwrap_or_default()
        .starts_with("This workflow runs as a custom role,"));
    let owner_settings = RunPrincipal {
        run_as: WorkflowRunAs::ProjectOwner,
        ..RunPrincipal::default()
    };
    assert!(owner_settings
        .grant()
        .err()
        .unwrap_or_default()
        .starts_with("This workflow runs as Project Owner,"));
    assert_eq!(RunPrincipal::default().grant(), Ok(RunAsGrant::default()));
}

#[test]
fn run_as_audit_matches_node_workflow_principal_contract() {
    let default_grant = RunAsGrant::default();
    assert_eq!(
        default_grant.audit(),
        RunAsAudit {
            run_as: "Default".to_string(),
            custom_role_name: None,
            given_by_user_id: None,
            given_by_api_key_id: None,
            given_by_name: None,
        }
    );

    let owner_by_user = RunAsGrant {
        run_as: RunAsKind::ProjectOwner,
        custom_role_name: Some("ignored-for-owner".to_string()),
        given_by_user_id: Some("user-1".to_string()),
        given_by_api_key_id: None,
        given_by_name: Some("Alice".to_string()),
        ..RunAsGrant::default()
    };
    assert_eq!(
        owner_by_user.audit(),
        RunAsAudit {
            run_as: "ProjectOwner".to_string(),
            custom_role_name: None,
            given_by_user_id: Some("user-1".to_string()),
            given_by_api_key_id: None,
            given_by_name: Some("Alice".to_string()),
        }
    );

    let role_by_api_key = RunAsGrant {
        run_as: RunAsKind::CustomRole,
        custom_role_name: Some("Incident Triage".to_string()),
        given_by_user_id: Some("user-ignored".to_string()),
        given_by_api_key_id: Some("key-9".to_string()),
        given_by_name: Some("Deploy Key".to_string()),
        ..RunAsGrant::default()
    };
    assert_eq!(
        role_by_api_key.audit(),
        RunAsAudit {
            run_as: "CustomRole".to_string(),
            custom_role_name: Some("Incident Triage".to_string()),
            given_by_user_id: None,
            given_by_api_key_id: Some("key-9".to_string()),
            given_by_name: Some("Deploy Key".to_string()),
        }
    );
}

fn billing_subscription_plans() -> Vec<SubscriptionPlan> {
    SubscriptionPlan::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE".to_string(),
            "Free,plan_free_monthly,plan_free_yearly,0,0,1,0".to_string(),
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH".to_string(),
            "Growth,plan_growth_monthly,plan_growth_yearly,20,200,2,14".to_string(),
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE".to_string(),
            "Scale,plan_scale_monthly,plan_scale_yearly,100,1000,3,14".to_string(),
        ),
        (
            "SUBSCRIPTION_PLAN_ENTERPRISE".to_string(),
            "Enterprise,plan_ent_monthly,plan_ent_yearly,500,5000,4,14".to_string(),
        ),
    ])
}

async fn seed_billed_project(
    pool: &PgPool,
    plan_id: Option<&str>,
    sub_status: Option<&str>,
    metered_status: Option<&str>,
) -> Fallible<String> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", version, name, slug, "paymentProviderPlanId",
           "paymentProviderSubscriptionStatus", "paymentProviderMeteredSubscriptionStatus")
           VALUES ($1::uuid, 1, 'Cloud Project', $2, $3, $4, $5)"#,
    )
    .bind(&id)
    .bind(format!("cloud-{id}"))
    .bind(plan_id)
    .bind(sub_status)
    .bind(metered_status)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn seed_create_step_workflow(
    pool: &PgPool,
    project_id: &str,
    component_id: &str,
    model_payload: Value,
) -> Fallible<String> {
    let wf_id = Uuid::new_v4().to_string();
    let graph = json!({
        "nodes": [
            {
                "id": "trigger-1",
                "data": {
                    "id": "trigger-1",
                    "metadataId": "manual",
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            },
            {
                "id": "create-1",
                "data": {
                    "id": "create-1",
                    "metadataId": component_id,
                    "componentType": "Component",
                    "nodeType": "Node",
                    "arguments": {
                        "json": model_payload
                    }
                }
            }
        ],
        "edges": [
            {
                "source": "trigger-1",
                "sourceHandle": "out",
                "target": "create-1",
                "targetHandle": "in"
            }
        ]
    });
    sqlx::query(
        r#"INSERT INTO "Workflow"
           ("_id", version, "projectId", name, slug, "isEnabled", "isArchived",
            "triggerId", "triggerArguments", graph)
           VALUES ($1::uuid, 1, $2::uuid, 'Billing WF', $3, true, false,
                   'manual', '{}'::jsonb, $4)"#,
    )
    .bind(&wf_id)
    .bind(project_id)
    .bind(format!("billing-wf-{wf_id}"))
    .bind(sqlx::types::Json(graph))
    .execute(pool)
    .await?;
    Ok(wf_id)
}

async fn run_workflow_once(
    engine: &WorkflowEngine,
    wf_id: &str,
) -> Fallible<ou_workflow::WorkflowLogRecord> {
    Ok(engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: wf_id.to_string(),
            workflow_log_id: None,
            data: json!({}),
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: Default::default(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?)
}

async fn seed_incident_prereqs(pool: &PgPool, project: &str) -> Fallible<(String, String)> {
    let state_id = Uuid::new_v4().to_string();
    let severity_id = Uuid::new_v4().to_string();
    for (table, id) in [
        ("IncidentState", &state_id),
        ("IncidentSeverity", &severity_id),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "INSERT INTO \"{table}\" (\"_id\", version, \"projectId\", name, slug, color, \"order\") \
             VALUES ($1::uuid, 1, $2::uuid, 'x', $3, '#000000', 1)"
        )))
        .bind(id)
        .bind(project)
        .bind(format!("x-{id}"))
        .execute(pool)
        .await?;
    }
    Ok((state_id, severity_id))
}

/// Regression test for #16367 (`R2-T7-02`): under `BILLING_ENABLED=true`, `resolve_run_principal`
/// populates `plan`, `is_subscription_unpaid`, and `run_as_audit` on `RunPrincipal` (both when
/// `PgWorkflowStore` has `AuthResolver` attached and when running in the background worker without
/// `AuthResolver`).
#[tokio::test]
async fn workflow_execution_populates_billing_plan_unpaid_flag_and_run_as_audit() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let plans = billing_subscription_plans();
    let config = PgServiceConfig {
        encryption_secret: concat!("billing-wf-", "secret").to_string(),
        rbac: RbacEngine::new().with_billing_enabled(true),
        ..PgServiceConfig::default()
    };
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        config,
    ));
    let resolver: Arc<dyn AuthResolver> = Arc::new(PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(concat!("billing-wf-", "secret").to_string()),
            previous_encryption_secret: None,
            billing_enabled: true,
            subscription_plans: plans.clone(),
            mcp_oauth_enabled: false,
            enterprise_edition: true,
        },
        concat!("billing-wf-", "signing").to_string(),
    ));

    let make_engine = |with_resolver: bool| -> WorkflowEngine {
        let mut wf_store = PgWorkflowStore::new(
            pool.clone(),
            Arc::clone(&service),
            concat!("billing-wf-", "secret"),
            None,
        );
        if with_resolver {
            wf_store = wf_store.with_auth_resolver(Arc::clone(&resolver));
        } else {
            wf_store = wf_store.with_subscription_plans(plans.clone());
        }
        let mut engine = WorkflowEngine::in_memory(
            Arc::new(wf_store) as Arc<dyn WorkflowStore>,
            Arc::new(InMemoryWorkflowQueue::default()) as Arc<dyn WorkflowQueue>,
        );
        engine.model_store = Arc::new(PgBaseModelStore::new(pool.clone(), Arc::clone(&service)))
            as Arc<dyn BaseModelStore>;
        engine
    };

    // Exercise both API-backed (with AuthResolver) and worker-backed (without AuthResolver) stores.
    for with_resolver in [true, false] {
        let engine = make_engine(with_resolver);

        // 1. Scale-plan active project: Scale-gated `MonitorGroup` create succeeds.
        let scale_project =
            seed_billed_project(&pool, Some("plan_scale_monthly"), Some("active"), None).await?;
        let scale_wf = seed_create_step_workflow(
            &pool,
            &scale_project,
            "monitor-group-create-one",
            json!({ "name": "Prod Monitors" }),
        )
        .await?;
        let scale_log = run_workflow_once(&engine, &scale_wf).await?;
        assert_eq!(
            scale_log.workflow_status,
            WorkflowStatus::Success,
            "Scale project workflow must succeed on Scale-gated MonitorGroup (with_resolver={with_resolver}): {}",
            scale_log.logs
        );
        let group_count: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "MonitorGroup" WHERE "projectId" = $1::uuid"#,
        )
        .bind(&scale_project)
        .fetch_one(&pool)
        .await?;
        assert_eq!(group_count, 1);

        // 2. Free-plan active project: denied on Scale-gated `MonitorGroup`, allowed on Free `Label`.
        let free_project =
            seed_billed_project(&pool, Some("plan_free_monthly"), Some("active"), None).await?;
        let free_paid_wf = seed_create_step_workflow(
            &pool,
            &free_project,
            "monitor-group-create-one",
            json!({ "name": "Should Fail" }),
        )
        .await?;
        let free_paid_log = run_workflow_once(&engine, &free_paid_wf).await?;
        assert_eq!(
            free_paid_log.workflow_status,
            WorkflowStatus::Error,
            "Free project workflow must be denied on Scale-gated MonitorGroup (with_resolver={with_resolver})"
        );
        assert!(
            free_paid_log.logs.contains("Scale"),
            "expected Scale plan refusal in logs, got: {}",
            free_paid_log.logs
        );
        let denied_groups: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "MonitorGroup" WHERE "projectId" = $1::uuid"#,
        )
        .bind(&free_project)
        .fetch_one(&pool)
        .await?;
        assert_eq!(denied_groups, 0);

        let (free_state, free_severity) = seed_incident_prereqs(&pool, &free_project).await?;
        let free_incident_wf = seed_create_step_workflow(
            &pool,
            &free_project,
            "incident-create-one",
            json!({
                "title": "Free Active Incident",
                "currentIncidentStateId": free_state,
                "incidentSeverityId": free_severity,
            }),
        )
        .await?;
        let free_incident_log = run_workflow_once(&engine, &free_incident_wf).await?;
        assert_eq!(
            free_incident_log.workflow_status,
            WorkflowStatus::Success,
            "Free active project must succeed on Free Incident table: {}",
            free_incident_log.logs
        );
        let free_incidents: i64 =
            sqlx::query_scalar(r#"SELECT count(*) FROM "Incident" WHERE "projectId" = $1::uuid"#)
                .bind(&free_project)
                .fetch_one(&pool)
                .await?;
        assert_eq!(free_incidents, 1);

        // 3. Unpaid subscription (both primary and metered): refused even on Free-plan `Incident`.
        for (sub_status, metered_status) in
            [(Some("unpaid"), None), (Some("active"), Some("unpaid"))]
        {
            let unpaid_project =
                seed_billed_project(&pool, Some("plan_free_monthly"), sub_status, metered_status)
                    .await?;
            let (unpaid_state, unpaid_severity) =
                seed_incident_prereqs(&pool, &unpaid_project).await?;
            let unpaid_wf = seed_create_step_workflow(
                &pool,
                &unpaid_project,
                "incident-create-one",
                json!({
                    "title": "Frozen Incident",
                    "currentIncidentStateId": unpaid_state,
                    "incidentSeverityId": unpaid_severity,
                }),
            )
            .await?;
            let unpaid_log = run_workflow_once(&engine, &unpaid_wf).await?;
            assert_eq!(
                unpaid_log.workflow_status,
                WorkflowStatus::Error,
                "unpaid subscription must refuse Free-plan Incident write (with_resolver={with_resolver}, sub={sub_status:?}, metered={metered_status:?})"
            );
            assert!(
                unpaid_log.logs.to_lowercase().contains("unpaid"),
                "expected unpaid-subscription refusal in logs, got: {}",
                unpaid_log.logs
            );
            let frozen_incidents: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM "Incident" WHERE "projectId" = $1::uuid"#,
            )
            .bind(&unpaid_project)
            .fetch_one(&pool)
            .await?;
            assert_eq!(frozen_incidents, 0);
        }

        // 4. Missing or invalid plan ID under BILLING_ENABLED=true fails closed before steps run.
        for bad_plan in [None, Some("plan_unknown_id")] {
            let unconfigured = seed_billed_project(&pool, bad_plan, Some("active"), None).await?;
            let (state_id, severity_id) = seed_incident_prereqs(&pool, &unconfigured).await?;
            let bad_wf = seed_create_step_workflow(
                &pool,
                &unconfigured,
                "incident-create-one",
                json!({
                    "title": "Unconfigured Plan Incident",
                    "currentIncidentStateId": state_id,
                    "incidentSeverityId": severity_id,
                }),
            )
            .await?;
            let bad_log = run_workflow_once(&engine, &bad_wf).await?;
            assert_eq!(
                bad_log.workflow_status,
                WorkflowStatus::Error,
                "missing/invalid plan ({bad_plan:?}) must fail closed when billing is enabled"
            );
            let created: i64 = sqlx::query_scalar(
                r#"SELECT count(*) FROM "Incident" WHERE "projectId" = $1::uuid"#,
            )
            .bind(&unconfigured)
            .fetch_one(&pool)
            .await?;
            assert_eq!(created, 0);
        }
    }

    Ok(())
}

/// Captures the `RunPrincipal` handed to `BaseModelStore::create_one` during a live workflow run.
#[derive(Debug, Default)]
struct CapturingModelStore(parking_lot::Mutex<Option<RunPrincipal>>);

#[async_trait::async_trait]
impl BaseModelStore for CapturingModelStore {
    async fn is_private_record(&self, _table_name: &str, _record_id: &str) -> bool {
        false
    }

    async fn create_one(
        &self,
        _table_name: &str,
        principal: &RunPrincipal,
        data: Map<String, Value>,
    ) -> Result<Value, ou_workflow::WorkflowError> {
        *self.0.lock() = Some(principal.clone());
        let mut created = data;
        created.insert("_id".to_string(), json!(Uuid::new_v4().to_string()));
        Ok(Value::Object(created))
    }

    async fn update_many(
        &self,
        _table_name: &str,
        _principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _data: &Map<String, Value>,
        _limit: usize,
    ) -> Result<Vec<Value>, ou_workflow::WorkflowError> {
        Ok(Vec::new())
    }

    async fn delete_many(
        &self,
        _table_name: &str,
        _principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _limit: usize,
    ) -> Result<usize, ou_workflow::WorkflowError> {
        Ok(0)
    }

    async fn find_many(
        &self,
        _table_name: &str,
        _principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _select: Option<&Map<String, Value>>,
        _limit: usize,
    ) -> Result<Vec<Value>, ou_workflow::WorkflowError> {
        Ok(Vec::new())
    }
}

/// Regression test for #16367 (`R2-T7-02`): live `WorkflowEngine::execute` populates `plan`,
/// `is_subscription_unpaid`, and `run_as_audit` on the `RunPrincipal` passed to BaseModel steps.
#[tokio::test]
async fn workflow_engine_passes_plan_unpaid_and_run_as_audit_to_model_store() -> TestResult {
    let captured = Arc::new(CapturingModelStore::default());
    let mem_store = Arc::new(ou_workflow::InMemoryWorkflowStore::default());
    let proj_id = Uuid::new_v4().to_string();
    let wf_id = Uuid::new_v4().to_string();
    mem_store.set_project_plan(
        &proj_id,
        ou_base_api::ProjectPlan {
            plan: PlanType::Enterprise,
            is_subscription_unpaid: false,
        },
    );
    mem_store.upsert_workflow(WorkflowDefinition {
        id: wf_id.clone(),
        project_id: proj_id.clone(),
        name: "Audit Check WF".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("manual".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::ProjectOwner,
        graph: WorkflowGraph {
            nodes: vec![
                WorkflowNode {
                    id: "t1".to_string(),
                    component_id: "manual".to_string(),
                    arguments: Map::new(),
                    is_trigger: true,
                    title: None,
                },
                WorkflowNode {
                    id: "c1".to_string(),
                    component_id: "label-create-one".to_string(),
                    arguments: Map::from_iter([(
                        "json".to_string(),
                        json!({ "name": "Captured" }),
                    )]),
                    is_trigger: false,
                    title: None,
                },
            ],
            edges: vec![WorkflowEdge {
                source_node_id: "t1".to_string(),
                source_port_id: "out".to_string(),
                target_node_id: "c1".to_string(),
            }],
        },
    });
    let mut mem_engine = WorkflowEngine::in_memory(
        Arc::clone(&mem_store) as Arc<dyn WorkflowStore>,
        Arc::new(InMemoryWorkflowQueue::default()) as Arc<dyn WorkflowQueue>,
    );
    mem_engine.model_store = Arc::clone(&captured) as Arc<dyn BaseModelStore>;
    let log = run_workflow_once(&mem_engine, &wf_id).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
    let seen = captured
        .0
        .lock()
        .clone()
        .ok_or("expected RunPrincipal to be captured")?;
    assert_eq!(seen.plan, Some(PlanType::Enterprise));
    assert!(!seen.is_subscription_unpaid);
    assert_eq!(
        seen.run_as_audit(),
        RunAsAudit {
            run_as: "ProjectOwner".to_string(),
            custom_role_name: None,
            given_by_user_id: None,
            given_by_api_key_id: None,
            given_by_name: None,
        }
    );
    assert_eq!(
        RunPrincipal::default().run_as_audit(),
        RunAsAudit {
            run_as: "Default".to_string(),
            ..RunAsAudit::default()
        }
    );

    Ok(())
}

/// Regression for A4-T6-02: BaseModel triggers (`on-create`), `find-one`/`find-many`, and
/// `IncidentTemplate` application must load requested M2O & M2M relations from PostgreSQL
/// through `PgService::find_by` while enforcing per-column RBAC on nested relation fields.
#[tokio::test]
async fn base_model_triggers_find_and_incident_template_load_relations_with_rbac() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project) = (&store.pool, store.project.as_str());

    // Seed IncidentState ("Investigating"), IncidentSeverity ("SEV-1"), Label ("Production"),
    // and an Incident linked to all three.
    let state_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"IncidentState\" (\"_id\", version, \"projectId\", name, slug, color, \"order\") \
         VALUES ($1::uuid, 1, $2::uuid, 'Investigating', $3, '#ff0000', 1)",
    )
    .bind(&state_id)
    .bind(project)
    .bind(format!("investigating-{state_id}"))
    .execute(pool)
    .await?;

    let sev_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"IncidentSeverity\" (\"_id\", version, \"projectId\", name, slug, color, \"order\") \
         VALUES ($1::uuid, 1, $2::uuid, 'SEV-1', $3, '#ff0000', 1)",
    )
    .bind(&sev_id)
    .bind(project)
    .bind(format!("sev1-{sev_id}"))
    .execute(pool)
    .await?;

    let label_id = seed_label(pool, project, "Production").await?;

    let inc_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"Incident\" (\"_id\", version, \"projectId\", title, slug, \
         \"currentIncidentStateId\", \"incidentSeverityId\", \"isPrivate\") \
         VALUES ($1::uuid, 1, $2::uuid, 'API Down', $3, $4::uuid, $5::uuid, false)",
    )
    .bind(&inc_id)
    .bind(project)
    .bind(format!("api-down-{inc_id}"))
    .bind(&state_id)
    .bind(&sev_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") VALUES ($1::uuid, $2::uuid)",
    )
    .bind(&inc_id)
    .bind(&label_id)
    .execute(pool)
    .await?;

    // Build WorkflowEngine wired to real PgBaseModelStore.
    let wf_store = Arc::new(ou_workflow::InMemoryWorkflowStore::default());
    let mut engine = WorkflowEngine::in_memory(
        Arc::clone(&wf_store) as Arc<dyn WorkflowStore>,
        Arc::new(InMemoryWorkflowQueue::default()) as Arc<dyn WorkflowQueue>,
    );
    engine.model_store = Arc::new(store.store.clone()) as Arc<dyn BaseModelStore>;

    // 1. Trigger `incident-on-create` with M2O + M2M select populates nested relation fields!
    let trig_wf_id = Uuid::new_v4().to_string();
    wf_store.upsert_workflow(WorkflowDefinition {
        id: trig_wf_id.clone(),
        project_id: project.to_string(),
        name: "Trigger Relations".to_string(),
        is_enabled: true,
        is_archived: false,
        trigger_id: Some("incident-on-create".to_string()),
        trigger_arguments: Map::new(),
        webhook_secret_key: None,
        webhook_signing_secret: None,
        incoming_email_secret_key: None,
        run_as: WorkflowRunAs::Default,
        graph: WorkflowGraph {
            nodes: vec![
                WorkflowNode {
                    id: "t1".to_string(),
                    component_id: "incident-on-create".to_string(),
                    is_trigger: true,
                    arguments: Map::from_iter([(
                        "select".to_string(),
                        json!({
                            "title": true,
                            "incidentSeverity": { "name": true },
                            "currentIncidentState": { "name": true },
                            "labels": { "name": true }
                        }),
                    )]),
                    title: None,
                },
                WorkflowNode {
                    id: "f1".to_string(),
                    component_id: "incident-find-one".to_string(),
                    is_trigger: false,
                    arguments: Map::from_iter([
                        ("query".to_string(), json!({ "_id": inc_id })),
                        (
                            "select".to_string(),
                            json!({
                                "title": true,
                                "incidentSeverity": { "name": true },
                                "labels": { "name": true }
                            }),
                        ),
                    ]),
                    title: None,
                },
                WorkflowNode {
                    id: "fm1".to_string(),
                    component_id: "incident-find-many".to_string(),
                    is_trigger: false,
                    arguments: Map::from_iter([
                        ("query".to_string(), json!({ "_id": inc_id })),
                        (
                            "select".to_string(),
                            json!({
                                "title": true,
                                "currentIncidentState": { "name": true }
                            }),
                        ),
                    ]),
                    title: None,
                },
            ],
            edges: vec![
                WorkflowEdge {
                    source_node_id: "t1".to_string(),
                    source_port_id: "success".to_string(),
                    target_node_id: "f1".to_string(),
                },
                WorkflowEdge {
                    source_node_id: "f1".to_string(),
                    source_port_id: "success".to_string(),
                    target_node_id: "fm1".to_string(),
                },
            ],
        },
    });

    let log = engine
        .execute(ExecuteWorkflowRequest {
            workflow_id: trig_wf_id,
            workflow_log_id: None,
            data: json!({ "_id": inc_id }),
            is_test_run: false,
            is_dry_run: false,
            call_chain: Vec::new(),
            run_only_component_id: None,
            pinned_step_outputs: Default::default(),
            resume_state: None,
            started_by_user_id: None,
            caller_run_as: None,
            timeout_ms: None,
            fail_on_unresolved_references: false,
        })
        .await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);

    let t1 = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "t1")
        .ok_or("missing t1")?;
    assert_eq!(t1.return_values["model"]["title"], json!("API Down"));
    assert_eq!(
        t1.return_values["model"]["incidentSeverity"]["name"],
        json!("SEV-1")
    );
    assert_eq!(
        t1.return_values["model"]["currentIncidentState"]["name"],
        json!("Investigating")
    );
    assert_eq!(
        t1.return_values["model"]["labels"][0]["name"],
        json!("Production")
    );

    let f1 = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "f1")
        .ok_or("missing f1")?;
    assert_eq!(
        f1.return_values["model"]["incidentSeverity"]["name"],
        json!("SEV-1")
    );
    assert_eq!(
        f1.return_values["model"]["labels"][0]["name"],
        json!("Production")
    );

    let fm1 = log
        .step_trace
        .iter()
        .find(|s| s.node_id == "fm1")
        .ok_or("missing fm1")?;
    assert_eq!(
        fm1.return_values["models"][0]["currentIncidentState"]["name"],
        json!("Investigating")
    );

    // 2. Per-column RBAC on nested relation fields: a CustomRole that can read Incident
    //    but CANNOT read IncidentSeverity must be refused when selecting incidentSeverity.name!
    let restricted = raised(
        &store.run,
        RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some(Uuid::new_v4().to_string()),
            custom_role_name: Some("IncidentOnly".to_string()),
            role_permissions: vec![UserPermission {
                permission: "ReadIncident".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: Some(PermissionScope::All),
                team_id: None,
                team_name: None,
            }],
            ..RunAsGrant::default()
        },
    );
    let rel_select = query(json!({
        "title": true,
        "incidentSeverity": { "name": true }
    }));
    let denied = store
        .store
        .find_many("Incident", &restricted, &Map::new(), Some(&rel_select), 1)
        .await;
    assert!(
        matches!(denied, Err(ou_workflow::WorkflowError::NotAuthorized(_))),
        "expected NotAuthorized when nested relation lacks RBAC permission, got: {denied:?}"
    );

    // 3. IncidentTemplate M2M relations (`labels`) are hydrated when declaring an Incident
    //    via `incident-create-one` with `incidentTemplateId`!
    let tpl_id = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"IncidentTemplate\" (\"_id\", version, \"projectId\", \"templateName\", \
         \"templateDescription\", title, description, slug, \"incidentSeverityId\", \"initialIncidentStateId\") \
         VALUES ($1::uuid, 1, $2::uuid, 'API Outage', 'desc', 'From Template', 'tpl body', $3, $4::uuid, $5::uuid)",
    )
    .bind(&tpl_id)
    .bind(project)
    .bind(format!("tpl-{tpl_id}"))
    .bind(&sev_id)
    .bind(&state_id)
    .execute(pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"IncidentTemplateLabel\" (\"incidentTemplateId\", \"labelId\") \
         VALUES ($1::uuid, $2::uuid)",
    )
    .bind(&tpl_id)
    .bind(&label_id)
    .execute(pool)
    .await?;

    let tpl_wf_id = Uuid::new_v4().to_string();
    wf_store.upsert_workflow(WorkflowDefinition {
        id: tpl_wf_id.clone(),
        project_id: project.to_string(),
        name: "Create From Template".to_string(),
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
                WorkflowNode {
                    id: "m1".to_string(),
                    component_id: "manual".to_string(),
                    is_trigger: true,
                    arguments: Map::new(),
                    title: None,
                },
                WorkflowNode {
                    id: "c1".to_string(),
                    component_id: "incident-create-one".to_string(),
                    is_trigger: false,
                    arguments: Map::from_iter([("incidentTemplateId".to_string(), json!(tpl_id))]),
                    title: None,
                },
            ],
            edges: vec![WorkflowEdge {
                source_node_id: "m1".to_string(),
                source_port_id: "out".to_string(),
                target_node_id: "c1".to_string(),
            }],
        },
    });
    let tpl_log = run_workflow_once(&engine, &tpl_wf_id).await?;
    assert_eq!(
        tpl_log.workflow_status,
        WorkflowStatus::Success,
        "{}",
        tpl_log.logs
    );
    let c1 = tpl_log
        .step_trace
        .iter()
        .find(|s| s.node_id == "c1")
        .ok_or("missing c1")?;
    let created_inc_id = c1.return_values["model"]["_id"]
        .as_str()
        .ok_or("missing created incident id")?;
    let attached_labels: Vec<String> = sqlx::query_scalar(
        "SELECT \"labelId\"::text FROM \"IncidentLabel\" WHERE \"incidentId\" = $1::uuid",
    )
    .bind(created_inc_id)
    .fetch_all(pool)
    .await?;
    assert_eq!(attached_labels, vec![label_id]);

    Ok(())
}

/// Regression for `A5-T6-01` & `A5-T6-03`:
/// `PgBaseModelStore::update_many_merging_custom_fields` must route through `PgService::update_by`
/// so Update RBAC (read-only role, label-scoped role), unpaid-subscription plan gating,
/// `on_before_update` / `on_update_success` hooks, `version` increments, and private-record write
/// refusals are all enforced on live PostgreSQL.
#[tokio::test]
async fn custom_fields_merge_enforces_update_rbac_plan_hooks_version_and_private_writes(
) -> TestResult {
    struct UpdateHookSpy {
        before_calls: Arc<AtomicUsize>,
        after_calls: Arc<AtomicUsize>,
    }

    #[async_trait]
    impl PgHooks for UpdateHookSpy {
        async fn on_before_update(
            &self,
            _table: &'static PgTableDescriptor,
            data: PgRow,
            _props: &InteractionProps,
        ) -> Result<PgRow, DbError> {
            self.before_calls.fetch_add(1, Ordering::SeqCst);
            Ok(data)
        }

        async fn on_update_success(
            &self,
            _table: &'static PgTableDescriptor,
            _id: Uuid,
            _affected: u64,
            _props: &InteractionProps,
        ) -> Result<(), DbError> {
            self.after_calls.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let before_calls = Arc::new(AtomicUsize::new(0));
    let after_calls = Arc::new(AtomicUsize::new(0));
    let mut service_inner = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: concat!("model-store", "-secret").to_string(),
            rbac: RbacEngine::new().with_billing_enabled(true),
            ..PgServiceConfig::default()
        },
    );
    service_inner.register_hooks(
        "Incident",
        Arc::new(UpdateHookSpy {
            before_calls: Arc::clone(&before_calls),
            after_calls: Arc::clone(&after_calls),
        }),
    );
    let service = Arc::new(service_inner);
    let store = PgBaseModelStore::new(pool.clone(), service);

    let project = seed_project(&pool).await?;
    let label_a = seed_label(&pool, &project, "LabelA").await?;
    let label_b = seed_label(&pool, &project, "LabelB").await?;
    let inc_a = seed_incident(&pool, &project, "Incident A", false, false).await?;
    let inc_b = seed_incident(&pool, &project, "Incident B", false, false).await?;
    let priv_inc = seed_incident(&pool, &project, "Private Incident", true, false).await?;

    for (inc_id, label_id) in [(&inc_a, &label_a), (&inc_b, &label_b)] {
        sqlx::query(
            "INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") VALUES ($1::uuid, $2::uuid)",
        )
        .bind(inc_id)
        .bind(label_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            "UPDATE \"Incident\" SET \"customFields\" = $2::jsonb WHERE \"_id\" = $1::uuid",
        )
        .bind(inc_id)
        .bind(json!({ "keep": "original", "replace": "old", "clearMe": "bye" }))
        .execute(&pool)
        .await?;
    }

    let base_run = RunPrincipal {
        project_id: project.clone(),
        workflow_id: Uuid::new_v4().to_string(),
        workflow_name: Some("CF Merge RBAC".to_string()),
        plan: Some(PlanType::Scale),
        is_subscription_unpaid: false,
        ..RunPrincipal::default()
    };

    let written_cf = query(json!({ "replace": "new", "clearMe": null, "added": "yes" }));
    let mut only_cf_data = Map::new();
    only_cf_data.insert(
        "customFields".to_string(),
        Value::Object(written_cf.clone()),
    );

    // 1. Read-only CustomRole (ReadProjectIncident only, NO EditProjectIncident) MUST be refused
    //    on Update RBAC (not Read RBAC)!
    let read_only = raised(
        &base_run,
        RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some(Uuid::new_v4().to_string()),
            custom_role_name: Some("ReadOnly".to_string()),
            role_permissions: vec![UserPermission {
                permission: "ReadProjectIncident".to_string(),
                label_ids: Vec::new(),
                is_block_permission: false,
                scope: Some(PermissionScope::All),
                team_id: None,
                team_name: None,
            }],
            ..RunAsGrant::default()
        },
    );
    let ro_res = store
        .update_many_merging_custom_fields(CustomFieldMergeUpdate {
            table_name: "Incident",
            principal: &read_only,
            query: &query(json!({ "_id": inc_a })),
            data: &only_cf_data,
            written_custom_fields: &written_cf,
            skip: 0,
            limit: 1,
        })
        .await;
    assert!(
        matches!(
            ro_res,
            Err(ou_workflow::WorkflowError::NotAuthorized(ref msg)) if msg.to_ascii_lowercase().contains("update")
        ),
        "read-only CustomRole must be denied on Update RBAC during customFields merge, got: {ro_res:?}"
    );
    let (cf_a, ver_a): (Value, i32) = sqlx::query_as(
        "SELECT \"customFields\", \"version\" FROM \"Incident\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&inc_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cf_a["replace"], json!("old"));
    assert_eq!(ver_a, 1);

    // 2. Label-scoped CustomRole: ReadProjectIncident on all, EditProjectIncident ONLY on LabelB.
    //    Updating across both incidents MUST update ONLY Incident B and leave Incident A untouched!
    let label_scoped = raised(
        &base_run,
        RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some(Uuid::new_v4().to_string()),
            custom_role_name: Some("EditLabelBOnly".to_string()),
            role_permissions: vec![
                UserPermission {
                    permission: "ReadProjectIncident".to_string(),
                    label_ids: Vec::new(),
                    is_block_permission: false,
                    scope: Some(PermissionScope::All),
                    team_id: None,
                    team_name: None,
                },
                UserPermission {
                    permission: "EditProjectIncident".to_string(),
                    label_ids: vec![label_b.clone()],
                    is_block_permission: false,
                    scope: Some(PermissionScope::Labels),
                    team_id: None,
                    team_name: None,
                },
            ],
            ..RunAsGrant::default()
        },
    );
    let scoped_updated = store
        .update_many_merging_custom_fields(CustomFieldMergeUpdate {
            table_name: "Incident",
            principal: &label_scoped,
            query: &query(json!({ "projectId": project })),
            data: &only_cf_data,
            written_custom_fields: &written_cf,
            skip: 0,
            limit: 10,
        })
        .await
        .map_err(|e| format!("step 2 label_scoped failed: {e:?}"))?;
    assert_eq!(
        scoped_updated.len(),
        1,
        "only LabelB incident should update"
    );
    assert_eq!(scoped_updated[0]["_id"], json!(inc_b));

    let (cf_a_after, ver_a_after): (Value, i32) = sqlx::query_as(
        "SELECT \"customFields\", \"version\" FROM \"Incident\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&inc_a)
    .fetch_one(&pool)
    .await?;
    assert_eq!(cf_a_after["replace"], json!("old"));
    assert_eq!(ver_a_after, 1);

    let (cf_b_after, ver_b_after): (Value, i32) = sqlx::query_as(
        "SELECT \"customFields\", \"version\" FROM \"Incident\" WHERE \"_id\" = $1::uuid",
    )
    .bind(&inc_b)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        cf_b_after,
        json!({ "keep": "original", "replace": "new", "clearMe": null, "added": "yes" })
    );
    assert_eq!(
        ver_b_after, 2,
        "version must increment via PgService::update_by"
    );
    assert!(before_calls.load(Ordering::SeqCst) >= 1);
    assert_eq!(after_calls.load(Ordering::SeqCst), 1);

    // 3. Unpaid subscription project MUST be refused on customFields merge!
    let mut unpaid_run = base_run.clone();
    unpaid_run.is_subscription_unpaid = true;
    let unpaid_res = store
        .update_many_merging_custom_fields(CustomFieldMergeUpdate {
            table_name: "Incident",
            principal: &unpaid_run,
            query: &query(json!({ "_id": inc_a })),
            data: &only_cf_data,
            written_custom_fields: &written_cf,
            skip: 0,
            limit: 1,
        })
        .await;
    assert!(
        unpaid_res.is_err(),
        "unpaid project must be refused customFields merge, got: {unpaid_res:?}"
    );

    // 4. Private record write refusals (`A5-T6-03`): setting isPrivate=true on update or
    //    customFields merge MUST be refused with PrivateRecordRefused, and private Incident
    //    itself must never be reachable by customFields merge!
    let mut mark_private = only_cf_data.clone();
    mark_private.insert("isPrivate".to_string(), Value::Bool(true));
    let priv_write = store
        .update_many_merging_custom_fields(CustomFieldMergeUpdate {
            table_name: "Incident",
            principal: &base_run,
            query: &query(json!({ "_id": inc_a })),
            data: &mark_private,
            written_custom_fields: &written_cf,
            skip: 0,
            limit: 1,
        })
        .await;
    assert!(matches!(
        priv_write,
        Err(ou_workflow::WorkflowError::PrivateRecordRefused(_))
    ));
    let priv_target = store
        .update_many_merging_custom_fields(CustomFieldMergeUpdate {
            table_name: "Incident",
            principal: &base_run,
            query: &query(json!({ "_id": priv_inc })),
            data: &only_cf_data,
            written_custom_fields: &written_cf,
            skip: 0,
            limit: 1,
        })
        .await?;
    assert!(priv_target.is_empty());

    Ok(())
}
