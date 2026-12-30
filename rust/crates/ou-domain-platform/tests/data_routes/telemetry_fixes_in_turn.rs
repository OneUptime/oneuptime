//! The telemetry fixes OneUptime AI proposes where more services write sensitive data to their
//! telemetry than one run has the time for (#20426): each service has its turn, the riskiest
//! first, and what has nothing to propose takes nobody's place.

use crate::ai_limits_unread::leaking_service;
use crate::common::TestResult;
use crate::support::Platform;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_config::EnvSource;
use ou_domain_platform::data_security::ai::telemetry_fixes::propose_telemetry_fixes_for_project;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::executors::support::ExecutorDeps;
use ou_workers::rotation::CURSOR_NAMESPACE;
use std::ops::RangeInclusive;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A cache through which the time of a run is over once it began with so many services.
struct TimeFor {
    services: AtomicUsize,
    deadline: JobDeadline,
    kept: Arc<LocalCacheBackend>,
}

#[async_trait]
impl CacheBackend for TimeFor {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.kept.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let is_next = key.starts_with(CURSOR_NAMESPACE);
        if is_next && self.services.fetch_sub(1, Ordering::SeqCst) == 1 {
            let over = DeadlineReason::Timeout("time is up".to_string());
            self.deadline.end(over);
        }
        self.kept.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.kept.delete(key).await
    }
}

async fn automatic_ai() -> TestResult<Option<Platform>> {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(None);
    };
    platform
        .run(&[
            r#"UPDATE "Project" SET "enableAi" = true, "enableAutomaticDataSecurityAi" = true
               WHERE "_id" = '{project}'"#,
        ])
        .await?;
    Ok(Some(platform))
}

/// How many fixes a run proposes that has the time for so many services and how many it leaves
/// to the next one, and the services with a proposal after it, in the order they got it.
async fn run(
    platform: &Platform,
    kept: &Arc<LocalCacheBackend>,
    services: usize,
) -> TestResult<(usize, usize, Vec<String>)> {
    let service = platform.state.hooked_service.clone().ok_or("service")?;
    let deadline = JobDeadline::none();
    let cache = TimeFor {
        services: AtomicUsize::new(services),
        deadline: deadline.clone(),
        kept: Arc::clone(kept),
    };
    let env = EnvSource::from_pairs([("HOST", "app.example.com")]);
    let deps =
        ExecutorDeps::new(platform.pool.clone(), service, Arc::new(cache)).with_env(Arc::new(env));
    let project_id = Uuid::parse_str(platform.project)?;
    let done =
        propose_telemetry_fixes_for_project(&deps, None, None, project_id, Utc::now(), &deadline)
            .await;
    let titles = platform
        .read(
            r#"SELECT "title" FROM "DataSecurityAiProposal"
               WHERE "projectId" = '{project}' AND "kind" = 'FixTelemetryLeaksInCode'
               ORDER BY "createdAt""#,
        )
        .await?;
    // "Stop NAME writing sensitive data to its telemetry".
    let name = |title: &str| title.split(' ').nth(1).map(str::to_string);
    let names = titles.iter().filter_map(|row| name(row["title"].as_str()?));
    Ok((done.proposed, done.left, names.collect()))
}

#[tokio::test]
async fn each_service_has_its_turn_the_riskiest_first_however_many_there_are() -> TestResult {
    let platform = ou_testkit::or_skip!(automatic_ai().await?);
    let name = |number: i32| format!("service-{number:02}");
    for number in 1..=12 {
        leaking_service(&platform, &name(number), 100 - number).await?;
    }
    let names = |numbers: RangeInclusive<i32>| numbers.map(name).collect::<Vec<_>>();
    let kept = Arc::new(LocalCacheBackend::new(50));

    assert_eq!(run(&platform, &kept, 5).await?, (5, 7, names(1..=5)));
    // The next one goes on where it stopped.
    assert_eq!(run(&platform, &kept, 4).await?, (4, 8, names(1..=9)));
    // With the time for all, those that have their proposal keep nobody from getting one.
    assert_eq!(run(&platform, &kept, 100).await?, (3, 0, names(1..=12)));

    // Once every service had its turn, the riskiest is the first again.
    leaking_service(&platform, &name(0), 100).await?;
    let mut all = names(1..=12);
    all.push(name(0));
    assert_eq!(run(&platform, &kept, 1).await?, (1, 12, all));
    Ok(())
}

#[tokio::test]
async fn an_issue_that_is_fixed_stands_in_front_of_no_other() -> TestResult {
    let platform = ou_testkit::or_skip!(automatic_ai().await?);
    leaking_service(&platform, "fixed", 90).await?;
    platform
        .run(&[
            r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved', "resolution" = 'FixedInCode'"#,
            r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                   "issueKey", "checkId", "checkGroup", "title", "status", "severity", "riskScore",
                   "resolution")
               SELECT gen_random_uuid(), 1, "projectId", "dataStoreId", 'ik:fixed-' || number,
                   "checkId", "checkGroup", "title", "status", "severity", "riskScore", "resolution"
               FROM "DataSecurityIssue", generate_series(1, 500) number"#,
        ])
        .await?;
    // A scrub rule hides what it writes in OneUptime only: its code is still to be fixed.
    leaking_service(&platform, "contained", 50).await?;
    platform
        .run(&[
            r#"UPDATE "DataSecurityIssue"
               SET "status" = 'Resolved', "resolution" = 'ContainedAtIngest'
               WHERE "issueKey" = 'ik:contained'"#,
            r#"UPDATE "DataStoreFinding" SET "isScrubbed" = true
               WHERE "findingKey" = 'fk:contained'"#,
        ])
        .await?;
    leaking_service(&platform, "open", 40).await?;

    let kept = Arc::new(LocalCacheBackend::new(50));
    let names = ["contained", "open"].map(str::to_string).to_vec();
    assert_eq!(run(&platform, &kept, 100).await?, (2, 0, names));
    Ok(())
}
