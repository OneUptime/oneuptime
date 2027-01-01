//! `ProjectSsoConsents:CarryOver`, run as the worker runs it, on PostgreSQL: what people agreed to
//! before a consent named its provider is written down for that provider, for a day after the
//! upgrade, and what is left by then ends. (Which provider that is: `ou-auth`'s
//! `consents_from_before`.)

use crate::fixtures::{deps, run_job, TestResult};
use ou_runtime::job_failures::{heard, Failures};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::sso_consents::{CARRIED_OVER_MARKER, FIRST_RUN_MARKER};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use uuid::Uuid;

const JOB: &str = "ProjectSsoConsents:CarryOver";

type Res<T> = Result<T, Box<dyn std::error::Error>>;

/// A project with one provider.
struct Project {
    id: Uuid,
    team: Uuid,
    provider: Uuid,
}

impl Project {
    async fn with_a_provider_since(pool: &PgPool, made: &str, provider: u128) -> Res<Self> {
        let (id, team) = (Uuid::new_v4(), Uuid::new_v4());
        let provider = Uuid::from_u128(provider);
        for (sql, its_own, other) in [
            (
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt")
                   SELECT $1, 1, 'Acme', $2::text, $3::timestamptz"#,
                id,
                id,
            ),
            (
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt")
                   SELECT $1, 1, $2, 'On call', $1::text, $3::timestamptz"#,
                team,
                id,
            ),
            (
                r#"INSERT INTO "ProjectSSO" ("_id", "version", "projectId", "createdAt",
                       "updatedAt", "isEnabled", "name", "description", "signatureMethod",
                       "digestMethod", "signOnURL", "issuerURL", "publicCertificate")
                   SELECT $1, 1, $2, $3::timestamptz, $3::timestamptz, true, 'Okta', 'Sign in',
                       'RSA-SHA256', 'SHA256', 'https://idp.example.com/saml',
                       'https://idp.example.com', 'certificate'"#,
                provider,
                id,
            ),
        ] {
            let seeds = sqlx::query(sql).bind(its_own).bind(other).bind(made);
            seeds.execute(pool).await?;
        }
        Ok(Self { id, team, provider })
    }

    /// Somebody of it agrees to its single sign-on, as a server of the release before keeps it.
    async fn somebody_agrees(&self, pool: &PgPool, when: &str) -> TestResult {
        let person = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug", "isEmailVerified")
               VALUES ($1, 1, 'Ada', $1::text || '@example.com', $1::text, true)"#,
        )
        .bind(person)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $1, true)"#,
        )
        .bind(person)
        .bind(self.id)
        .bind(self.team)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserProjectSsoConsent" ("_id", "version", "userId", "projectId",
                   "createdAt", "updatedAt")
               SELECT $1, 1, $1, $2, $3::timestamptz, $3::timestamptz"#,
        )
        .bind(person)
        .bind(self.id)
        .bind(when)
        .execute(pool)
        .await?;
        Ok(())
    }
}

/// The consents in the order they were given: the provider that each names, and whether it ended.
async fn consents(pool: &PgPool) -> Res<Vec<(Option<Uuid>, bool)>> {
    let sql = r#"SELECT "projectSsoId", "deletedAt" IS NOT NULL FROM "UserProjectSsoConsent"
                 ORDER BY "createdAt""#;
    Ok(sqlx::query_as(sql).fetch_all(pool).await?)
}

/// The job's markers that are recorded.
async fn markers(pool: &PgPool) -> Res<Vec<String>> {
    let sql = r#"SELECT DISTINCT "name" FROM "DataMigrations"
                 WHERE "name" LIKE 'ProjectSsoConsents:%' ORDER BY "name""#;
    Ok(sqlx::query_scalar(sql).fetch_all(pool).await?)
}

/// A day goes by since the first run.
async fn a_day_goes_by(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"UPDATE "DataMigrations" SET "executedAt" = "executedAt" - interval '1 day'
           WHERE "name" = $1"#,
    )
    .bind(FIRST_RUN_MARKER)
    .execute(pool)
    .await?;
    Ok(())
}

/// The job, on two servers at once: how many consents both wrote.
async fn on_two_servers(deps: &ExecutorDeps) -> Res<u64> {
    let (one, other) = tokio::join!(
        run_job(deps, JOB, JobDeadline::none()),
        run_job(deps, JOB, JobDeadline::none())
    );
    Ok(one?.records_processed + other?.records_processed)
}

/// A server that bills nobody asks for no consents: nothing is written there, and nothing is
/// looked for again.
#[tokio::test]
async fn where_nobody_is_billed_there_is_nothing_to_carry_over() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let project = Project::with_a_provider_since(&pool, "2026-12-01", 1).await?;
    project.somebody_agrees(&pool, "2026-12-10").await?;
    let run = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(run.records_processed, 0);
    assert_eq!(consents(&pool).await?, [(None, false)]);
    assert!(markers(&pool).await?.is_empty());
    Ok(())
}

/// For a day after the upgrade each run writes down what there is, as a server of the release
/// before may still keep some. Then it ends those that stand for no provider, and never looks
/// again.
#[tokio::test]
async fn everybody_is_carried_over_for_a_day_and_the_rest_ends() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_billing_enabled(true);
    let project = Project::with_a_provider_since(&pool, "2026-12-01", 1).await?;
    let added_later = Project::with_a_provider_since(&pool, "2026-12-30", 2).await?;
    added_later
        .somebody_agrees(&pool, "2026-12-10T10:00:00Z")
        .await?;
    project
        .somebody_agrees(&pool, "2026-12-11T10:00:00Z")
        .await?;
    let (carried_over, left, ended) =
        ((Some(project.provider), false), (None, false), (None, true));

    assert_eq!(on_two_servers(&deps).await?, 1);
    assert_eq!(consents(&pool).await?, [left, carried_over]);
    project
        .somebody_agrees(&pool, "2026-12-12T10:00:00Z")
        .await?;
    assert_eq!(on_two_servers(&deps).await?, 1);
    assert_eq!(consents(&pool).await?, [left, carried_over, carried_over]);
    assert_eq!(markers(&pool).await?, [FIRST_RUN_MARKER]);

    a_day_goes_by(&pool).await?;
    project
        .somebody_agrees(&pool, "2026-12-13T10:00:00Z")
        .await?;
    assert_eq!(on_two_servers(&deps).await?, 2);
    let done = [ended, carried_over, carried_over, carried_over];
    assert_eq!(consents(&pool).await?, done);
    assert_eq!(
        markers(&pool).await?,
        [CARRIED_OVER_MARKER, FIRST_RUN_MARKER]
    );

    project
        .somebody_agrees(&pool, "2026-12-14T10:00:00Z")
        .await?;
    assert_eq!(on_two_servers(&deps).await?, 0);
    assert_eq!(consents(&pool).await?[4], left);
    Ok(())
}

/// A provider whose consents cannot be written costs the others nothing: the run tells of it, and
/// nothing ends and nothing is done with until a later run has written them.
#[tokio::test]
async fn a_provider_that_fails_costs_the_others_nothing() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_billing_enabled(true);
    run_job(&deps, JOB, JobDeadline::none()).await?;
    a_day_goes_by(&pool).await?;
    // The first one that the job comes to.
    let fails = Project::with_a_provider_since(&pool, "2026-12-01", 1).await?;
    let goes_on = Project::with_a_provider_since(&pool, "2026-12-01", 2).await?;
    let added_later = Project::with_a_provider_since(&pool, "2026-12-30", 3).await?;
    fails.somebody_agrees(&pool, "2026-12-10").await?;
    goes_on.somebody_agrees(&pool, "2026-12-11").await?;
    added_later.somebody_agrees(&pool, "2026-12-12").await?;
    for sql in [
        r#"CREATE FUNCTION fail_consent() RETURNS trigger LANGUAGE plpgsql AS $$
           BEGIN
               IF NEW."projectSsoId" = '00000000-0000-0000-0000-000000000001' THEN
                   RAISE EXCEPTION 'the test fails this consent';
               END IF;
               RETURN NEW;
           END $$"#,
        r#"CREATE TRIGGER fail_consent BEFORE UPDATE ON "UserProjectSsoConsent"
           FOR EACH ROW EXECUTE FUNCTION fail_consent()"#,
    ] {
        sqlx::query(sql).execute(&pool).await?;
    }

    let (run, failures) = heard(run_job(&deps, JOB, JobDeadline::none())).await;
    assert_eq!(run?.records_processed, 1);
    let [Failures { what, count, .. }] = failures.as_slice() else {
        return Err(format!("{failures:?}").into());
    };
    assert_eq!((*what, *count), ("single sign-on providers", 1));
    let goes_on = (Some(goes_on.provider), false);
    let left = (None, false);
    assert_eq!(consents(&pool).await?, [left, goes_on, left]);
    assert_eq!(markers(&pool).await?, [FIRST_RUN_MARKER]);

    sqlx::query(r#"DROP TRIGGER fail_consent ON "UserProjectSsoConsent""#)
        .execute(&pool)
        .await?;
    let (run, failures) = heard(run_job(&deps, JOB, JobDeadline::none())).await;
    assert_eq!((run?.records_processed, failures.len()), (2, 0));
    let fails = (Some(fails.provider), false);
    assert_eq!(consents(&pool).await?, [fails, goes_on, (None, true)]);
    assert_eq!(
        markers(&pool).await?,
        [CARRIED_OVER_MARKER, FIRST_RUN_MARKER]
    );
    Ok(())
}

/// A run whose time is up ends nothing and leaves the rest to the next one.
#[tokio::test]
async fn a_run_whose_time_is_up_leaves_the_rest_to_the_next() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let deps = deps.with_billing_enabled(true);
    run_job(&deps, JOB, JobDeadline::none()).await?;
    a_day_goes_by(&pool).await?;
    let project = Project::with_a_provider_since(&pool, "2026-12-01", 1).await?;
    project.somebody_agrees(&pool, "2026-12-10").await?;
    let is_up = JobDeadline::none();
    is_up.end(DeadlineReason::Timeout("time is up".to_string()));
    run_job(&deps, JOB, is_up).await?;
    assert_eq!(consents(&pool).await?, [(None, false)]);
    assert_eq!(markers(&pool).await?, [FIRST_RUN_MARKER]);
    run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(consents(&pool).await?, [(Some(project.provider), false)]);
    assert_eq!(
        markers(&pool).await?,
        [CARRIED_OVER_MARKER, FIRST_RUN_MARKER]
    );
    Ok(())
}
