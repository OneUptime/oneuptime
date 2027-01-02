//! A run's database steps on Node's tables, as Node's `WorkflowPrincipal`: what the run's
//! caller reads, creates, changes and deletes, and what it never reaches.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_db_pg::props::WorkflowRunAsAudit;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    AuditEmitter, AuditEvent, DbError, HookContext, ModelHooks, OnUpdate, PermissionScope,
    PgHookRegistry, PgService, PgServiceConfig, PlanType, RbacEngine, RecordingAuditEmitter,
    RecordingWorkflowEmitter, SqlxPgExecutor, UpdateBy, UserPermission, UserType,
    WorkflowTriggerEmitter,
};
use ou_testkit::TestPgDatabase;
use ou_workflow::components::{BaseModelStore, CustomFieldMergeUpdate};
use ou_workflow::principal::{RunAsAudit, RunAsGrant, RunAsKind, RunPrincipal, StepWrite};
use ou_workflow::types::{
    ExecuteWorkflowRequest, WorkflowDefinition, WorkflowEdge, WorkflowGraph, WorkflowNode,
    WorkflowRunAs, WorkflowStatus,
};
use ou_workflow::StepLog;
use ou_workflow::{
    InMemoryWorkflowQueue, PgBaseModelStore, PgWorkflowStore, WorkflowEngine, WorkflowError,
    WorkflowQueue, WorkflowStore,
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
    // A later step reads what the run did not name, as the database filled it in.
    let page = store
        .store
        .create_one(
            "StatusPage",
            run,
            query(json!({ "name": "Acme", "projectId": project })),
        )
        .await?;
    assert_eq!(page["isPublicStatusPage"], json!(true));
    assert_eq!(page["pageTitle"], Value::Null);
    assert_eq!(page.get("masterPasswordSalt"), None);
    // What the database refuses, the step is told.
    let refused = store
        .store
        .create_one("Label", run, query(json!({ "projectId": project })))
        .await;
    assert!(refused.is_err());
    Ok(())
}

/// A run adds nothing to a private incident in whatever form a step names it: its id, an id with
/// its type, or the incident itself. It adds to one that is not private in all of them.
#[tokio::test]
async fn a_run_adds_nothing_to_a_private_incident_however_it_names_it() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project, run) = (&store.pool, store.project.as_str(), &store.run);
    let policy = Uuid::new_v4().to_string();
    sqlx::query(
        "INSERT INTO \"OnCallDutyPolicy\" (\"_id\", version, \"projectId\", name, slug) \
         VALUES ($1::uuid, 1, $2::uuid, 'Payments', $3)",
    )
    .bind(&policy)
    .bind(project)
    .bind(format!("payments-{policy}"))
    .execute(pool)
    .await?;
    let on_call_run = json!({
        "onCallDutyPolicyId": policy,
        "userNotificationEventType": "Incident Created",
    });
    let parts = [
        // The hook that gives a run its status is no part of this store.
        (
            "OnCallDutyPolicyExecutionLog",
            "triggeredByIncident",
            on_call_run,
            vec!["status is required"],
        ),
        (
            "IncidentInternalNote",
            "incident",
            json!({ "note": "from a workflow" }),
            vec![],
        ),
    ];
    let of_a_private_one = vec!["is private", "not in this project"];
    let open = seed_incident(pool, project, "open", false, false).await?;
    let secret = seed_incident(pool, project, "secret", true, false).await?;
    for (table, relation, part, lacks) in &parts {
        let id_column = format!("{relation}Id");
        for (incident, refusals) in [(&open, lacks), (&secret, &of_a_private_one)] {
            for (column, named) in [
                (id_column.as_str(), json!(incident)),
                (
                    &id_column,
                    json!({ "_type": "ObjectID", "value": incident }),
                ),
                (relation, json!({ "_id": incident })),
                (
                    relation,
                    json!({ "_id": { "_type": "ObjectID", "value": incident } }),
                ),
            ] {
                let mut data = query(part.clone());
                data.insert("projectId".to_string(), json!(project));
                data.insert(column.to_string(), named.clone());
                let created = store.store.create_one(table, run, data).await;
                let told = created.err().map(|error| error.to_string());
                let is_refused_so = told.as_ref().map_or(refusals.is_empty(), |told| {
                    refusals.iter().any(|refusal| told.contains(refusal))
                });
                assert!(is_refused_so, "{table} {column}: {named}: {told:?}");
            }
        }
        let on_secret: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            "SELECT COUNT(*) FROM \"{table}\" WHERE \"{id_column}\" = $1::uuid"
        )))
        .bind(&secret)
        .fetch_one(pool)
        .await?;
        assert_eq!(on_secret, 0, "{table}");
    }
    Ok(())
}

/// What a step made is kept in the workflow's log: nothing of it that nobody may read.
#[tokio::test]
async fn what_a_step_made_is_told_without_its_secrets() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let owner = raised(
        &store.run,
        RunAsGrant {
            run_as: RunAsKind::ProjectOwner,
            given_by_user_id: Some(Uuid::new_v4().to_string()),
            ..RunAsGrant::default()
        },
    );
    let secret = json!({
        "name": "token", "secretValue": "not-read-again", "projectId": store.project,
    });
    let made = store
        .store
        .create_one("MonitorSecret", &owner, query(secret))
        .await?;
    assert_eq!(made["name"], json!("token"));
    assert!(made["_id"].is_string());
    assert_eq!(made.get("secretValue"), None);
    Ok(())
}

/// A run changes and deletes only what its caller reaches.
#[tokio::test]
async fn a_run_changes_and_deletes_what_it_reaches() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project, run) = (&store.pool, store.project.as_str(), &store.run);
    let open = seed_incident(pool, project, "open", false, false).await?;
    let secret = seed_incident(pool, project, "secret", true, false).await?;
    let renamed = store
        .store
        .update_many(
            "Incident",
            run,
            &Map::new(),
            &query(json!({ "title": "renamed" })),
            0,
            10,
        )
        .await?;
    assert_eq!(renamed, 1);
    for (incident, expected) in [(&open, "renamed"), (&secret, "secret")] {
        let title: String =
            sqlx::query_scalar("SELECT title FROM \"Incident\" WHERE \"_id\" = $1::uuid")
                .bind(incident)
                .fetch_one(pool)
                .await?;
        assert_eq!(title, expected);
    }
    let none = store
        .store
        .update_many(
            "Incident",
            run,
            &query(json!({ "title": "nothing" })),
            &query(json!({ "title": "x" })),
            0,
            1,
        )
        .await?;
    assert_eq!(none, 0);
    // A name that is no column is told while no record matches too.
    for limit in [1, 10] {
        let unknown = store
            .store
            .update_many(
                "Incident",
                run,
                &query(json!({ "title": "nothing" })),
                &query(json!({ "titel": "x" })),
                0,
                limit,
            )
            .await;
        let unknown = unknown.err().ok_or("refused")?;
        assert_eq!(
            unknown.to_string(),
            "Unknown update column 'titel' on Incident."
        );
    }

    seed_label(pool, project, "a").await?;
    seed_label(pool, project, "bb").await?;
    assert_eq!(
        store
            .store
            .delete_many("Label", run, &query(json!({ "name": "a" })), 0, 1)
            .await?,
        1
    );
    assert_eq!(
        store
            .store
            .delete_many("Label", run, &query(json!({ "name": "a" })), 0, 1)
            .await?,
        0
    );
    assert_eq!(
        store
            .store
            .delete_many("Incident", run, &Map::new(), 0, 10)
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
            0,
            1,
        )
        .await;
    assert!(refused.is_err());
    Ok(())
}

/// The address of its ticket, which one step puts on a postmortem's action item, is what a later
/// run finds the item by, as the templates for Jira do: that item alone, and only while it is open.
#[tokio::test]
async fn a_step_finds_an_action_item_by_the_link_another_put_on_it() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project, run) = (&store.pool, store.project.as_str(), &store.run);
    let incident = seed_incident(pool, project, "Checkout is down", false, false).await?;
    let items = "IncidentPostmortemActionItem";
    let ticket = "https://your-company.atlassian.net/browse/OPS-7";
    for (title, status, link) in [
        ("Make room on the disk", "Open", ticket),
        ("Buy a disk", "WontDo", ticket),
        ("Watch the disk", "Open", &format!("{ticket}0")),
        ("Tell the shops", "Open", ""),
    ] {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "IncidentPostmortemActionItem"
                   ("_id", "version", "projectId", "incidentId", "title", "status")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4, $5)"#,
        )
        .bind(&id)
        .bind(project)
        .bind(&incident)
        .bind(title)
        .bind(status)
        .execute(pool)
        .await?;
        if !link.is_empty() {
            let (one, linked) = (json!({ "_id": id }), json!({ "link": link }));
            let written = (store.store)
                .update_many(items, run, &query(one), &query(linked), 0, 1)
                .await?;
            assert_eq!(written, 1, "{title}");
        }
    }
    let (of_the_ticket, done) = (
        json!({ "link": ticket, "status": "Open" }),
        json!({ "status": "Done" }),
    );
    for closed in [1, 0] {
        let written = (store.store)
            .update_many(
                items,
                run,
                &query(of_the_ticket.clone()),
                &query(done.clone()),
                0,
                10,
            )
            .await?;
        assert_eq!(written, closed);
    }
    let stored: Vec<(String, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "title", "status", "link" FROM "IncidentPostmortemActionItem" ORDER BY "title""#,
    )
    .fetch_all(pool)
    .await?;
    let item = |title: &str, status: &str, link: Option<&str>| {
        (
            title.to_string(),
            status.to_string(),
            link.map(str::to_string),
        )
    };
    assert_eq!(
        stored,
        [
            item("Buy a disk", "WontDo", Some(ticket)),
            item("Make room on the disk", "Done", Some(ticket)),
            item("Tell the shops", "Open", None),
            item("Watch the disk", "Open", Some(&format!("{ticket}0"))),
        ]
    );
    Ok(())
}

/// An action item is read with the incident whose postmortem it is from, whichever others the
/// project has: the ticket that a template files for it says that one's number and title.
#[tokio::test]
async fn an_action_item_is_read_with_its_own_incident() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let (pool, project) = (&store.pool, store.project.as_str());
    let mut items = Vec::new();
    for (number, title) in [("INC-12", "Checkout is down"), ("INC-13", "Search is slow")] {
        let incident = seed_incident(pool, project, title, false, false).await?;
        let item = Uuid::new_v4();
        sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Incident" SET "incidentNumberWithPrefix" = '{number}' WHERE "_id" = '{incident}';
               INSERT INTO "IncidentPostmortemActionItem"
                   ("_id", "version", "projectId", "incidentId", "title")
               VALUES ('{item}', 1, '{project}', '{incident}', 'Make room on the disk')"#
        )))
        .execute(pool)
        .await?;
        items.push((item, number, title));
    }
    let asked = query(json!({ "incident": { "title": true, "incidentNumberWithPrefix": true } }));
    for (item, number, title) in items {
        let by_id = query(json!({ "_id": item }));
        let read = (store.store)
            .find_many(
                "IncidentPostmortemActionItem",
                &store.run,
                &by_id,
                Some(&asked),
                1,
            )
            .await?;
        let incident = &read[0]["incident"];
        assert_eq!(incident["incidentNumberWithPrefix"], number, "{read:?}");
        assert_eq!(incident["title"], title, "{read:?}");
    }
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
        .delete_many("MonitorSecret", run, &Map::new(), 0, 1)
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
        .update_many("ApiKey", &owner, &Map::new(), &Map::new(), 0, 1)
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
            permissions: Vec::new(),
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

/// A run with the default permissions writes nothing a code repository's Runner runs: no command,
/// no Runner, not even a clear of one. A workflow given more goes on to a person's checks.
#[tokio::test]
async fn only_a_run_given_more_writes_what_a_repositorys_runner_runs() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let refusal = |verb: &str| {
        WorkflowError::StepRefused(format!("Workflows that run with the default permissions don't change what the project's Runners run, so this step can't {verb} a code repository's setup, build or test commands or its Runner. To let this workflow do it, choose what it runs as in its Settings: Project Owner, or a custom role that has Edit Runbook or Runbook Admin as well as the repository's own permissions."))
    };
    let (default, runner) = (&store.run, Uuid::new_v4().to_string());
    let create = async |more: Value| {
        let mut repository = query(json!({
            "name": "api", "repositoryHostedAt": "GitHub", "organizationName": "acme",
            "repositoryName": "api", "projectId": store.project,
        }));
        repository.extend(query(more));
        let created = store
            .store
            .create_one("CodeRepository", default, repository);
        created.await.map(|repository| repository["name"].clone())
    };
    for sets in [
        json!({ "setupCommand": "./install.sh" }),
        json!({ "buildCommand": "make", "testCommand": "" }),
        json!({ "runnerId": runner }),
        json!({ "runner": { "_id": runner } }),
    ] {
        assert_eq!(create(sets.clone()).await, Err(refusal("create")), "{sets}");
    }
    let none = json!({ "buildCommand": "  ", "testCommand": null, "runnerId": null });
    assert_eq!(create(none).await, Ok(json!("api")));

    let api = query(json!({ "name": "api" }));
    let change = async |run: &RunPrincipal, data: Value| {
        let data = query(data);
        let changed = store
            .store
            .update_many("CodeRepository", run, &api, &data, 0, 1);
        changed.await
    };
    for writes in [
        json!({ "testCommand": "make test" }),
        json!({ "setupCommand": null }),
        json!({ "runner": null }),
        json!({ "runnerId": "" }),
        json!({ "isGlobalRunnerPicked": true }),
    ] {
        let changed = change(default, writes.clone()).await;
        assert_eq!(changed, Err(refusal("change")), "{writes}");
    }
    let description = json!({ "description": "The public API" });
    assert_eq!(change(default, description).await, Ok(1));

    let owner = RunAsGrant {
        run_as: RunAsKind::ProjectOwner,
        given_by_user_id: Some(Uuid::new_v4().to_string()),
        ..RunAsGrant::default()
    };
    let owner = raised(default, owner);
    let build = json!({ "buildCommand": "make" });
    assert_eq!(change(&owner, build).await, Ok(1));
    let test = json!({ "testCommand": "make test" });
    let editor = ["ReadCodeRepository", "EditCodeRepository"].map(UserPermission::allow);
    let editor = custom_role(default, editor);
    let refused = change(&editor, test.clone()).await;
    assert!(
        matches!(&refused, Err(WorkflowError::ColumnRefused { column, .. }) if column == "testCommand"),
        "{refused:?}"
    );
    let author =
        ["ReadCodeRepository", "EditCodeRepository", "EditRunbook"].map(UserPermission::allow);
    assert_eq!(change(&custom_role(default, author), test).await, Ok(1));
    let commands: (Option<String>, Option<String>) = sqlx::query_as(
        "SELECT \"buildCommand\", \"testCommand\" FROM \"CodeRepository\" WHERE name = 'api'",
    )
    .fetch_one(&store.pool)
    .await?;
    let [make, make_test] = ["make", "make test"].map(|command| Some(command.to_string()));
    assert_eq!(commands, (make, make_test));
    Ok(())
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
            permissions: Vec::new(),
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

/// What a run may act as, given by a person or by an API key, and what its steps' caller says of
/// it for the audit log: a key's id wins over a person's, and only a role has a name.
fn grants_and_their_audit() -> Vec<(RunAsGrant, WorkflowRunAsAudit)> {
    let audit = |run_as: &str, role: Option<&str>, user: Option<&str>, key: Option<&str>| {
        let text = |value: &str| value.to_string();
        WorkflowRunAsAudit {
            run_as: run_as.to_string(),
            custom_role_name: role.map(text),
            given_by_user_id: user.map(text),
            given_by_api_key_id: key.map(text),
            given_by_name: user
                .map(|_| text("Jane Doe"))
                .or_else(|| key.map(|_| text("Terraform"))),
        }
    };
    let by_person = |run_as: RunAsKind| RunAsGrant {
        run_as,
        custom_role_id: Some("role-1".to_string()),
        custom_role_name: Some("Team Provisioner".to_string()),
        role_permissions: vec![UserPermission::allow("ProjectAdmin")],
        given_by_user_id: Some("person-1".to_string()),
        given_by_api_key_id: None,
        given_by_name: Some("Jane Doe".to_string()),
    };
    // A key was made by a person, who is on the workflow too.
    let by_key = |run_as: RunAsKind| RunAsGrant {
        given_by_api_key_id: Some("key-1".to_string()),
        given_by_name: Some("Terraform".to_string()),
        ..by_person(run_as)
    };
    vec![
        (RunAsGrant::default(), audit("Default", None, None, None)),
        // Who last chose the default permissions gave none.
        (
            by_person(RunAsKind::Default),
            audit("Default", None, None, None),
        ),
        (
            by_person(RunAsKind::ProjectOwner),
            audit("ProjectOwner", None, Some("person-1"), None),
        ),
        (
            by_key(RunAsKind::ProjectOwner),
            audit("ProjectOwner", None, None, Some("key-1")),
        ),
        (
            by_person(RunAsKind::CustomRole),
            audit(
                "CustomRole",
                Some("Team Provisioner"),
                Some("person-1"),
                None,
            ),
        ),
        (
            by_key(RunAsKind::CustomRole),
            audit("CustomRole", Some("Team Provisioner"), None, Some("key-1")),
        ),
    ]
}

/// A step's caller says what its run acts as and with whose permissions
/// (`WorkflowPrincipal.getPropsWithoutPlan`), and holds the same permissions whoever gave them.
#[test]
fn a_steps_caller_says_what_its_run_acts_as_and_who_gave_it() {
    let run = RunPrincipal {
        project_id: "project-1".to_string(),
        workflow_id: "workflow-1".to_string(),
        workflow_name: Some("Tidy labels".to_string()),
        ..RunPrincipal::default()
    };
    for (grant, audit) in grants_and_their_audit() {
        let props = run.props(&grant);
        assert_eq!(props.workflow_run_as_audit, Some(audit), "{grant:?}");
        // The audit log records it beside the workflow alone.
        assert_eq!(props.workflow_id.as_deref(), Some("workflow-1"));
        let unnamed = RunAsGrant {
            given_by_user_id: None,
            given_by_api_key_id: None,
            given_by_name: None,
            ..grant.clone()
        };
        assert_eq!(
            props.user_tenant_access_permission,
            run.props(&unnamed).user_tenant_access_permission,
            "{grant:?}"
        );
    }
}

/// The audit log's entry of each of a step's writes - a create, a change and a delete - names the
/// workflow that made it, and what the run acted as and with whose permissions.
#[tokio::test]
async fn the_audit_entry_of_a_steps_write_names_its_workflow_and_what_it_ran_as() -> TestResult {
    let Some(base) = start().await? else {
        return Ok(());
    };
    let audit_log = Arc::new(RecordingAuditEmitter::default());
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(base.pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: concat!("model-store", "-secret").to_string(),
            audit_emitter: Some(Arc::clone(&audit_log) as Arc<dyn AuditEmitter>),
            ..PgServiceConfig::default()
        },
    );
    let store = PgBaseModelStore::new(base.pool.clone(), Arc::new(service));

    for (index, (grant, ran_as)) in grants_and_their_audit().into_iter().enumerate() {
        let run = RunPrincipal {
            grant: Some(grant),
            ..base.run.clone()
        };
        let name = format!("Label {index}");
        let label = query(json!({ "name": name, "color": "#000000" }));
        let label = store.create_one("Label", &run, label).await?;
        let named = query(json!({ "name": name }));
        let white = query(json!({ "color": "#ffffff" }));
        let changed = store
            .update_many("Label", &run, &named, &white, 0, 1)
            .await?;
        assert_eq!(changed, 1);
        assert_eq!(store.delete_many("Label", &run, &named, 0, 1).await?, 1);

        let mut entries = audit_entries(&audit_log);
        entries.retain(|entry| label["_id"] == entry.record_id);
        entries.sort_by(|a, b| a.operation.cmp(&b.operation));
        let operations: Vec<&str> = entries.iter().map(|it| it.operation.as_str()).collect();
        assert_eq!(operations, ["create", "delete", "update"]);
        for entry in &entries {
            assert_eq!(entry.actor_type, "Workflow", "{entry:?}");
            assert_eq!(entry.actor_id.as_ref(), Some(&run.workflow_id));
            assert_eq!(entry.workflow_run_as_audit.as_ref(), Some(&ran_as));
        }
    }
    Ok(())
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
                "sourceHandle": "success",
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
            data: json!({}).into(),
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
            record_trigger_chain: Vec::new(),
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
/// populates `plan`, `is_subscription_unpaid`, and the grant on `RunPrincipal` (both when
/// `PgWorkflowStore` has `AuthResolver` attached and when running in the background worker without
/// `AuthResolver`).
#[tokio::test]
async fn workflow_execution_populates_billing_plan_unpaid_flag_and_grant() -> TestResult {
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
            free_paid_log.logs.contains(
                "\"Create One Monitor Group\" was refused because of this project's plan: This feature needs the Scale plan or above."
            ),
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
    ) -> Result<Value, WorkflowError> {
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
        _skip: usize,
        _limit: usize,
    ) -> Result<usize, WorkflowError> {
        Ok(0)
    }

    async fn delete_many(
        &self,
        _table_name: &str,
        _principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _skip: usize,
        _limit: usize,
    ) -> Result<usize, WorkflowError> {
        Ok(0)
    }

    async fn find_many(
        &self,
        _table_name: &str,
        _principal: &RunPrincipal,
        _query: &Map<String, Value>,
        _select: Option<&Map<String, Value>>,
        _limit: usize,
    ) -> Result<Vec<Value>, WorkflowError> {
        Ok(Vec::new())
    }
}

/// Regression test for #16367 (`R2-T7-02`): live `WorkflowEngine::execute` populates `plan`,
/// `is_subscription_unpaid`, and the grant on the `RunPrincipal` passed to BaseModel steps.
#[tokio::test]
async fn workflow_engine_passes_plan_unpaid_and_grant_to_model_store() -> TestResult {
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
                source_port_id: "success".to_string(),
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
        seen.grant.as_ref().map(RunAsGrant::audit),
        Some(RunAsAudit {
            run_as: "ProjectOwner".to_string(),
            custom_role_name: None,
            given_by_user_id: None,
            given_by_api_key_id: None,
            given_by_name: None,
        })
    );

    Ok(())
}

/// Regression for A4-T6-02: BaseModel triggers (`on-create`) and `find-one`/`find-many` must load
/// requested M2O & M2M relations from PostgreSQL through `PgService::find_by` while enforcing
/// per-column RBAC on nested relation fields.
#[tokio::test]
async fn base_model_triggers_and_find_load_relations_with_rbac() -> TestResult {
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
            data: json!({ "_id": inc_id }).into(),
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
            record_trigger_chain: Vec::new(),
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

    Ok(())
}

/// The template that Create One Incident picked is written with the incident itself: the step
/// hands it on, and so does the incident to a workflow that it starts.
#[tokio::test]
async fn the_template_an_incident_is_declared_from_is_written_with_it() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let before = seed_incident(&pool, &project, "Checkout is down", false, false).await?;
    let (state, severity): (Uuid, Uuid) = sqlx::query_as(
        "SELECT \"currentIncidentStateId\", \"incidentSeverityId\" FROM \"Incident\" \
         WHERE \"_id\" = $1::uuid",
    )
    .bind(&before)
    .fetch_one(&pool)
    .await?;
    let observed = observed_store(&pool, "", 0);

    let template = Uuid::new_v4().to_string();
    let incident = query(json!({
        "title": "Checkout is slow",
        "currentIncidentStateId": state,
        "incidentSeverityId": severity,
    }));
    let picked = query(json!({ "createdIncidentTemplateId": template }));
    let created = observed
        .store
        .create_one_with_misc("Incident", &paid_run(&project), incident, picked)
        .await?;
    assert_eq!(created["createdIncidentTemplateId"], json!(template));

    let told = observed.workflows.events();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].trigger, "on-create");
    assert_eq!(told[0].data["createdIncidentTemplateId"], json!(template));

    let stored: (Option<String>, i32) = sqlx::query_as(
        "SELECT \"createdIncidentTemplateId\", version FROM \"Incident\" WHERE \"_id\" = $1::uuid",
    )
    .bind(created["_id"].as_str())
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored, (Some(template), 1));
    Ok(())
}

/// A store, and what its writes set off: how often the table's hooks ran, and what the audit log
/// and other workflows were told.
struct Observed {
    store: PgBaseModelStore,
    hooks: Arc<IncidentHooks>,
    audit: Arc<RecordingAuditEmitter>,
    workflows: Arc<RecordingWorkflowEmitter>,
}

/// The incidents' hooks. Before an update is written, something else writes the incident:
/// `other_write`, as many times as `other_writes` says.
struct IncidentHooks {
    pool: PgPool,
    other_write: &'static str,
    other_writes: AtomicUsize,
    before: AtomicUsize,
    after: AtomicUsize,
}

#[async_trait]
impl ModelHooks for IncidentHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.before.fetch_add(1, Ordering::SeqCst);
        let left = self
            .other_writes
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            });
        if left.is_ok() {
            sqlx::query(self.other_write)
                .execute(&self.pool)
                .await
                .map_err(|error| DbError::BadData(error.to_string()))?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        _on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.after.fetch_add(updated_ids.len(), Ordering::SeqCst);
        Ok(())
    }
}

/// A store on `pool` as OneUptime runs it, where something else writes the incidents
/// `other_writes` times while the steps do.
fn observed_store(pool: &PgPool, other_write: &'static str, other_writes: usize) -> Observed {
    let hooks = Arc::new(IncidentHooks {
        pool: pool.clone(),
        other_write,
        other_writes: AtomicUsize::new(other_writes),
        before: AtomicUsize::new(0),
        after: AtomicUsize::new(0),
    });
    let audit = Arc::new(RecordingAuditEmitter::default());
    let workflows = Arc::new(RecordingWorkflowEmitter::default());
    let mut registry = PgHookRegistry::new();
    assert_eq!(registry.register("Incident", hooks.clone()), Ok(()));
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: concat!("model-store", "-secret").to_string(),
            rbac: RbacEngine::new().with_billing_enabled(true),
            audit_emitter: Some(Arc::clone(&audit) as Arc<dyn AuditEmitter>),
            workflow_emitter: Some(Arc::clone(&workflows) as Arc<dyn WorkflowTriggerEmitter>),
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    Observed {
        store: PgBaseModelStore::new(pool.clone(), Arc::new(service)),
        hooks,
        audit,
        workflows,
    }
}

/// Every entry the audit log was told of, a change with the columns it changed or without them.
fn audit_entries(audit: &RecordingAuditEmitter) -> Vec<AuditEvent> {
    let with_columns = audit.updates().into_iter().map(|update| update.event);
    audit.events().into_iter().chain(with_columns).collect()
}

/// Has an incident hold these custom fields.
async fn seed_custom_fields(pool: &PgPool, incident: &str, custom_fields: Value) -> TestResult {
    sqlx::query("UPDATE \"Incident\" SET \"customFields\" = $2::jsonb WHERE \"_id\" = $1::uuid")
        .bind(incident)
        .bind(custom_fields)
        .execute(pool)
        .await?;
    Ok(())
}

/// An incident's custom fields, and how often it was written.
async fn stored_custom_fields(pool: &PgPool, incident: &str) -> Fallible<(Value, i32)> {
    Ok(sqlx::query_as(
        "SELECT \"customFields\", version FROM \"Incident\" WHERE \"_id\" = $1::uuid",
    )
    .bind(incident)
    .fetch_one(pool)
    .await?)
}

/// Update Many Incidents as the step runs it, up to ten of those `matching`, with this Data. How
/// many it says it updated, and what it says in the run's log.
async fn merge_custom_fields(
    store: &PgBaseModelStore,
    run: &RunPrincipal,
    matching: Value,
    data: Value,
) -> Result<(usize, Vec<String>), WorkflowError> {
    let (matching, data) = (query(matching), query(data));
    let written = query(data["customFields"].clone());
    let mut logs = StepLog::default();
    let updated = store
        .update_many_merging_custom_fields(
            CustomFieldMergeUpdate {
                table_name: "Incident",
                principal: run,
                query: &matching,
                data: &data,
                written_custom_fields: &written,
                skip: 0,
                limit: 10,
            },
            &mut logs,
        )
        .await?;
    Ok((updated, logs.to_vec()))
}

/// A run of a workflow whose custom role may read every incident, and what `edits` allows besides.
fn custom_role(
    run: &RunPrincipal,
    edits: impl IntoIterator<Item = UserPermission>,
) -> RunPrincipal {
    let read = UserPermission {
        permission: "ReadProjectIncident".to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: Some(PermissionScope::All),
        team_id: None,
        team_name: None,
    };
    raised(
        run,
        RunAsGrant {
            run_as: RunAsKind::CustomRole,
            custom_role_id: Some(Uuid::new_v4().to_string()),
            custom_role_name: Some("Notes".to_string()),
            role_permissions: std::iter::once(read).chain(edits).collect(),
            ..RunAsGrant::default()
        },
    )
}

fn paid_run(project: &str) -> RunPrincipal {
    RunPrincipal {
        project_id: project.to_string(),
        workflow_id: Uuid::new_v4().to_string(),
        workflow_name: Some("Count notifications".to_string()),
        plan: Some(PlanType::Scale),
        ..RunPrincipal::default()
    }
}

/// The custom fields a step writes are set over those the incident holds, and that is an update
/// like any other: the table's hooks run, its version goes up, and the audit log and the
/// workflows that watch incidents are told, each custom field that changed by its name.
#[tokio::test]
async fn a_steps_custom_fields_are_written_as_any_other_update_is() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let incident = seed_incident(&pool, &project, "Checkout is down", false, false).await?;
    let held = json!({ "Owner": "ops", "Notification Count": "1", "Ticket": "OPS-1" });
    seed_custom_fields(&pool, &incident, held).await?;
    let observed = observed_store(&pool, "", 0);

    let data = json!({
        "customFields": { "Notification Count": "2", "Ticket": null, "Region": "eu" },
    });
    let matching = json!({ "_id": incident });
    let (updated, logs) =
        merge_custom_fields(&observed.store, &paid_run(&project), matching, data).await?;
    assert_eq!((updated, logs), (1, Vec::new()));
    let merged =
        json!({ "Owner": "ops", "Notification Count": "2", "Ticket": null, "Region": "eu" });
    assert_eq!(
        stored_custom_fields(&pool, &incident).await?,
        (merged.clone(), 2)
    );
    assert_eq!(observed.hooks.before.load(Ordering::SeqCst), 1);
    assert_eq!(observed.hooks.after.load(Ordering::SeqCst), 1);

    let audited = audit_entries(&observed.audit);
    assert_eq!(audited.len(), 1, "{audited:?}");
    assert_eq!(audited[0].operation, "update");
    assert_eq!(audited[0].record_id, incident);
    assert_eq!(
        audited[0].workflow_name.as_deref(),
        Some("Count notifications")
    );

    let told = observed.workflows.events();
    assert_eq!(told.len(), 1, "{told:?}");
    assert_eq!(told[0].trigger, "on-update");
    assert_eq!(told[0].data.get("customFields"), Some(&merged));
    let mut changed = told[0].updated_custom_fields.clone().unwrap_or_default();
    changed.sort();
    assert_eq!(changed, ["Notification Count", "Region", "Ticket"]);
    Ok(())
}

/// A step's custom fields are written with the permission to change the record, not the one to
/// read it: a custom role that only reads incidents writes none, and one that edits those of one
/// label writes only those. A project that has not paid writes none either, and nobody's step
/// reaches a private incident.
#[tokio::test]
async fn a_steps_custom_fields_need_the_permission_to_change_the_record() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let run = paid_run(&project);
    let label = seed_label(&pool, &project, "payments").await?;
    let held = json!({ "Count": "1" });
    let mut incidents = Vec::new();
    for (title, is_private) in [
        ("Labelled", false),
        ("Unlabelled", false),
        ("Private", true),
    ] {
        let incident = seed_incident(&pool, &project, title, is_private, false).await?;
        seed_custom_fields(&pool, &incident, held.clone()).await?;
        incidents.push(incident);
    }
    sqlx::query(
        "INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") VALUES ($1::uuid, $2::uuid)",
    )
    .bind(&incidents[0])
    .bind(&label)
    .execute(&pool)
    .await?;
    let observed = observed_store(&pool, "", 0);
    let (every, data) = (json!({}), json!({ "customFields": { "Count": "2" } }));
    let versions = async |pool: &PgPool| -> Fallible<Vec<i32>> {
        let mut versions = Vec::new();
        for incident in &incidents {
            versions.push(stored_custom_fields(pool, incident).await?.1);
        }
        Ok(versions)
    };

    let reader = custom_role(&run, None);
    let refused = merge_custom_fields(&observed.store, &reader, every.clone(), data.clone()).await;
    assert!(
        matches!(&refused, Err(ou_workflow::WorkflowError::NotAuthorized(words))
            if words.contains("update") && words.contains("Incident")),
        "{refused:?}"
    );
    let unpaid = RunPrincipal {
        is_subscription_unpaid: true,
        ..run.clone()
    };
    let refused = merge_custom_fields(&observed.store, &unpaid, every.clone(), data.clone()).await;
    assert!(refused.is_err(), "{refused:?}");
    assert_eq!(versions(&pool).await?, [1, 1, 1]);

    let editor = custom_role(&run, Some(on_label("EditProjectIncident", &label)));
    let updated =
        merge_custom_fields(&observed.store, &editor, every.clone(), data.clone()).await?;
    assert_eq!(updated, (1, Vec::new()));
    assert_eq!(versions(&pool).await?, [2, 1, 1]);

    let updated = merge_custom_fields(&observed.store, &run, every, data).await?;
    assert_eq!(updated, (2, Vec::new()));
    assert_eq!(versions(&pool).await?, [3, 2, 1]);
    Ok(())
}

/// The permission `permission` on the incidents that carry `label`.
fn on_label(permission: &str, label: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: vec![label.to_string()],
        is_block_permission: false,
        scope: Some(PermissionScope::Labels),
        team_id: None,
        team_name: None,
    }
}

/// The title, the custom fields and the version of each incident that carries `label`, the
/// newest first.
async fn labelled(pool: &PgPool, label: &str) -> Fallible<Vec<(String, Option<Value>, i32)>> {
    Ok(sqlx::query_as(
        "SELECT title, \"customFields\", version FROM \"Incident\" JOIN \"IncidentLabel\" \
         ON \"incidentId\" = \"_id\" WHERE \"labelId\" = $1::uuid ORDER BY \"createdAt\" DESC",
    )
    .bind(label)
    .fetch_all(pool)
    .await?)
}

/// A workflow that runs as a role that reads every incident, and changes and deletes those of one
/// label, acts on that label's: a step picks no record the role may only read, however many newer
/// ones its query matches and however few it takes, and changes none (#17276).
#[tokio::test]
async fn a_step_picks_only_records_its_role_may_change_or_delete() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let ours = seed_label(&pool, &project, "payments").await?;
    let theirs = seed_label(&pool, &project, "search").await?;
    // Four incidents the role only reads are newer than the three it may change.
    let labels = [&ours, &ours, &ours, &theirs, &theirs, &theirs, &theirs];
    for (minute, label) in (0_i32..).zip(labels) {
        let incident = seed_incident(&pool, &project, "Open", false, false).await?;
        sqlx::query(
            "UPDATE \"Incident\" SET \"createdAt\" = now() + $2 * interval '1 minute' \
             WHERE \"_id\" = $1::uuid",
        )
        .bind(&incident)
        .bind(minute)
        .execute(&pool)
        .await?;
        sqlx::query(
            "INSERT INTO \"IncidentLabel\" (\"incidentId\", \"labelId\") \
             VALUES ($1::uuid, $2::uuid)",
        )
        .bind(&incident)
        .bind(label)
        .execute(&pool)
        .await?;
    }
    let role = custom_role(
        &paid_run(&project),
        ["EditProjectIncident", "DeleteProjectIncident"].map(|may| on_label(may, &ours)),
    );
    let store = observed_store(&pool, "", 0).store;
    let (every, open) = (Map::new(), query(json!({ "title": "Open" })));

    // Update One takes the newest the role may change; Update Many those after Skip, up to Limit.
    for (title, matching, (skip, limit), expected) in [
        ("First", &open, (0, 1), ["First", "Open", "Open"]),
        ("Third", &open, (1, 3), ["First", "Open", "Third"]),
        ("Ours", &every, (0, 3), ["Ours", "Ours", "Ours"]),
    ] {
        let data = query(json!({ "title": title }));
        let updated = store
            .update_many("Incident", &role, matching, &data, skip, limit)
            .await?;
        let incidents = labelled(&pool, &ours).await?;
        let titles: Vec<&str> = incidents.iter().map(|(title, ..)| title.as_str()).collect();
        assert_eq!(titles, expected);
        assert_eq!(updated, titles.iter().filter(|now| **now == title).count());
    }

    // So do updates that hold custom fields.
    for (skip, limit, expected) in [(0, 1, 1), (1, 3, 2), (0, 3, 3)] {
        let written = query(json!({ "Count": expected }));
        let data = query(json!({ "customFields": written }));
        let merged = CustomFieldMergeUpdate {
            table_name: "Incident",
            principal: &role,
            query: &every,
            data: &data,
            written_custom_fields: &written,
            skip,
            limit,
        };
        let updated = store
            .update_many_merging_custom_fields(merged, &mut StepLog::default())
            .await?;
        assert_eq!(updated, expected);
    }
    let incidents = labelled(&pool, &ours).await?;
    let held: Vec<_> = incidents.into_iter().map(|(_, fields, _)| fields).collect();
    assert_eq!(held, vec![Some(json!({ "Count": 3 })); 3]);

    // And Delete One and Delete Many.
    for (limit, expected, left) in [(1, 1, 2), (3, 2, 0)] {
        let deleted = store
            .delete_many("Incident", &role, &every, 0, limit)
            .await?;
        assert_eq!(deleted, expected);
        assert_eq!(labelled(&pool, &ours).await?.len(), left);
    }
    // None of the others was written to.
    let untouched = ("Open".to_string(), None, 1);
    assert_eq!(labelled(&pool, &theirs).await?, vec![untouched; 4]);
    Ok(())
}

/// A custom field something else sets while a step merges its own is kept, however often that
/// happens (`writeMerged`): the step merges again over what the incident holds now. After five
/// tries it writes over what it read last, and says so.
#[tokio::test]
async fn a_custom_field_set_while_a_step_merges_its_own_is_kept() -> TestResult {
    const ANOTHER_FIELD: &str =
        "UPDATE \"Incident\" SET version = version + 1, \"customFields\" = \
         \"customFields\" || jsonb_build_object('Other ' || version, 'set')";
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let run = paid_run(&project);
    for (other_writes, kept, says_so) in [(1, 1, false), (4, 4, false), (5, 5, true), (6, 5, true)]
    {
        let incident = seed_incident(&pool, &project, "Checkout is down", false, false).await?;
        seed_custom_fields(&pool, &incident, json!({ "Count": "1" })).await?;
        let observed = observed_store(&pool, ANOTHER_FIELD, other_writes);
        let data = json!({ "customFields": { "Count": "2" } });
        let matching = json!({ "_id": incident });
        let (updated, logs) = merge_custom_fields(&observed.store, &run, matching, data).await?;
        assert_eq!(updated, 1);
        let mut merged = query(json!({ "Count": "2" }));
        merged.extend((1..=kept).map(|other| (format!("Other {other}"), json!("set"))));
        let (stored, _) = stored_custom_fields(&pool, &incident).await?;
        assert_eq!(stored, Value::Object(merged), "{other_writes} other writes");
        let said = format!("Incident {incident} kept changing while this step merged its custom fields, so they were merged into what it held a moment ago.");
        assert_eq!(logs, Vec::from_iter(says_so.then_some(said)));
        sqlx::query("DELETE FROM \"Incident\"")
            .execute(&pool)
            .await?;
    }
    Ok(())
}

/// Two workflows one change starts, each writing a custom field of its own at the same moment:
/// both are kept.
#[tokio::test]
async fn two_steps_that_merge_custom_fields_at_once_lose_neither() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let run = paid_run(&project);
    let incident = seed_incident(&pool, &project, "Checkout is down", false, false).await?;
    let store = observed_store(&pool, "", 0).store;
    for round in 0..15 {
        seed_custom_fields(&pool, &incident, json!({ "Owner": "ops" })).await?;
        let write = |field: &'static str| {
            let data = json!({ "customFields": { field: round } });
            merge_custom_fields(&store, &run, json!({ "_id": incident }), data)
        };
        let (count, stamp) = tokio::join!(write("Count"), write("Stamp"));
        assert_eq!((count?.0, stamp?.0), (1, 1));
        let (stored, _) = stored_custom_fields(&pool, &incident).await?;
        assert_eq!(
            stored,
            json!({ "Owner": "ops", "Count": round, "Stamp": round })
        );
    }
    Ok(())
}

/// An incident that stops matching the step's query while the step merges into it is left alone,
/// as an update in one statement would have left it.
#[tokio::test]
async fn an_incident_that_stops_matching_is_not_merged_into() -> TestResult {
    const RESOLVES: &str = "UPDATE \"Incident\" SET version = version + 1, title = 'Resolved'";
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let incident = seed_incident(&pool, &project, "Open", false, false).await?;
    seed_custom_fields(&pool, &incident, json!({ "Count": "1" })).await?;
    let observed = observed_store(&pool, RESOLVES, 1);
    let updated = merge_custom_fields(
        &observed.store,
        &paid_run(&project),
        json!({ "title": "Open" }),
        json!({ "customFields": { "Count": "2" } }),
    )
    .await?;
    assert_eq!(updated, (0, Vec::new()));
    assert_eq!(
        stored_custom_fields(&pool, &incident).await?,
        (json!({ "Count": "1" }), 2)
    );
    Ok(())
}

/// A step may make an incident private, as a Project Admin may, and says it updated it, though
/// the workflow no longer reads it: with custom fields in its Data and without.
#[tokio::test]
async fn a_step_that_makes_an_incident_private_counts_it() -> TestResult {
    let Some((_database, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let project = seed_project(&pool).await?;
    let run = paid_run(&project);
    let store = observed_store(&pool, "", 0).store;
    let first = seed_incident(&pool, &project, "First", false, false).await?;
    let second = seed_incident(&pool, &project, "Second", false, false).await?;
    let data = query(json!({ "isPrivate": true }));
    let matching = query(json!({ "_id": first }));
    let updated = store
        .update_many("Incident", &run, &matching, &data, 0, 1)
        .await?;
    assert_eq!(updated, 1);
    let data = json!({ "isPrivate": true, "customFields": { "Count": "1" } });
    let updated = merge_custom_fields(&store, &run, json!({ "_id": second }), data).await?;
    assert_eq!(updated, (1, Vec::new()));
    let private: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM \"Incident\" WHERE \"isPrivate\"")
        .fetch_one(&pool)
        .await?;
    assert_eq!(private, 2);
    Ok(())
}
