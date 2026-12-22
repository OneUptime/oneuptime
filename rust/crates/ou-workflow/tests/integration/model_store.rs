//! A run's database steps on Node's tables, as Node's `WorkflowPrincipal`: what the run's
//! caller reads, creates, changes and deletes, and what it never reaches.

use std::collections::BTreeSet;
use std::sync::Arc;

use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PermissionScope, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission, UserType,
};
use ou_testkit::TestPgDatabase;
use ou_workflow::components::BaseModelStore;
use ou_workflow::principal::{RunAsGrant, RunAsKind, RunPrincipal, StepWrite};
use ou_workflow::types::WorkflowRunAs;
use ou_workflow::PgBaseModelStore;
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
    let labels = store.store.find_many("Label", run, &Map::new(), 10).await?;
    assert_eq!(names(&labels, "name"), ["a", "bb"].map(String::from).into());
    assert!(labels.iter().all(|label| label.get("color").is_some()));
    let one = store
        .store
        .find_many("Label", run, &query(json!({ "name": "a" })), 10)
        .await?;
    assert_eq!(names(&one, "name"), ["a"].map(String::from).into());
    assert!(store
        .store
        .find_many("Label", run, &Map::new(), 0)
        .await?
        .is_empty());

    let open = seed_incident(pool, project, "open", false, false).await?;
    let secret = seed_incident(pool, project, "secret", true, false).await?;
    let gone = seed_incident(pool, project, "gone", false, true).await?;
    let incidents = store
        .store
        .find_many("Incident", run, &Map::new(), 10)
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
        .find_many("IncidentInternalNote", run, &Map::new(), 10)
        .await?;
    assert_eq!(
        names(&notes, "note"),
        ["on the open one"].map(String::from).into()
    );

    // Read a page at a time: the newest note is out of reach, the next one is read.
    seed_note(pool, project, &secret, "newest, secret").await?;
    let first = store
        .store
        .find_many("IncidentInternalNote", run, &Map::new(), 1)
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
        .find_many("Label", &unchecked, &Map::new(), 1)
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
        .find_many("IncidentInternalNote", &store.run, &Map::new(), 1)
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
