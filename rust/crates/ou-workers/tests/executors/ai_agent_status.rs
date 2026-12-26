//! `AIAgent:UpdateConnectionStatus` run as the worker runs it, on a database with the schema a
//! new installation has: an AI agent's status follows its heartbeat, and its owners are told when
//! it changes - not when it first gets one - as Node's job and `AIAgentService` told them.

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_notifications::test_mail::TestMail;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::ai_agent_status::{
    update_ai_agent_connection_status_at, AI_AGENT_STATUS_NOTICE_JOB_NAME,
    EVENT_AI_AGENT_STATUS_CHANGED_OWNER,
};
use ou_workers::notices_on_their_way;
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

use super::fixtures::{self, run_waiting_jobs, TestResult};

/// The worker, whose emails `TestMail` takes.
fn deps(pool: &PgPool) -> (ExecutorDeps, TestMail) {
    let (deps, _cache) = fixtures::deps(pool, Vec::new());
    let mail = TestMail::default();
    let service = mail.service(Arc::clone(&deps.service));
    (deps.with_mail_service(service), mail)
}

/// The owners of the agents are told what they are owed. How many of those notices are still owed.
async fn tell(deps: &ExecutorDeps) -> Result<usize, Box<dyn std::error::Error>> {
    let (_, failed) = run_waiting_jobs(deps, AI_AGENT_STATUS_NOTICE_JOB_NAME).await?;
    Ok(failed.len())
}

async fn create_project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Agents', $1) RETURNING _id"#,
    )
    .bind(format!("agents-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// A member of `team` in `project`, whose verified address is `email`, who turned the "AI agent
/// status changed" email on when `wants_notice`.
async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    email: &str,
    wants_notice: bool,
) -> Result<Uuid, sqlx::Error> {
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" (version, email, slug, timezone) VALUES (1, $1, $2, 'Europe/Berlin') RETURNING _id"#,
    )
    .bind(email)
    .bind(format!("user-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "UserEmail" (version, "projectId", "userId", email, "isVerified", "verificationCode")
           VALUES (1, $1, $2, $3, TRUE, '000000')"#,
    )
    .bind(project)
    .bind(user)
    .bind(email)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" (version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES (1, $1, $2, $3, TRUE)"#,
    )
    .bind(project)
    .bind(team)
    .bind(user)
    .execute(pool)
    .await?;
    if wants_notice {
        sqlx::query(
            r#"INSERT INTO "UserNotificationSetting" ("_id", "projectId", "userId", "eventType", "alertByEmail", "createdAt", "updatedAt", "version")
               VALUES (gen_random_uuid(), $1, $2, $3, TRUE, now(), now(), 1)"#,
        )
        .bind(project)
        .bind(user)
        .bind(EVENT_AI_AGENT_STATUS_CHANGED_OWNER)
        .execute(pool)
        .await?;
    }
    Ok(user)
}

async fn team(pool: &PgPool, project: Uuid, name: &str) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "Team" (version, "projectId", name, slug) VALUES (1, $1, $2, $3) RETURNING _id"#,
    )
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await
}

/// An AI agent of `project` (a global one for `None`), last heard from at `last_alive`, marked
/// `status`.
async fn agent(
    pool: &PgPool,
    project: Option<Uuid>,
    name: &str,
    last_alive: Option<DateTime<Utc>>,
    status: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "AIAgent" (version, key, name, slug, "aiAgentVersion", "projectId", "lastAlive", "connectionStatus", "isGlobalAIAgent")
           VALUES (1, $1, $2, $1, '1.0.0', $3, $4, $5, $6) RETURNING _id"#,
    )
    .bind(format!("agent-{}", Uuid::new_v4().simple()))
    .bind(name)
    .bind(project)
    .bind(last_alive)
    .bind(status)
    .bind(project.is_none())
    .fetch_one(pool)
    .await
}

async fn status_of(pool: &PgPool, agent: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "connectionStatus" FROM "AIAgent" WHERE _id = $1"#)
        .bind(agent)
        .fetch_one(pool)
        .await
}

/// The subjects of the emails written to `email`, oldest first, once every notice on its way is
/// sent.
async fn emails_to(pool: &PgPool, email: &str) -> Result<Vec<String>, sqlx::Error> {
    notices_on_their_way::finish().await;
    sqlx::query_scalar(
        r#"SELECT subject FROM "EmailLog" WHERE "toEmail" = $1 ORDER BY "createdAt""#,
    )
    .bind(email)
    .fetch_all(pool)
    .await
}

/// An agent silent for five minutes is written disconnected and its owner, who asked for the
/// notice, is told; a member who is not its owner is not. Heard from again, it is written
/// connected and the owner is told it is back. A run with nothing to change tells nobody.
#[tokio::test]
async fn an_agents_owner_is_told_when_it_disconnects_and_when_it_connects_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _mail) = deps(&pool);
    let project = create_project(&pool).await?;
    let members = team(&pool, project, "Members").await?;
    let owner = person(&pool, project, members, "agent-owner@example.com", true).await?;
    person(&pool, project, members, "bystander@example.com", true).await?;
    let now = Utc::now();
    let builder = agent(
        &pool,
        Some(project),
        "Build agent",
        Some(now - ChronoDuration::minutes(5)),
        Some("connected"),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentOwnerUser" (version, "projectId", "aiAgentId", "userId") VALUES (1, $1, $2, $3)"#,
    )
    .bind(project)
    .bind(builder)
    .bind(owner)
    .execute(&pool)
    .await?;

    let run = update_ai_agent_connection_status_at(&deps, &JobDeadline::none(), now).await?;
    assert_eq!((run.disconnected, run.connected), (1, 0), "{run:?}");
    assert_eq!(tell(&deps).await?, 0);
    assert_eq!(
        status_of(&pool, builder).await?.as_deref(),
        Some("disconnected")
    );
    assert_eq!(
        emails_to(&pool, "agent-owner@example.com").await?,
        vec!["[AI Agent Disconnected] Build agent".to_string()]
    );
    assert!(emails_to(&pool, "bystander@example.com").await?.is_empty());

    // Nothing changed a minute later: nobody is told again.
    let run = update_ai_agent_connection_status_at(
        &deps,
        &JobDeadline::none(),
        now + ChronoDuration::minutes(1),
    )
    .await?;
    assert_eq!(run.moved(), 0, "{run:?}");

    // A heartbeat writes only lastAlive; the job marks it connected and tells its owner.
    let back_at = now + ChronoDuration::minutes(2);
    sqlx::query(r#"UPDATE "AIAgent" SET "lastAlive" = $2 WHERE _id = $1"#)
        .bind(builder)
        .bind(back_at)
        .execute(&pool)
        .await?;
    let run = update_ai_agent_connection_status_at(
        &deps,
        &JobDeadline::none(),
        back_at + ChronoDuration::seconds(30),
    )
    .await?;
    assert_eq!(run.connected, 1, "{run:?}");
    assert_eq!(tell(&deps).await?, 0);
    assert_eq!(
        status_of(&pool, builder).await?.as_deref(),
        Some("connected")
    );
    assert_eq!(
        emails_to(&pool, "agent-owner@example.com").await?,
        vec![
            "[AI Agent Disconnected] Build agent".to_string(),
            "[AI Agent Connected] Build agent".to_string()
        ]
    );
    Ok(())
}

/// The mail server is away as an agent disconnects: its owner is told by the next run, once. When
/// it is away again as the agent connects, and the agent is gone once more before anybody could be
/// told, nobody hears that it is connected.
#[tokio::test]
async fn an_agents_owner_who_could_not_be_told_is_told_later_what_is_still_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, mail) = deps(&pool);
    let project = create_project(&pool).await?;
    let members = team(&pool, project, "Members").await?;
    let owner = person(&pool, project, members, "agent-owner@example.com", true).await?;
    let now = Utc::now();
    let gone = now - ChronoDuration::minutes(5);
    let builder = agent(
        &pool,
        Some(project),
        "Build agent",
        Some(gone),
        Some("connected"),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "AIAgentOwnerUser" (version, "projectId", "aiAgentId", "userId") VALUES (1, $1, $2, $3)"#,
    )
    .bind(project)
    .bind(builder)
    .bind(owner)
    .execute(&pool)
    .await?;
    let look = |last_alive: DateTime<Utc>| {
        let (pool, deps) = (pool.clone(), deps.clone());
        async move {
            sqlx::query(r#"UPDATE "AIAgent" SET "lastAlive" = $2 WHERE _id = $1"#)
                .bind(builder)
                .bind(last_alive)
                .execute(&pool)
                .await?;
            let none = JobDeadline::none();
            let run = update_ai_agent_connection_status_at(&deps, &none, Utc::now()).await?;
            assert_eq!(run.moved(), 1, "{run:?}");
            Ok::<_, Box<dyn std::error::Error>>(())
        }
    };
    let disconnected = "[AI Agent Disconnected] Build agent".to_string();
    let to_owner = |subject: &String| ("agent-owner@example.com".to_string(), subject.clone());

    look(gone).await?;
    mail.refuse(1);
    assert_eq!(tell(&deps).await?, 1);
    assert!(mail.taken().is_empty());
    for _ in 0..2 {
        assert_eq!(tell(&deps).await?, 0);
        assert_eq!(mail.taken(), [to_owner(&disconnected)]);
    }

    look(now).await?;
    mail.refuse(1);
    assert_eq!(tell(&deps).await?, 1);
    look(gone).await?;
    assert_eq!(tell(&deps).await?, 0);
    assert_eq!(
        mail.taken(),
        [to_owner(&disconnected), to_owner(&disconnected)]
    );
    Ok(())
}

/// An agent that never had a status gets one and tells nobody; one with no owners tells the
/// project's owners; a global agent tells nobody; and a person who did not turn the notice on
/// is not sent it.
#[tokio::test]
async fn a_first_status_tells_nobody_and_project_owners_stand_in_for_missing_ones() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, mail) = deps(&pool);
    let project = create_project(&pool).await?;
    let owners = team(&pool, project, "Owners").await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" (version, "projectId", "teamId", permission, "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', FALSE)"#,
    )
    .bind(project)
    .bind(owners)
    .execute(&pool)
    .await?;
    person(&pool, project, owners, "project-owner@example.com", true).await?;
    person(&pool, project, owners, "quiet-owner@example.com", false).await?;
    let now = Utc::now();
    let fresh = agent(&pool, Some(project), "New agent", Some(now), None).await?;
    let never = agent(&pool, Some(project), "Never heard", None, None).await?;
    let unowned = agent(
        &pool,
        Some(project),
        "Unowned agent",
        Some(now - ChronoDuration::minutes(4)),
        Some("connected"),
    )
    .await?;
    let global = agent(
        &pool,
        None,
        "Global agent",
        Some(now - ChronoDuration::hours(1)),
        Some("connected"),
    )
    .await?;

    let run = update_ai_agent_connection_status_at(&deps, &JobDeadline::none(), now).await?;
    assert_eq!((run.disconnected, run.connected), (3, 1), "{run:?}");
    assert_eq!(tell(&deps).await?, 0);
    assert_eq!(status_of(&pool, fresh).await?.as_deref(), Some("connected"));
    assert_eq!(
        status_of(&pool, never).await?.as_deref(),
        Some("disconnected")
    );
    assert_eq!(
        status_of(&pool, unowned).await?.as_deref(),
        Some("disconnected")
    );
    assert_eq!(
        status_of(&pool, global).await?.as_deref(),
        Some("disconnected")
    );
    assert_eq!(
        emails_to(&pool, "project-owner@example.com").await?,
        vec!["[AI Agent Disconnected] Unowned agent".to_string()]
    );
    assert!(emails_to(&pool, "quiet-owner@example.com")
        .await?
        .is_empty());
    assert_eq!(mail.taken().len(), 1);
    Ok(())
}

/// Time OneUptime was not receiving does not count as an agent's silence: an agent last heard
/// from just before a ten-minute gap, and silent for two minutes of receiving since, stays
/// connected.
#[tokio::test]
async fn time_oneuptime_was_down_is_not_an_agents_silence() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _mail) = deps(&pool);
    let project = create_project(&pool).await?;
    let now = Utc::now();
    // Receiving until twelve minutes ago, then down for ten, receiving again for two.
    for (started, last) in [
        (
            now - ChronoDuration::hours(2),
            now - ChronoDuration::minutes(12),
        ),
        (now - ChronoDuration::minutes(2), now),
    ] {
        sqlx::query(
            r#"INSERT INTO "InstanceReceivingPeriod" (version, "startedAt", "lastReceivingAt") VALUES (1, $1, $2)"#,
        )
        .bind(started)
        .bind(last)
        .execute(&pool)
        .await?;
    }
    let steady = agent(
        &pool,
        Some(project),
        "Steady agent",
        Some(now - ChronoDuration::minutes(12)),
        Some("connected"),
    )
    .await?;

    let run = update_ai_agent_connection_status_at(&deps, &JobDeadline::none(), now).await?;
    assert_eq!(run.moved(), 0, "{run:?}");
    assert_eq!(
        status_of(&pool, steady).await?.as_deref(),
        Some("connected")
    );
    Ok(())
}
