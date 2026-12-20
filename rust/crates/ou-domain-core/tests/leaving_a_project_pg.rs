//! Somebody taken out of a project may do nothing there from their next request on, however
//! they leave it: removed by its owner (Settings > Users), by a master admin (Admin Dashboard),
//! or by leaving their team. What a person may do is kept between requests for hours, so each of
//! these builds it again at once (`TeamMemberService.refreshTokens`), as the membership's own
//! delete does - on PostgreSQL, through the server's `PgAuthResolver` and its shared cache.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{PgAuthResolver, PgAuthSettings, HEADER_PROJECT_ID};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = concat!("leaving-", "a-project-", "pg-secret");

/// A project, the routes that take people out of it, and who asks them.
struct Scene {
    app: Router,
    pool: PgPool,
    project: Uuid,
}

/// Somebody signed in: their account, and their session's bearer token.
struct Person {
    id: Uuid,
    bearer: String,
}

impl Scene {
    async fn start(pool: PgPool) -> TestResult<Self> {
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(10_000));
        let resolver = Arc::new(
            PgAuthResolver::with_signing_key(
                pool.clone(),
                PgAuthSettings {
                    encryption_secret: Some(SECRET.to_string()),
                    previous_encryption_secret: None,
                    billing_enabled: false,
                    subscription_plans: Vec::new(),
                    mcp_oauth_enabled: false,
                    enterprise_edition: false,
                },
                SECRET.to_string(),
            )
            .with_shared_cache(cache),
        );
        let store = Arc::new(PgCoreStore::new(pool.clone()).with_encryption_secret(SECRET));
        let config = CoreDomainConfig {
            encryption_secret: SECRET.to_string(),
            ..CoreDomainConfig::default()
        };
        let state = CoreDomainState::with_in_memory_providers(config, resolver.clone(), store);
        // As the app fills it: the resolver that keeps people's permissions builds them again.
        assert!(state.permissions.relay_to(resolver));
        let scene = Self {
            app: build_router(Arc::new(state)),
            pool,
            project: Uuid::new_v4(),
        };
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', $2)"#,
        )
        .bind(scene.project)
        .bind(format!("acme-{}", scene.project.simple()))
        .execute(&scene.pool)
        .await?;
        Ok(scene)
    }

    /// A team of the project that gives its members `permission`.
    async fn team(&self, permission: &str) -> TestResult<Uuid> {
        self.team_with(permission, false).await
    }

    /// A team of the project that keeps `permission` from its members (a block).
    async fn blocking_team(&self, permission: &str) -> TestResult<Uuid> {
        self.team_with(permission, true).await
    }

    async fn team_with(&self, permission: &str, is_block: bool) -> TestResult<Uuid> {
        let team = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(team)
        .bind(self.project)
        .bind(permission)
        .bind(format!("team-{}", team.simple()))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
                   "isBlockPermission", "scope")
               VALUES ($1, 1, $2, $3, $4, $5, 'All')"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(team)
        .bind(permission)
        .bind(is_block)
        .execute(&self.pool)
        .await?;
        Ok(team)
    }

    /// Somebody signed in, a member of `teams`: each membership's id, in order.
    async fn person(
        &self,
        is_master_admin: bool,
        teams: &[Uuid],
    ) -> TestResult<(Person, Vec<Uuid>)> {
        let id = Uuid::new_v4();
        let email = format!("{}@example.com", id.simple());
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isMasterAdmin",
                   "isBlocked")
               VALUES ($1, 1, 'Someone', $2, $3, $4, false)"#,
        )
        .bind(id)
        .bind(&email)
        .bind(format!("user-{}", id.simple()))
        .bind(is_master_admin)
        .execute(&self.pool)
        .await?;
        let session = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "UserSession" ("_id", "version", "userId", "refreshToken",
                   "refreshTokenExpiresAt", "isRevoked")
               VALUES ($1, 1, $2, $3, now() + interval '1 day', false)"#,
        )
        .bind(session)
        .bind(id)
        .bind(session.to_string())
        .execute(&self.pool)
        .await?;
        let mut memberships = Vec::new();
        for team in teams {
            let membership = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                       "hasAcceptedInvitation")
                   VALUES ($1, 1, $2, $3, $4, true)"#,
            )
            .bind(membership)
            .bind(self.project)
            .bind(team)
            .bind(id)
            .execute(&self.pool)
            .await?;
            memberships.push(membership);
        }
        let bearer = sign_session_token(
            SECRET,
            &SessionTokenFields {
                user_id: id.to_string(),
                email,
                name: "Someone".to_string(),
                timezone: None,
                is_master_admin,
                is_global_login: true,
                session_id: session.to_string(),
                signed_in_at_ms: None,
                last_active_at_ms: None,
            },
            chrono::Utc::now().timestamp() - 1,
            900,
        );
        Ok((Person { id, bearer }, memberships))
    }

    /// Asks `uri` as `person` using the browser `user-token` session cookie and NO `tenantid`
    /// header, matching Admin Dashboard's `AdminUserProjectsModelAPI` requests (#14498).
    async fn ask_as_cookie_without_tenant(
        &self,
        person: &Person,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("cookie", format!("user-token={}", person.bearer))
            .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 7], 443))));
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body)?))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let parsed = serde_json::from_slice(&bytes).unwrap_or_else(|_| json!({}));
        Ok((status, parsed))
    }

    /// Asks `uri` as `person`, in the project: the status and the body.
    async fn ask(
        &self,
        person: &Person,
        method: Method,
        uri: &str,
        body: Option<Value>,
    ) -> TestResult<(StatusCode, Value)> {
        let builder = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {}", person.bearer))
            .header(HEADER_PROJECT_ID, self.project.to_string())
            .extension(ConnectInfo(SocketAddr::from(([203, 0, 113, 7], 443))));
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&body)?))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// How many memberships of the project `person` has.
    async fn memberships_of(&self, person: &Person) -> TestResult<i64> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "TeamMember" WHERE "projectId" = $1 AND "userId" = $2"#,
        )
        .bind(self.project)
        .bind(person.id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Whether `person` may still read something of the project, as every member may: its
    /// numbering.
    async fn may_read(&self, person: &Person) -> TestResult<bool> {
        let uri = format!("/api/project/{}/numbering", self.project);
        let (status, body) = self.ask(person, Method::GET, &uri, None).await?;
        assert!(
            status == StatusCode::OK || status.is_client_error(),
            "{status} {body}"
        );
        Ok(status == StatusCode::OK)
    }
}

#[tokio::test]
async fn somebody_taken_out_of_a_project_may_do_nothing_there_from_their_next_request() -> TestResult
{
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start(pool).await?;
    let owners = scene.team("ProjectOwner").await?;
    let members = scene.team("ProjectMember").await?;
    let viewers = scene.team("Viewer").await?;
    let (owner, _) = scene.person(false, &[owners]).await?;
    let (master_admin, _) = scene.person(true, &[]).await?;
    let (removed_by_owner, _) = scene.person(false, &[members]).await?;
    let (removed_by_admin, _) = scene.person(false, &[members]).await?;
    let (leaver, leaver_teams) = scene.person(false, &[members]).await?;
    let (stays_a_viewer, stays_teams) = scene.person(false, &[members, viewers]).await?;

    // Each reads the project once, so what they may do there is kept.
    for person in [
        &removed_by_owner,
        &removed_by_admin,
        &leaver,
        &stays_a_viewer,
    ] {
        assert!(scene.may_read(person).await?, "{}", person.id);
    }

    // Settings > Users > Remove, by the owner.
    let (status, body) = scene
        .ask(
            &owner,
            Method::POST,
            "/api/team-member/remove-user-from-project",
            Some(json!({ "userId": removed_by_owner.id })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["numberOfMembershipsDeleted"], 1);
    assert!(!scene.may_read(&removed_by_owner).await?);

    // Admin Dashboard > the person > remove from the project.
    let (status, body) = scene
        .ask(
            &master_admin,
            Method::POST,
            &format!("/api/user/{}/remove-from-project", removed_by_admin.id),
            Some(json!({ "projectId": scene.project })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["numberOfMembershipsDeleted"], 1);
    assert!(!scene.may_read(&removed_by_admin).await?);

    // Leaving their only team.
    let (status, body) = scene
        .ask(
            &leaver,
            Method::POST,
            &format!("/api/team-member/{}/leave", leaver_teams[0]),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(!scene.may_read(&leaver).await?);

    // Leaving one of two teams: what the other gives stays.
    let (status, body) = scene
        .ask(
            &stays_a_viewer,
            Method::POST,
            &format!("/api/team-member/{}/leave", stays_teams[0]),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert!(scene.may_read(&stays_a_viewer).await?);

    // Nobody else's access changed.
    assert!(scene.may_read(&owner).await?);
    Ok(())
}

/// Leaving a team is held to what Node's leave route held it to. Leaving a team whose block keeps
/// something from the person, while another team keeps them in the project, lifts that block, so
/// it needs the permission the block takes away (`assertRemoverMayLiftBlocks`); leaving a team
/// that blocks nothing does not. While SCIM Push Groups manages the project's teams nobody leaves
/// one by hand. What is refused removes nothing.
#[tokio::test]
async fn leaving_a_team_lifts_no_block_and_leaves_no_identity_providers_team() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start(pool).await?;
    let members = scene.team("ProjectMember").await?;
    let kept_from_billing = scene.blocking_team("ManageProjectBilling").await?;
    let (person, memberships) = scene.person(false, &[members, kept_from_billing]).await?;
    let leave = |membership: Uuid| format!("/api/team-member/{membership}/leave");

    let (status, body) = scene
        .ask(&person, Method::POST, &leave(memberships[1]), None)
        .await?;
    assert!(status.is_client_error(), "{status} {body}");
    assert!(
        body["message"]
            .as_str()
            .is_some_and(|message| message.starts_with("You cannot leave")),
        "{body}"
    );
    assert_eq!(scene.memberships_of(&person).await?, 2);

    // Leaving the team that blocks nothing lifts nothing.
    let (status, body) = scene
        .ask(&person, Method::POST, &leave(memberships[0]), None)
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(scene.memberships_of(&person).await?, 1);

    // The identity provider owns the teams: nobody leaves one by hand.
    let viewers = scene.team("Viewer").await?;
    let (someone, theirs) = scene.person(false, &[viewers]).await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Identity provider', 'scim-bearer-token', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .execute(&scene.pool)
    .await?;
    let (status, body) = scene
        .ask(&someone, Method::POST, &leave(theirs[0]), None)
        .await?;
    assert_eq!(
        (status, body["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!(ou_domain_core::projects::LEAVE_MANAGED_BY_SCIM_MESSAGE)
        )
    );
    assert_eq!(scene.memberships_of(&someone).await?, 1);
    Ok(())
}

/// Admin Dashboard > User > Projects > "Remove from Project" (`#14498`):
/// - Master admin using session cookie only (no `tenantid` header) removes a user from all teams
///   in a project — including a project requiring SSO — without returning 401 or logging out;
/// - Removing the last accepted member of a `shouldHaveAtLeastOneMember` team is refused before
///   deleting any of the user's other team memberships in that project;
/// - While SCIM Push Groups manages a project's teams (`ProjectSCIM.enablePushGroups = true`),
///   both `POST /api/user/:userId/remove-from-project` and
///   `POST /api/team-member/remove-user-from-project` refuse with 400 and delete nothing.
#[tokio::test]
async fn admin_remove_from_project_succeeds_with_cookie_and_enforces_owner_and_scim_guards(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start(pool).await?;

    // Require SSO on the project: a master admin acting from Admin Dashboard is not a member of
    // this project and holds no project SSO token, yet must still be able to remove users (#14498).
    sqlx::query(r#"UPDATE "Project" SET "requireSsoForLogin" = true WHERE "_id" = $1"#)
        .bind(scene.project)
        .execute(&scene.pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "name", "description", "isEnabled",
               "signOnURL", "issuerURL", "publicCertificate", "signatureMethod", "digestMethod")
           VALUES ($1, 1, $2, 'Okta', 'Okta SSO', true, 'https://idp.example.test/sso',
               'https://idp.example.test', 'CERT', 'sha256', 'sha256')"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .execute(&scene.pool)
    .await?;

    let owners = scene.team("ProjectOwner").await?;
    sqlx::query(r#"UPDATE "Team" SET "shouldHaveAtLeastOneMember" = true WHERE "_id" = $1"#)
        .bind(owners)
        .execute(&scene.pool)
        .await?;
    let members = scene.team("ProjectMember").await?;
    let viewers = scene.team("Viewer").await?;

    let (master_admin, _) = scene.person(true, &[]).await?;
    let (sole_owner, _) = scene.person(false, &[owners, viewers]).await?;
    let (multi_team_user, _) = scene.person(false, &[members, viewers]).await?;

    // 1. Admin Dashboard lists grouped projects with cookie auth and no tenantid header.
    let (status, projects_body) = scene
        .ask_as_cookie_without_tenant(
            &master_admin,
            Method::POST,
            &format!("/api/user/{}/projects?limit=10&skip=0", multi_team_user.id),
            Some(json!({})),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{projects_body}");
    assert_eq!(projects_body["count"], 1);
    assert_eq!(
        projects_body["data"][0]["projectId"],
        scene.project.to_string()
    );
    assert_eq!(projects_body["data"][0]["teamCount"], 2);

    // 2. Removing a multi-team user from an SSO-required project with cookie auth (no tenantid)
    //    succeeds with 200 (never 401/SsoRequired) and deletes all memberships in that project.
    let (status, removed_body) = scene
        .ask_as_cookie_without_tenant(
            &master_admin,
            Method::POST,
            &format!("/api/user/{}/remove-from-project", multi_team_user.id),
            Some(json!({ "projectId": scene.project })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{removed_body}");
    assert_eq!(removed_body["numberOfMembershipsDeleted"], 2);
    assert_eq!(scene.memberships_of(&multi_team_user).await?, 0);

    // 3. Removing the sole accepted owner refuses atomically and leaves BOTH teams intact.
    let (status, owner_err) = scene
        .ask_as_cookie_without_tenant(
            &master_admin,
            Method::POST,
            &format!("/api/user/{}/remove-from-project", sole_owner.id),
            Some(json!({ "projectId": scene.project })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{owner_err}");
    assert_eq!(scene.memberships_of(&sole_owner).await?, 2);

    // 4. Enable SCIM Push Groups on the project: both admin and project-scoped removal refuse
    //    with SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE and delete nothing.
    let (scim_target, _) = scene.person(false, &[viewers]).await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'SCIM Provider', 'scim-bearer-token', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .execute(&scene.pool)
    .await?;

    let (status, scim_err) = scene
        .ask_as_cookie_without_tenant(
            &master_admin,
            Method::POST,
            &format!("/api/user/{}/remove-from-project", scim_target.id),
            Some(json!({ "projectId": scene.project })),
        )
        .await?;
    assert_eq!(
        (status, scim_err["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!(ou_domain_core::hooks::SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE),
        )
    );
    assert_eq!(scene.memberships_of(&scim_target).await?, 1);

    // Project owner calling Settings > Users > Remove is also refused under SCIM Push Groups.
    sqlx::query(r#"UPDATE "Project" SET "requireSsoForLogin" = false WHERE "_id" = $1"#)
        .bind(scene.project)
        .execute(&scene.pool)
        .await?;
    let (status, owner_scim_err) = scene
        .ask(
            &sole_owner,
            Method::POST,
            "/api/team-member/remove-user-from-project",
            Some(json!({ "userId": scim_target.id })),
        )
        .await?;
    assert_eq!(
        (status, owner_scim_err["message"].clone()),
        (
            StatusCode::BAD_REQUEST,
            json!(ou_domain_core::hooks::SCIM_PUSH_GROUPS_DELETE_MEMBER_MESSAGE),
        )
    );
    assert_eq!(scene.memberships_of(&scim_target).await?, 1);
    Ok(())
}
