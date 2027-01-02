//! Somebody taken out of a project may do nothing there from their next request on, however
//! they leave it: removed by its owner (Settings > Users), by a master admin (Admin Dashboard),
//! or by leaving their team. What a person may do is kept between requests for hours, so each of
//! these builds it again at once (`TeamMemberService.refreshTokens`), as the membership's own
//! delete does - on PostgreSQL, through the server's `PgAuthResolver` and its shared cache.

use super::leaving_a_project_cleanup_pg::put;
use async_trait::async_trait;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::session_token::{sign_session_token, SessionTokenFields};
use ou_base_api::{
    BaseApiConfig, BaseApiRouter, PgAuthResolver, PgAuthSettings, HEADER_PROJECT_ID,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    CarryForward, DbError, DeleteBy, HookContext, ModelHooks, OnDelete, PermissionRefreshRelay,
    PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_core::hooks::{register_model_hooks_with_permissions, TeamMemberHooks};
use ou_domain_core::projects::REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE;
use ou_domain_core::{
    api_key_hash, build_router, CoreDomainConfig, CoreDomainState, PgCoreStore,
    USER_SESSION_REQUIRED_MESSAGE,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{AssertSqlSafe, PgPool};
use std::net::SocketAddr;
use std::sync::{Arc, OnceLock};
use tower::ServiceExt;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub(super) const SECRET: &str = concat!("leaving-", "a-project-", "pg-secret");

/// A project, the routes that take people out of it, and who asks them.
pub(super) struct Scene {
    app: Router,
    pub(super) pool: PgPool,
    pub(super) project: Uuid,
}

/// Somebody signed in: their account, and their session's bearer token.
pub(super) struct Person {
    pub(super) id: Uuid,
    bearer: String,
}

/// An Enterprise server whose license covers this one feature.
#[derive(Debug)]
pub(super) struct Covering(pub(super) &'static str);

impl EnterpriseFeatures for Covering {
    fn is_enterprise_edition(&self) -> bool {
        true
    }

    fn is_feature_active(&self, feature: &str) -> bool {
        feature == self.0
    }
}

/// What a scene's server runs with beside its database: nothing on the Community Edition.
/// What a test sets of the server's state itself.
type OfItsOwn = Box<dyn FnOnce(&mut CoreDomainState) + Send>;

#[derive(Default)]
pub(super) struct Server {
    pub(super) features: Option<Arc<dyn EnterpriseFeatures>>,
    /// What it writes its records through, and the relay their hooks build permissions with.
    pub(super) records: Option<(Arc<PgService>, PermissionRefreshRelay)>,
    /// What else is its own, set before it serves.
    pub(super) own: Option<OfItsOwn>,
}

impl Scene {
    async fn start(pool: PgPool) -> TestResult<Self> {
        Self::start_on(pool, Server::default()).await
    }

    async fn start_with_scim_active(pool: PgPool) -> TestResult<Self> {
        let server = Server {
            features: Some(Arc::new(Covering("scim"))),
            ..Server::default()
        };
        Self::start_on(pool, server).await
    }

    pub(super) async fn start_on(pool: PgPool, server: Server) -> TestResult<Self> {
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
                    enterprise_edition: server.features.is_some(),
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
        let mut state = CoreDomainState::with_in_memory_providers(config, resolver.clone(), store);
        if let Some(features) = server.features {
            state.enterprise_features = features;
        }
        if let Some((records, permissions)) = server.records {
            state.records = Some(records);
            state.permissions = permissions;
        }
        if let Some(own) = server.own {
            own(&mut state);
        }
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
    pub(super) async fn team(&self, permission: &str) -> TestResult<Uuid> {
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
    pub(super) async fn person(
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
    pub(super) async fn ask_as_cookie_without_tenant(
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
    pub(super) async fn ask(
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

    /// Makes `memberships` invitations that nobody has accepted yet.
    pub(super) async fn only_invited(&self, memberships: &[Uuid]) -> TestResult {
        sqlx::query(
            r#"UPDATE "TeamMember" SET "hasAcceptedInvitation" = false WHERE "_id" = ANY($1)"#,
        )
        .bind(memberships)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// `person` leaves the team that `membership` is of, or turns the invitation to it down.
    async fn leave(&self, person: &Person, membership: Uuid) -> TestResult<(StatusCode, Value)> {
        let uri = format!("/api/team-member/{membership}/leave");
        self.ask(person, Method::POST, &uri, None).await
    }

    /// `person` may not leave the team that `membership` is of, as it blocks something for them,
    /// and is still on every team they were on.
    async fn may_not_leave(&self, person: &Person, membership: Uuid) -> TestResult {
        let before = self.memberships_of(person).await?;
        let (status, body) = self.leave(person, membership).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{body}");
        let message = body["message"].as_str().unwrap_or_default();
        assert!(
            message.starts_with("You cannot leave the ManageProjectBilling team: it blocks"),
            "{body}"
        );
        assert_eq!(self.memberships_of(person).await?, before);
        Ok(())
    }

    /// `person` leaves the team that `membership` is of, or turns the invitation to it down, and is
    /// on no team of the project any more, nor invited to one.
    async fn leaves_for_good(&self, person: &Person, membership: Uuid) -> TestResult {
        let (status, body) = self.leave(person, membership).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(self.memberships_of(person).await?, 0);
        Ok(())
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

/// What a team gives its people ends with the rows that give it, whichever request changes them:
/// the person removed from the project, their membership, the team's permission or the team itself
/// deleted over the API, or the permission made a smaller one. An admin who stays signed in all
/// along makes no API key in the project from then on.
#[tokio::test]
async fn an_admin_makes_no_api_key_once_what_made_them_one_is_gone() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let permissions = PermissionRefreshRelay::new();
    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_permissions(&mut hooks, permissions.clone())?;
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let service_config = PgServiceConfig {
        hooks,
        encryption_secret: SECRET.to_string(),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor.clone(), service_config.clone());
    let auth = Arc::new(OnceLock::new());
    let found = auth.clone();
    let server = Server {
        records: Some((Arc::new(service), permissions)),
        own: Some(Box::new(move |state| {
            let _ = found.set(state.auth.clone());
        })),
        ..Server::default()
    };
    let scene = Scene::start_on(pool, server).await?;
    // The same project's records, as the API serves them to the same people.
    let records = Scene {
        app: BaseApiRouter::build(BaseApiConfig {
            executor,
            auth_resolver: auth.get().ok_or("no resolver")?.clone(),
            service_config,
            markdown_files_resolver: None,
            mount_prefix: "/api".to_string(),
        }),
        pool: scene.pool.clone(),
        project: scene.project,
    };
    let owners = scene.team("ProjectOwner").await?;
    let (owner, _) = scene.person(false, &[owners]).await?;
    for way in ["removed", "membership", "permission", "smaller", "team"] {
        let team = scene.team("ProjectAdmin").await?;
        let (admin, memberships) = scene.person(false, &[team]).await?;
        let makes_a_key = || {
            let key = json!({ "name": "Nightly export", "expiresAt": "2100-01-01T00:00:00.000Z" });
            let key = Some(json!({ "data": key }));
            records.ask(&admin, Method::POST, "/api/api-key", key)
        };
        let (status, body) = makes_a_key().await?;
        assert_eq!(status, StatusCode::OK, "{way}: {body}");

        let permission: Uuid =
            sqlx::query_scalar(r#"SELECT "_id" FROM "TeamPermission" WHERE "teamId" = $1"#)
                .bind(team)
                .fetch_one(&scene.pool)
                .await?;
        let (at, method, uri, body) = match way {
            "removed" => (
                &scene,
                Method::POST,
                "/api/team-member/remove-user-from-project".to_string(),
                Some(json!({ "userId": admin.id })),
            ),
            "membership" => (
                &records,
                Method::DELETE,
                format!("/api/team-member/{}", memberships[0]),
                None,
            ),
            "permission" => (
                &records,
                Method::DELETE,
                format!("/api/team-permission/{permission}"),
                None,
            ),
            "smaller" => (
                &records,
                Method::PUT,
                format!("/api/team-permission/{permission}"),
                Some(json!({ "data": { "permission": "Viewer" } })),
            ),
            _ => (&records, Method::DELETE, format!("/api/team/{team}"), None),
        };
        let (status, body) = at.ask(&owner, method, &uri, body).await?;
        assert_eq!(status, StatusCode::OK, "{way}: {body}");

        let (status, body) = makes_a_key().await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{way}: {body}");
    }
    Ok(())
}

/// Leaving a team is held to what Node's leave route held it to. Leaving a team whose block keeps
/// something from the person, while another team keeps them in the project, lifts that block, so
/// it needs the permission the block takes away (`assertRemoverMayLiftBlocks`); leaving a team
/// that blocks nothing does not. While SCIM Push Groups manages the project's teams nobody leaves
/// one by hand, for as long as SCIM works. What is refused removes nothing.
#[tokio::test]
async fn leaving_a_team_lifts_no_block_and_leaves_no_identity_providers_team() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start_with_scim_active(pool).await?;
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

    // Where SCIM does not work, no identity provider can take anybody out of a team any more: the
    // same setting, kept from a time it did, holds nobody.
    let ce_scene = Scene::start(scene.pool.clone()).await?;
    let ce_viewers = ce_scene.team("Viewer").await?;
    let (ce_member, ce_theirs) = ce_scene.person(false, &[ce_viewers]).await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" ("_id", "version", "projectId", "name", "bearerToken", "enablePushGroups")
           VALUES ($1, 1, $2, 'Stale SCIM', 'scim-bearer-token', true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(ce_scene.project)
    .execute(&ce_scene.pool)
    .await?;
    let (ce_status, ce_body) = ce_scene
        .ask(&ce_member, Method::POST, &leave(ce_theirs[0]), None)
        .await?;
    assert_eq!(ce_status, StatusCode::OK, "{ce_body}");
    assert_eq!(ce_scene.memberships_of(&ce_member).await?, 0);
    Ok(())
}

/// Whoever is invited to several teams of a project joins all of them or none, as accepting one
/// invitation accepts the others: turning one down turns them all down, so nobody picks the teams
/// that block nothing for them. The only invitation can be turned down whatever its team blocks,
/// also where the project's single sign-on lets people in.
#[tokio::test]
async fn an_invitation_turned_down_takes_the_projects_others_with_it() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scene = Scene::start(pool.clone()).await?;
    let members = scene.team("ProjectMember").await?;
    let kept_from_billing = scene.blocking_team("ManageProjectBilling").await?;
    let both = [members, kept_from_billing];
    let (invited, invitations) = scene.person(false, &both).await?;
    let (somebody_else, theirs) = scene.person(false, &both).await?;
    scene.only_invited(&invitations).await?;
    scene.only_invited(&theirs).await?;
    scene.leaves_for_good(&invited, invitations[1]).await?;
    assert_eq!(scene.memberships_of(&somebody_else).await?, 2);
    scene.leaves_for_good(&somebody_else, theirs[0]).await?;

    single_sign_on(&scene, SIGN_INS[0], members).await?;
    let (invited_once, invitation) = scene.person(false, &[kept_from_billing]).await?;
    scene.only_invited(&invitation).await?;
    scene.leaves_for_good(&invited_once, invitation[0]).await?;

    // Somebody who is in the project, and invited to one more team, is held to what its members
    // are, whichever of the two they would be rid of.
    let (member, theirs) = scene.person(false, &both).await?;
    scene.only_invited(&theirs[1..]).await?;
    scene.may_not_leave(&member, theirs[1]).await?;
    let (member, theirs) = scene.person(false, &both).await?;
    scene.only_invited(&theirs[..1]).await?;
    scene.may_not_leave(&member, theirs[1]).await
}

/// A kind of single sign-on: the table of the provider, that of the projects a server's own one is
/// on for, with its column naming the provider, and that of the teams whoever signs in joins, with
/// its column naming the row that they are of.
type SignIn = (
    &'static str,
    Option<(&'static str, &'static str)>,
    &'static str,
    &'static str,
);

const SIGN_INS: [SignIn; 4] = [
    ("ProjectSSO", None, "ProjectSsoTeam", "projectSsoId"),
    ("ProjectOIDC", None, "ProjectOidcTeam", "projectOidcId"),
    (
        "GlobalSSO",
        Some(("GlobalSSOProject", "globalSsoId")),
        "GlobalSSOProjectTeam",
        "globalSsoProjectId",
    ),
    (
        "GlobalOIDC",
        Some(("GlobalOIDCProject", "globalOidcId")),
        "GlobalOIDCProjectTeam",
        "globalOidcProjectId",
    ),
];

/// Has whoever signs in to the scene's project with `sign_in`, and is not in it, join `team`: the
/// row that turns it on for the project, which its teams are of.
async fn single_sign_on(scene: &Scene, sign_in: SignIn, team: Uuid) -> TestResult<Uuid> {
    let (provider, of_project, _, _) = sign_in;
    let mut conn = scene.pool.acquire().await?;
    let mut given = json!({ "projectId": scene.project, "isEnabled": true });
    let id = match of_project {
        None => put(&mut conn, provider, given).await?,
        Some((table, names)) => {
            given[names] = json!(put(&mut conn, provider, json!({ "isEnabled": true })).await?);
            put(&mut conn, table, given).await?
        }
    };
    joined_too(scene, sign_in, id, team).await?;
    Ok(id)
}

/// Has whoever joins the project through the single sign-on `id` join `team` too.
async fn joined_too(scene: &Scene, sign_in: SignIn, id: Uuid, team: Uuid) -> TestResult {
    let (_, _, teams, names) = sign_in;
    sqlx::query(AssertSqlSafe(format!(
        r#"INSERT INTO "{teams}" ("{names}", "teamId") VALUES ($1, $2) ON CONFLICT DO NOTHING"#
    )))
    .bind(id)
    .bind(team)
    .execute(&scene.pool)
    .await?;
    Ok(())
}

/// Whoever leaves the last team they are in is out of the project, and its blocks go with them -
/// but where its single sign-on puts them on other teams once they sign in again, without anybody's
/// doing. There the last team is left as one of several is, only by whoever could lift its blocks.
/// Everybody else leaves as they please.
#[tokio::test]
async fn whoever_single_sign_on_lets_back_in_cannot_leave_a_block_behind() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for sign_in in SIGN_INS {
        let scene = Scene::start(pool.clone()).await?;
        let members = scene.team("ProjectMember").await?;
        let kept_from_billing = scene.blocking_team("ManageProjectBilling").await?;
        let only_kept_from_billing = [kept_from_billing];
        let id = single_sign_on(&scene, sign_in, members).await?;
        let (blocked, theirs) = scene.person(false, &only_kept_from_billing).await?;
        scene.may_not_leave(&blocked, theirs[0]).await?;
        // Their team blocks nothing.
        let (free, membership) = scene.person(false, &[members]).await?;
        scene.leaves_for_good(&free, membership[0]).await?;
        // Whoever comes back is on the team that blocks it again.
        joined_too(&scene, sign_in, id, kept_from_billing).await?;
        scene.leaves_for_good(&blocked, theirs[0]).await?;

        // A provider that puts nobody on a team, and one that is off.
        let (provider, of_project, teams, names) = sign_in;
        let switch = of_project.map_or(provider, |(table, _)| table);
        let no_teams = format!(r#"DELETE FROM "{teams}" WHERE "{names}" = $1"#);
        let off = format!(r#"UPDATE "{switch}" SET "isEnabled" = false WHERE "_id" = $1"#);
        for sql in [no_teams, off] {
            sqlx::query(AssertSqlSafe(sql))
                .bind(id)
                .execute(&pool)
                .await?;
            let (blocked, theirs) = scene.person(false, &only_kept_from_billing).await?;
            scene.leaves_for_good(&blocked, theirs[0]).await?;
            joined_too(&scene, sign_in, id, members).await?;
        }
    }

    // Whoever opens a project bought on the Vercel Marketplace from there joins the team of their
    // role in it.
    let scene = Scene::start(pool.clone()).await?;
    let members = scene.team("ProjectMember").await?;
    let kept_from_billing = scene.blocking_team("ManageProjectBilling").await?;
    sqlx::query(r#"UPDATE "Team" SET "name" = 'Members' WHERE "_id" = $1"#)
        .bind(members)
        .execute(&pool)
        .await?;
    let mut conn = pool.acquire().await?;
    let purchase =
        json!({ "projectId": scene.project, "marketplace": "Vercel", "status": "Active" });
    let purchase = put(&mut conn, "MarketplaceSubscription", purchase).await?;
    let (blocked, theirs) = scene.person(false, &[kept_from_billing]).await?;
    scene.may_not_leave(&blocked, theirs[0]).await?;
    sqlx::query(r#"UPDATE "MarketplaceSubscription" SET "status" = 'Cancelled' WHERE "_id" = $1"#)
        .bind(purchase)
        .execute(&mut *conn)
        .await?;
    scene.leaves_for_good(&blocked, theirs[0]).await
}

/// A project's SCIM connection, whose Default Teams are kept as a single sign-on's teams are.
const SCIM: SignIn = ("ProjectSCIM", None, "ProjectScimTeam", "projectScimId");

/// Whoever the identity provider keeps in the project by SCIM is back on the connection's Default
/// Teams with its next update of them, without anybody's doing here: their last team too is left as
/// one of several is. Where SCIM does not work everybody leaves as they please: without a license
/// that covers it, and on a plan below Scale on OneUptime Cloud.
#[tokio::test]
async fn whoever_scim_lets_back_in_cannot_leave_a_block_behind() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    for (is_cloud, plan, licensed, lets_people_back_in) in [
        (false, None, "scim", true),
        (false, None, "audit-logs", false),
        (true, Some("Scale"), "scim", true),
        (true, Some("Enterprise"), "scim", true),
        (true, Some("Growth"), "scim", false),
        (true, None, "scim", false),
    ] {
        let own = move |state: &mut CoreDomainState| state.config.billing_enabled = is_cloud;
        let server = Server {
            features: Some(Arc::new(Covering(licensed))),
            own: Some(Box::new(own)),
            ..Server::default()
        };
        let scene = Scene::start_on(pool.clone(), server).await?;
        sqlx::query(r#"UPDATE "Project" SET "planName" = $2 WHERE "_id" = $1"#)
            .bind(scene.project)
            .bind(plan)
            .execute(&pool)
            .await?;
        let members = scene.team("ProjectMember").await?;
        let kept_from_billing = scene.blocking_team("ManageProjectBilling").await?;
        let connection = single_sign_on(&scene, SCIM, members).await?;

        // One team after the other, the one that blocks something last.
        let (blocked, theirs) = scene.person(false, &[members, kept_from_billing]).await?;
        scene.may_not_leave(&blocked, theirs[1]).await?;
        let (status, body) = scene.leave(&blocked, theirs[0]).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        if !lets_people_back_in {
            scene.leaves_for_good(&blocked, theirs[1]).await?;
            continue;
        }
        scene.may_not_leave(&blocked, theirs[1]).await?;
        // Whoever comes back is on the team that blocks it again.
        joined_too(&scene, SCIM, connection, kept_from_billing).await?;
        scene.leaves_for_good(&blocked, theirs[1]).await?;

        // A connection that puts nobody on a team, and one that was deleted.
        for gone in [
            r#"DELETE FROM "ProjectScimTeam" WHERE "projectScimId" = $1"#,
            r#"UPDATE "ProjectSCIM" SET "deletedAt" = now() WHERE "_id" = $1"#,
        ] {
            sqlx::query(gone).bind(connection).execute(&pool).await?;
            let (blocked, theirs) = scene.person(false, &[kept_from_billing]).await?;
            scene.leaves_for_good(&blocked, theirs[0]).await?;
            joined_too(&scene, SCIM, connection, members).await?;
        }
    }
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
    let scene = Scene::start_with_scim_active(pool).await?;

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

/// Spy hook mirroring `ou-ee`'s `TeamMemberBillingHooks` (`TeamMember:SyncSubscriptionSeats`):
/// records every `on_before_delete` + `on_delete_success` pair fired via `PgService::delete_by`.
#[derive(Debug, Default)]
struct SeatSyncSpyHooks {
    before_count: Mutex<usize>,
    synced_deletions: Mutex<Vec<Vec<Uuid>>>,
}

#[async_trait]
impl ModelHooks for SeatSyncSpyHooks {
    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        *self.before_count.lock() += 1;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(true),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if on_delete.carry_forward.take::<bool>().is_some() {
            self.synced_deletions.lock().push(deleted_ids.to_vec());
        }
        Ok(())
    }
}

/// Regression test for `#16346` (`R2-T2-02`):
/// - `POST /api/team-member/remove-user-from-project` rejects project API keys (`422`).
/// - A team owner holding `RemoveProjectTeamMembers` with `scope = 'Owned'` is refused
///   (`400 REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE`) when targeting a member who also belongs
///   to an unowned team, leaving 0 rows deleted.
/// - Both `POST /api/team-member/remove-user-from-project` (for an in-reach target) and
///   `POST /api/team-member/:id/leave` delete via `PgService::delete_by`, firing both
///   `TeamMemberHooks` and additional `TeamMember` billing hooks (`TeamMember:SyncSubscriptionSeats`).
#[tokio::test]
async fn remove_user_from_project_and_leave_enforce_user_session_owned_scope_and_fire_seat_sync_hooks(
) -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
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
    let mut state = CoreDomainState::with_in_memory_providers(config, resolver.clone(), store);
    assert!(state.permissions.relay_to(resolver));

    let seat_spy = Arc::new(SeatSyncSpyHooks::default());
    let mut registry = PgHookRegistry::new();
    registry.register(
        "TeamMember",
        Arc::new(TeamMemberHooks::default().with_permissions(state.permissions.clone())),
    )?;
    registry.register_additional("TeamMember", Arc::clone(&seat_spy) as Arc<dyn ModelHooks>)?;
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ));
    state.records = Some(pg_service);

    let scene = Scene {
        app: build_router(Arc::new(state)),
        pool,
        project: Uuid::new_v4(),
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Scoped Co', $2)"#,
    )
    .bind(scene.project)
    .bind(format!("scoped-co-{}", scene.project.simple()))
    .execute(&scene.pool)
    .await?;

    // Team with Owned-scoped RemoveProjectTeamMembers (plus ProjectUser for read)
    let owned_remover_team = Uuid::new_v4();
    let owned_team = Uuid::new_v4();
    let other_team = Uuid::new_v4();
    for (tid, name) in [
        (owned_remover_team, "Managers"),
        (owned_team, "Alpha Squad"),
        (other_team, "Security Admins"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(tid)
        .bind(scene.project)
        .bind(name)
        .bind(format!("team-{}", tid.simple()))
        .execute(&scene.pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
               "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, 'RemoveProjectTeamMembers', false, 'Owned'),
                  ($4, 1, $2, $3, 'ProjectUser', false, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .bind(owned_remover_team)
    .bind(Uuid::new_v4())
    .execute(&scene.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission",
               "isBlockPermission", "scope")
           VALUES ($1, 1, $2, $3, 'ProjectMember', false, 'All'),
                  ($4, 1, $2, $5, 'ProjectAdmin', false, 'All')"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .bind(owned_team)
    .bind(Uuid::new_v4())
    .bind(other_team)
    .execute(&scene.pool)
    .await?;

    let (team_owner, _) = scene.person(false, &[owned_remover_team]).await?;
    // Make `team_owner` owner of `owned_team` ONLY (NOT `other_team`).
    sqlx::query(
        r#"INSERT INTO "TeamOwnerUser" ("_id", "version", "projectId", "ownedTeamId", "userId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .bind(owned_team)
    .bind(team_owner.id)
    .execute(&scene.pool)
    .await?;

    let (target_in_both, _) = scene.person(false, &[owned_team, other_team]).await?;
    let (target_in_owned_only, owned_only_ms) = scene.person(false, &[owned_team]).await?;
    let (leaver, leaver_ms) = scene.person(false, &[owned_team]).await?;

    // Seed a real project API key with ProjectOwner + RemoveProjectTeamMembers
    let api_key_plain = Uuid::new_v4();
    let api_key_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ApiKey" ("_id", "version", "projectId", "name", "slug", "apiKey", "expiresAt")
           VALUES ($1, 1, $2, 'Full Key', 'full-key', $3, now() + interval '30 days')"#,
    )
    .bind(api_key_id)
    .bind(scene.project)
    .bind(api_key_hash(&api_key_plain.to_string(), SECRET))
    .execute(&scene.pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ApiKeyPermission" ("_id", "version", "projectId", "apiKeyId", "permission", "isBlockPermission")
           VALUES ($1, 1, $2, $3, 'ProjectOwner', false)"#,
    )
    .bind(Uuid::new_v4())
    .bind(scene.project)
    .bind(api_key_id)
    .execute(&scene.pool)
    .await?;

    // 1. Project API key MUST be rejected on remove-user-from-project (422)
    let mut api_req = Request::builder()
        .method(Method::POST)
        .uri("/api/team-member/remove-user-from-project")
        .header("apikey", api_key_plain.to_string())
        .header(HEADER_PROJECT_ID, scene.project.to_string())
        .header("content-type", "application/json")
        .body(Body::from(serde_json::to_vec(&json!({
            "userId": target_in_owned_only.id
        }))?))?;
    api_req
        .extensions_mut()
        .insert(ConnectInfo(SocketAddr::from(([127, 0, 0, 1], 4000))));
    let api_resp = scene.app.clone().oneshot(api_req).await?;
    let api_status = api_resp.status();
    let api_body: Value =
        serde_json::from_slice(&api_resp.into_body().collect().await?.to_bytes())?;
    assert_eq!(api_status, StatusCode::UNPROCESSABLE_ENTITY, "{api_body}");
    assert_eq!(api_body["message"], json!(USER_SESSION_REQUIRED_MESSAGE));
    assert_eq!(scene.memberships_of(&target_in_owned_only).await?, 1);
    assert!(seat_spy.synced_deletions.lock().is_empty());

    // 2. Owned-scoped team owner targeting user in BOTH owned_team and unowned other_team:
    //    MUST be refused with 400 REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE and delete 0 rows!
    let (status, body) = scene
        .ask(
            &team_owner,
            Method::POST,
            "/api/team-member/remove-user-from-project",
            Some(json!({ "userId": target_in_both.id })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(body["message"], json!(REMOVE_FROM_SOME_TEAMS_ONLY_MESSAGE));
    assert_eq!(
        scene.memberships_of(&target_in_both).await?,
        2,
        "neither membership may be deleted when caller does not reach every team"
    );
    assert!(seat_spy.synced_deletions.lock().is_empty());

    // 3. Owned-scoped team owner targeting user ONLY in owned_team:
    //    succeeds with 200, deletes 1 row, and fires SeatSyncSpyHooks via PgService::delete_by!
    let (status, body) = scene
        .ask(
            &team_owner,
            Method::POST,
            "/api/team-member/remove-user-from-project",
            Some(json!({ "userId": target_in_owned_only.id })),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["numberOfMembershipsDeleted"], 1);
    assert_eq!(scene.memberships_of(&target_in_owned_only).await?, 0);
    assert_eq!(
        *seat_spy.synced_deletions.lock(),
        vec![vec![owned_only_ms[0]]]
    );

    // 4. POST /api/team-member/:id/leave ALSO deletes via PgService::delete_by and fires SeatSyncSpyHooks!
    let (status, body) = scene
        .ask(
            &leaver,
            Method::POST,
            &format!("/api/team-member/{}/leave", leaver_ms[0]),
            None,
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(scene.memberships_of(&leaver).await?, 0);
    assert_eq!(
        *seat_spy.synced_deletions.lock(),
        vec![vec![owned_only_ms[0]], vec![leaver_ms[0]]]
    );
    assert_eq!(*seat_spy.before_count.lock(), 2);

    Ok(())
}
