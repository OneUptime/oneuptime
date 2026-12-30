//! What a probe's own page asks about the probe - its self-checks, why its key was refused, how
//! many devices it can poll - is answered for a probe that the person may read: by its labels, by
//! its owners where their permission is limited to Owned, and not one that a block with a label
//! takes away. A probe they do not reach is refused as one that the project does not have
//! (#18865).

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::Value;
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

/// What the page asks about its probe.
const ANSWERS: [&str; 3] = ["self-checks", "key-refusal", "device-poll-capacity"];

const NOT_THIS_PROJECTS: &str = "You are not authorized to access this project's data.";

/// A project with a probe in Frankfurt, labelled Production and owned by the team Network, and
/// one in London, labelled Staging and owned by the team Office. The person is in both teams.
struct World {
    app: Router,
    resolver: Arc<InMemoryAuthResolver>,
    project: Uuid,
    person: Uuid,
    network: Uuid,
    staging: Uuid,
    production: Uuid,
    frankfurt: Uuid,
    london: Uuid,
}

impl World {
    async fn new(pool: &PgPool) -> Result<Self, Box<dyn Error>> {
        let project = Uuid::new_v4();
        let person = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", name, slug, version)
               VALUES ($1, 'Acme', 'acme', 1)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", email, name, slug, version)
               VALUES ($1, 'sam@example.com', 'Sam', 'sam', 1)"#,
        )
        .bind(person)
        .execute(pool)
        .await?;

        let mut made = Vec::new();
        for (city, label, team) in [
            ("frankfurt", "production", "network"),
            ("london", "staging", "office"),
        ] {
            let (probe_id, label_id, team_id) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
            sqlx::query(
                r#"INSERT INTO "Probe" ("_id", "projectId", name, slug, key, "probeVersion", version)
                   VALUES ($1, $2, $3, $3, $3, '18.8.0', 1)"#,
            )
            .bind(probe_id)
            .bind(project)
            .bind(city)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "Label" ("_id", "projectId", name, slug, color, version)
                   VALUES ($1, $2, $3, $3, '#16a34a', 1)"#,
            )
            .bind(label_id)
            .bind(project)
            .bind(label)
            .execute(pool)
            .await?;
            sqlx::query(r#"INSERT INTO "ProbeLabel" ("probeId", "labelId") VALUES ($1, $2)"#)
                .bind(probe_id)
                .bind(label_id)
                .execute(pool)
                .await?;
            sqlx::query(
                r#"INSERT INTO "Team" ("_id", "projectId", name, slug, version)
                   VALUES ($1, $2, $3, $3, 1)"#,
            )
            .bind(team_id)
            .bind(project)
            .bind(team)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("projectId", "teamId", "userId",
                       "hasAcceptedInvitation", version)
                   VALUES ($1, $2, $3, true, 1)"#,
            )
            .bind(project)
            .bind(team_id)
            .bind(person)
            .execute(pool)
            .await?;
            sqlx::query(
                r#"INSERT INTO "ProbeOwnerTeam" ("projectId", "teamId", "probeId", version)
                   VALUES ($1, $2, $3, 1)"#,
            )
            .bind(project)
            .bind(team_id)
            .bind(probe_id)
            .execute(pool)
            .await?;
            made.push((probe_id, label_id, team_id));
        }

        let resolver = Arc::new(InMemoryAuthResolver::new("probe-page-permissions"));
        resolver.add_project(ProjectAuthState {
            project_id: project.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        resolver.set_user_global_permissions(
            person.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver.clone(),
            Arc::new(PgCoreStore::new(pool.clone())),
        )));
        Ok(Self {
            app,
            resolver,
            project,
            person,
            network: made[0].2,
            staging: made[1].1,
            production: made[0].1,
            frankfurt: made[0].0,
            london: made[1].0,
        })
    }

    /// What `route` answers about `probe` to the person, who holds `probes` beside a permission
    /// to read the network devices. That one reads the probes that poll them too, so it has the
    /// limits of the first of `probes`.
    async fn ask(
        &self,
        probes: &[UserPermission],
        probe: Uuid,
        route: &str,
    ) -> Result<(StatusCode, Value), Box<dyn Error>> {
        let mut permissions = probes.to_vec();
        permissions.extend(probes.first().map(|limited| UserPermission {
            permission: "NetworkViewer".to_string(),
            ..limited.clone()
        }));
        self.resolver.set_user_tenant_permissions(
            self.person.to_string(),
            self.project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
            Vec::new(),
        );
        let jwt = self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: self.person.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?;
        let request = Request::builder()
            .uri(format!("/api/probe/{probe}/{route}"))
            .header("authorization", format!("Bearer {jwt}"))
            .header(HEADER_PROJECT_ID, self.project.to_string())
            .body(Body::empty())?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?))
    }

    /// With `probes`, the page of the probe in Frankfurt is answered, and that of the one in
    /// London as the page of a probe that the project does not have.
    async fn assert_only_frankfurt_is_answered(&self, probes: &[UserPermission]) -> TestResult {
        for route in ANSWERS {
            let (status, answer) = self.ask(probes, self.frankfurt, route).await?;
            assert_eq!(status, StatusCode::OK, "{route}: {answer}");
            for probe in [self.london, Uuid::new_v4()] {
                let (status, answer) = self.ask(probes, probe, route).await?;
                assert_eq!(
                    (status, &answer["message"]),
                    (
                        StatusCode::UNPROCESSABLE_ENTITY,
                        &Value::from(NOT_THIS_PROJECTS)
                    ),
                    "{route}: {answer}"
                );
            }
        }
        Ok(())
    }
}

#[tokio::test]
async fn a_probes_page_is_answered_by_the_labels_of_a_permission() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let label = world.production.to_string();
    let limited = UserPermission::allow("ReadProjectProbe").with_labels([label]);
    world.assert_only_frankfurt_is_answered(&[limited]).await
}

/// Monitors are set up with probes, so Owned limits which of them one changes and not which one
/// reads: the list of probes shows them all, and the page of each is answered.
#[tokio::test]
async fn a_probes_page_is_answered_by_an_owned_permission_for_each_probe() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let owned = [UserPermission::allow("ReadProjectProbe")
        .with_scope(PermissionScope::Owned)
        .with_team(world.network.to_string(), Some("Network"))];
    for route in ANSWERS {
        for probe in [world.frankfurt, world.london] {
            let (status, answer) = world.ask(&owned, probe, route).await?;
            assert_eq!(status, StatusCode::OK, "{route}: {answer}");
        }
        let (status, answer) = world.ask(&owned, Uuid::new_v4(), route).await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{route}: {answer}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_probes_page_is_not_answered_for_a_probe_a_block_with_a_label_takes_away() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let world = World::new(&pool).await?;
    let label = world.staging.to_string();
    let every = UserPermission::allow("ReadProjectProbe");
    let block = UserPermission::block("ReadProjectProbe").with_labels([label]);
    world
        .assert_only_frankfurt_is_answered(&[every, block])
        .await
}
