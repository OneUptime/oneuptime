//! `XcpNg:WarnExpiringApiTokens` on a fresh PostgreSQL, as Node's `XcpNgApiTokenExpiry` told
//! of a token: whom (the owners of the pools a probe reads through the connection, or the
//! project's owners in their place), each written down first with the token's expiry and the
//! step as the notice's occurrence and their setting seeded; the line on each pool's feed; the
//! step taken once; and a run that stopped part way taken up by the next, or given up when the
//! token changed meanwhile.

use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::xcp_ng_token_expiry::{
    notice_occurrence, run_warn_expiring_xcp_ng_tokens, TokenExpiryStage, NOTICE_EVENT_TYPE,
    NOTICE_KIND,
};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn user(pool: &PgPool, name: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#,
    )
    .bind(id)
    .bind(format!("{name}-{id}@xcp-ng.test"))
    .bind(name)
    .bind(format!("{name}-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn team(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    members: &[Uuid],
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("{name}-{id}"))
    .execute(pool)
    .await?;
    for member in members {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
               VALUES ($1, $2, $3, $4, TRUE, 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(id)
        .bind(member)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

async fn connection(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    kind: &str,
    expires_at: DateTime<Utc>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
           ("_id", "version", "projectId", "name", "connectionType", "address", "isApiTokenSet", "apiTokenExpiresAt")
           VALUES ($1, 1, $2, $3, $4, 'https://xo.example.com', TRUE, $5)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(kind)
    .bind(expires_at)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn xcp_pool(
    pool: &PgPool,
    project: Uuid,
    connection: Uuid,
    name: &str,
    method: &str,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgPool"
           ("_id", "version", "projectId", "name", "slug", "poolIdentifier", "collectionMethod", "xcpNgConnectionId")
           VALUES ($1, 1, $2, $3, $4, $4, $5, $6)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("{name}-{id}"))
    .bind(method)
    .bind(connection)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The deliveries of a connection: (user, occurrence, is project owner, status, attempts).
async fn deliveries(
    pool: &PgPool,
    connection: Uuid,
) -> Result<Vec<(Uuid, i32, bool, String, i32)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "userId", "occurrence", COALESCE("isProjectOwner", FALSE), "status", "attempts"
           FROM "OwnerNotificationDelivery"
           WHERE "kind" = $1 AND "eventId" = $2
           ORDER BY "occurrence", "userId""#,
    )
    .bind(NOTICE_KIND)
    .bind(connection)
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn a_token_is_told_to_its_pools_owners_once_a_step_and_a_stopped_run_is_taken_up(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Acme', $2, 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{project}"))
    .execute(&pool)
    .await?;
    let pool_owner = user(&pool, "pool-owner").await?;
    let team_member = user(&pool, "team-member").await?;
    let project_owner = user(&pool, "project-owner").await?;
    let ops = team(&pool, project, "ops", &[team_member]).await?;
    let owners = team(&pool, project, "owners", &[project_owner]).await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "version")
           VALUES ($1, $2, $3, 'ProjectOwner', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(owners)
    .execute(&pool)
    .await?;

    let now = Utc::now().trunc_subsecs(0);
    let expires_at = now + Duration::days(10);
    let paris = connection(&pool, project, "Paris XO", "XenOrchestra", expires_at).await?;
    let lab = connection(&pool, project, "Lab XO", "XenOrchestra", expires_at).await?;
    let xapi = connection(&pool, project, "Direct", "Xapi", expires_at).await?;
    let production = xcp_pool(&pool, project, paris, "Production", "Probe").await?;
    let staging = xcp_pool(&pool, project, paris, "Staging", "Probe").await?;
    let by_agent = xcp_pool(&pool, project, paris, "By agent", "Agent").await?;
    let lab_pool = xcp_pool(&pool, project, lab, "Lab", "Probe").await?;
    xcp_pool(&pool, project, xapi, "Direct", "Probe").await?;
    sqlx::query(
        r#"INSERT INTO "XcpNgPoolOwnerUser" ("_id", "version", "projectId", "userId", "xcpNgPoolId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(pool_owner)
    .bind(production)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "XcpNgPoolOwnerTeam" ("_id", "version", "projectId", "teamId", "xcpNgPoolId")
           VALUES ($1, 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(ops)
    .bind(staging)
    .execute(&pool)
    .await?;

    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let deps = ExecutorDeps::new(pool.clone(), service, Arc::new(LocalCacheBackend::new(256)));

    // Two weeks before: the Xen Orchestra connections are told of, the direct one never.
    assert_eq!(run_warn_expiring_xcp_ng_tokens(&deps, now).await?, 2);
    let two_weeks = notice_occurrence(expires_at, TokenExpiryStage::TwoWeeks);
    let mut told = vec![pool_owner, team_member];
    told.sort();
    let paris_rows = deliveries(&pool, paris).await?;
    assert_eq!(
        paris_rows
            .iter()
            .map(|(user, occurrence, is_owner, _, _)| (*user, *occurrence, *is_owner))
            .collect::<Vec<_>>(),
        told.iter()
            .map(|user| (*user, two_weeks, false))
            .collect::<Vec<_>>()
    );
    assert!(paris_rows.iter().all(|row| row.3 != "Pending"));
    // The lab's pool has no owner: the project's owners are told in their place.
    let lab_rows = deliveries(&pool, lab).await?;
    assert_eq!(
        lab_rows
            .iter()
            .map(|(user, occurrence, is_owner, _, _)| (*user, *occurrence, *is_owner))
            .collect::<Vec<_>>(),
        vec![(project_owner, two_weeks, true)]
    );
    assert!(deliveries(&pool, xapi).await?.is_empty());

    // Each was given the setting the notice is sent by, on by email.
    let settings: Vec<(Uuid, bool)> = sqlx::query_as(
        r#"SELECT "userId", "alertByEmail" FROM "UserNotificationSetting"
           WHERE "projectId" = $1 AND "eventType" = $2 ORDER BY "userId""#,
    )
    .bind(project)
    .bind(NOTICE_EVENT_TYPE)
    .fetch_all(&pool)
    .await?;
    let mut everyone = vec![pool_owner, team_member, project_owner];
    everyone.sort();
    assert_eq!(
        settings,
        everyone
            .iter()
            .map(|user| (*user, true))
            .collect::<Vec<_>>()
    );

    // The line on the feed of each pool a probe reads, none on the agent's.
    let lines: Vec<(Uuid, String, String, String)> = sqlx::query_as(
        r#"SELECT "xcpNgPoolId", "xcpNgPoolFeedEventType", "feedInfoInMarkdown", "displayColor"
           FROM "XcpNgPoolFeed" WHERE "projectId" = $1 ORDER BY "feedInfoInMarkdown", "xcpNgPoolId""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let date = expires_at.format("%Y-%m-%d").to_string();
    let mut pools: Vec<Uuid> = lines.iter().map(|line| line.0).collect();
    pools.sort();
    let mut expected = vec![production, staging, lab_pool];
    expected.sort();
    assert_eq!(pools, expected);
    assert!(!pools.contains(&by_agent));
    assert!(lines
        .iter()
        .all(|line| line.1 == "XcpNgPoolUpdated" && line.3 == "#ffbf53"));
    assert!(lines.iter().any(|line| line.2
        == format!("⏳ The Xen Orchestra API token of `Paris XO` expires on {date}, in 10 days. Metrics keep coming without it; alarms and backups need it.")));

    // An hour later nothing is told again.
    assert_eq!(
        run_warn_expiring_xcp_ng_tokens(&deps, now + Duration::hours(1)).await?,
        0
    );
    assert_eq!(deliveries(&pool, paris).await?.len(), 2);

    // A run on the last day took the step and stopped before it told the pool's owner: the
    // next run tells them, once, and nobody else.
    let last_day = expires_at - Duration::hours(12);
    let stopped_at = last_day - Duration::minutes(5);
    let last_day_occurrence = notice_occurrence(expires_at, TokenExpiryStage::LastDay);
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
               ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                "isProjectOwner", "status", "attempts", "attemptedAt", "version")
           VALUES ($1, $2, $3, $3, $4, $5, FALSE, 'Pending', 1, $6, 1)"#,
    )
    .bind(project)
    .bind(NOTICE_KIND)
    .bind(paris)
    .bind(last_day_occurrence)
    .bind(pool_owner)
    .bind(stopped_at)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "XcpNgConnection" SET "apiTokenExpiryWarnedAt" = $2 WHERE "_id" = $1"#)
        .bind(paris)
        .bind(stopped_at)
        .execute(&pool)
        .await?;
    // The lab's token was replaced since a stopped run wrote whom to tell: given up.
    sqlx::query(
        r#"INSERT INTO "OwnerNotificationDelivery"
               ("projectId", "kind", "resourceId", "eventId", "occurrence", "userId",
                "isProjectOwner", "status", "attempts", "attemptedAt", "version")
           VALUES ($1, $2, $3, $3, $4, $5, TRUE, 'Pending', 1, $6, 1)"#,
    )
    .bind(project)
    .bind(NOTICE_KIND)
    .bind(lab)
    .bind(notice_occurrence(
        expires_at - Duration::days(30),
        TokenExpiryStage::LastDay,
    ))
    .bind(project_owner)
    .bind(stopped_at)
    .execute(&pool)
    .await?;

    // The lab's own last day is told; the stopped run's Paris notice is told by resuming it.
    assert_eq!(run_warn_expiring_xcp_ng_tokens(&deps, last_day).await?, 1);
    let paris_rows = deliveries(&pool, paris).await?;
    let resumed: Vec<_> = paris_rows
        .iter()
        .filter(|row| row.1 == last_day_occurrence)
        .collect();
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0].0, pool_owner);
    assert_ne!(resumed[0].3, "Pending");
    assert_eq!(resumed[0].4, 2);
    let lab_rows = deliveries(&pool, lab).await?;
    assert!(lab_rows
        .iter()
        .any(|row| row.1 != two_weeks && row.1 != last_day_occurrence && row.3 == "Failed"));
    assert!(lab_rows
        .iter()
        .any(|row| row.1 == last_day_occurrence && row.0 == project_owner && row.3 != "Pending"));
    Ok(())
}
