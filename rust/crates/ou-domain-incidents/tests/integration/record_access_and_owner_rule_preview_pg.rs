//! `GET /<record>/record-access/:recordId` and `POST /<event>/owner-rule-preview` (#14411,
//! Node's `RecordAccessRoute` and `OwnerRulePreviewRoute`), on a real PostgreSQL, through the
//! router, as the Dashboard asks them - and held to what the server then does: every write the
//! record access answer allows is made and every one it refuses is not (Node's
//! `RecordAccessPostgres` suite), and the owners a preview names are the ones the create adds.
//!
//! The project: a reader on Team A and Team B; Team A and Team B themselves; the labels
//! Payments and Search; and incidents labelled Payments, labelled Search, owned by the reader,
//! owned by Team A, and a private one owned by Team B - each with an incident commander.

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{
    authenticate_request, AuthRequestInput, InMemoryAuthResolver, ProjectAuthState,
    UserSessionClaims,
};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    CreateBy, DeleteBy, InteractionProps, PermissionScope, PgHookRegistry, PgService,
    PgServiceConfig, SqlxPgExecutor, UpdateBy, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_incidents::build_router;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_domain_incidents::pg::{PgIncidentsStore, PgOnCallStore};
use ou_domain_incidents::state::{
    IncidentsDomainState, IncidentsSharedParts, ReferenceAiDraftProvider,
    ReferenceTranscriptProvider, SystemClock, UndeliveredNotificationDispatcher,
};
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_wire::HEADER_TENANT_ID;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

mod work_on_calls;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "record-access-test-secret";

/// An incident of the project, and the row of its commander.
#[derive(Debug, Clone, Copy)]
struct Fixture {
    id: Uuid,
    commander_row: Uuid,
}

/// Which incident a fixture is: its labels, its owners, whether it is private.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Payments,
    Search,
    Owned,
    TeamOwned,
    Private,
}

struct World {
    pool: PgPool,
    service: Arc<PgService>,
    resolver: Arc<InMemoryAuthResolver>,
    router: Router,
    token: String,
    project: Uuid,
    reader: Uuid,
    holder: Uuid,
    next_holder: Uuid,
    team_a: Uuid,
    team_b: Uuid,
    payments: Uuid,
    search: Uuid,
    commander_role: Uuid,
    responder_role: Uuid,
    state_id: Uuid,
    severity: Uuid,
}

async fn ensure_ou_jobs_table(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"CREATE TABLE IF NOT EXISTS "ou_jobs" (
               "id" BIGSERIAL PRIMARY KEY NOT NULL,
               "queue" VARCHAR(100) NOT NULL,
               "payload" JSONB NOT NULL,
               "status" VARCHAR(32) NOT NULL DEFAULT 'queued',
               "priority" INT4 NOT NULL DEFAULT 0,
               "attempts" INT4 NOT NULL DEFAULT 0,
               "max_attempts" INT4 NOT NULL DEFAULT 5,
               "idempotency_key" VARCHAR(200) NULL,
               "available_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "locked_by" VARCHAR(128) NULL,
               "lease_expires_at" TIMESTAMPTZ NULL,
               "last_error" TEXT NULL,
               "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW(),
               "updated_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
           )"#,
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// The app's database service, with the base and incident hooks every write runs.
fn hooked_service(pool: &PgPool) -> TestResult<PgService> {
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_encryption_secret(SECRET),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn exec(pool: &PgPool, sql: &str, ids: &[Uuid]) -> TestResult {
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
    for id in ids {
        query = query.bind(*id);
    }
    query.execute(pool).await?;
    Ok(())
}

async fn world() -> TestResult<Option<(ou_testkit::TestPgDatabase, World)>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    ensure_ou_jobs_table(&pool).await?;
    let [project, reader, holder, next_holder, team_a, team_b, payments, search, commander_role, responder_role, state_id, severity] =
        [(); 12].map(|()| Uuid::new_v4());
    exec(
        &pool,
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Record access', $1::text, NOW(), NOW())"#,
        &[project],
    )
    .await?;
    for user in [reader, holder, next_holder] {
        exec(
            &pool,
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $1::text || '@example.com', 'Person', $1::text, NOW(), NOW())"#,
            &[user],
        )
        .await?;
    }
    for (team, name) in [(team_a, "Team A"), (team_b, "Team B")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, NOW(), NOW())"#,
        )
        .bind(team)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    for (team, user) in [
        (team_a, reader),
        (team_b, reader),
        (team_a, holder),
        (team_a, next_holder),
    ] {
        exec(
            &pool,
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, TRUE, NOW(), NOW())"#,
            &[project, team, user],
        )
        .await?;
    }
    for (label, name) in [(payments, "Payments"), (search, "Search")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, '#000000', NOW(), NOW())"#,
        )
        .bind(label)
        .bind(project)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    for (role, name, primary) in [
        (commander_role, "Incident Commander", true),
        (responder_role, "Responder", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentRole" ("_id", "projectId", "name", "slug", "color",
                   "isPrimaryRole", "canAssignMultipleUsers", "version", "createdAt", "updatedAt")
               VALUES ($1, $2, $3, $1::text, '#000000', $4, $5, 1, NOW(), NOW())"#,
        )
        .bind(role)
        .bind(project)
        .bind(name)
        .bind(primary)
        .bind(!primary)
        .execute(&pool)
        .await?;
    }
    exec(
        &pool,
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Identified', $1::text, '#000000', 1, TRUE, FALSE, FALSE, NOW(), NOW())"#,
        &[state_id, project],
    )
    .await?;
    exec(
        &pool,
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Sev 1', $1::text, '#000000', 1, NOW(), NOW())"#,
        &[severity, project],
    )
    .await?;

    let service = Arc::new(hooked_service(&pool)?);
    let resolver = Arc::new(InMemoryAuthResolver::new(SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver.set_user_global_permissions(
        reader.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        },
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: reader.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    let state = IncidentsDomainState::new(
        resolver.clone(),
        Arc::new(PgIncidentsStore::new(pool.clone())),
        Arc::new(PgOnCallStore::new(pool.clone(), SECRET, None)),
        Arc::new(ReferenceAiDraftProvider),
        Arc::new(ReferenceTranscriptProvider::default()),
        Arc::new(UndeliveredNotificationDispatcher),
        SECRET,
        Arc::new(SystemClock),
        IncidentsSharedParts::in_process(),
    );
    state.set_record_service(Arc::clone(&service));
    let router = build_router(state);
    Ok(Some((
        database,
        World {
            pool,
            service,
            resolver,
            router,
            token,
            project,
            reader,
            holder,
            next_holder,
            team_a,
            team_b,
            payments,
            search,
            commander_role,
            responder_role,
            state_id,
            severity,
        },
    )))
}

/// A grant of `permission` from `team`.
fn grant(permission: &str, team: Uuid, name: &str) -> UserPermission {
    UserPermission::allow(permission).with_team(team.to_string(), Some(name))
}

impl World {
    /// Gives the reader these rows in the project, as their teams' permissions give them.
    fn set_permissions(&self, rows: Vec<UserPermission>) {
        self.resolver.set_user_tenant_permissions(
            self.reader.to_string(),
            self.project.to_string(),
            UserTenantAccessPermission {
                permissions: rows,
                is_sso_sign_in_awaited: false,
            },
            vec![self.team_a.to_string(), self.team_b.to_string()],
        );
    }

    fn headers(&self) -> HeaderMap {
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&format!("Bearer {}", self.token)) {
            headers.insert("authorization", value);
        }
        if let Ok(value) = HeaderValue::from_str(&self.project.to_string()) {
            headers.insert(HEADER_TENANT_ID, value);
        }
        headers
    }

    /// The reader, as the routes see them.
    async fn props(&self) -> TestResult<InteractionProps> {
        let input = AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: self.headers(),
            body: None,
        };
        Ok(authenticate_request(self.resolver.as_ref(), &input).await?)
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        headers: &HeaderMap,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, HeaderMap, Value)> {
        let mut request = Request::builder().method(method).uri(path);
        for (name, value) in headers {
            request = request.header(name, value);
        }
        let request = match body {
            Some(body) => request
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
            None => request.body(Body::empty())?,
        };
        let response = self.router.clone().oneshot(request).await?;
        let status = response.status();
        let headers = response.headers().clone();
        let bytes = response.into_body().collect().await?.to_bytes();
        let body = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((status, headers, body))
    }

    /// The answer for `kind`'s record `id`, as the Dashboard asks it.
    async fn answer(&self, api_path: &str, id: &str) -> TestResult<Value> {
        let (status, _, body) = self
            .send(
                Method::GET,
                &format!("{api_path}/record-access/{id}"),
                &self.headers(),
                None,
            )
            .await?;
        if status != StatusCode::OK {
            return Err(format!("{status}: {body}").into());
        }
        Ok(body)
    }

    async fn incident_answer(&self, fixture: Fixture) -> TestResult<Value> {
        self.answer("/incident", &fixture.id.to_string()).await
    }

    /// A new incident of `kind`, with its commander.
    async fn seed(&self, kind: Kind) -> TestResult<Fixture> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "projectId", "title", "slug", "currentIncidentStateId",
                   "incidentSeverityId", "isPrivate", "version", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2, 'Checkout is down', $1::text, $3, $4, $5, 1, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(self.state_id)
        .bind(self.severity)
        .bind(kind == Kind::Private)
        .execute(&self.pool)
        .await?;
        let label = match kind {
            Kind::Payments => Some(self.payments),
            Kind::Search | Kind::Owned | Kind::TeamOwned | Kind::Private => Some(self.search),
        };
        if let Some(label) = label {
            exec(
                &self.pool,
                r#"INSERT INTO "IncidentLabel" ("incidentId", "labelId") VALUES ($1, $2)"#,
                &[id, label],
            )
            .await?;
        }
        match kind {
            Kind::Owned => {
                exec(
                    &self.pool,
                    r#"INSERT INTO "IncidentOwnerUser" ("_id", "projectId", "incidentId", "userId",
                           "isOwnerNotified", "createdAt", "updatedAt", "version")
                       VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
                    &[self.project, id, self.reader],
                )
                .await?
            }
            Kind::TeamOwned | Kind::Private => {
                let team = match kind {
                    Kind::TeamOwned => self.team_a,
                    _ => self.team_b,
                };
                exec(
                    &self.pool,
                    r#"INSERT INTO "IncidentOwnerTeam" ("_id", "projectId", "incidentId", "teamId",
                           "isOwnerNotified", "createdAt", "updatedAt", "version")
                       VALUES (gen_random_uuid(), $1, $2, $3, TRUE, NOW(), NOW(), 1)"#,
                    &[self.project, id, team],
                )
                .await?
            }
            Kind::Payments | Kind::Search => {}
        }
        let commander_row = Uuid::new_v4();
        exec(
            &self.pool,
            r#"INSERT INTO "IncidentMember" ("_id", "projectId", "incidentId", "userId", "incidentRoleId",
                   "isMemberNotified", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, $3, $4, $5, TRUE, NOW(), NOW(), 1)"#,
            &[commander_row, self.project, id, self.holder, self.commander_role],
        )
        .await?;
        Ok(Fixture { id, commander_row })
    }

    async fn count(&self, sql: &str, ids: &[Uuid]) -> TestResult<i64> {
        let mut query = sqlx::query_scalar::<_, i64>(sqlx::AssertSqlSafe(sql.to_string()));
        for id in ids {
            query = query.bind(*id);
        }
        Ok(query.fetch_one(&self.pool).await?)
    }

    /// The writes the answer is held to, made as the reader through the app's database
    /// service: whether each was made.
    async fn write(&self, fixture: Fixture, write: Write) -> TestResult<bool> {
        let props = self.props().await?;
        let table = |name: &str| find_table(name).ok_or_else(|| format!("no table {name}"));
        match write {
            Write::ChangeIncident => {
                let data = json!({ "description": "Changed" });
                let _ = self
                    .service
                    .update_by(
                        table("Incident")?,
                        UpdateBy::by_id(fixture.id, object(data), props),
                    )
                    .await;
                Ok(self
                    .count(
                        r#"SELECT COUNT(*) FROM "Incident" WHERE "_id" = $1 AND "description" = 'Changed'"#,
                        &[fixture.id],
                    )
                    .await?
                    == 1)
            }
            Write::HandCommanderOn => {
                let data = json!({ "userId": self.next_holder.to_string() });
                let _ = self
                    .service
                    .update_by(
                        table("IncidentMember")?,
                        UpdateBy::by_id(fixture.commander_row, object(data), props),
                    )
                    .await;
                Ok(self
                    .count(
                        r#"SELECT COUNT(*) FROM "IncidentMember" WHERE "_id" = $1 AND "userId" = $2"#,
                        &[fixture.commander_row, self.next_holder],
                    )
                    .await?
                    == 1)
            }
            Write::RemoveCommander => {
                let _ = self
                    .service
                    .delete_by(
                        table("IncidentMember")?,
                        DeleteBy::by_id(fixture.commander_row, props),
                    )
                    .await;
                Ok(self
                    .count(
                        r#"SELECT COUNT(*) FROM "IncidentMember" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                        &[fixture.commander_row],
                    )
                    .await?
                    == 0)
            }
            Write::GiveResponderRole => {
                let data = json!({
                    "incidentId": fixture.id.to_string(),
                    "projectId": self.project.to_string(),
                    "userId": self.next_holder.to_string(),
                    "incidentRoleId": self.responder_role.to_string(),
                });
                let _ = self
                    .service
                    .create_with(table("IncidentMember")?, CreateBy::new(object(data), props))
                    .await;
                Ok(self
                    .count(
                        r#"SELECT COUNT(*) FROM "IncidentMember"
                           WHERE "incidentId" = $1 AND "userId" = $2 AND "incidentRoleId" = $3"#,
                        &[fixture.id, self.next_holder, self.responder_role],
                    )
                    .await?
                    == 1)
            }
            Write::AddNote => {
                let data = json!({
                    "incidentId": fixture.id.to_string(),
                    "projectId": self.project.to_string(),
                    "note": "Looking into it",
                });
                let _ = self
                    .service
                    .create_with(
                        table("IncidentInternalNote")?,
                        CreateBy::new(object(data), props),
                    )
                    .await;
                Ok(self
                    .count(
                        r#"SELECT COUNT(*) FROM "IncidentInternalNote" WHERE "incidentId" = $1"#,
                        &[fixture.id],
                    )
                    .await?
                    == 1)
            }
        }
    }

    /// What the answer says of each write, held to what the server does with it: each write
    /// on an incident of `kind` seeded afresh.
    async fn expect_answer_held_to_writes(&self, kind: Kind) -> TestResult {
        for write in Write::ALL {
            let fixture = self.seed(kind).await?;
            let answer = self.incident_answer(fixture).await?;
            let (table, operation) = write.verdict();
            let verdict = &answer["tables"][table][operation];
            let allowed = verdict["isAllowed"]
                .as_bool()
                .ok_or_else(|| format!("{kind:?} {table} {operation}: no verdict in {answer}"))?;
            let made = self.write(fixture, write).await?;
            assert_eq!(
                (kind, table, operation, made),
                (kind, table, operation, allowed),
                "the answer {verdict} for {table} {operation} on a {kind:?} incident"
            );
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy)]
enum Write {
    ChangeIncident,
    HandCommanderOn,
    RemoveCommander,
    GiveResponderRole,
    AddNote,
}

impl Write {
    const ALL: [Self; 5] = [
        Self::ChangeIncident,
        Self::HandCommanderOn,
        Self::RemoveCommander,
        Self::GiveResponderRole,
        Self::AddNote,
    ];

    /// The table and operation of the answer the write is held to.
    const fn verdict(self) -> (&'static str, &'static str) {
        match self {
            Self::ChangeIncident => ("Incident", "update"),
            Self::HandCommanderOn => ("IncidentMember", "update"),
            Self::RemoveCommander => ("IncidentMember", "delete"),
            Self::GiveResponderRole => ("IncidentMember", "create"),
            Self::AddNote => ("IncidentInternalNote", "create"),
        }
    }
}

fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn allowed() -> Value {
    json!({ "isAllowed": true, "refusal": null })
}

fn refused(reason: &str, label_names: &[&str], team_names: &[&str]) -> Value {
    json!({
        "isAllowed": false,
        "refusal": { "reason": reason, "labelNames": label_names, "teamNames": team_names },
    })
}

#[tokio::test]
async fn the_route_answers_as_nodes_does() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![grant("ProjectOwner", w.team_a, "Team A")]);
    let fixture = w.seed(Kind::Payments).await?;

    // No session: 401, so an idle tab refreshes it.
    let mut anonymous = HeaderMap::new();
    anonymous.insert(
        HEADER_TENANT_ID,
        HeaderValue::from_str(&w.project.to_string())?,
    );
    let path = format!("/incident/record-access/{}", fixture.id);
    let (status, _, body) = w.send(Method::GET, &path, &anonymous, None).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // No project: refused in Node's words.
    let mut no_project = w.headers();
    no_project.remove(HEADER_TENANT_ID);
    let (status, _, body) = w.send(Method::GET, &path, &no_project, None).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "Project ID is required. Please pass the project ID in the 'tenantid' header."
    );

    // A path that names no record.
    let (status, _, body) = w
        .send(
            Method::GET,
            "/incident/record-access/not-an-id",
            &w.headers(),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["message"],
        "The record to ask about is not named by an ID. Ask again with the ID of the record."
    );

    // A record that is not there is answered as missing.
    let (status, _, body) = w
        .send(
            Method::GET,
            &format!("/incident/record-access/{}", Uuid::new_v4()),
            &w.headers(),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["message"], "Incident not found.");

    // The answer: never kept, the id as the path named it, every table of the incident.
    let named = fixture.id.to_string().to_uppercase();
    let (status, headers, body) = w
        .send(
            Method::GET,
            &format!("/incident/record-access/{named}"),
            &w.headers(),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(
        headers.get("pragma").and_then(|v| v.to_str().ok()),
        Some("no-cache")
    );
    assert_eq!(
        headers.get("expires").and_then(|v| v.to_str().ok()),
        Some("0")
    );
    assert_eq!(body["kind"], "Incident");
    assert_eq!(body["recordId"], named);
    let tables = body["tables"].as_object().ok_or("tables")?;
    let mut names: Vec<&str> = tables.keys().map(String::as_str).collect();
    names.sort_unstable();
    let mut expected = vec![
        "Incident",
        "IncidentInternalNote",
        "IncidentMember",
        "IncidentOwnerTeam",
        "IncidentOwnerUser",
        "IncidentPostmortemActionItem",
        "IncidentPublicNote",
        "IncidentStateTimeline",
        "IncidentVideoCall",
    ];
    expected.sort_unstable();
    assert_eq!(names, expected);
    // The incident is changed and deleted, not created from its page.
    assert_eq!(
        tables["Incident"],
        json!({ "update": allowed(), "delete": allowed() })
    );
    // A part the incident has a row of: every operation its pages offer.
    assert_eq!(
        tables["IncidentMember"],
        json!({ "create": allowed(), "update": allowed(), "delete": allowed() })
    );
    // A part it has no row of: only a new one is asked about. An owner is never changed.
    assert_eq!(tables["IncidentOwnerUser"], json!({ "create": allowed() }));
    assert_eq!(
        tables["IncidentInternalNote"],
        json!({ "create": allowed() })
    );
    Ok(())
}

#[tokio::test]
async fn a_project_owner_and_a_project_admin_may_do_everything_on_every_incident() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    for permission in ["ProjectOwner", "ProjectAdmin"] {
        w.set_permissions(vec![grant(permission, w.team_a, "Team A")]);
        for kind in [
            Kind::Payments,
            Kind::Search,
            Kind::Owned,
            Kind::TeamOwned,
            Kind::Private,
        ] {
            let fixture = w.seed(kind).await?;
            let answer = w.incident_answer(fixture).await?;
            for (table, verdicts) in answer["tables"].as_object().ok_or("tables")? {
                for (operation, verdict) in verdicts.as_object().ok_or("verdicts")? {
                    assert_eq!(
                        (
                            permission,
                            kind,
                            table.as_str(),
                            operation.as_str(),
                            verdict
                        ),
                        (
                            permission,
                            kind,
                            table.as_str(),
                            operation.as_str(),
                            &allowed()
                        )
                    );
                }
            }
            assert_eq!(answer["tables"]["Incident"]["update"], allowed());
            assert_eq!(answer["tables"]["IncidentMember"]["update"], allowed());
        }
    }
    Ok(())
}

/// #10191's customer: Edit Incident Member reaches only the incidents labelled Payments.
#[tokio::test]
async fn a_permission_limited_to_labels() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let limited = |permission: &str| {
        grant(permission, w.team_a, "Team A").with_labels(vec![w.payments.to_string()])
    };
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        limited("CreateIncidentMember"),
        limited("EditIncidentMember"),
        limited("DeleteIncidentMember"),
    ]);

    // On an incident labelled Payments: the roles are theirs to change.
    let answer = w.incident_answer(w.seed(Kind::Payments).await?).await?;
    for operation in ["create", "update", "delete"] {
        assert_eq!(
            answer["tables"]["IncidentMember"][operation],
            allowed(),
            "{operation}"
        );
    }
    // Nothing else of the incident is theirs to change.
    assert_eq!(
        answer["tables"]["Incident"]["update"],
        refused("Permission", &[], &[])
    );
    assert_eq!(
        answer["tables"]["IncidentInternalNote"]["create"],
        refused("Permission", &[], &[])
    );

    // On an incident labelled Search: refused, because their permission is limited to the
    // incidents labelled Payments.
    let answer = w.incident_answer(w.seed(Kind::Search).await?).await?;
    for operation in ["create", "update", "delete"] {
        assert_eq!(
            answer["tables"]["IncidentMember"][operation],
            refused("Labels", &["Payments"], &[]),
            "{operation}"
        );
    }

    for kind in [Kind::Payments, Kind::Search] {
        w.expect_answer_held_to_writes(kind).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_permission_limited_to_the_incidents_the_reader_or_their_team_owns() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        grant("EditProjectIncident", w.team_a, "Team A").with_scope(PermissionScope::Owned),
    ]);
    for kind in [Kind::Owned, Kind::TeamOwned] {
        let answer = w.incident_answer(w.seed(kind).await?).await?;
        assert_eq!(
            answer["tables"]["Incident"]["update"],
            allowed(),
            "{kind:?}"
        );
    }
    // Refused on one neither owns, because their permission is limited to owned incidents.
    let answer = w.incident_answer(w.seed(Kind::Search).await?).await?;
    assert_eq!(
        answer["tables"]["Incident"]["update"],
        refused("Owned", &[], &[])
    );
    for kind in [Kind::Owned, Kind::TeamOwned, Kind::Search] {
        w.expect_answer_held_to_writes(kind).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_teams_block_on_one_label() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let block = UserPermission::block("EditProjectIncident")
        .with_labels(vec![w.payments.to_string()])
        .with_team(w.team_a.to_string(), Some("Team A"));
    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A"), block]);

    // On an incident carrying the label: changing it is refused, because a team blocks it
    // there; what the block does not name stays theirs.
    let answer = w.incident_answer(w.seed(Kind::Payments).await?).await?;
    assert_eq!(
        answer["tables"]["Incident"]["update"],
        refused("BlockedLabels", &["Payments"], &[])
    );
    assert_eq!(answer["tables"]["Incident"]["delete"], allowed());
    assert_eq!(answer["tables"]["IncidentMember"]["create"], allowed());

    // On an incident without it: allowed.
    let answer = w.incident_answer(w.seed(Kind::Search).await?).await?;
    assert_eq!(answer["tables"]["Incident"]["update"], allowed());

    for kind in [Kind::Payments, Kind::Search] {
        w.expect_answer_held_to_writes(kind).await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_private_incident_is_changed_only_through_the_teams_that_own_it() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    // Team A may change every incident; Team B, which owns the private one, only views.
    w.set_permissions(vec![
        grant("ProjectMember", w.team_a, "Team A"),
        grant("Viewer", w.team_b, "Team B"),
    ]);
    let answer = w.incident_answer(w.seed(Kind::Private).await?).await?;
    for (table, operation) in [
        ("Incident", "update"),
        ("IncidentMember", "update"),
        ("IncidentMember", "create"),
        ("IncidentInternalNote", "create"),
    ] {
        assert_eq!(
            answer["tables"][table][operation],
            refused("Private", &[], &["Team B"]),
            "{table} {operation}"
        );
    }
    // A public incident is changed through Team A, as before.
    let answer = w.incident_answer(w.seed(Kind::Search).await?).await?;
    assert_eq!(answer["tables"]["Incident"]["update"], allowed());

    w.expect_answer_held_to_writes(Kind::Private).await?;

    // One owned by a team they are not on is missing to them, as their read finds nothing.
    let team_c = Uuid::new_v4();
    exec(
        &w.pool,
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Team C', $1::text, NOW(), NOW())"#,
        &[team_c, w.project],
    )
    .await?;
    let fixture = w.seed(Kind::Private).await?;
    exec(
        &w.pool,
        r#"UPDATE "IncidentOwnerTeam" SET "teamId" = $1 WHERE "incidentId" = $2"#,
        &[team_c, fixture.id],
    )
    .await?;
    let (status, _, body) = w
        .send(
            Method::GET,
            &format!("/incident/record-access/{}", fixture.id),
            &w.headers(),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    assert_eq!(body["message"], "Incident not found.");
    Ok(())
}

/// A team's block with labels on a part's permission is weighed by the labels of its record.
#[tokio::test]
async fn a_teams_block_on_one_label_of_a_parts_permission() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let block = UserPermission::block("EditIncidentMember")
        .with_labels(vec![w.payments.to_string()])
        .with_team(w.team_a.to_string(), Some("Team A"));
    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A"), block]);

    // On an incident carrying the label: handing a role on is refused, because a team blocks
    // it there; what the block does not name stays theirs.
    let answer = w.incident_answer(w.seed(Kind::Payments).await?).await?;
    assert_eq!(
        answer["tables"]["IncidentMember"]["update"],
        refused("BlockedLabels", &["Payments"], &[])
    );
    assert_eq!(answer["tables"]["IncidentMember"]["create"], allowed());
    assert_eq!(answer["tables"]["Incident"]["update"], allowed());

    // On an incident without it: allowed.
    let answer = w.incident_answer(w.seed(Kind::Search).await?).await?;
    assert_eq!(answer["tables"]["IncidentMember"]["update"], allowed());

    for kind in [Kind::Payments, Kind::Search] {
        w.expect_answer_held_to_writes(kind).await?;
    }
    Ok(())
}

/// Changing a part keeps to the records whose own change is theirs.
#[tokio::test]
async fn a_parts_change_keeps_to_the_records_the_reader_may_change() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![
        grant("Viewer", w.team_a, "Team A"),
        grant("EditProjectIncident", w.team_a, "Team A").with_labels(vec![w.payments.to_string()]),
        grant("EditIncidentMember", w.team_a, "Team A"),
    ]);
    let answer = w.incident_answer(w.seed(Kind::Payments).await?).await?;
    assert_eq!(answer["tables"]["IncidentMember"]["update"], allowed());
    let answer = w.incident_answer(w.seed(Kind::Search).await?).await?;
    assert_eq!(
        answer["tables"]["IncidentMember"]["update"],
        refused("Labels", &["Payments"], &[])
    );
    for kind in [Kind::Payments, Kind::Search] {
        w.expect_answer_held_to_writes(kind).await?;
    }
    Ok(())
}

/// Every kind of record answers for its own tables, under its own API.
#[tokio::test]
async fn alerts_episodes_and_maintenance_events_answer_for_their_tables() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![grant("ProjectOwner", w.team_a, "Team A")]);
    let [alert_state, alert_severity, alert, incident_episode, alert_episode, maintenance_state, maintenance] =
        [(); 7].map(|()| Uuid::new_v4());
    exec(
        &w.pool,
        r#"INSERT INTO "AlertState" ("_id", "projectId", "name", "color", "order", "isCreatedState",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Created', '#dc2626', 1, TRUE, 1, 'System', NOW(), NOW())"#,
        &[alert_state, w.project],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'High', $1::text, '#dc2626', 1, 1, 'System', NOW(), NOW())"#,
        &[alert_severity, w.project],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "Alert" ("_id", "projectId", "title", "currentAlertStateId", "alertSeverityId",
               "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'CPU is high', $3, $4, 1, 'System', NOW(), NOW())"#,
        &[alert, w.project, alert_state, alert_severity],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "IncidentEpisode" ("_id", "projectId", "title", "currentIncidentStateId", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Checkout outage', $3, 1, 'System', NOW(), NOW())"#,
        &[incident_episode, w.project, w.state_id],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "AlertEpisode" ("_id", "projectId", "title", "currentAlertStateId", "version",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, $2, 'CPU storm', $3, 1, 'System', NOW(), NOW())"#,
        &[alert_episode, w.project, alert_state],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug", "color", "order",
               "isScheduledState", "isOngoingState", "isResolvedState", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ($1, $2, 'Scheduled', $1::text, '#6b7280', 1, TRUE, FALSE, FALSE, 1, 'System', NOW(), NOW())"#,
        &[maintenance_state, w.project],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
               "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version", "createdByActorType",
               "createdAt", "updatedAt")
           VALUES ($1, $2, 'Database upgrade', $1::text, $3, NOW(), NOW() + INTERVAL '1 hour', 1, 'User', NOW(), NOW())"#,
        &[maintenance, w.project, maintenance_state],
    )
    .await?;

    for (api_path, kind, id, tables, missing) in [
        (
            "/alert",
            "Alert",
            alert,
            vec![
                "Alert",
                "AlertInternalNote",
                "AlertOwnerTeam",
                "AlertOwnerUser",
                "AlertStateTimeline",
                "AlertVideoCall",
            ],
            "Alert not found.",
        ),
        (
            "/incident-episode",
            "IncidentEpisode",
            incident_episode,
            vec![
                "IncidentEpisode",
                "IncidentEpisodeInternalNote",
                "IncidentEpisodeOwnerTeam",
                "IncidentEpisodeOwnerUser",
                "IncidentEpisodePublicNote",
                "IncidentEpisodeRoleMember",
                "IncidentEpisodeStateTimeline",
            ],
            "Incident Episode not found.",
        ),
        (
            "/alert-episode",
            "AlertEpisode",
            alert_episode,
            vec![
                "AlertEpisode",
                "AlertEpisodeInternalNote",
                "AlertEpisodeOwnerTeam",
                "AlertEpisodeOwnerUser",
                "AlertEpisodeStateTimeline",
            ],
            "Alert Episode not found.",
        ),
        (
            "/scheduled-maintenance",
            "ScheduledMaintenance",
            maintenance,
            vec![
                "ScheduledMaintenance",
                "ScheduledMaintenanceInternalNote",
                "ScheduledMaintenanceOwnerTeam",
                "ScheduledMaintenanceOwnerUser",
                "ScheduledMaintenancePublicNote",
                "ScheduledMaintenanceStateTimeline",
            ],
            "Maintenance Event not found.",
        ),
    ] {
        let answer = w.answer(api_path, &id.to_string()).await?;
        assert_eq!(answer["kind"], kind);
        let answered = answer["tables"].as_object().ok_or("tables")?;
        let mut names: Vec<&str> = answered.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, tables, "{kind}");
        assert_eq!(
            answered[kind],
            json!({ "update": allowed(), "delete": allowed() }),
            "{kind}"
        );
        for (table, verdicts) in answered {
            for (operation, verdict) in verdicts.as_object().ok_or("verdicts")? {
                assert_eq!(verdict, &allowed(), "{table} {operation}");
            }
        }

        // A record of another kind, or none, is missing under this kind's API.
        let (status, _, body) = w
            .send(
                Method::GET,
                &format!("{api_path}/record-access/{}", Uuid::new_v4()),
                &w.headers(),
                None,
            )
            .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        assert_eq!(body["message"], missing);
    }

    // A reader who may not change the alert is refused it, as a write would refuse it.
    w.set_permissions(vec![grant("Viewer", w.team_a, "Team A")]);
    let answer = w.answer("/alert", &alert.to_string()).await?;
    assert_eq!(
        answer["tables"]["Alert"],
        json!({
            "update": refused("Permission", &[], &[]),
            "delete": refused("Permission", &[], &[]),
        })
    );
    let props = w.props().await?;
    let changed = w
        .service
        .update_by(
            find_table("Alert").ok_or("Alert")?,
            UpdateBy::by_id(alert, object(json!({ "title": "Changed" })), props),
        )
        .await;
    assert!(changed.is_err(), "{changed:?}");
    Ok(())
}

// ============================================================================
// POST /<event>/owner-rule-preview
// ============================================================================

impl World {
    async fn preview(
        &self,
        api_path: &str,
        body: Value,
    ) -> TestResult<(StatusCode, HeaderMap, Value)> {
        self.send(
            Method::POST,
            &format!("{api_path}/owner-rule-preview"),
            &self.headers(),
            Some(body),
        )
        .await
    }

    /// A monitor of the project, owned by `owner`.
    async fn monitor_owned_by(&self, owner: Uuid) -> TestResult<Uuid> {
        let (status, monitor) = (Uuid::new_v4(), Uuid::new_v4());
        exec(
            &self.pool,
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "priority",
                   "isOperationalState", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Operational', $1::text, '#22c55e', 1, TRUE, NOW(), NOW(), 1)"#,
            &[status, self.project],
        )
        .await?;
        exec(
            &self.pool,
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId", "createdAt", "updatedAt", "version")
               VALUES ($1, $2, 'Payments API', $1::text, 'Website', $3, NOW(), NOW(), 1)"#,
            &[monitor, self.project, status],
        )
        .await?;
        exec(
            &self.pool,
            r#"INSERT INTO "MonitorOwnerUser" ("_id", "version", "projectId", "monitorId", "userId",
                   "isOwnerNotified", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, TRUE, NOW(), NOW())"#,
            &[self.project, monitor, owner],
        )
        .await?;
        Ok(monitor)
    }
}

/// An owner rule of `table`, made `age` minutes ago: the engine runs the oldest first.
#[derive(Debug, Clone, Copy)]
struct Rule<'a> {
    table: &'a str,
    name: &'a str,
    title_pattern: Option<&'a str>,
    is_enabled: bool,
    notify_owners: bool,
    inherits_monitor_owners: bool,
    age: i32,
}

impl<'a> Rule<'a> {
    fn new(table: &'a str, name: &'a str, age: i32) -> Self {
        Self {
            table,
            name,
            title_pattern: None,
            is_enabled: true,
            notify_owners: true,
            inherits_monitor_owners: false,
            age,
        }
    }

    async fn insert(self, w: &World) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        let (title, inherits) = match self.table {
            "IncidentOwnerRule" => ("incidentTitlePattern", Some("inheritOwnersFromMonitors")),
            "AlertOwnerRule" => ("alertTitlePattern", Some("inheritOwnersFromMonitors")),
            _ => ("episodeTitlePattern", None),
        };
        let inherit_column = inherits
            .map(|column| format!(r#", "{column}""#))
            .unwrap_or_default();
        let inherit_value = inherits
            .map(|_| format!(", {}", self.inherits_monitor_owners))
            .unwrap_or_default();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "isEnabled",
                   "{title}", "notifyOwners"{inherit_column}, "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6{inherit_value},
                   NOW() - make_interval(mins => $7), NOW())"#,
            table = self.table,
        )))
        .bind(id)
        .bind(w.project)
        .bind(self.name)
        .bind(self.is_enabled)
        .bind(self.title_pattern)
        .bind(self.notify_owners)
        .bind(self.age)
        .execute(&w.pool)
        .await?;
        Ok(id)
    }
}

/// Adds `id` to the rule's `join` table (`"IncidentOwnerRuleOwnerUser"`, keyed by `rule_key`).
async fn join(
    w: &World,
    join: &str,
    rule_key: &str,
    rule: Uuid,
    column: &str,
    id: Uuid,
) -> TestResult {
    exec(
        &w.pool,
        &format!(r#"INSERT INTO "{join}" ("{rule_key}", "{column}") VALUES ($1, $2)"#),
        &[rule, id],
    )
    .await
}

fn ids(value: &Value) -> Vec<String> {
    value
        .as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn the_owner_rule_preview_names_the_rules_that_run_and_whom_the_create_adds() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A")]);
    let monitor = w.monitor_owned_by(w.holder).await?;
    let rule_key = "incidentOwnerRuleId";

    // Matches the title: adds Team B.
    let payments = Rule {
        title_pattern: Some("Payments.*"),
        ..Rule::new("IncidentOwnerRule", "Payments owners", 50)
    }
    .insert(&w)
    .await?;
    join(
        &w,
        "IncidentOwnerRuleOwnerTeam",
        rule_key,
        payments,
        "teamId",
        w.team_b,
    )
    .await?;
    // Matches everything: inherits the monitor's owners.
    let inherits = Rule {
        inherits_monitor_owners: true,
        ..Rule::new("IncidentOwnerRule", "Monitor owners", 40)
    }
    .insert(&w)
    .await?;
    // Does not match the title.
    let search = Rule {
        title_pattern: Some("Search.*"),
        ..Rule::new("IncidentOwnerRule", "Search owners", 30)
    }
    .insert(&w)
    .await?;
    join(
        &w,
        "IncidentOwnerRuleOwnerUser",
        rule_key,
        search,
        "userId",
        w.next_holder,
    )
    .await?;
    // Matches, adds silently.
    let quiet = Rule {
        notify_owners: false,
        ..Rule::new("IncidentOwnerRule", "Quiet", 20)
    }
    .insert(&w)
    .await?;
    join(
        &w,
        "IncidentOwnerRuleOwnerUser",
        rule_key,
        quiet,
        "userId",
        w.next_holder,
    )
    .await?;
    // Matches, adds nobody: not a line of the review.
    Rule::new("IncidentOwnerRule", "Adds nobody", 10)
        .insert(&w)
        .await?;
    // Switched off.
    let off = Rule {
        is_enabled: false,
        ..Rule::new("IncidentOwnerRule", "Off", 5)
    }
    .insert(&w)
    .await?;
    join(
        &w,
        "IncidentOwnerRuleOwnerUser",
        rule_key,
        off,
        "userId",
        w.holder,
    )
    .await?;

    let draft = json!({
        "title": "Payments are failing",
        "description": "",
        "severityId": w.severity.to_string(),
        "labelIds": [w.payments.to_string()],
        "monitorIds": [monitor.to_string()],
        "hostIds": [],
    });
    let (status, headers, body) = w.preview("/incident", draft).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate")
    );
    assert_eq!(
        headers.get("expires").and_then(|v| v.to_str().ok()),
        Some("0")
    );
    assert_eq!(
        body,
        json!({ "rules": [
            {
                "ruleId": payments.to_string(),
                "ruleName": "Payments owners",
                "userIds": [],
                "teamIds": [w.team_b.to_string()],
                "creatorTeamIds": [],
                "notifiesOwners": true,
            },
            {
                "ruleId": inherits.to_string(),
                "ruleName": "Monitor owners",
                "userIds": [w.holder.to_string()],
                "teamIds": [],
                "creatorTeamIds": [],
                "notifiesOwners": true,
            },
            {
                "ruleId": quiet.to_string(),
                "ruleName": "Quiet",
                "userIds": [w.next_holder.to_string()],
                "teamIds": [],
                "creatorTeamIds": [],
                "notifiesOwners": false,
            },
        ]})
    );

    // The create adds exactly those owners, told as the rules say.
    let created = w
        .service
        .create_with(
            find_table("Incident").ok_or("Incident")?,
            CreateBy::new(
                object(json!({
                    "projectId": w.project.to_string(),
                    "title": "Payments are failing",
                    "incidentSeverityId": w.severity.to_string(),
                    "labels": [{ "_id": w.payments.to_string() }],
                    "monitors": [{ "_id": monitor.to_string() }],
                })),
                InteractionProps::root(),
            ),
        )
        .await?
        .record;
    let incident = Uuid::parse_str(created["_id"].as_str().ok_or("_id")?)?;
    let teams: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "teamId", "isOwnerNotified" FROM "IncidentOwnerTeam"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(teams, vec![(w.team_b, false)]);
    let mut users: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "userId", "isOwnerNotified" FROM "IncidentOwnerUser"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(incident)
    .fetch_all(&w.pool)
    .await?;
    users.sort();
    let mut expected = vec![(w.holder, false), (w.next_holder, true)];
    expected.sort();
    assert_eq!(users, expected);
    Ok(())
}

#[tokio::test]
async fn alert_and_episode_previews_read_what_their_forms_hold() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A")]);
    let monitor = w.monitor_owned_by(w.holder).await?;

    // An alert rule on the alert's monitor, inheriting its owners.
    let alert_rule = Rule {
        inherits_monitor_owners: true,
        ..Rule::new("AlertOwnerRule", "Payments alerts", 10)
    }
    .insert(&w)
    .await?;
    join(
        &w,
        "AlertOwnerRuleMonitor",
        "alertOwnerRuleId",
        alert_rule,
        "monitorId",
        monitor,
    )
    .await?;
    let (status, _, body) = w
        .preview(
            "/alert",
            json!({ "title": "CPU", "monitorIds": [monitor.to_string()] }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rules"][0]["ruleId"], alert_rule.to_string());
    assert_eq!(
        ids(&body["rules"][0]["userIds"]),
        vec![w.holder.to_string()]
    );
    // Without the monitor, the rule does not match.
    let (_, _, body) = w.preview("/alert", json!({ "title": "CPU" })).await?;
    assert_eq!(body, json!({ "rules": [] }));
    // An alert has one monitor at most.
    let other = w.monitor_owned_by(w.next_holder).await?;
    let (status, _, body) = w
        .preview(
            "/alert",
            json!({ "monitorIds": [monitor.to_string(), other.to_string()] }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], "An alert has one monitor at most.");

    // An incident episode's rule on its severity; an episode's monitors are not read.
    let episode_rule = Rule::new("IncidentEpisodeOwnerRule", "Sev 1 episodes", 10)
        .insert(&w)
        .await?;
    join(
        &w,
        "IncidentEpisodeOwnerRuleIncidentSeverity",
        "incidentEpisodeOwnerRuleId",
        episode_rule,
        "incidentSeverityId",
        w.severity,
    )
    .await?;
    join(
        &w,
        "IncidentEpisodeOwnerRuleOwnerTeam",
        "incidentEpisodeOwnerRuleId",
        episode_rule,
        "teamId",
        w.team_a,
    )
    .await?;
    let (status, _, body) = w
        .preview(
            "/incident-episode",
            json!({
                "severityId": w.severity.to_string(),
                "monitorIds": ["not an id, and not read"],
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["rules"][0]["ruleName"], "Sev 1 episodes");
    assert_eq!(
        ids(&body["rules"][0]["teamIds"]),
        vec![w.team_a.to_string()]
    );
    let (_, _, body) = w.preview("/incident-episode", json!({})).await?;
    assert_eq!(body, json!({ "rules": [] }));

    // An alert episode's rule on its labels.
    let labelled = Rule::new("AlertEpisodeOwnerRule", "Payments episodes", 10)
        .insert(&w)
        .await?;
    join(
        &w,
        "AlertEpisodeOwnerRuleEpisodeLabel",
        "alertEpisodeOwnerRuleId",
        labelled,
        "labelId",
        w.payments,
    )
    .await?;
    join(
        &w,
        "AlertEpisodeOwnerRuleOwnerUser",
        "alertEpisodeOwnerRuleId",
        labelled,
        "userId",
        w.next_holder,
    )
    .await?;
    let (_, _, body) = w
        .preview(
            "/alert-episode",
            json!({ "labelIds": [w.payments.to_string()] }),
        )
        .await?;
    assert_eq!(
        ids(&body["rules"][0]["userIds"]),
        vec![w.next_holder.to_string()]
    );
    let (_, _, body) = w
        .preview(
            "/alert-episode",
            json!({ "labelIds": [w.search.to_string()] }),
        )
        .await?;
    assert_eq!(body, json!({ "rules": [] }));
    Ok(())
}

#[tokio::test]
async fn an_owner_rule_preview_is_refused_in_nodes_words() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    // No session: 401.
    let mut anonymous = HeaderMap::new();
    anonymous.insert(
        HEADER_TENANT_ID,
        HeaderValue::from_str(&w.project.to_string())?,
    );
    let (status, _, body) = w
        .send(
            Method::POST,
            "/incident/owner-rule-preview",
            &anonymous,
            Some(json!({})),
        )
        .await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{body}");

    // Someone who may not read the incident owner rules: the answer names them.
    w.set_permissions(vec![grant("AlertViewer", w.team_a, "Team A")]);
    let (status, _, body) = w.preview("/incident", json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(
        body["message"],
        "You do not have permission to see which owner rules would run. You need a permission that can read the owner rules."
    );
    // They may read the alert owner rules, and ask about an alert.
    let (status, _, body) = w.preview("/alert", json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body, json!({ "rules": [] }));
    // A block with no labels on the one permission that lets them read the rules.
    w.set_permissions(vec![
        grant("AlertViewer", w.team_a, "Team A"),
        UserPermission::block("AlertViewer").with_team(w.team_b.to_string(), Some("Team B")),
    ]);
    let (status, _, _) = w.preview("/alert", json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);

    w.set_permissions(vec![grant("ProjectMember", w.team_a, "Team A")]);
    for (body, message) in [
        (json!({ "title": 5 }), "title must be text."),
        (
            json!({ "severityId": "sev-1" }),
            "severityId must be a valid ID.",
        ),
        (
            json!({ "labelIds": "Payments" }),
            "labelIds must be a list of IDs.",
        ),
        (
            json!({ "labelIds": [Uuid::new_v4().to_string()] }),
            "One or more of these labels were not found in this project.",
        ),
        (
            json!({ "serviceIds": [Uuid::new_v4().to_string()] }),
            "One or more of these services were not found in this project.",
        ),
        (
            json!({ "severityId": Uuid::new_v4().to_string() }),
            "This incident severity was not found in this project.",
        ),
    ] {
        let (status, _, answer) = w.preview("/incident", body.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{body}: {answer}");
        assert_eq!(answer["message"], message, "{body}");
    }
    // An incident severity is not an alert's.
    let (status, _, answer) = w
        .preview("/alert", json!({ "severityId": w.severity.to_string() }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        "This alert severity was not found in this project."
    );

    // Another project's label is refused as one that does not exist.
    let elsewhere = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    exec(
        &w.pool,
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Elsewhere', $1::text, NOW(), NOW())"#,
        &[other_project],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Payments', $1::text, '#000000', NOW(), NOW())"#,
        &[elsewhere, other_project],
    )
    .await?;
    let (status, _, answer) = w
        .preview("/incident", json!({ "labelIds": [elsewhere.to_string()] }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        answer["message"],
        "One or more of these labels were not found in this project."
    );
    Ok(())
}

/// What a form previews is what its person may save: the previews of an incident and an alert take
/// the monitors that these can be created with, and answer any other like one that the project
/// does not have.
#[tokio::test]
async fn a_draft_is_previewed_with_the_monitors_its_caller_may_name() -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    let labelled = w.monitor_owned_by(w.holder).await?;
    let other = w.monitor_owned_by(w.next_holder).await?;
    exec(
        &w.pool,
        r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#,
        &[labelled, w.payments],
    )
    .await?;
    for table in ["IncidentOwnerRule", "AlertOwnerRule"] {
        let rule = Rule {
            inherits_monitor_owners: true,
            ..Rule::new(table, "Owners of the monitors", 10)
        };
        rule.insert(&w).await?;
    }
    let previews = [
        "/incident/owner-rule-preview",
        "/alert/owner-rule-preview",
        "/incident/subscriber-audience",
    ];
    let ask = async |path: &str, monitor: Uuid| {
        let body = json!({ "monitorIds": [monitor.to_string()] });
        w.send(Method::POST, path, &w.headers(), Some(body)).await
    };
    let may_ask = || {
        vec![
            grant("CreateProjectIncident", w.team_a, "Team A"),
            grant("ReadIncidentOwnerRule", w.team_a, "Team A"),
            grant("ReadAlertOwnerRule", w.team_a, "Team A"),
        ]
    };

    // Who reads the monitors with one label.
    let mut rows = may_ask();
    rows.push(
        UserPermission::allow("ReadProjectMonitor")
            .with_team(w.team_a.to_string(), Some("Team A"))
            .with_labels(vec![w.payments.to_string()]),
    );
    w.set_permissions(rows);
    for path in previews {
        let (status, _, answer) = ask(path, labelled).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        if path.ends_with("owner-rule-preview") {
            assert_eq!(ids(&answer["rules"][0]["userIds"]), [w.holder.to_string()]);
        }
        let (status, _, answer) = ask(path, other).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {answer}");
        assert_eq!(
            answer["message"], "One or more of these monitors were not found in this project.",
            "{path}"
        );
    }

    // Who reads no monitors at all may create an event with any of the project's.
    w.set_permissions(may_ask());
    for path in previews {
        let (status, _, answer) = ask(path, other).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    }
    Ok(())
}

/// Regression test for `#14771`:
/// - Creator's Teams (`IncidentOwnerRuleCreatorTeam` / `AlertOwnerRuleCreatorTeam`) add the
///   listed teams the creator is an accepted member of, and never gate rule matching;
/// - Owning Teams (`IncidentOwnerRuleOwningTeam`) control who may edit the rule, never matching;
/// - Preview fills `creatorTeamIds` and matches the owners written when creating the event;
/// - Inherited owners share one `inheritNotify` decision across all matched inheriting rules.
#[tokio::test]
async fn owner_rules_add_creator_teams_ignore_owning_teams_and_share_inherit_notify() -> TestResult
{
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![grant("ProjectOwner", w.team_a, "Team A")]);

    // `w.reader` is an accepted member of `w.team_a` and `w.team_b`.
    // Add `team_pending` (unaccepted invitation) and `team_other` (non-member).
    let team_pending = Uuid::new_v4();
    let team_other = Uuid::new_v4();
    for (team, name) in [(team_pending, "Team Pending"), (team_other, "Team Other")] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $1::text, NOW(), NOW())"#,
        )
        .bind(team)
        .bind(w.project)
        .bind(name)
        .execute(&w.pool)
        .await?;
    }
    exec(
        &w.pool,
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, FALSE, NOW(), NOW())"#,
        &[w.project, team_pending, w.reader],
    )
    .await?;

    // Rule 1: lists Creator's Teams [team_a, team_pending, team_other] AND Owning Teams [team_other].
    // Owning Teams must NOT prevent matching; Creator's Teams must add only `team_a`.
    let creator_rule = Rule::new("IncidentOwnerRule", "Creator team rule", 30)
        .insert(&w)
        .await?;
    for tid in [w.team_a, team_pending, team_other] {
        join(
            &w,
            "IncidentOwnerRuleCreatorTeam",
            "incidentOwnerRuleId",
            creator_rule,
            "teamId",
            tid,
        )
        .await?;
    }
    exec(
        &w.pool,
        r#"INSERT INTO "IncidentOwnerRuleOwningTeam" ("_id", "version", "projectId", "incidentOwnerRuleId", "teamId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, NOW(), NOW())"#,
        &[w.project, creator_rule, team_other],
    )
    .await?;

    // Rule 2: lists Creator's Teams [team_other] (creator is NOT a member) + owner user `w.holder`.
    // Must STILL match (Creator's Teams never gates matching) and add `w.holder` with empty creatorTeamIds.
    let non_member_creator_rule = Rule::new(
        "IncidentOwnerRule",
        "Named plus non-member creator team",
        20,
    )
    .insert(&w)
    .await?;
    join(
        &w,
        "IncidentOwnerRuleCreatorTeam",
        "incidentOwnerRuleId",
        non_member_creator_rule,
        "teamId",
        team_other,
    )
    .await?;
    join(
        &w,
        "IncidentOwnerRuleOwnerUser",
        "incidentOwnerRuleId",
        non_member_creator_rule,
        "userId",
        w.holder,
    )
    .await?;

    // Preview for `w.reader` fills `creatorTeamIds` and `teamIds`, ignoring Owning Teams.
    let (status, _, body) = w
        .preview(
            "/incident",
            json!({
                "title": "Checkout degraded",
                "severityId": w.severity.to_string(),
            }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "rules": [
            {
                "ruleId": creator_rule.to_string(),
                "ruleName": "Creator team rule",
                "userIds": [],
                "teamIds": [w.team_a.to_string()],
                "creatorTeamIds": [w.team_a.to_string()],
                "notifiesOwners": true,
            },
            {
                "ruleId": non_member_creator_rule.to_string(),
                "ruleName": "Named plus non-member creator team",
                "userIds": [w.holder.to_string()],
                "teamIds": [],
                "creatorTeamIds": [],
                "notifiesOwners": true,
            },
        ]})
    );

    // Creating an incident as `w.reader` writes the exact same owners that preview reported.
    let reader_props = InteractionProps {
        user_id: Some(w.reader.to_string()),
        tenant_id: Some(w.project.to_string()),
        ..InteractionProps::root()
    };
    let created = w
        .service
        .create_with(
            find_table("Incident").ok_or("Incident")?,
            CreateBy::new(
                object(json!({
                    "projectId": w.project.to_string(),
                    "title": "Checkout degraded",
                    "incidentSeverityId": w.severity.to_string(),
                })),
                reader_props.clone(),
            ),
        )
        .await?
        .record;
    let inc_id = Uuid::parse_str(created["_id"].as_str().ok_or("_id")?)?;
    let inc_teams: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "teamId", "isOwnerNotified" FROM "IncidentOwnerTeam"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(inc_teams, vec![(w.team_a, false)]);
    let inc_users: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "userId", "isOwnerNotified" FROM "IncidentOwnerUser"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(inc_users, vec![(w.holder, false)]);

    // Creating an incident with no creator (e.g., monitor/API key): Rule 1 adds no creator team,
    // Rule 2 still matches and adds `w.holder`.
    let created_no_creator = w
        .service
        .create_with(
            find_table("Incident").ok_or("Incident")?,
            CreateBy::new(
                object(json!({
                    "projectId": w.project.to_string(),
                    "title": "System incident",
                    "incidentSeverityId": w.severity.to_string(),
                })),
                InteractionProps::root(),
            ),
        )
        .await?
        .record;
    let inc_no_creator_id = Uuid::parse_str(created_no_creator["_id"].as_str().ok_or("_id")?)?;
    let no_creator_teams: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "teamId" FROM "IncidentOwnerTeam"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_no_creator_id)
    .fetch_all(&w.pool)
    .await?;
    assert!(no_creator_teams.is_empty());
    let no_creator_users: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "IncidentOwnerUser"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inc_no_creator_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(no_creator_users, vec![w.holder]);

    // Alert owner rule Creator's Teams works identically in preview and on create.
    let alert_state_id = Uuid::new_v4();
    let alert_sev_id = Uuid::new_v4();
    exec(
        &w.pool,
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color",
               "order", "isCreatedState", "isAcknowledgedState", "isResolvedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Triggered', '#000000', 1, TRUE, FALSE, FALSE, NOW(), NOW())"#,
        &[alert_state_id, w.project],
    )
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', $1::text, '#000000', 1, NOW(), NOW())"#,
        &[alert_sev_id, w.project],
    )
    .await?;
    let alert_creator_rule = Rule::new("AlertOwnerRule", "Alert creator team rule", 15)
        .insert(&w)
        .await?;
    for tid in [w.team_b, team_other] {
        join(
            &w,
            "AlertOwnerRuleCreatorTeam",
            "alertOwnerRuleId",
            alert_creator_rule,
            "teamId",
            tid,
        )
        .await?;
    }
    let (status, _, alert_preview) = w
        .preview(
            "/alert",
            json!({ "title": "Disk full", "severityId": alert_sev_id.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{alert_preview}");
    assert_eq!(
        alert_preview,
        json!({ "rules": [{
            "ruleId": alert_creator_rule.to_string(),
            "ruleName": "Alert creator team rule",
            "userIds": [],
            "teamIds": [w.team_b.to_string()],
            "creatorTeamIds": [w.team_b.to_string()],
            "notifiesOwners": true,
        }]})
    );
    let created_alert = w
        .service
        .create_with(
            find_table("Alert").ok_or("Alert")?,
            CreateBy::new(
                object(json!({
                    "projectId": w.project.to_string(),
                    "title": "Disk full",
                    "alertSeverityId": alert_sev_id.to_string(),
                })),
                reader_props,
            ),
        )
        .await?
        .record;
    let alert_id = Uuid::parse_str(created_alert["_id"].as_str().ok_or("_id")?)?;
    let alert_teams: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "teamId", "isOwnerNotified" FROM "AlertOwnerTeam"
           WHERE "alertId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(alert_id)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(alert_teams, vec![(w.team_b, false)]);

    // Single `inheritNotify` across all matched inheriting rules:
    // disable earlier incident rules, then add Rule A (inherits monitors, notify=true) and
    // Rule B (inherits services, notify=false). Both inherited owners must be notified (`isOwnerNotified = false`).
    sqlx::query(r#"UPDATE "IncidentOwnerRule" SET "isEnabled" = FALSE WHERE "projectId" = $1"#)
        .bind(w.project)
        .execute(&w.pool)
        .await?;
    let monitor = w.monitor_owned_by(w.holder).await?;
    let service_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "serviceColor", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Billing API', $1::text, '#000000', NOW(), NOW())"#,
    )
    .bind(service_id)
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    exec(
        &w.pool,
        r#"INSERT INTO "ServiceOwnerUser" ("_id", "version", "projectId", "serviceId", "userId",
               "isOwnerNotified", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, FALSE, NOW(), NOW())"#,
        &[w.project, service_id, w.next_holder],
    )
    .await?;
    let _inh_mon_rule = Rule {
        inherits_monitor_owners: true,
        notify_owners: true,
        ..Rule::new("IncidentOwnerRule", "Inherit monitors loud", 10)
    }
    .insert(&w)
    .await?;
    let inh_svc_rule = Rule {
        notify_owners: false,
        ..Rule::new("IncidentOwnerRule", "Inherit services quiet", 5)
    }
    .insert(&w)
    .await?;
    sqlx::query(
        r#"UPDATE "IncidentOwnerRule" SET "inheritOwnersFromServices" = TRUE WHERE "_id" = $1"#,
    )
    .bind(inh_svc_rule)
    .execute(&w.pool)
    .await?;

    let inh_inc = w
        .service
        .create_with(
            find_table("Incident").ok_or("Incident")?,
            CreateBy::new(
                object(json!({
                    "projectId": w.project.to_string(),
                    "title": "Inherited notify check",
                    "incidentSeverityId": w.severity.to_string(),
                    "monitors": [{ "_id": monitor.to_string() }],
                    "services": [{ "_id": service_id.to_string() }],
                })),
                InteractionProps::root(),
            ),
        )
        .await?
        .record;
    let inh_inc_id = Uuid::parse_str(inh_inc["_id"].as_str().ok_or("_id")?)?;
    let mut inh_users: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "userId", "isOwnerNotified" FROM "IncidentOwnerUser"
           WHERE "incidentId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(inh_inc_id)
    .fetch_all(&w.pool)
    .await?;
    inh_users.sort();
    let mut expected_inh = vec![(w.holder, false), (w.next_holder, false)];
    expected_inh.sort();
    assert_eq!(
        inh_users, expected_inh,
        "inherited owners from both sources must be notified when any matched inheriting rule notifies"
    );
    Ok(())
}

/// Regression test for `#15467`: `POST /incident/subscriber-audience` against PostgreSQL + full
/// label-scoped `PgService` permissions, covering:
/// - full Node `IncidentSubscriberAudienceResult` shape (including all 5 channels: email, sms,
///   slack, microsoftTeams, webhook);
/// - monitor group reach (`MonitorGroupResource` -> `StatusPageResource.monitorGroupId`);
/// - subscriber restrictions (`limitSubscribersToPrivateUsers` + `allowedSubscriberEmailDomains`);
/// - scoped vs unscoped incidents and all 5 exclusion reasons (`OutsideIncidentScope`,
///   `OnlyShowsScopedIncidents`, `HidesIncidents`, `NotificationsOff`, `AlreadyNotified`);
/// - `selectedStatusPagesNotListingMonitors` (both with monitors and with zero monitors);
/// - `isHiddenFromStatusPages` for hidden / private incidents;
/// - label-scoped status page readability (`hiddenStatusPageCount`, omitting unreadable excluded
///   and non-listing pages);
/// - archived pages excluded altogether.
#[tokio::test]
async fn subscriber_audience_matches_node_shape_scope_restrictions_and_label_readability(
) -> TestResult {
    let Some((_database, w)) = world().await? else {
        return Ok(());
    };
    w.set_permissions(vec![grant("ProjectOwner", w.team_a, "Team A")]);

    let monitor = w.monitor_owned_by(w.holder).await?;
    let monitor_group = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Core Group', $1::text, NOW(), NOW())"#,
    )
    .bind(monitor_group)
    .bind(w.project)
    .execute(&w.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroupResource" ("_id", "version", "projectId", "monitorGroupId", "monitorId", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, $2, $3, NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(monitor_group)
    .bind(monitor)
    .execute(&w.pool)
    .await?;

    // Helper to create a StatusPage with specific flags + optional label.
    let insert_page = |name: &'static str,
                       send_notif: bool,
                       show_incidents: bool,
                       only_scoped: bool,
                       archived: bool,
                       limit_private: bool,
                       allowed_domains: Option<&'static str>,
                       label: Option<Uuid>| {
        let pool = w.pool.clone();
        let project = w.project;
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "StatusPage" (
                       "_id", "version", "projectId", "name", "slug",
                       "sendSubscriberNotifications", "showIncidentsOnStatusPage",
                       "onlyShowScopedIncidents", "isArchived",
                       "limitSubscribersToPrivateUsers", "allowedSubscriberEmailDomains",
                       "createdAt", "updatedAt"
                   )
                   VALUES ($1, 1, $2, $3, $1::text, $4, $5, $6, $7, $8, $9, NOW(), NOW())"#,
            )
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(send_notif)
            .bind(show_incidents)
            .bind(only_scoped)
            .bind(archived)
            .bind(limit_private)
            .bind(allowed_domains)
            .execute(&pool)
            .await?;
            if let Some(label_id) = label {
                sqlx::query(
                    r#"INSERT INTO "StatusPageLabel" ("statusPageId", "labelId") VALUES ($1, $2)"#,
                )
                .bind(id)
                .bind(label_id)
                .execute(&pool)
                .await?;
            }
            Ok::<Uuid, sqlx::Error>(id)
        }
    };

    // Pages:
    // - sp_payments: direct monitor, Payments label, allowed domains = "acme.com", all 5 channels
    // - sp_group_search: monitor via MonitorGroup, Search label (hidden from Payments-only reader)
    // - sp_quiet: direct monitor, sendSubscriberNotifications = false (Payments label)
    // - sp_hides: direct monitor, showIncidentsOnStatusPage = false (Payments label)
    // - sp_only_scoped: direct monitor, onlyShowScopedIncidents = true (Payments label)
    // - sp_private_only: direct monitor, limitSubscribersToPrivateUsers = true (Payments label)
    // - sp_unlinked_a & sp_unlinked_b: NOT listing monitor (Payments & Search labels)
    // - sp_archived: direct monitor, isArchived = true
    let sp_payments = insert_page(
        "Site 2 Payments",
        true,
        true,
        false,
        false,
        false,
        Some("acme.com"),
        Some(w.payments),
    )
    .await?;
    let sp_group_search = insert_page(
        "Site 10 Search",
        true,
        true,
        false,
        false,
        false,
        None,
        Some(w.search),
    )
    .await?;
    let sp_quiet = insert_page(
        "Site 3 Quiet",
        false,
        true,
        false,
        false,
        false,
        None,
        Some(w.payments),
    )
    .await?;
    let sp_hides = insert_page(
        "Site 4 Hides",
        true,
        false,
        false,
        false,
        false,
        None,
        Some(w.payments),
    )
    .await?;
    let sp_only_scoped = insert_page(
        "Site 5 Scoped Only",
        true,
        true,
        true,
        false,
        false,
        None,
        Some(w.payments),
    )
    .await?;
    let sp_private_only = insert_page(
        "Site 6 Private Subscribers",
        true,
        true,
        false,
        false,
        true,
        None,
        Some(w.payments),
    )
    .await?;
    let sp_unlinked_a = insert_page(
        "Site 1 Unlinked",
        true,
        true,
        false,
        false,
        false,
        None,
        Some(w.payments),
    )
    .await?;
    let sp_unlinked_b = insert_page(
        "Site 9 Unlinked Secret",
        true,
        true,
        false,
        false,
        false,
        None,
        Some(w.search),
    )
    .await?;
    let sp_archived = insert_page(
        "Site 7 Archived",
        true,
        true,
        false,
        true,
        false,
        None,
        Some(w.payments),
    )
    .await?;

    // Link direct monitor resources and one monitor-group resource.
    for sp in [
        sp_payments,
        sp_quiet,
        sp_hides,
        sp_only_scoped,
        sp_private_only,
        sp_archived,
    ] {
        sqlx::query(
            r#"INSERT INTO "StatusPageResource" (
                   "_id", "version", "projectId", "statusPageId", "monitorId",
                   "displayName", "order", "createdAt", "updatedAt"
               )
               VALUES (gen_random_uuid(), 1, $1, $2, $3, 'API', 1, NOW(), NOW())"#,
        )
        .bind(w.project)
        .bind(sp)
        .bind(monitor)
        .execute(&w.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" (
               "_id", "version", "projectId", "statusPageId", "monitorGroupId",
               "displayName", "order", "createdAt", "updatedAt"
           )
           VALUES (gen_random_uuid(), 1, $1, $2, $3, 'Core Group', 1, NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(sp_group_search)
    .bind(monitor_group)
    .execute(&w.pool)
    .await?;

    // Seed subscribers on sp_payments (testing all 5 channels + allowed domain + unconfirmed + unsubscribed).
    let insert_sub = |sp: Uuid,
                      email: Option<&'static str>,
                      phone: Option<&'static str>,
                      slack: Option<&'static str>,
                      teams: Option<&'static str>,
                      webhook: Option<&'static str>,
                      confirmed: bool,
                      unsubscribed: bool| {
        let pool = w.pool.clone();
        let project = w.project;
        async move {
            sqlx::query(
                r#"INSERT INTO "StatusPageSubscriber" (
                       "_id", "version", "projectId", "statusPageId",
                       "subscriberEmail", "subscriberPhone",
                       "slackIncomingWebhookUrl", "microsoftTeamsIncomingWebhookUrl",
                       "subscriberWebhook",
                       "isSubscriptionConfirmed", "isUnsubscribed",
                       "createdAt", "updatedAt"
                   )
                   VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, $5, $6, $7, $8, $9, NOW(), NOW())"#,
            )
            .bind(project)
            .bind(sp)
            .bind(email)
            .bind(phone)
            .bind(slack)
            .bind(teams)
            .bind(webhook)
            .bind(confirmed)
            .bind(unsubscribed)
            .execute(&pool)
            .await?;
            Ok::<(), sqlx::Error>(())
        }
    };
    // Allowed domain matches acme.com & subdomain eu.acme.com; blocks other.org!
    insert_sub(
        sp_payments,
        Some("alice@acme.com"),
        None,
        None,
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        Some("bob@eu.acme.com"),
        None,
        None,
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        Some("blocked@other.org"),
        None,
        None,
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        Some("unconfirmed@acme.com"),
        None,
        None,
        None,
        None,
        false,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        Some("unsub@acme.com"),
        None,
        None,
        None,
        None,
        true,
        true,
    )
    .await?;
    insert_sub(
        sp_payments,
        None,
        Some("+14155550101"),
        None,
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        None,
        None,
        Some("https://hooks.slack.com/services/T/B/X"),
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        None,
        None,
        None,
        Some("https://outlook.office.com/webhook/T"),
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_payments,
        None,
        None,
        None,
        None,
        Some("https://example.com/hook"),
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_group_search,
        Some("search@example.com"),
        None,
        None,
        None,
        None,
        true,
        false,
    )
    .await?;

    // Private-user-only page: only private user's email counts; outsider email and SMS are skipped!
    sqlx::query(
        r#"INSERT INTO "StatusPagePrivateUser" (
               "_id", "version", "projectId", "statusPageId", "email", "createdAt", "updatedAt"
           )
           VALUES (gen_random_uuid(), 1, $1, $2, 'vip@acme.com', NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(sp_private_only)
    .execute(&w.pool)
    .await?;
    insert_sub(
        sp_private_only,
        Some("VIP@acme.com"),
        None,
        None,
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_private_only,
        Some("stranger@acme.com"),
        None,
        None,
        None,
        None,
        true,
        false,
    )
    .await?;
    insert_sub(
        sp_private_only,
        None,
        Some("+14155550199"),
        None,
        None,
        None,
        true,
        false,
    )
    .await?;

    // 1. Unscoped draft with monitor:
    //    - notified: sp_payments (2 email, 1 sms, 1 slack, 1 teams, 1 webhook),
    //                sp_private_only (1 email, 0 sms),
    //                sp_group_search (1 email, via MonitorGroup!)
    //    - excluded: sp_quiet (NotificationsOff), sp_hides (HidesIncidents),
    //                sp_only_scoped (OnlyShowsScopedIncidents)
    //    - sp_archived omitted completely.
    let (status, headers, unscoped) = w
        .send(
            Method::POST,
            "/incident/subscriber-audience",
            &w.headers(),
            Some(json!({ "monitorIds": [monitor.to_string()], "statusPageIds": [] })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{unscoped}");
    assert_eq!(
        headers.get("cache-control").and_then(|v| v.to_str().ok()),
        Some("no-store, no-cache, must-revalidate, private")
    );
    assert_eq!(
        unscoped,
        json!({
            "hasMonitors": true,
            "isScoped": false,
            "isHiddenFromStatusPages": false,
            "statusPages": [
                {
                    "statusPageId": sp_payments.to_string(),
                    "name": "Site 2 Payments",
                    "subscriberCounts": { "email": 2, "sms": 1, "slack": 1, "microsoftTeams": 1, "webhook": 1 }
                },
                {
                    "statusPageId": sp_private_only.to_string(),
                    "name": "Site 6 Private Subscribers",
                    "subscriberCounts": { "email": 1, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
                },
                {
                    "statusPageId": sp_group_search.to_string(),
                    "name": "Site 10 Search",
                    "subscriberCounts": { "email": 1, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
                }
            ],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [
                { "statusPageId": sp_quiet.to_string(), "name": "Site 3 Quiet", "reason": "NotificationsOff" },
                { "statusPageId": sp_hides.to_string(), "name": "Site 4 Hides", "reason": "HidesIncidents" },
                { "statusPageId": sp_only_scoped.to_string(), "name": "Site 5 Scoped Only", "reason": "OnlyShowsScopedIncidents" }
            ],
            "selectedStatusPagesNotListingMonitors": []
        })
    );

    // 2. Scoped saved incident (private -> isHiddenFromStatusPages = true), scoped to:
    //    sp_payments (already notified), sp_only_scoped (now IN scope!), sp_group_search,
    //    sp_unlinked_a, sp_unlinked_b.
    //    sp_quiet, sp_hides, sp_private_only are OutsideIncidentScope!
    let inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" (
               "_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId",
               "incidentNumber", "incidentNumberWithPrefix",
               "isVisibleOnStatusPage", "isPrivate", "isScopedToStatusPages",
               "statusPagesNotifiedOnCreation",
               "createdAt", "updatedAt"
           )
           VALUES ($1, 1, $2, 'Scoped Incident', $1::text, $3, $4, 42, 'INC-42',
                   TRUE, TRUE, TRUE, $5, NOW(), NOW())"#,
    )
    .bind(inc_id)
    .bind(w.project)
    .bind(w.state_id)
    .bind(w.severity)
    .bind(json!([sp_payments.to_string()]))
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"INSERT INTO "IncidentMonitor" ("incidentId", "monitorId") VALUES ($1, $2)"#)
        .bind(inc_id)
        .bind(monitor)
        .execute(&w.pool)
        .await?;
    for sp in [
        sp_payments,
        sp_only_scoped,
        sp_group_search,
        sp_unlinked_a,
        sp_unlinked_b,
    ] {
        sqlx::query(
            r#"INSERT INTO "IncidentStatusPage" ("incidentId", "statusPageId") VALUES ($1, $2)"#,
        )
        .bind(inc_id)
        .bind(sp)
        .execute(&w.pool)
        .await?;
    }

    let (status, _, retry_owner) = w
        .send(
            Method::POST,
            "/incident/subscriber-audience",
            &w.headers(),
            Some(json!({
                "incidentId": inc_id.to_string(),
                "excludeStatusPagesNotifiedOnCreation": true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{retry_owner}");
    assert_eq!(
        retry_owner,
        json!({
            "hasMonitors": true,
            "isScoped": true,
            "isHiddenFromStatusPages": true,
            "statusPages": [
                {
                    "statusPageId": sp_only_scoped.to_string(),
                    "name": "Site 5 Scoped Only",
                    "subscriberCounts": { "email": 0, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
                },
                {
                    "statusPageId": sp_group_search.to_string(),
                    "name": "Site 10 Search",
                    "subscriberCounts": { "email": 1, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
                }
            ],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [
                { "statusPageId": sp_payments.to_string(), "name": "Site 2 Payments", "reason": "AlreadyNotified" },
                { "statusPageId": sp_quiet.to_string(), "name": "Site 3 Quiet", "reason": "OutsideIncidentScope" },
                { "statusPageId": sp_hides.to_string(), "name": "Site 4 Hides", "reason": "OutsideIncidentScope" },
                { "statusPageId": sp_private_only.to_string(), "name": "Site 6 Private Subscribers", "reason": "OutsideIncidentScope" }
            ],
            "selectedStatusPagesNotListingMonitors": [
                { "statusPageId": sp_unlinked_a.to_string(), "name": "Site 1 Unlinked" },
                { "statusPageId": sp_unlinked_b.to_string(), "name": "Site 9 Unlinked Secret" }
            ]
        })
    );

    // 3. Label-scoped caller: holds CreateIncidentPublicNote + ReadProjectIncident + owner of the
    //    private incident, and ReadProjectStatusPage ONLY on the Payments label (NOT Search).
    //    - sp_group_search (Search label) is NOT named in statusPages -> hiddenStatusPageCount == 1!
    //    - sp_unlinked_b (Search label) is omitted from selectedStatusPagesNotListingMonitors!
    sqlx::query(
        r#"INSERT INTO "IncidentOwnerUser" (
               "_id", "version", "projectId", "incidentId", "userId",
               "isOwnerNotified", "createdAt", "updatedAt"
           )
           VALUES (gen_random_uuid(), 1, $1, $2, $3, TRUE, NOW(), NOW())"#,
    )
    .bind(w.project)
    .bind(inc_id)
    .bind(w.reader)
    .execute(&w.pool)
    .await?;
    w.set_permissions(vec![
        grant("CreateIncidentPublicNote", w.team_a, "Team A"),
        grant("ReadProjectIncident", w.team_a, "Team A"),
        UserPermission::allow("ReadProjectStatusPage")
            .with_team(w.team_a.to_string(), Some("Team A"))
            .with_labels(vec![w.payments.to_string()]),
    ]);

    let (status, _, label_scoped) = w
        .send(
            Method::POST,
            "/incident/subscriber-audience",
            &w.headers(),
            Some(json!({
                "incidentId": inc_id.to_string(),
                "excludeStatusPagesNotifiedOnCreation": true
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{label_scoped}");
    assert_eq!(label_scoped["hiddenStatusPageCount"], 1);
    assert_eq!(
        label_scoped["statusPages"],
        json!([{
            "statusPageId": sp_only_scoped.to_string(),
            "name": "Site 5 Scoped Only",
            "subscriberCounts": { "email": 0, "sms": 0, "slack": 0, "microsoftTeams": 0, "webhook": 0 }
        }])
    );
    assert_eq!(
        label_scoped["selectedStatusPagesNotListingMonitors"],
        json!([{
            "statusPageId": sp_unlinked_a.to_string(),
            "name": "Site 1 Unlinked"
        }])
    );

    // 4. Draft with NO monitors and picked status pages: names only readable picked pages!
    let (status, _, no_monitors) = w
        .send(
            Method::POST,
            "/incident/subscriber-audience",
            &w.headers(),
            Some(json!({
                "monitorIds": [],
                "statusPageIds": [sp_payments.to_string(), sp_unlinked_a.to_string(), sp_unlinked_b.to_string()]
            })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{no_monitors}");
    assert_eq!(
        no_monitors,
        json!({
            "hasMonitors": false,
            "isScoped": true,
            "isHiddenFromStatusPages": false,
            "statusPages": [],
            "hiddenStatusPageCount": 0,
            "excludedStatusPages": [],
            "selectedStatusPagesNotListingMonitors": [
                { "statusPageId": sp_unlinked_a.to_string(), "name": "Site 1 Unlinked" },
                { "statusPageId": sp_payments.to_string(), "name": "Site 2 Payments" }
            ]
        })
    );

    Ok(())
}
