//! Who reads OneUptime AI's runs and the pull requests they opened (#14521), asked as the
//! Dashboard asks: through the API (`BaseApiRouter`) over this crate's hooks, by people signed in
//! with sessions `PgAuthResolver` reads from rows written as Node writes them.
//!
//! - `AIRun`: people read the project's code fixes and their own runs, never those about a
//!   private incident they do not see; a run created through the API is refused while a product
//!   it works on is off, carries the incidents its request names, and a code fix is numbered.
//! - `AIAgentTaskPullRequest`: a pull request is shown, changed or deleted only for people who may
//!   see the run that opened it and every incident it carries; a person records one only for a run
//!   they may read, and only in a repository they may edit.

use axum::body::Body;
use axum::Router;
use chrono::Utc;
use http::{Method, Request, StatusCode};
use http_body_util::BodyExt as _;
use ou_ai::code_task::CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE;
use ou_ai::hooks::{
    AI_RUNS_ARE_PERSONAL_MESSAGE, PULL_REQUEST_AI_RUN_NOT_FOUND_MESSAGE,
    PULL_REQUEST_REPOSITORY_REFUSED_MESSAGE,
};
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings};
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{PgHookRegistry, PgServiceConfig, SqlxPgExecutor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// What the server signs sessions and encrypts columns with, here.
const SECRET: &str = concat!("ai-", "run-", "reads-", "secret");

/// The longest one request may take before the test gives up on it.
const ASK_BOUND: Duration = Duration::from_secs(60);

pub(crate) fn api_on(pool: &PgPool) -> TestResult<Router> {
    let mut hooks = PgHookRegistry::new();
    ou_ai::hooks::register_model_hooks(&mut hooks, &ServerProductsSource::default())?;
    let settings = PgAuthSettings {
        encryption_secret: Some(SECRET.to_string()),
        previous_encryption_secret: None,
        billing_enabled: false,
        subscription_plans: Vec::new(),
        mcp_oauth_enabled: false,
        enterprise_edition: false,
    };
    Ok(BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: Arc::new(PgAuthResolver::with_signing_key(
            pool.clone(),
            settings,
            SECRET.to_string(),
        )),
        service_config: PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            hooks,
            ..PgServiceConfig::default()
        },
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    }))
}

/// Rows written as Node writes them.
pub(crate) struct Rows<'a> {
    pub(crate) pool: &'a PgPool,
}

impl Rows<'_> {
    pub(crate) async fn project(&self) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(id)
        .bind(format!("acme-{}", id.simple()))
        .execute(self.pool)
        .await?;
        Ok(id)
    }

    pub(crate) async fn person(&self, is_master_admin: bool) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin")
            VALUES ($1, 1, 'Someone', $2, $3, $4)"#,
        )
        .bind(id)
        .bind(format!("{}@example.com", id.simple()))
        .bind(id.simple().to_string())
        .bind(is_master_admin)
        .execute(self.pool)
        .await?;
        Ok(id)
    }

    /// `user`, on a team of `project` of their own that is given `permission`.
    pub(crate) async fn member(&self, project: Uuid, user: Uuid, permission: &str) -> TestResult {
        let team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Team', $3)"#,
        )
        .bind(team)
        .bind(project)
        .bind(team.simple().to_string())
        .execute(self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
            VALUES ($1, 1, $2, $3, $4, true)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .execute(self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
            VALUES ($1, 1, $2, $3, $4, false, 'All')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(permission)
        .execute(self.pool)
        .await?;
        Ok(())
    }

    pub(crate) async fn signed_in(&self, user: Uuid, is_master_admin: bool) -> TestResult<String> {
        let session = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken", "refreshTokenExpiresAt", "isRevoked")
            VALUES ($1, 1, $2, $3, now() + interval '1 day', false)"#,
        )
        .bind(session)
        .bind(user)
        .bind(session.to_string())
        .execute(self.pool)
        .await?;
        Ok(sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: user.to_string(),
                email: format!("{}@example.com", user.simple()),
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            Utc::now().timestamp() - 1,
            900,
        ))
    }

    /// An incident of `project`, private or not, owned by `owner`.
    pub(crate) async fn incident(
        &self,
        project: Uuid,
        is_private: bool,
        owner: Option<Uuid>,
    ) -> TestResult<Uuid> {
        let (state, severity, id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ($1, 1, $2, 'Identified', $3, '#ff0000', 1)"#,
        )
        .bind(state)
        .bind(project)
        .bind(format!("identified-{}", state.simple()))
        .execute(self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
            VALUES ($1, 1, $2, 'Major', $3, '#ff0000', 1)"#,
        )
        .bind(severity)
        .bind(project)
        .bind(format!("major-{}", severity.simple()))
        .execute(self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "isPrivate")
            VALUES ($1, 1, $2, 'Checkout is down', $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(project)
        .bind(format!("incident-{}", id.simple()))
        .bind(state)
        .bind(severity)
        .bind(is_private)
        .execute(self.pool)
        .await?;
        if let Some(owner) = owner {
            sqlx::query(
                r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId")
                VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(id)
            .bind(owner)
            .execute(self.pool)
            .await?;
        }
        Ok(id)
    }

    /// An AI run of `project`, of `run_type`, asked by `user` (or by no one), with `columns`.
    async fn run(
        &self,
        project: Uuid,
        run_type: &str,
        user: Option<Uuid>,
        about: &[(&str, Value)],
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIRun" ("_id", "version", "projectId", "runType", "status", "userId")
            VALUES ($1, 1, $2, $3, 'Completed', $4)"#,
        )
        .bind(id)
        .bind(project)
        .bind(run_type)
        .bind(user)
        .execute(self.pool)
        .await?;
        for (column, value) in about {
            let sql = match value {
                Value::Array(_) => {
                    format!(r#"UPDATE "AIRun" SET "{column}" = $2::jsonb WHERE "_id" = $1"#)
                }
                _ => format!(r#"UPDATE "AIRun" SET "{column}" = $2::uuid WHERE "_id" = $1"#),
            };
            let query = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(id);
            let query = match value {
                Value::Array(_) => query.bind(sqlx::types::Json(value.clone())),
                _ => query.bind(value.as_str().map(Uuid::parse_str).transpose()?),
            };
            query.execute(self.pool).await?;
        }
        Ok(id)
    }

    /// A pull request of `project` opened by the run `run` (or by none), carrying `incidents`.
    async fn pull_request(
        &self,
        project: Uuid,
        run: Option<Uuid>,
        incidents: Option<Value>,
    ) -> TestResult<Uuid> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "AIAgentTaskPullRequest" ("_id", "version", "projectId", "title", "pullRequestState", "aiRunId", "carriedIncidentIds")
            VALUES ($1, 1, $2, 'Fix the checkout', 'open', $3, $4)"#,
        )
        .bind(id)
        .bind(project)
        .bind(run)
        .bind(incidents.map(sqlx::types::Json))
        .execute(self.pool)
        .await?;
        Ok(id)
    }
}

pub(crate) async fn ask(
    api: &Router,
    method: Method,
    uri: &str,
    token: &str,
    project: Option<Uuid>,
    body: Value,
) -> TestResult<(StatusCode, Value)> {
    let mut request = Request::builder()
        .method(method)
        .uri(uri)
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", "application/json");
    if let Some(project) = project {
        request = request.header("tenantid", project.to_string());
    }
    let request = request.body(Body::from(serde_json::to_vec(&body)?))?;
    let response = tokio::time::timeout(ASK_BOUND, api.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = tokio::time::timeout(ASK_BOUND, response.into_body().collect())
        .await??
        .to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, body))
}

/// The ids a list answered, sorted.
pub(crate) fn listed(body: &Value) -> Vec<String> {
    let mut ids: Vec<String> = body["data"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| row["_id"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    ids.sort();
    ids
}

fn sorted(ids: &[Uuid]) -> Vec<String> {
    let mut ids: Vec<String> = ids.iter().map(Uuid::to_string).collect();
    ids.sort();
    ids
}

/// A project with a private incident owned by one member and a public one, and the AI runs and
/// pull requests about them that Node's rule shows each reader or keeps from them.
struct World {
    project: Uuid,
    private_incident: Uuid,
    public_incident: Uuid,
    member: Uuid,
    owner: Uuid,
    admin: Uuid,
    /// A code fix of the private incident.
    private_fix: Uuid,
    /// A code fix of nothing private.
    fix: Uuid,
    /// The member's own chat.
    members_chat: Uuid,
    /// The owner's own chat.
    owners_chat: Uuid,
    /// An investigation of the public incident, which OneUptime started.
    investigation: Uuid,
    /// A reply in the private incident's fix task.
    private_reply: Uuid,
    /// A code fix carrying the private incident as context.
    carrying_fix: Uuid,
    /// The pull request the private incident's fix opened.
    private_pull_request: Uuid,
    /// The pull request the other fix opened.
    pull_request: Uuid,
    /// A pull request a chat opened, carrying the private incident.
    carrying_pull_request: Uuid,
    /// A pull request the member's own chat opened.
    chat_pull_request: Uuid,
}

async fn world(rows: &Rows<'_>) -> TestResult<World> {
    let project = rows.project().await?;
    let (member, owner, admin) = (
        rows.person(false).await?,
        rows.person(false).await?,
        rows.person(false).await?,
    );
    rows.member(project, member, "ProjectMember").await?;
    rows.member(project, owner, "ProjectMember").await?;
    rows.member(project, admin, "ProjectAdmin").await?;
    let private_incident = rows.incident(project, true, Some(owner)).await?;
    let public_incident = rows.incident(project, false, None).await?;
    let about_private = [("triggeredByIncidentId", json!(private_incident.to_string()))];
    let private_fix = rows.run(project, "CodeFix", None, &about_private).await?;
    let fix = rows.run(project, "CodeFix", Some(member), &[]).await?;
    let members_chat = rows.run(project, "Chat", Some(member), &[]).await?;
    let owners_chat = rows.run(project, "Chat", Some(owner), &[]).await?;
    let investigation = rows
        .run(
            project,
            "Investigation",
            None,
            &[("triggeredByIncidentId", json!(public_incident.to_string()))],
        )
        .await?;
    let private_reply = rows
        .run(
            project,
            "CodeFix",
            Some(owner),
            &[("codeTaskId", json!(private_fix.to_string()))],
        )
        .await?;
    let carrying_fix = rows
        .run(
            project,
            "CodeFix",
            None,
            &[("carriedIncidentIds", json!([private_incident.to_string()]))],
        )
        .await?;
    let private_pull_request = rows.pull_request(project, Some(private_fix), None).await?;
    let pull_request = rows.pull_request(project, Some(fix), None).await?;
    let carrying_pull_request = rows
        .pull_request(project, None, Some(json!([private_incident.to_string()])))
        .await?;
    let chat_pull_request = rows.pull_request(project, Some(members_chat), None).await?;
    Ok(World {
        project,
        private_incident,
        public_incident,
        member,
        owner,
        admin,
        private_fix,
        fix,
        members_chat,
        owners_chat,
        investigation,
        private_reply,
        carrying_fix,
        private_pull_request,
        pull_request,
        carrying_pull_request,
        chat_pull_request,
    })
}

#[tokio::test]
async fn people_read_the_projects_code_fixes_and_their_own_runs_never_those_of_private_incidents(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let rows = Rows { pool: &pool };
    let w = world(&rows).await?;
    let list = |token: String| {
        let api = api.clone();
        async move {
            ask(
                &api,
                Method::POST,
                "/api/ai-run/get-list",
                &token,
                Some(w.project),
                json!({ "query": {}, "select": { "runType": true }, "limit": 50 }),
            )
            .await
        }
    };

    // A member: the project's code fixes about nothing private, and their own chat.
    let (status, body) = list(rows.signed_in(w.member, false).await?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(listed(&body), sorted(&[w.fix, w.members_chat]), "{body}");
    assert_eq!(body["count"], json!(2), "{body}");

    // The private incident's owner: its fix, its task's reply and the fix carrying it too, and
    // their own chat - never the member's.
    let (status, body) = list(rows.signed_in(w.owner, false).await?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        listed(&body),
        sorted(&[
            w.private_fix,
            w.fix,
            w.owners_chat,
            w.private_reply,
            w.carrying_fix
        ]),
        "{body}"
    );

    // A Project Admin sees every private incident, but nobody's chat.
    let (status, body) = list(rows.signed_in(w.admin, false).await?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        listed(&body),
        sorted(&[w.private_fix, w.fix, w.private_reply, w.carrying_fix]),
        "{body}"
    );

    // One run by its id, and a count, are held to the same.
    let member = rows.signed_in(w.member, false).await?;
    let (status, body) = ask(
        &api,
        Method::POST,
        &format!("/api/ai-run/{}/get-item", w.private_fix),
        &member,
        Some(w.project),
        json!({ "select": { "runType": true } }),
    )
    .await?;
    assert!(
        status == StatusCode::NOT_FOUND || body.is_null() || body == json!({}),
        "{status} {body}"
    );
    let (status, body) = ask(
        &api,
        Method::POST,
        "/api/ai-run/count",
        &member,
        Some(w.project),
        json!({ "query": { "runType": "CodeFix" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], json!(1), "{body}");

    // A master admin reads every run.
    let master_admin = rows.person(true).await?;
    let (status, body) = list(rows.signed_in(master_admin, true).await?).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["count"], json!(7), "{body}");
    assert!(listed(&body).contains(&w.investigation.to_string()));
    Ok(())
}

#[tokio::test]
async fn an_ai_pull_request_is_shown_changed_or_deleted_only_for_those_who_may_see_its_run(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let rows = Rows { pool: &pool };
    let w = world(&rows).await?;
    let member = rows.signed_in(w.member, false).await?;
    let base = "/api/ai-agent-task-pull-request";

    let (status, body) = ask(
        &api,
        Method::POST,
        &format!("{base}/get-list"),
        &member,
        Some(w.project),
        json!({ "query": {}, "select": { "title": true } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        listed(&body),
        sorted(&[w.pull_request, w.chat_pull_request]),
        "{body}"
    );
    assert_eq!(body["count"], json!(2), "{body}");

    // The owner of the private incident sees its pull requests, not the member's chat's.
    let owner = rows.signed_in(w.owner, false).await?;
    let (status, body) = ask(
        &api,
        Method::POST,
        &format!("{base}/get-list"),
        &owner,
        Some(w.project),
        json!({ "query": {}, "select": { "title": true } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        listed(&body),
        sorted(&[
            w.private_pull_request,
            w.pull_request,
            w.carrying_pull_request
        ]),
        "{body}"
    );

    // The member may not change or delete one they may not see: it is not found, and stays.
    for pull_request in [w.private_pull_request, w.carrying_pull_request] {
        let (status, body) = ask(
            &api,
            Method::PUT,
            &format!("{base}/{pull_request}"),
            &member,
            Some(w.project),
            json!({ "data": { "title": "Renamed" } }),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
        let (status, body) = ask(
            &api,
            Method::DELETE,
            &format!("{base}/{pull_request}"),
            &member,
            Some(w.project),
            json!({}),
        )
        .await?;
        assert_eq!(status, StatusCode::NOT_FOUND, "{body}");
    }
    let kept: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT "title", "deletedAt" IS NULL FROM "AIAgentTaskPullRequest"
           WHERE "_id" = ANY($1) ORDER BY "_id""#,
    )
    .bind(vec![w.private_pull_request, w.carrying_pull_request])
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        kept,
        vec![("Fix the checkout".to_string(), true); 2],
        "the pull requests are as they were"
    );
    // One they see they change.
    let (status, body) = ask(
        &api,
        Method::PUT,
        &format!("{base}/{}", w.pull_request),
        &member,
        Some(w.project),
        json!({ "data": { "title": "Renamed" } }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");

    // A person records a pull request only for a run they may read.
    let record = |run: Uuid| {
        json!({ "data": {
            "projectId": w.project.to_string(),
            "title": "Recorded",
            "pullRequestState": "open",
            "aiRunId": run.to_string(),
        } })
    };
    let (status, body) = ask(
        &api,
        Method::POST,
        base,
        &member,
        Some(w.project),
        record(w.private_fix),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        body["error"],
        json!(PULL_REQUEST_AI_RUN_NOT_FOUND_MESSAGE),
        "{body}"
    );
    let (status, body) = ask(
        &api,
        Method::POST,
        base,
        &member,
        Some(w.project),
        record(w.fix),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let _ = (
        w.private_incident,
        w.public_incident,
        w.owners_chat,
        w.admin,
    );
    Ok(())
}

/// OneUptime AI works on the pull requests recorded for it, so recording one takes what asking AI
/// to work in its repository takes: permission to edit the repository. Somebody who may only read
/// it records none there, also not for a run they may read, or naming the repository by its
/// relation. Whoever records one, a server admin too, it is kept under the names its repository has
/// at its Git host, whatever names were sent. One that names no repository is a record alone.
#[tokio::test]
async fn an_ai_pull_request_is_recorded_only_in_a_repository_its_creator_may_edit() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let rows = Rows { pool: &pool };
    let w = world(&rows).await?;
    let repository = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CodeRepository" ("_id", "version", "projectId", "name", "slug",
               "repositoryHostedAt", "organizationName", "repositoryName", "mainBranchName")
           VALUES ($1, 1, $2, 'web', $1::text, 'GitHub', 'acme', 'web', 'main')"#,
    )
    .bind(repository)
    .bind(w.project)
    .execute(&pool)
    .await?;
    let person = async |permissions: &[&str]| -> TestResult<String> {
        let person = rows.person(false).await?;
        for permission in permissions {
            rows.member(w.project, person, permission).await?;
        }
        rows.signed_in(person, false).await
    };
    let reader = person(&["CreateProjectAIAgentTask", "ReadCodeRepository"]).await?;
    let editor = person(&[
        "CreateProjectAIAgentTask",
        "ReadCodeRepository",
        "EditCodeRepository",
    ])
    .await?;
    let admin = rows.person(true).await?;
    let admin = rows.signed_in(admin, true).await?;

    let by_id = json!({ "codeRepositoryId": repository });
    let by_relation = json!({ "codeRepository": { "_id": repository } });
    let for_a_run = json!({ "codeRepositoryId": repository, "aiRunId": w.fix });
    for (token, names, is_recorded) in [
        (&reader, &by_id, false),
        (&reader, &by_relation, false),
        (&reader, &for_a_run, false),
        (&reader, &json!({}), true),
        (&editor, &by_id, true),
        (&editor, &by_relation, true),
        (&editor, &for_a_run, true),
        (&admin, &by_id, true),
    ] {
        let mut pull_request = json!({
            "projectId": w.project, "title": "Fix the login", "pullRequestState": "open",
            "pullRequestNumber": 7, "headRefName": "a-colleagues-branch",
            "pullRequestUrl": "https://github.com/acme/web/pull/7",
            "repoOrganizationName": "acme-labs", "repoName": "payroll",
        });
        for (name, value) in names.as_object().into_iter().flatten() {
            pull_request[name] = value.clone();
        }
        let (status, body) = ask(
            &api,
            Method::POST,
            "/api/ai-agent-task-pull-request",
            token,
            Some(w.project),
            json!({ "data": pull_request }),
        )
        .await?;
        if is_recorded {
            assert_eq!(status, StatusCode::OK, "{names}: {body}");
        } else {
            assert_eq!(
                (status, body["error"].clone()),
                (
                    StatusCode::UNPROCESSABLE_ENTITY,
                    json!(PULL_REQUEST_REPOSITORY_REFUSED_MESSAGE)
                ),
                "{names}"
            );
        }
    }
    let stored: Vec<(Option<Uuid>, String, String)> = sqlx::query_as(
        r#"SELECT "codeRepositoryId", "repoOrganizationName", "repoName"
             FROM "AIAgentTaskPullRequest"
            WHERE "title" = 'Fix the login' ORDER BY "createdAt""#,
    )
    .fetch_all(&pool)
    .await?;
    let alone = (None, "acme-labs".to_string(), "payroll".to_string());
    let of_web = (Some(repository), "acme".to_string(), "web".to_string());
    assert_eq!(
        stored,
        [
            alone,
            of_web.clone(),
            of_web.clone(),
            of_web.clone(),
            of_web
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_run_created_through_the_api_is_refused_while_its_product_is_off_carries_its_records_and_is_numbered(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let rows = Rows { pool: &pool };
    let w = world(&rows).await?;
    let master_admin = rows.person(true).await?;
    let token = rows.signed_in(master_admin, true).await?;
    let create = |data: Value| {
        let (api, token) = (api.clone(), token.clone());
        async move {
            ask(
                &api,
                Method::POST,
                "/api/ai-run",
                &token,
                Some(w.project),
                json!({ "data": data }),
            )
            .await
        }
    };

    // A code fix's first turn takes the project's next task number.
    let (status, body) = create(json!({
        "projectId": w.project.to_string(),
        "runType": "CodeFix",
        "status": "Queued",
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let first = Uuid::parse_str(body["_id"].as_str().ok_or("an id")?)?;
    let number: Option<i32> =
        sqlx::query_scalar(r#"SELECT "taskNumber" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(first)
            .fetch_one(&pool)
            .await?;
    assert_eq!(number, Some(1));

    // A reply carries the incidents its request names, adds them to its task, and takes none.
    let (status, body) = create(json!({
        "projectId": w.project.to_string(),
        "runType": "CodeFix",
        "status": "Queued",
        "codeTaskId": w.fix.to_string(),
        "taskContext": { "request": { "context": [
            { "type": "Incident", "recordId": w.public_incident.to_string().to_uppercase() },
            { "type": "Note", "text": "the stack" },
        ] } },
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reply = Uuid::parse_str(body["_id"].as_str().ok_or("an id")?)?;
    let (carried, number): (Option<Value>, Option<i32>) = sqlx::query_as(
        r#"SELECT "carriedIncidentIds", "taskNumber" FROM "AIRun" WHERE "_id" = $1"#,
    )
    .bind(reply)
    .fetch_one(&pool)
    .await?;
    assert_eq!(carried, Some(json!([w.public_incident.to_string()])));
    assert_eq!(number, None);
    let task_carries: Option<Value> =
        sqlx::query_scalar(r#"SELECT "carriedIncidentIds" FROM "AIRun" WHERE "_id" = $1"#)
            .bind(w.fix)
            .fetch_one(&pool)
            .await?;
    assert_eq!(task_carries, Some(json!([w.public_incident.to_string()])));
    let counter: i32 =
        sqlx::query_scalar(r#"SELECT "aiRunCounter" FROM "Project" WHERE "_id" = $1"#)
            .bind(w.project)
            .fetch_one(&pool)
            .await?;
    assert_eq!(counter, 1);

    // With Code switched off on the server, no code fix is written.
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "version", "serverProducts")
           VALUES ('00000000-0000-0000-0000-000000000000', 1, $1)
           ON CONFLICT ("_id") DO UPDATE SET "serverProducts" = EXCLUDED."serverProducts""#,
    )
    .bind(sqlx::types::Json(json!({ "off": ["code"] })))
    .execute(&pool)
    .await?;
    let before: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&pool)
        .await?;
    let (status, body) = create(json!({
        "projectId": w.project.to_string(),
        "runType": "CodeFix",
        "status": "Queued",
    }))
    .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{body}");
    assert_eq!(
        body["error"],
        json!("Code is switched off on this server. A server admin can switch it on in Admin Dashboard > Settings > Products. Nothing was deleted."),
        "{body}"
    );
    let after: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "AIRun""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(before, after);
    // A chat is not Code's: it is still written.
    let (status, body) = create(json!({
        "projectId": w.project.to_string(),
        "runType": "Chat",
        "status": "Queued",
        "userId": master_admin.to_string(),
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

/// One fix at a time of the same problem, whoever asks for it: a second run for an incident that
/// is being fixed is refused, a reply to the fix keeps it on its way, and it is over once every
/// turn of its task has ended.
#[tokio::test]
async fn a_second_fix_of_a_problem_waits_for_the_first_to_end() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let rows = Rows { pool: &pool };
    let w = world(&rows).await?;
    let master_admin = rows.person(true).await?;
    let token = rows.signed_in(master_admin, true).await?;
    let create = |more: Value| {
        let (api, token) = (api.clone(), token.clone());
        async move {
            let mut data = json!({
                "projectId": w.project.to_string(), "runType": "CodeFix", "status": "Queued",
            });
            for (column, value) in more.as_object().into_iter().flatten() {
                data[column] = value.clone();
            }
            let body = json!({ "data": data });
            ask(
                &api,
                Method::POST,
                "/api/ai-run",
                &token,
                Some(w.project),
                body,
            )
            .await
        }
    };
    let ended = |run: Uuid| {
        let pool = pool.clone();
        async move {
            sqlx::query(r#"UPDATE "AIRun" SET "status" = 'Completed' WHERE "_id" = $1"#)
                .bind(run)
                .execute(&pool)
                .await
        }
    };
    let of_the_incident = json!({
        "codeFixTaskType": "FixFromIncident",
        "triggeredByIncidentId": w.public_incident.to_string(),
    });
    let already = json!(
        "OneUptime AI is already writing a fix pull request for this incident. Follow it in Code."
    );

    // Asked twice at once, one is written.
    let (one, other) = tokio::join!(
        create(of_the_incident.clone()),
        create(of_the_incident.clone())
    );
    let mut answers = [one?, other?];
    answers.sort_by_key(|(status, _)| *status != StatusCode::OK);
    let (written, refused) = (&answers[0], &answers[1]);
    assert_eq!(written.0, StatusCode::OK, "{}", written.1);
    assert_eq!(
        (refused.0, &refused.1["error"]),
        (StatusCode::BAD_REQUEST, &already)
    );
    let fix = Uuid::parse_str(written.1["_id"].as_str().ok_or("an id")?)?;

    // A fix of something else, and a reply to this one, are not held up by it.
    let (status, body) = create(json!({
        "codeFixTaskType": "FixPerformance", "taskContext": { "traceId": "4bf92f3577b34da6" },
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let (status, body) = create(json!({
        "codeFixTaskType": "CodeRequest", "codeTaskId": fix.to_string(),
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let reply = Uuid::parse_str(body["_id"].as_str().ok_or("an id")?)?;

    // The reply is the fix still on its way.
    ended(fix).await?;
    let mut again = of_the_incident.clone();
    again["codeTaskId"] = json!(fix.to_string());
    for (asked, words) in [
        (of_the_incident.clone(), already),
        (
            again.clone(),
            json!(CODE_TASK_TRY_AGAIN_FIX_ON_ITS_WAY_MESSAGE),
        ),
    ] {
        let (status, body) = create(asked).await?;
        assert_eq!((status, &body["error"]), (StatusCode::BAD_REQUEST, &words));
    }
    ended(reply).await?;
    let (status, body) = create(again).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    Ok(())
}

#[tokio::test]
async fn someone_signed_in_as_no_person_reads_no_ai_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let api = api_on(&pool)?;
    let rows = Rows { pool: &pool };
    let w = world(&rows).await?;
    let key = Uuid::new_v4();
    let key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "expiresAt", "apiKey", "isEnabled")
           VALUES ($1, 1, $2, 'CI', $3, now() + interval '1 year',
               encode(sha256(convert_to($4 || $5, 'UTF8')), 'hex'), true)"#,
    )
    .bind(key_id)
    .bind(w.project)
    .bind(key_id.simple().to_string())
    .bind(SECRET)
    .bind(key.to_string())
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "apiKeyId", "projectId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectMember', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(key_id)
    .bind(w.project)
    .execute(&pool)
    .await?;
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/ai-run/get-list")
        .header("apikey", key.to_string())
        .header("tenantid", w.project.to_string())
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(
            &json!({ "query": {}, "select": { "runType": true } }),
        )?))?;
    let response = tokio::time::timeout(ASK_BOUND, api.clone().oneshot(request)).await??;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body: Value = serde_json::from_slice(&bytes)?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
    assert_eq!(body["error"], json!(AI_RUNS_ARE_PERSONAL_MESSAGE), "{body}");
    Ok(())
}
