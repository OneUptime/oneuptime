//! User overrides through the CRUD API (`/api/on-call-duty-policy-user-override`), over Node's
//! tables: what Node's `OnCallDutyPolicyUserOverrideService` held an add, an edit and a delete
//! to, and what it told - each refusal in Node's words and status, and the policy's feed.

use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims,
};
use ou_db_pg::{
    PgHookRegistry, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{
    register_model_hooks, IncidentsHookDeps, GLOBAL_USER_OVERRIDE_ADD_REFUSAL,
    USER_OVERRIDE_ENDED_REFUSAL, USER_OVERRIDE_START_IN_PAST_REFUSAL,
    USER_OVERRIDE_TEAM_AWAY_REFUSAL, USER_OVERRIDE_TEAM_COVER_REFUSAL,
    USER_OVERRIDE_TEAM_DELETE_REFUSAL, USER_OVERRIDE_TEAM_EDIT_REFUSAL,
};
use ou_model_hooks::DashboardUrl;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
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
const HOST: &str = "oneuptime.example.com";
const PATH: &str = "/api/on-call-duty-policy-user-override";

struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    app: Router,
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
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::new(false)
            .with_postgres(pool.clone())
            .with_dashboard_url(DashboardUrl::new(true, HOST)),
    )?;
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
    let roles: [(&'static str, &str, Vec<UserPermission>); 2] = [
        ("owner", OWNER, vec![UserPermission::allow("ProjectOwner")]),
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
        service_config: PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
        hooks: HashMap::new(),
        markdown_files_resolver: None,
        mount_prefix: "/api".to_string(),
    });
    Ok(Some(World {
        _db: db,
        pool,
        app,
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

fn message(body: &Value) -> &str {
    body["message"].as_str().unwrap_or_default()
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
    // Bo's team grant reaches the whole project, so a global override of his team's people is his.
    let (status, answer) = w.add("bo", body(ADA, Some(BO), hours(1, 2), true)).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    let _ = GLOBAL_USER_OVERRIDE_ADD_REFUSAL;
    Ok(())
}
