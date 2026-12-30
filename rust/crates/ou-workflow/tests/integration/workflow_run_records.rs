//! A workflow whose trigger acts on a record is run by hand with the record a person names - by
//! its number (`INC-8`, `#8`, `8`) or its ID - as Node's `resolveRunRecordValues` reads it, and
//! Run Workflow lists the records a search finds, as Node's `RunRecordSearch` reads them
//! (#14675): in the workflow's project, with the person's own permissions, never a private
//! incident, and refused with what to do when it names none. On Create or Update runs with
//! What Happened, read as the trigger reads it. A refused run writes and queues nothing.

use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt as _;
use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PgService, PgServiceConfig, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_jobs::PgJobQueue;
use ou_security::ClusterKeyAuthorization;
use ou_testkit::TestPgDatabase;
use ou_workflow::{
    build_router, BaseModelStore, PgBaseModelStore, PgWorkflowQueue, PgWorkflowStore,
    WorkflowEngine, WorkflowQueue, WorkflowState, WorkflowStore,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;
type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const SECRET: &str = concat!("workflow-run-records", "-encryption");

struct Server {
    _database: TestPgDatabase,
    pool: PgPool,
    app: Router,
    project: String,
    resolver: Arc<InMemoryAuthResolver>,
    state_id: String,
    severity: String,
}

impl Server {
    async fn start() -> Fallible<Option<Self>> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: SECRET.to_string(),
                ..PgServiceConfig::default()
            },
        ));
        let project = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $2)"#,
        )
        .bind(&project)
        .bind(format!("acme-{}", &project[..8]))
        .execute(&pool)
        .await?;
        let state_id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "IncidentState" (_id, version, "projectId", name, slug, color, "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1::uuid, 1, $2::uuid, 'Identified', $1, '#000000', 1, true, false, false)"#,
        )
        .bind(&state_id)
        .bind(&project)
        .execute(&pool)
        .await?;
        let severity = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" (_id, version, "projectId", name, slug, color, "order")
               VALUES ($1::uuid, 1, $2::uuid, 'Sev 1', $1, '#000000', 1)"#,
        )
        .bind(&severity)
        .bind(&project)
        .execute(&pool)
        .await?;
        let resolver = Arc::new(InMemoryAuthResolver::new("workflow-run-records-signing"));
        resolver.add_project(ProjectAuthState {
            project_id: project.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        let auth: Arc<dyn AuthResolver> = Arc::clone(&resolver) as Arc<dyn AuthResolver>;
        let store: Arc<dyn WorkflowStore> = Arc::new(
            PgWorkflowStore::new(pool.clone(), Arc::clone(&service), SECRET, None)
                .with_auth_resolver(Arc::clone(&auth)),
        );
        let queue: Arc<dyn WorkflowQueue> =
            Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool.clone())));
        let model_store: Arc<dyn BaseModelStore> =
            Arc::new(PgBaseModelStore::new(pool.clone(), Arc::clone(&service)));
        let mut engine = WorkflowEngine::in_memory(Arc::clone(&store), Arc::clone(&queue));
        engine.model_store = Arc::clone(&model_store);
        let state = WorkflowState {
            cluster_key: ClusterKeyAuthorization::in_memory(Some("cluster-key"), "unused"),
            server_products: None,
            store,
            queue,
            model_store,
            engine: Arc::new(engine),
            schedule_reconciler: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
            huntress_deliveries: Arc::new(ou_cache::LocalCacheBackend::new(16)),
            member_tokens: parking_lot::Mutex::new(std::collections::BTreeMap::new()),
            auth_resolver: None,
        }
        .with_auth_resolver(auth);
        Ok(Some(Self {
            _database: database,
            pool,
            app: build_router(Arc::new(state)),
            project,
            resolver,
            state_id,
            severity,
        }))
    }

    /// A person of the project holding `rows`, signed in: their session cookie.
    fn signed_in(&self, rows: Vec<UserPermission>) -> Fallible<String> {
        let user = Uuid::new_v4().to_string();
        self.resolver.set_user_global_permissions(
            &user,
            UserGlobalAccessPermission {
                project_ids: vec![self.project.clone()],
                global_permissions: vec!["User".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            &user,
            &self.project,
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let token = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user,
            session_id: Some(Uuid::new_v4().to_string()),
            is_master_admin: false,
            exp: Some((Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;
        Ok(format!("user-token={token}"))
    }

    /// An incident of the project numbered `number`, with `prefix`.
    async fn incident(&self, number: i64, prefix: &str, is_private: bool) -> Fallible<String> {
        self.incident_in(
            &self.project,
            number,
            prefix,
            "Database is down",
            is_private,
            0,
        )
        .await
    }

    /// An incident of `project` numbered `number` with `prefix`, titled `title`, created
    /// `minutes_ago`.
    async fn incident_in(
        &self,
        project: &str,
        number: i64,
        prefix: &str,
        title: &str,
        is_private: bool,
        minutes_ago: i32,
    ) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Incident" (_id, version, "projectId", title, slug,
                   "currentIncidentStateId", "incidentSeverityId", "incidentNumber",
                   "incidentNumberWithPrefix", "isPrivate", "createdByActorType", "createdAt")
               VALUES ($1::uuid, 1, $2::uuid, $8, $1, $3::uuid, $4::uuid, $5, $6,
                   $7, 'System', now() - make_interval(mins => $9))"#,
        )
        .bind(&id)
        .bind(project)
        .bind(&self.state_id)
        .bind(&self.severity)
        .bind(number)
        .bind(format!("{prefix}{number}"))
        .bind(is_private)
        .bind(title)
        .bind(minutes_ago)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Another project, of nobody signed in here.
    async fn other_project(&self) -> Fallible<String> {
        let project = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Other', $2)"#,
        )
        .bind(&project)
        .bind(format!("other-{}", &project[..8]))
        .execute(&self.pool)
        .await?;
        Ok(project)
    }

    /// A label of the project.
    async fn label(&self, name: &str) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "Label" (_id, version, "projectId", name, slug, color)
               VALUES ($1::uuid, 1, $2::uuid, $3, $4, '#000000')"#,
        )
        .bind(&id)
        .bind(&self.project)
        .bind(name)
        .bind(format!("{}-{}", name.to_lowercase(), &id[..8]))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A workflow whose trigger is `trigger_id`.
    async fn workflow(&self, trigger_id: &str) -> Fallible<String> {
        let id = Uuid::new_v4().to_string();
        let graph = json!({
            "nodes": [{
                "id": "n-trigger",
                "data": {
                    "id": "n-trigger",
                    "metadataId": trigger_id,
                    "componentType": "Trigger",
                    "nodeType": "Node",
                    "arguments": {}
                }
            }],
            "edges": []
        });
        sqlx::query(
            r#"INSERT INTO "Workflow" (_id, version, "projectId", name, slug, "isEnabled", "isArchived", "triggerId", "triggerArguments", graph, "runAs")
               VALUES ($1::uuid, 1, $2::uuid, 'On an incident', $1, true, false, $3, '{}'::jsonb, $4, 'Default')"#,
        )
        .bind(&id)
        .bind(&self.project)
        .bind(trigger_id)
        .bind(graph)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A workflow whose trigger is `trigger_id`, with `label` on it.
    async fn labelled_workflow(&self, trigger_id: &str, label: &str) -> Fallible<String> {
        let id = self.workflow(trigger_id).await?;
        sqlx::query(
            r#"INSERT INTO "WorkflowLabel" ("workflowId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
        )
        .bind(&id)
        .bind(label)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// What Run Workflow's record list answers `search` with, for whoever `cookie` signs in.
    async fn search(
        &self,
        workflow: &str,
        cookie: &str,
        search: Value,
    ) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/workflow/run-records/{workflow}"))
            .header("content-type", "application/json")
            .header("tenantid", self.project.as_str())
            .header("cookie", cookie)
            .body(Body::from(json!({ "search": search }).to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// Run by hand with `data`, by whoever `cookie` signs in: the answer's status and message.
    async fn run(
        &self,
        workflow: &str,
        cookie: &str,
        data: Value,
    ) -> Fallible<(StatusCode, Value)> {
        let request = Request::builder()
            .method("POST")
            .uri(format!("/workflow/manual/run/{workflow}"))
            .header("content-type", "application/json")
            .header("tenantid", self.project.as_str())
            .header("cookie", cookie)
            .body(Body::from(json!({ "data": data }).to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body: Value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, body["message"].clone()))
    }

    /// The values each run of `workflow` was queued with, the newest first: what its run
    /// keeps, encrypted, to be run again with.
    async fn runs_of(&self, workflow: &str) -> Fallible<Vec<Value>> {
        let kept: Vec<Option<String>> = sqlx::query_scalar(
            r#"SELECT "triggerValues" FROM "WorkflowLog" WHERE "workflowId" = $1::uuid
               ORDER BY "createdAt" DESC, "_id""#,
        )
        .bind(workflow)
        .fetch_all(&self.pool)
        .await?;
        let mut runs = Vec::new();
        for cipher in kept {
            runs.push(match cipher {
                Some(cipher) => serde_json::from_str(
                    &ou_crypto::decrypt_strict(&cipher, SECRET)
                        .ok_or("not encrypted with this secret")?,
                )?,
                None => Value::Null,
            });
        }
        Ok(runs)
    }
}

#[tokio::test]
async fn a_record_named_by_its_number_is_run_with_its_id() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let incident = server.incident(8, "INC-", false).await?;
    let private = server.incident(9, "INC-", true).await?;
    // Another project's INC-8, the newer one: never found from this project.
    let elsewhere = server.other_project().await?;
    server
        .incident_in(&elsewhere, 8, "INC-", "Database is down", false, -5)
        .await?;
    let workflow = server.workflow("incident-on-create").await?;
    let runner = server.signed_in(vec![
        UserPermission::allow("WorkflowMember"),
        UserPermission::allow("ReadProjectIncident"),
    ])?;

    for named in ["INC-8", "inc - 8", "#8", "8", "ＩＮＣ－８"] {
        let (status, message) = server
            .run(&workflow, &runner, json!({ "_id": named, "note": "kept" }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{named}: {message}");
        let runs = server.runs_of(&workflow).await?;
        assert_eq!(
            runs.first(),
            Some(&json!({ "_id": incident, "note": "kept" })),
            "{named}"
        );
    }
    // An ID goes on as it came, whatever it names.
    let any_id = Uuid::new_v4().to_string();
    let (status, _) = server
        .run(&workflow, &runner, json!({ "_id": any_id }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        server.runs_of(&workflow).await?.first(),
        Some(&json!({ "_id": any_id }))
    );
    let runs_before = server.runs_of(&workflow).await?.len();

    // Another prefix, a private incident, a number nobody has and part of a title are refused,
    // and nothing runs.
    for (named, refusal) in [
        ("ALT-8", "No incident in this project has the number ALT-8."),
        ("INC-9", "No incident in this project has the number INC-9."),
        ("#404", "No incident in this project has the number #404."),
        (
            "Database is down",
            "Pick the incident to run with from the list, or type its number or ID.",
        ),
    ] {
        let (status, message) = server
            .run(&workflow, &runner, json!({ "_id": named }))
            .await?;
        assert_eq!(
            (status, message),
            (StatusCode::BAD_REQUEST, json!(refusal)),
            "{named}"
        );
    }
    assert_eq!(server.runs_of(&workflow).await?.len(), runs_before);
    assert!(!private.is_empty());

    // Someone who may run the workflow but not read incidents cannot look one up.
    let blind = server.signed_in(vec![UserPermission::allow("WorkflowMember")])?;
    let (status, message) = server
        .run(&workflow, &blind, json!({ "_id": "INC-8" }))
        .await?;
    assert_eq!(
        (status, message),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("You don't have permission to read incidents, so you can't look one up here.")
        )
    );
    assert_eq!(server.runs_of(&workflow).await?.len(), runs_before);
    Ok(())
}

#[tokio::test]
async fn on_create_or_update_runs_with_what_happened_read_as_its_trigger_reads_it() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let incident = server.incident(3, "INC-", false).await?;
    let workflow = server.workflow("incident-on-create-or-update").await?;
    let runner = server.signed_in(vec![UserPermission::allow("ProjectAdmin")])?;

    let (status, message) = server
        .run(
            &workflow,
            &runner,
            json!({ "_id": "INC-3", "what-happened": " Updated " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{message}");
    assert_eq!(
        server.runs_of(&workflow).await?.first(),
        Some(&json!({ "_id": incident, "what-happened": "updated" }))
    );
    let (status, message) = server
        .run(&workflow, &runner, json!({ "what-happened": "deleted" }))
        .await?;
    assert_eq!(
        (status, message),
        (
            StatusCode::BAD_REQUEST,
            json!("What Happened must be \"created\" or \"updated\", not \"deleted\".")
        )
    );
    assert_eq!(server.runs_of(&workflow).await?.len(), 1);
    // Said nothing: created.
    let (status, _) = server
        .run(&workflow, &runner, json!({ "what-happened": "" }))
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        server.runs_of(&workflow).await?.first(),
        Some(&json!({ "what-happened": "created" }))
    );
    Ok(())
}

/// The ids of the records a list answers, and how each was found.
fn listed(body: &Value) -> Vec<(String, String)> {
    body["records"]
        .as_array()
        .map(|records| {
            records
                .iter()
                .map(|record| {
                    (
                        record["id"].as_str().unwrap_or_default().to_string(),
                        record["matchedBy"].as_str().unwrap_or_default().to_string(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_record_list_finds_what_the_person_may_read_by_number_name_or_id() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    let down = server
        .incident_in(&server.project, 8, "INC-", "Database is down", false, 30)
        .await?;
    let slow = server
        .incident_in(&server.project, 9, "INC-", "Database is slow", true, 20)
        .await?;
    let checkout = server
        .incident_in(
            &server.project,
            10,
            "INC-",
            "Checkout API 500 errors",
            false,
            10,
        )
        .await?;
    let elsewhere = server.other_project().await?;
    let other = server
        .incident_in(&elsewhere, 8, "INC-", "Database is down", false, 0)
        .await?;
    let workflow = server.workflow("incident-on-create").await?;
    let runner = server.signed_in(vec![
        UserPermission::allow("WorkflowMember"),
        UserPermission::allow("ReadProjectIncident"),
    ])?;

    // Nothing typed: the newest records, never a private one nor another project's.
    let (status, body) = server.search(&workflow, &runner, json!("")).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        listed(&body),
        vec![
            (checkout.clone(), "Recent".to_string()),
            (down.clone(), "Recent".to_string())
        ]
    );
    // Each record as the panel reads it: its number, its name and when it was created.
    let first = &body["records"][0];
    assert_eq!(first["number"], json!("INC-10"));
    assert_eq!(first["name"], json!("Checkout API 500 errors"));
    let created = first["createdAt"].as_str().unwrap_or_default();
    assert!(
        created.len() == 24 && created.ends_with('Z'),
        "an ISO date: {created}"
    );

    // A number: the record with it first, then those whose name holds it.
    for (search, expected) in [
        ("INC-8", vec![(down.clone(), "Number")]),
        ("8", vec![(down.clone(), "Number")]),
        ("500", vec![(checkout.clone(), "Name")]),
        ("database DOWN", vec![(down.clone(), "Name")]),
        ("down database", vec![(down.clone(), "Name")]),
        ("database", vec![(down.clone(), "Name")]),
        // A % is that character, not "anything".
        ("%", vec![]),
        ("ALT-8", vec![]),
        ("INC-9", vec![]),
    ] {
        let (status, body) = server.search(&workflow, &runner, json!(search)).await?;
        assert_eq!(status, StatusCode::OK, "{search}: {body}");
        let expected: Vec<(String, String)> = expected
            .into_iter()
            .map(|(id, by)| (id, by.to_string()))
            .collect();
        assert_eq!(listed(&body), expected, "{search}");
    }
    // An ID, in any case; a private incident's and another project's are not found.
    let (_, body) = server
        .search(&workflow, &runner, json!(down.to_uppercase()))
        .await?;
    assert_eq!(listed(&body), vec![(down.clone(), "Id".to_string())]);
    for hidden in [&slow, &other] {
        let (status, body) = server.search(&workflow, &runner, json!(hidden)).await?;
        assert_eq!(
            (status, listed(&body)),
            (StatusCode::OK, vec![]),
            "{hidden}"
        );
    }

    // Someone who may run the workflow but not read incidents is told so.
    let blind = server.signed_in(vec![UserPermission::allow("WorkflowMember")])?;
    let (status, body) = server.search(&workflow, &blind, json!("INC-8")).await?;
    assert_eq!(
        (status, body["message"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("You don't have permission to read incidents, so you can't look one up here.")
        )
    );
    // A trigger that runs on no record has nothing to look up.
    let manual = server.workflow("manual").await?;
    let (status, body) = server.search(&manual, &runner, json!("")).await?;
    assert_eq!(
        (status, body["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!(
                "This workflow's trigger doesn't run on a record, so there is nothing to look up."
            )
        )
    );
    Ok(())
}

#[tokio::test]
async fn the_record_list_is_for_people_who_may_run_the_workflow() -> TestResult {
    let Some(server) = Server::start().await? else {
        return Ok(());
    };
    server.incident(8, "INC-", false).await?;
    let staging = server.label("Staging").await?;
    let production = server.label("Production").await?;
    let on_production = server
        .labelled_workflow("incident-on-create", &production)
        .await?;
    // A Workflow Member whose grant reaches only Staging, who may read every incident.
    let staging_member = server.signed_in(vec![
        UserPermission::allow("WorkflowMember").with_labels([staging.as_str()]),
        UserPermission::allow("ReadProjectIncident"),
    ])?;
    let (status, body) = server
        .search(&on_production, &staging_member, json!(""))
        .await?;
    assert_eq!(
        (status, body["message"].clone()),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            json!("You do not have permission to run this workflow.")
        )
    );
    let (status, message) = server
        .run(&on_production, &staging_member, json!({ "_id": "INC-8" }))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{message}");
    assert!(server.runs_of(&on_production).await?.is_empty());

    // One whose grant reaches Production lists and runs it.
    let production_member = server.signed_in(vec![
        UserPermission::allow("WorkflowMember").with_labels([production.as_str()]),
        UserPermission::allow("ReadProjectIncident"),
    ])?;
    let (status, body) = server
        .search(&on_production, &production_member, json!("INC-8"))
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed(&body).len(), 1);
    let (status, message) = server
        .run(
            &on_production,
            &production_member,
            json!({ "_id": "INC-8" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{message}");
    assert_eq!(server.runs_of(&on_production).await?.len(), 1);
    Ok(())
}
