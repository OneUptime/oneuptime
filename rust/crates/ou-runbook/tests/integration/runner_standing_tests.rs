//! Where a Runner stands, through the routes it calls and the job that watches the Runners
//! (`Runner:UpdateLiveStatus`): its owners are told once that it is away and once that it is
//! back (#16984), and it is told to do AI code fixes while a code repository works on it, what it
//! says of them kept as it said it (#16985).

use chrono::Utc;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::test_mail::TestMail;
use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::code_fix_queue::why_nothing_takes_run;
use ou_workers::executors::runner_status::{register_notice, update_runner_live_status_at};
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

use crate::run_access_pg_tests::row;
use crate::runs_at_work_tests::{database, runner_key, Server, TestResult};

/// A Runner called `name`, of `project` or a global one.
async fn runner(pool: &PgPool, project: Option<Uuid>, name: &str) -> TestResult<Uuid> {
    let runner = json!({
        "projectId": project, "name": name, "slug": Uuid::new_v4(), "key": Uuid::new_v4(),
        "isGlobalRunner": project.is_none(),
    });
    let id = row(pool, "Runner", runner).await?;
    set(
        pool,
        "Runner",
        id,
        &format!(r#""key" = '{}'"#, runner_key(id)),
    )
    .await?;
    Ok(id)
}

/// Writes `change` to the row `id` of `table`.
async fn set(pool: &PgPool, table: &str, id: Uuid, change: &str) -> TestResult {
    let sql = format!(r#"UPDATE "{table}" SET {change} WHERE "_id" = $1"#);
    let written = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .execute(pool)
        .await?;
    assert_eq!(written.rows_affected(), 1, "{table}: {change}");
    Ok(())
}

/// A person who is mailed at `email`, in a team of `project` that holds `permission`.
async fn member(pool: &PgPool, project: Uuid, email: &str, permission: &str) -> TestResult<Uuid> {
    let user = json!({ "name": "Someone", "email": email, "slug": email });
    let user = row(pool, "User", user).await?;
    let address = json!({
        "projectId": project, "userId": user, "email": email, "isVerified": true,
        "verificationCode": "000000",
    });
    row(pool, "UserEmail", address).await?;
    let team = json!({ "projectId": project, "name": email, "slug": email });
    let team = row(pool, "Team", team).await?;
    let held = json!({
        "projectId": project, "teamId": team, "permission": permission, "isBlockPermission": false,
    });
    row(pool, "TeamPermission", held).await?;
    let joined = json!({
        "projectId": project, "teamId": team, "userId": user, "hasAcceptedInvitation": true,
    });
    row(pool, "TeamMember", joined).await?;
    Ok(user)
}

const RUNNER_OWNER: &str = "runner-owner@example.com";
const PROJECT_OWNER: &str = "project-owner@example.com";

/// Three Runners at work: one that has an owner, one that has none, and a global one.
struct Fleet {
    pool: PgPool,
    server: Server,
    job: ExecutorDeps,
    runners: [Uuid; 3],
}

impl Fleet {
    async fn new(pool: &PgPool, project: Uuid) -> TestResult<Self> {
        let owner = member(pool, project, RUNNER_OWNER, "ProjectMember").await?;
        member(pool, project, PROJECT_OWNER, "ProjectOwner").await?;
        let owned = runner(pool, Some(project), "Owned").await?;
        let owns = json!({
            "projectId": project, "runnerId": owned, "userId": owner, "isOwnerNotified": true,
        });
        row(pool, "RunnerOwnerUser", owns).await?;
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        // The server has been up for a while: in the first minutes after a downtime no Runner is
        // called offline.
        let ran = "runner-connection-status-ticked-recently";
        let minute = Duration::from_secs(60);
        cache.set(ran, "1".to_string(), minute).await?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mail = TestMail::default().service(Arc::clone(&service));
        Ok(Self {
            pool: pool.clone(),
            server: Server::new(pool, "runners").await?,
            job: ExecutorDeps::new(pool.clone(), service, cache.clone())
                .with_pubsub(cache)
                .with_mail_service(mail),
            runners: [
                owned,
                runner(pool, Some(project), "Without owners").await?,
                runner(pool, None, "Global").await?,
            ],
        })
    }

    /// Each Runner calls the route `path` of its ingress.
    async fn call(&self, path: &str) -> TestResult {
        for runner in self.runners {
            self.server.answer_runner(runner, path, json!({})).await?;
        }
        Ok(())
    }

    /// `minutes` go by: all that is known of the Runners is that much older.
    async fn pass(&self, minutes: i32) -> TestResult {
        sqlx::query(
            r#"UPDATE "Runner"
               SET "lastAlive" = "lastAlive" - make_interval(mins => $1),
                   "markedOfflineAt" = "markedOfflineAt" - make_interval(mins => $1)"#,
        )
        .bind(minutes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The job looks at the Runners, as it does each minute, and their owners are told what they
    /// are owed: how many it found gone, gone again and back.
    async fn look(&self) -> TestResult<[u64; 3]> {
        let run = update_runner_live_status_at(&self.job, &JobDeadline::none(), Utc::now()).await?;
        let mut registry = DomainExecutorRegistry::ported_only();
        register_notice(&mut registry, &self.job);
        let not_told = run_owed_notices(&registry, &self.pool).await?;
        assert!(not_told.is_empty(), "{not_told:?}");
        Ok([run.went_offline, run.still_offline, run.back_online])
    }

    /// The subjects of what was mailed to the Runner's owner, and to the project's.
    async fn mailed(&self) -> TestResult<[Vec<String>; 2]> {
        let mut mailed = [Vec::new(), Vec::new()];
        for (subjects, email) in mailed.iter_mut().zip([RUNNER_OWNER, PROJECT_OWNER]) {
            *subjects = sqlx::query_scalar(
                r#"SELECT subject FROM "EmailLog" WHERE "toEmail" = $1 ORDER BY "createdAt""#,
            )
            .bind(email)
            .fetch_all(&self.pool)
            .await?;
        }
        Ok(mailed)
    }
}

/// `changes`, as each of the two Runners of a project is written of.
fn of_each_project_runner(changes: &[&str]) -> [Vec<String>; 2] {
    ["Owned", "Without owners"].map(|name| {
        changes
            .iter()
            .map(|change| format!("[Runner {change}] {name}"))
            .collect()
    })
}

/// A Runner that signs off as it stops, and stays away, is told of five minutes after its last
/// heartbeat, once; so is that it is back, once it is there six minutes after it was found gone.
/// One that comes back for less is not told of again. The project's owners are told of a Runner
/// that has no owners, and nobody of a global one.
#[tokio::test]
async fn the_owners_of_a_runner_are_told_once_it_stays_away_and_once_it_is_back() -> TestResult {
    let Some((_db, pool, project)) = database().await? else {
        return Ok(());
    };
    let fleet = Fleet::new(&pool, project).await?;
    fleet.call("heartbeat").await?;
    assert_eq!(fleet.look().await?, [0, 0, 0]);

    // They sign off, and stay away.
    fleet.call("disconnect").await?;
    let signed_off: Vec<(String, bool)> =
        sqlx::query_as(r#"SELECT "connectionStatus", "markedOfflineAt" IS NULL FROM "Runner""#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(signed_off, vec![("disconnected".to_owned(), true); 3]);
    fleet.pass(4).await?;
    assert_eq!(fleet.look().await?, [0, 0, 0]);
    assert_eq!(fleet.mailed().await?, of_each_project_runner(&[]));
    fleet.pass(2).await?;
    assert_eq!(fleet.look().await?, [3, 0, 0]);
    let offline = of_each_project_runner(&["Offline"]);
    assert_eq!(fleet.mailed().await?, offline);
    fleet.pass(30).await?;
    fleet.call("heartbeat").await?;
    fleet.call("disconnect").await?;
    fleet.pass(6).await?;
    // Back for a moment, and gone again: nobody is told anew.
    assert_eq!(fleet.look().await?, [0, 3, 0]);
    assert_eq!(fleet.mailed().await?, offline);

    // They run again, and are there six minutes after they were found gone.
    fleet.call("heartbeat").await?;
    assert_eq!(fleet.look().await?, [0, 0, 0]);
    fleet.pass(5).await?;
    fleet.call("heartbeat").await?;
    assert_eq!(fleet.look().await?, [0, 0, 0]);
    assert_eq!(fleet.mailed().await?, offline);
    fleet.pass(1).await?;
    fleet.call("heartbeat").await?;
    assert_eq!(fleet.look().await?, [0, 0, 3]);
    let back = of_each_project_runner(&["Offline", "Back Online"]);
    assert_eq!(fleet.mailed().await?, back);

    // And what goes away after that, without a word this time, is told of again.
    fleet.pass(6).await?;
    assert_eq!(fleet.look().await?, [3, 0, 0]);
    let again = of_each_project_runner(&["Offline", "Back Online", "Offline"]);
    assert_eq!(fleet.mailed().await?, again);
    Ok(())
}

/// Whether its heartbeat tells `runner` to do AI code fixes.
async fn is_told_to_do_code_fixes(server: &Server, runner: Uuid) -> TestResult<bool> {
    let answer = server.answer_runner(runner, "heartbeat", json!({})).await?;
    let told = &answer["capabilities"]["canRunCodeFixTasks"];
    Ok(told
        .as_bool()
        .ok_or_else(|| format!("no word of code fixes: {answer}"))?)
}

/// A project's Runner is told to do AI code fixes while a code repository works on it - one picks
/// it, or it is the project's default and one follows that - and never the Kubernetes agent's,
/// whatever picks it. A global Runner is told what a master admin decided.
#[tokio::test]
async fn a_runner_is_told_to_do_code_fixes_while_a_repository_works_on_it() -> TestResult {
    let Some((_db, pool, project)) = database().await? else {
        return Ok(());
    };
    let server = Server::new(&pool, "runners").await?;
    let own = runner(&pool, Some(project), "Build box").await?;
    let agent = runner(&pool, Some(project), "kubernetes-agent/prod").await?;
    // Runbooks are all it runs: the project has no repository, then one that picks no Runner.
    assert!(!is_told_to_do_code_fixes(&server, own).await?);
    let web = json!({
        "projectId": project, "name": "web", "slug": "web", "repositoryHostedAt": "GitHub",
        "organizationName": "acme", "repositoryName": "web",
    });
    let web = row(&pool, "CodeRepository", web).await?;
    assert!(!is_told_to_do_code_fixes(&server, own).await?);

    let picks = |runner: Uuid| format!(r#""runnerId" = '{runner}'"#);
    let to = |change: &str| change.to_owned();
    for (table, id, change, is_told) in [
        // It becomes the default Runner, which the repository follows until it picks a global one.
        ("Runner", own, to(r#""isProjectDefault" = TRUE"#), true),
        (
            "CodeRepository",
            web,
            to(r#""isGlobalRunnerPicked" = TRUE"#),
            false,
        ),
        (
            "CodeRepository",
            web,
            to(r#""isGlobalRunnerPicked" = FALSE"#),
            true,
        ),
        // One that may not run runbooks is no default.
        ("Runner", own, to(r#""canRunRunbooks" = FALSE"#), false),
        ("CodeRepository", web, picks(own), true),
        ("CodeRepository", web, picks(agent), false),
        ("CodeRepository", web, picks(own), true),
        ("CodeRepository", web, to(r#""deletedAt" = NOW()"#), false),
    ] {
        set(&pool, table, id, &change).await?;
        let told = is_told_to_do_code_fixes(&server, own).await?;
        assert_eq!(told, is_told, "{table}: {change}");
        assert!(!is_told_to_do_code_fixes(&server, agent).await?, "{change}");
    }

    let global = runner(&pool, None, "Global").await?;
    assert!(is_told_to_do_code_fixes(&server, global).await?);
    set(&pool, "Runner", global, r#""canRunCodeFixes" = FALSE"#).await?;
    assert!(!is_told_to_do_code_fixes(&server, global).await?);
    Ok(())
}

/// What a Runner says of AI code fixes is kept as it says it, and nothing where it says nothing,
/// as a release before 14.0.103 does: also where an earlier server had made "no" of that. A
/// global Runner that says nothing is read by its release: from 14.0.94 on it takes them.
#[tokio::test]
async fn what_a_runner_says_of_code_fixes_is_kept_as_it_says_it() -> TestResult {
    let Some((_db, pool, project)) = database().await? else {
        return Ok(());
    };
    let server = Server::new(&pool, "runners").await?;
    let own = runner(&pool, Some(project), "Build box").await?;
    set(&pool, "Runner", own, r#""takesCodeFixes" = FALSE"#).await?;
    for (says, kept) in [
        (json!({ "agentVersion": "14.0.102" }), None),
        (json!({ "takesCodeFixes": true }), Some(true)),
        (json!({ "takesCodeFixes": false }), Some(false)),
        (json!({ "takesCodeFixes": "no" }), None),
    ] {
        server.answer_runner(own, "heartbeat", says.clone()).await?;
        let column: Option<bool> = sqlx::query_scalar(r#"SELECT "takesCodeFixes" FROM "Runner""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(column, kept, "{says}");
        let known = server.state.store().get_runner(own).await?;
        assert_eq!(known.map(|known| known.takes_code_fixes), Some(kept));
    }

    let global = runner(&pool, None, "Global").await?;
    for (says, takes) in [
        (json!({ "agentVersion": "14.0.93" }), false),
        (json!({ "agentVersion": "14.0.94" }), true),
        (
            json!({ "agentVersion": "14.0.94", "takesCodeFixes": false }),
            false,
        ),
    ] {
        server
            .answer_runner(global, "heartbeat", says.clone())
            .await?;
        let why_none = why_nothing_takes_run(&pool, project, None, false, Utc::now()).await?;
        assert_eq!(why_none.is_none(), takes, "{says}: {why_none:?}");
    }
    Ok(())
}
