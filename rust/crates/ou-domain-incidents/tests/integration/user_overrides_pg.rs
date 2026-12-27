//! User overrides through the CRUD API (`/api/on-call-duty-policy-user-override`), over Node's
//! tables: what Node's `OnCallDutyPolicyUserOverrideService` held an add, an edit and a delete
//! to, and what it told - each refusal in Node's words and status, the policy's feed and
//! channels, and whoever it puts on call, at once.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_cache::redis_semaphore::Semaphore;
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::RecordedChannels;
use ou_db_pg::workspace_messaging::{
    WorkspaceAccount, WorkspaceMessage, WorkspaceMessaging, WorkspaceType, WorkspaceUpdateKind,
};
use ou_db_pg::{
    relation_id, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, GLOBAL_USER_OVERRIDE_ADD_REFUSAL,
    USER_OVERRIDE_ENDED_REFUSAL, USER_OVERRIDE_START_IN_PAST_REFUSAL,
    USER_OVERRIDE_TEAM_AWAY_REFUSAL, USER_OVERRIDE_TEAM_COVER_REFUSAL,
    USER_OVERRIDE_TEAM_DELETE_REFUSAL, USER_OVERRIDE_TEAM_EDIT_REFUSAL,
};
use ou_domain_incidents::policy_runs::chat_people::PolicyChannels;
use ou_domain_incidents::policy_runs::schedule_roster::{
    ScheduleChangeTeller, ScheduleChangeTellerRelay,
};
use ou_model_hooks::DashboardUrl;
use ou_testkit::TestPgDatabase;
use ou_workers::notices_on_their_way;
use ou_workers::user_notifications::UserNotificationService;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tokio::time::{sleep, timeout};
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJ: &str = "11111111-1111-4111-8111-111111111111";
/// The project's owner.
const OWNER: &str = "22222222-2222-4222-8222-222222222221";
/// Members of Payments.
const ADA: &str = "22222222-2222-4222-8222-222222222222";
const BO: &str = "22222222-2222-4222-8222-222222222223";
/// A member of Platform only.
const CY: &str = "22222222-2222-4222-8222-222222222224";
const PAYMENTS: &str = "33333333-3333-4333-8333-333333333331";
const PLATFORM: &str = "33333333-3333-4333-8333-333333333332";
const POLICY: &str = "44444444-4444-4444-8444-444444444441";
const LABEL: &str = "55555555-5555-4555-8555-555555555551";
const SCHEDULE: &str = "66666666-6666-4666-8666-666666666661";
const HOST: &str = "oneuptime.example.com";
const PATH: &str = "/api/on-call-duty-policy-user-override";

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
    channels: Arc<RecordedChannels>,
    sessions: HashMap<&'static str, String>,
}

async fn seed(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{OWNER}', 'Olga Owner', 'olga@example.com', 'olga', 1, 'System', now(), now()),
                  ('{ADA}', 'Ada Lovelace', 'ada@example.com', 'ada', 1, 'System', now(), now()),
                  ('{BO}', 'Bo Bear', 'bo@example.com', 'bo', 1, 'System', now(), now()),
                  ('{CY}', 'Cy Young', 'cy@example.com', 'cy', 1, 'System', now(), now());
           INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{PROJ}', 'Acme', 'acme', 1, 'System', now(), now());
           INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{PAYMENTS}', '{PROJ}', 'Payments', 'payments', 1, 'System', now(), now()),
                  ('{PLATFORM}', '{PROJ}', 'Platform', 'platform', 1, 'System', now(), now());
           INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId", "hasAcceptedInvitation", "invitationAcceptedAt", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PAYMENTS}', '{PROJ}', '{ADA}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{PAYMENTS}', '{PROJ}', '{BO}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{PLATFORM}', '{PROJ}', '{CY}', true, now(), 1, 'System', now(), now()),
                  (gen_random_uuid(), '{PLATFORM}', '{PROJ}', '{OWNER}', true, now(), 1, 'System', now(), now());
           INSERT INTO "OnCallDutyPolicy" ("_id", "projectId", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{POLICY}', '{PROJ}', 'Payments', 'payments-policy', 1, 'System', now(), now());"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn world() -> Result<Option<World>, Box<dyn std::error::Error>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    seed(&pool).await?;
    let mut hooks = PgHookRegistry::new();
    let teller = ScheduleChangeTellerRelay::default();
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(DashboardUrl::new(true, HOST))
            .with_schedule_change_teller(teller.clone()),
    )?;
    let service_config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    // The project's Slack, where Olga connected her account.
    let channels = Arc::new(RecordedChannels::connected_to(
        vec![WorkspaceType::Slack],
        vec![(
            OWNER.to_string(),
            WorkspaceType::Slack,
            WorkspaceAccount {
                id: "U0OLGA".to_string(),
                name: Some("olga".to_string()),
                connected_as: None,
            },
        )],
    ));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        service_config.clone(),
    ));
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::clone(&service),
        Arc::new(LocalCacheBackend::new(100)),
    );
    teller.fill(Arc::new(ScheduleChangeTeller::new(
        pool.clone(),
        UserNotificationService::from_executor_deps(&deps),
        Semaphore::in_process(),
        PolicyChannels {
            service,
            workspaces: Arc::clone(&channels) as Arc<dyn WorkspaceMessaging>,
            dashboard_url: DashboardUrl::new(true, HOST),
        },
    )));
    let auth = Arc::new(InMemoryAuthResolver::new("user-override-test"));
    auth.add_project(ProjectAuthState {
        project_id: PROJ.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let mut team_manager = UserPermission::allow("ManageTeamOnCallDutyPolicyUserOverride");
    team_manager.team_id = Some(PAYMENTS.to_string());
    team_manager.team_name = Some("Payments".to_string());
    // Cy may add overrides on the policies with one label only.
    let mut labelled = UserPermission::allow("CreateOnCallDutyPolicyUserOverride");
    labelled.label_ids = vec![LABEL.to_string()];
    let roles: [(&'static str, &str, Vec<UserPermission>); 3] = [
        ("owner", OWNER, vec![UserPermission::allow("ProjectOwner")]),
        (
            "cy",
            CY,
            vec![labelled, UserPermission::allow("OnCallViewer")],
        ),
        (
            "bo",
            BO,
            vec![team_manager, UserPermission::allow("OnCallViewer")],
        ),
    ];
    let mut sessions = HashMap::new();
    for (who, user, permissions) in roles {
        auth.set_user_global_permissions(
            user,
            UserGlobalAccessPermission {
                project_ids: vec![PROJ.to_string()],
                global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
            },
        );
        auth.set_user_tenant_permissions(
            user,
            PROJ,
            UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        sessions.insert(
            who,
            auth.sign_user_jwt(&UserSessionClaims {
                user_id: user.to_string(),
                session_id: Some(format!("session-{user}")),
                is_master_admin: false,
                exp: None,
            })?,
        );
    }
    let app = BaseApiRouter::build(BaseApiConfig {
        executor: Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        auth_resolver: auth,
        service_config,
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(World {
        _db: db,
        pool,
        app,
        channels,
        sessions,
    }))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// An override's body: `away` away from `from` to `until`, covered by `cover`, on the policy
/// unless `global`.
fn body(
    away: &str,
    cover: Option<&str>,
    (from, until): (DateTime<Utc>, DateTime<Utc>),
    global: bool,
) -> Value {
    let mut data = json!({
        "projectId": PROJ,
        "overrideUserId": away,
        "startsAt": iso(from),
        "endsAt": iso(until),
    });
    if let Some(cover) = cover {
        data["routeAlertsToUserId"] = json!(cover);
    }
    if !global {
        data["onCallDutyPolicyId"] = json!(POLICY);
    }
    json!({ "data": data })
}

impl World {
    async fn send(
        &self,
        method: Method,
        uri: &str,
        who: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let jwt = self.sessions.get(who).ok_or("no such session")?;
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {jwt}"))
            .header("tenantid", PROJ)
            .header("content-type", "application/json")
            .body(match body {
                Some(body) => Body::from(serde_json::to_vec(&body)?),
                None => Body::empty(),
            })?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    async fn add(
        &self,
        who: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        self.send(Method::POST, PATH, who, Some(body)).await
    }

    /// What was posted in the project's channels since the last look, once all is.
    async fn posted(&self) -> Vec<WorkspaceMessage> {
        notices_on_their_way::finish().await;
        self.channels.take()
    }

    /// The policy's feed, oldest first: each entry's event and what it says.
    async fn policy_feed(&self) -> Result<Vec<(String, String)>, sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "onCallDutyPolicyFeedEventType", "feedInfoInMarkdown" FROM "OnCallDutyPolicyFeed"
               WHERE "onCallDutyPolicyId" = $1::uuid ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(POLICY)
        .fetch_all(&self.pool)
        .await
    }

    /// An override written straight to the table, as one made before these rules was.
    async fn saved(
        &self,
        away: &str,
        cover: Option<&str>,
        (from, until): (DateTime<Utc>, DateTime<Utc>),
    ) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "projectId", "onCallDutyPolicyId",
                   "overrideUserId", "routeAlertsToUserId", "startsAt", "endsAt", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, $2::uuid, $3::uuid, $4::uuid, $5::uuid, $6, $7, 1, 'System', now(), now())"#,
        )
        .bind(id)
        .bind(PROJ)
        .bind(POLICY)
        .bind(away)
        .bind(cover)
        .bind(from)
        .bind(until)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }
}

/// What a refusal says.
fn message(body: &Value) -> &str {
    body["error"].as_str().unwrap_or_default()
}

/// From `from` to `to` hours after the start of the test's hour: one moment for every override
/// a test adds, so back to back is back to back.
fn hours(from: i64, to: i64) -> (DateTime<Utc>, DateTime<Utc>) {
    use std::sync::OnceLock;
    static BASE: OnceLock<DateTime<Utc>> = OnceLock::new();
    let base = *BASE.get_or_init(|| {
        let now = Utc::now() + Duration::minutes(5);
        now - Duration::seconds(i64::from(chrono::Timelike::second(&now)))
            - Duration::nanoseconds(i64::from(chrono::Timelike::nanosecond(&now)))
    });
    (base + Duration::hours(from), base + Duration::hours(to))
}

#[tokio::test]
async fn an_override_names_who_is_away_a_start_before_its_end_and_another_cover() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (status, answer) = w
        .add("owner", body(ADA, Some(BO), hours(2, 1), false))
        .await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::BAD_REQUEST,
            "Start time must be before end time"
        )
    );
    let (status, answer) = w
        .add("owner", body(ADA, Some(ADA), hours(1, 2), false))
        .await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::BAD_REQUEST,
            "Override user and route alerts to user cannot be the same"
        )
    );
    let mut no_one = body(ADA, None, hours(1, 2), false);
    no_one["data"]
        .as_object_mut()
        .ok_or("not an object")?
        .remove("overrideUserId");
    let (status, answer) = w.add("owner", no_one).await?;
    assert_eq!(
        (status, message(&answer)),
        (StatusCode::BAD_REQUEST, "Override user is required")
    );
    assert!(w.policy_feed().await?.is_empty());

    let (status, answer) = w
        .add("owner", body(ADA, Some(BO), hours(1, 2), false))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let feed = w.policy_feed().await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert_eq!(feed[0].0, "UserOverrideAdded");
    let text = &feed[0].1;
    assert!(
        text.starts_with(&format!(
            "🔁 Added a User Override Rule for user **[Ada Lovelace](https://{HOST}/dashboard/{PROJ}/users/{ADA})** for the [On-Call Policy Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY}). All alerts will be routed to **[Bo Bear](https://{HOST}/dashboard/{PROJ}/users/{BO})** from **"
        )),
        "{text}"
    );
    Ok(())
}

#[tokio::test]
async fn one_person_s_overrides_in_one_scope_may_not_overlap() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (status, answer) = w
        .add("owner", body(ADA, Some(BO), hours(1, 3), false))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = w
        .add("owner", body(ADA, Some(CY), hours(2, 4), false))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    let refusal = message(&answer);
    assert!(
        refusal.starts_with("Ada Lovelace is already covered by Bo Bear on this policy from ")
            && refusal.ends_with(". Change the times, or edit that override."),
        "{refusal}"
    );
    // Back to back is no overlap, and a global override is another scope.
    let (status, answer) = w
        .add("owner", body(ADA, Some(CY), hours(3, 4), false))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = w.add("owner", body(ADA, None, hours(2, 4), true)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = w.add("owner", body(ADA, None, hours(3, 5), true)).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(
        message(&answer).contains("is already away on every policy from "),
        "{answer}"
    );
    Ok(())
}

#[tokio::test]
async fn a_team_manager_reaches_the_people_of_their_own_team_only() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (status, answer) = w.add("bo", body(ADA, Some(BO), hours(1, 2), false)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = w.add("bo", body(CY, None, hours(1, 2), false)).await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            USER_OVERRIDE_TEAM_AWAY_REFUSAL
        )
    );
    let (status, answer) = w.add("bo", body(ADA, Some(CY), hours(3, 4), false)).await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            USER_OVERRIDE_TEAM_COVER_REFUSAL
        )
    );

    // An override the owner gave Cy is not Bo's to change or remove.
    let cys = w.saved(CY, Some(OWNER), hours(5, 6)).await?;
    let (status, answer) = w
        .send(
            Method::PUT,
            &format!("{PATH}/{cys}"),
            "bo",
            Some(json!({"data": {"routeAlertsToUserId": BO}})),
        )
        .await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            USER_OVERRIDE_TEAM_EDIT_REFUSAL
        )
    );
    let (status, answer) = w
        .send(Method::DELETE, &format!("{PATH}/{cys}"), "bo", None)
        .await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            USER_OVERRIDE_TEAM_DELETE_REFUSAL
        )
    );
    let still: bool = sqlx::query_scalar(
        r#"SELECT "deletedAt" IS NULL FROM "OnCallDutyPolicyUserOverride" WHERE "_id" = $1"#,
    )
    .bind(cys)
    .fetch_one(&w.pool)
    .await?;
    assert!(still);
    Ok(())
}

#[tokio::test]
async fn an_override_over_stays_as_it_was_and_no_time_moves_to_the_past() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let over = w.saved(ADA, Some(BO), hours(-3, -1)).await?;
    let (status, answer) = w
        .send(
            Method::PUT,
            &format!("{PATH}/{over}"),
            "owner",
            Some(json!({"data": {"routeAlertsToUserId": CY}})),
        )
        .await?;
    assert_eq!(
        (status, message(&answer)),
        (StatusCode::BAD_REQUEST, USER_OVERRIDE_ENDED_REFUSAL)
    );
    let later = w.saved(ADA, Some(BO), hours(2, 3)).await?;
    let past = iso(Utc::now() - Duration::hours(1));
    let (status, answer) = w
        .send(
            Method::PUT,
            &format!("{PATH}/{later}"),
            "owner",
            Some(json!({"data": {"startsAt": past}})),
        )
        .await?;
    assert_eq!(
        (status, message(&answer)),
        (StatusCode::BAD_REQUEST, USER_OVERRIDE_START_IN_PAST_REFUSAL)
    );
    // Who covers can change: the policy's feed says what it was.
    let (status, answer) = w
        .send(
            Method::PUT,
            &format!("{PATH}/{later}"),
            "owner",
            Some(json!({"data": {"routeAlertsToUserId": CY}})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let feed = w.policy_feed().await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert_eq!(feed[0].0, "UserOverrideChanged");
    assert!(
        feed[0].1.ends_with(&format!(
            " Changed: who covers (it was **[Bo Bear](https://{HOST}/dashboard/{PROJ}/users/{BO})**)."
        )),
        "{}",
        feed[0].1
    );
    // Removed: the feed says so, and the pages go back to Ada.
    let (status, answer) = w
        .send(Method::DELETE, &format!("{PATH}/{later}"), "owner", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let feed = w.policy_feed().await?;
    assert_eq!(feed.len(), 2, "{feed:?}");
    assert_eq!(feed[1].0, "UserOverrideRemoved");
    assert_eq!(
        feed[1].1,
        format!(
            "❌ Removed a User Override Rule for user **[Ada Lovelace](https://{HOST}/dashboard/{PROJ}/users/{ADA})** for the [On-Call Policy Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY}). All alerts will be routed back to **[Ada Lovelace](https://{HOST}/dashboard/{PROJ}/users/{ADA})**"
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_global_override_takes_a_grant_over_the_whole_project() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    // Bo's team grant reaches the whole project, so a global override of his team's people is
    // his to add. Cy's covers the policies with one label only.
    let (status, answer) = w.add("bo", body(ADA, Some(BO), hours(1, 2), true)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = w.add("cy", body(CY, Some(BO), hours(1, 2), true)).await?;
    assert_eq!(
        (status, message(&answer)),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            GLOBAL_USER_OVERRIDE_ADD_REFUSAL
        )
    );
    Ok(())
}

/// Two overrides of one person over the same hours, added at once: one is saved, and the other
/// is refused as it would be after it.
#[tokio::test]
async fn of_two_overlapping_overrides_added_at_once_one_is_saved() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    let (first, second) = tokio::join!(
        w.add("owner", body(ADA, Some(BO), hours(1, 3), false)),
        w.add("owner", body(ADA, Some(CY), hours(2, 4), false)),
    );
    let mut answers = [first?, second?];
    answers.sort_by_key(|(status, _)| *status);
    assert_eq!(answers[0].0, StatusCode::OK, "{answers:?}");
    assert_eq!(answers[1].0, StatusCode::BAD_REQUEST, "{answers:?}");
    assert!(
        message(&answers[1].1).starts_with("Ada Lovelace is already covered by "),
        "{answers:?}"
    );
    let saved: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyUserOverride" WHERE "deletedAt" IS NULL"#,
    )
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(saved, 1);
    Ok(())
}

/// A schedule the policy pages, with Ada on call in it.
async fn schedule_of_ada(pool: &PgPool) -> TestResult {
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "projectId", "name", "slug", "timezone", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SCHEDULE}', '{PROJ}', 'Primary', 'primary', 'UTC', 1, 'User', now(), now());
           INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "projectId", "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime", "rotation", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ('{SCHEDULE}', '{PROJ}', '{SCHEDULE}', 'Layer 1', 1, now() - interval '2 hours', now() - interval '2 hours',
                   '{{"_type": "Recurring", "value": {{"intervalType": "Week", "intervalCount": {{"_type": "PositiveNumber", "value": 1}}}}}}', 1, 'User', now(), now());
           INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "projectId", "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{SCHEDULE}', '{SCHEDULE}', '{ADA}', 1, 1, now(), now());
           INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "projectId", "onCallDutyPolicyId", "name", "order", "escalateAfterInMinutes", "version", "createdAt", "updatedAt")
           VALUES ('{SCHEDULE}', '{PROJ}', '{POLICY}', 'First line', 1, 10, 1, now(), now());
           INSERT INTO "OnCallDutyPolicyEscalationRuleSchedule" ("_id", "projectId", "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "onCallDutyPolicyScheduleId", "pageNextInRotation", "version", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), '{PROJ}', '{POLICY}', '{SCHEDULE}', '{SCHEDULE}', false, 1, now(), now());"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

/// Ada is on call in a schedule the policy pages. An override under way puts Bo on call the
/// moment it is saved, and its end puts Ada back: the schedule's roster, the policy's feed and
/// its channels each say so at once. The line about the override opens with who added it.
#[tokio::test]
async fn an_override_is_told_and_puts_its_cover_on_call_the_moment_it_is_saved() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    schedule_of_ada(&w.pool).await?;
    let on_call = || async {
        sqlx::query_as::<_, (Option<Uuid>, Option<i32>)>(
            r#"SELECT "currentUserIdOnRoster", "shiftConfigVersion"::int FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1::uuid"#,
        )
        .bind(SCHEDULE)
        .fetch_one(&w.pool)
        .await
    };
    let (ada, bo) = (Uuid::parse_str(ADA)?, Uuid::parse_str(BO)?);

    // Added, from a minute ago, for the next two hours.
    let (status, answer) = w
        .add(
            "owner",
            body(
                ADA,
                Some(BO),
                (Utc::now() - Duration::minutes(1), hours(1, 2).1),
                false,
            ),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let id = relation_id::read(&answer["_id"]).ok_or("the override's id")?;
    assert_eq!(on_call().await?, (Some(bo), Some(1)));
    let events =
        |feed: Vec<(String, String)>| feed.into_iter().map(|(event, _)| event).collect::<Vec<_>>();
    assert_eq!(
        events(w.policy_feed().await?),
        vec!["UserOverrideAdded", "RosterHandoff"]
    );
    let posted = w.posted().await;
    let policy =
        format!("[Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY})");
    let person =
        |name: &str, id: &str| format!("[{name}](https://{HOST}/dashboard/{PROJ}/users/{id})");
    let (ada_named, bo_named) = (person("Ada Lovelace", ADA), person("Bo Bear", BO));
    let in_slack = |at: usize| {
        posted
            .get(at)
            .and_then(|message| {
                message
                    .markdown_by_workspace_type
                    .iter()
                    .find(|(workspace, _)| *workspace == WorkspaceType::Slack)
            })
            .map(|(_, says)| says.clone())
            .unwrap_or_default()
    };
    // Olga, by the name Slack gives her, then what she did; whom she names by their names.
    assert_eq!(
        posted[0].update_kinds,
        Some(vec![WorkspaceUpdateKind::Overrides])
    );
    let added = in_slack(0);
    assert!(
        added.starts_with(&format!(
            "🔁 @olga added an override on {policy}: {bo_named} covers for {ada_named} from {{{{DATE("
        )),
        "{added}"
    );
    // And the hand-off it made.
    assert_eq!(
        posted[1].update_kinds,
        Some(vec![WorkspaceUpdateKind::OnCallNow])
    );
    assert!(
        in_slack(1).starts_with(&format!("📞 {bo_named} is now on call for {policy}")),
        "{}",
        in_slack(1)
    );

    // Taken back: Ada is on call again, and the channels hear both.
    let (status, answer) = w
        .send(Method::DELETE, &format!("{PATH}/{id}"), "owner", None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(on_call().await?, (Some(ada), Some(2)));
    assert_eq!(
        events(w.policy_feed().await?)[2..],
        ["UserOverrideRemoved", "RosterHandoff"]
    );
    let posted = w.posted().await;
    assert_eq!(
        posted[0].markdown_by_workspace_type,
        vec![(
            WorkspaceType::Slack,
            format!("❌ @olga removed an override on {policy}: {ada_named} is paged on their turns again.")
        )]
    );
    assert!(posted.len() > 1, "{posted:?}");
    Ok(())
}

/// Ada is on call four hours a day, and nobody is now. Whether that is a gap or off hours follows
/// the schedule's setting as it is saved, both ways. Then she is away on the day that comes: the
/// channels hear without the job that the off hours end with nobody on call.
#[tokio::test]
async fn off_hours_follow_the_schedule_s_setting_and_an_absence_as_they_are_saved() -> TestResult {
    let w = ou_testkit::or_skip!(world().await?);
    schedule_of_ada(&w.pool).await?;
    let (begins, ends) = hours(2, 6);
    let on_call_hours = json!({"_type": "RestrictionTimes", "value": {
        "restictionType": "Daily",
        "dayRestrictionTimes": {"startTime": iso(begins), "endTime": iso(ends)},
        "weeklyRestrictionTimes": [],
    }});
    sqlx::query(r#"UPDATE "OnCallDutyPolicyScheduleLayer" SET "restrictionTimes" = $1"#)
        .bind(on_call_hours)
        .execute(&w.pool)
        .await?;
    let schedule = format!("/api/on-call-duty-policy-schedule/{SCHEDULE}");
    let covers_only_active_hours = |is_set: bool| {
        w.send(
            Method::PUT,
            &schedule,
            "owner",
            Some(json!({"data": {"coversOnlyActiveHours": is_set}})),
        )
    };
    let off_hours_until = || async {
        sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            r#"SELECT "rosterOffHoursUntil" FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1::uuid"#,
        )
        .bind(SCHEDULE)
        .fetch_one(&w.pool)
        .await
    };
    for (is_set, until) in [(true, Some(begins)), (false, None), (true, Some(begins))] {
        let (status, answer) = covers_only_active_hours(is_set).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(off_hours_until().await?, until, "{is_set}");
    }

    let days_off = (Utc::now() - Duration::minutes(1), ends);
    let (status, answer) = w.add("owner", body(ADA, None, days_off, true)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(off_hours_until().await?, Some(begins));
    let at = |at: DateTime<Utc>| {
        let at = at.to_rfc3339_opts(SecondsFormat::Secs, true);
        format!("{{{{DATE({at}, SHORT)}}}} at {{{{TIME({at})}}}}")
    };
    let gap = format!(
        "🌙 Off hours for [Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY}) until {}. ⚠️ Nobody is on call from then until {}, when [Ada Lovelace](https://{HOST}/dashboard/{PROJ}/users/{ADA}) takes over.",
        at(begins),
        at(begins + Duration::days(1))
    );
    // It may be posted behind the answer.
    let is_told = async {
        while !w.channels.take().iter().any(|message| {
            message.update_kinds == Some(vec![WorkspaceUpdateKind::NobodyOnCall])
                && message
                    .markdown_by_workspace_type
                    .iter()
                    .any(|(_, says)| *says == gap)
        }) {
            sleep(StdDuration::from_millis(20)).await;
        }
    };
    timeout(StdDuration::from_secs(20), is_told)
        .await
        .map_err(|_| format!("nobody was told: {gap}"))?;
    Ok(())
}

/// Deleting a policy's own override while a global override still covers the person says who
/// still covers them (or that their turns go to the next person in the rotation) and until when,
/// in both the policy's feed and its channels (#20941).
#[tokio::test]
async fn removing_a_policy_override_while_a_global_one_covers_says_who_still_covers() -> TestResult
{
    let w = ou_testkit::or_skip!(world().await?);
    let at = |at: DateTime<Utc>| {
        let at = at.to_rfc3339_opts(SecondsFormat::Secs, true);
        format!("{{{{DATE({at}, SHORT)}}}} at {{{{TIME({at})}}}}")
    };

    // 1. Global override names Bo to cover Ada for 6 hours; policy override names Cy for 2 hours.
    let global_window = hours(0, 6);
    let (status, answer) = w
        .add("owner", body(ADA, Some(BO), global_window, true))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let global_id = answer["_id"].as_str().ok_or("missing _id")?.to_string();
    let (status, answer) = w
        .add("owner", body(ADA, Some(CY), hours(0, 2), false))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let policy_ov = answer["_id"].as_str().ok_or("missing _id")?.to_string();
    let _ = w.channels.take();

    let (status, answer) = w
        .send(
            Method::DELETE,
            &format!("{PATH}/{policy_ov}"),
            "owner",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let feed = w.policy_feed().await?;
    let removed_feed = feed
        .iter()
        .filter(|(kind, _)| kind == "UserOverrideRemoved")
        .map(|(_, md)| md.as_str())
        .collect::<Vec<_>>();
    assert_eq!(removed_feed.len(), 1, "{feed:?}");
    assert!(
        removed_feed[0].contains(&format!(
            "Another override still routes alerts to **[Bo Bear](https://{HOST}/dashboard/{PROJ}/users/{BO})** until **"
        )),
        "{}",
        removed_feed[0]
    );
    assert!(
        !removed_feed[0].contains("All alerts will be routed back to"),
        "{}",
        removed_feed[0]
    );
    let expected_chat = format!(
        "❌ @olga removed an override on [Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY}): [Bo Bear](https://{HOST}/dashboard/{PROJ}/users/{BO}) still covers for [Ada Lovelace](https://{HOST}/dashboard/{PROJ}/users/{ADA}) until {}.",
        at(global_window.1)
    );
    let saw_cover = async {
        while !w.channels.take().iter().any(|message| {
            message.update_kinds == Some(vec![WorkspaceUpdateKind::Overrides])
                && message
                    .markdown_by_workspace_type
                    .iter()
                    .any(|(_, says)| *says == expected_chat)
        }) {
            sleep(StdDuration::from_millis(20)).await;
        }
    };
    timeout(StdDuration::from_secs(20), saw_cover)
        .await
        .map_err(|_| format!("expected channel post: {expected_chat}"))?;

    // 2. Replace global override with a skip override (next person in rotation) and repeat.
    let (status, answer) = w
        .send(
            Method::DELETE,
            &format!("{PATH}/{global_id}"),
            "owner",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let skip_window = hours(0, 5);
    let (status, answer) = w.add("owner", body(ADA, None, skip_window, true)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let (status, answer) = w
        .add("owner", body(ADA, Some(CY), hours(0, 2), false))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let policy_ov2 = answer["_id"].as_str().ok_or("missing _id")?.to_string();
    let _ = w.channels.take();

    let (status, answer) = w
        .send(
            Method::DELETE,
            &format!("{PATH}/{policy_ov2}"),
            "owner",
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let feed = w.policy_feed().await?;
    let removed_feed: Vec<&str> = feed
        .iter()
        .filter(|(kind, _)| kind == "UserOverrideRemoved")
        .map(|(_, md)| md.as_str())
        .collect();
    assert_eq!(removed_feed.len(), 2, "{feed:?}");
    assert!(
        removed_feed[1].contains("Another override still skips their turns until **")
            && removed_feed[1].contains("routing alerts to the next person in the rotation."),
        "{}",
        removed_feed[1]
    );
    let expected_skip_chat = format!(
        "❌ @olga removed an override on [Payments](https://{HOST}/dashboard/{PROJ}/on-call-duty/policies/{POLICY}): [Ada Lovelace](https://{HOST}/dashboard/{PROJ}/users/{ADA}) is still away until {}, and their turns go to the next person in the rotation.",
        at(skip_window.1)
    );
    let saw_skip = async {
        while !w.channels.take().iter().any(|message| {
            message.update_kinds == Some(vec![WorkspaceUpdateKind::Overrides])
                && message
                    .markdown_by_workspace_type
                    .iter()
                    .any(|(_, says)| *says == expected_skip_chat)
        }) {
            sleep(StdDuration::from_millis(20)).await;
        }
    };
    timeout(StdDuration::from_secs(20), saw_skip)
        .await
        .map_err(|_| format!("expected skip channel post: {expected_skip_chat}"))?;
    Ok(())
}
