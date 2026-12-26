//! A rule that looks into a list of an event, such as its observables, finds what any value of the
//! list is: on its schedule, as the event arrives, and in **Run on Past Events** (#18731).

use crate::common::real_time::{add_rule, fired};
use crate::common::stored_jobs::StoredJobs;
use crate::detection_rules_pg_ch::{
    fresh_clickhouse, hooked_service, save_rule, seed_project, sign_in_event, store_events,
};
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_domain_platform::detection_rule_evaluator::evaluate_due_detection_rules;
use ou_domain_platform::detection_rule_retrohunt::{
    run_detection_retrohunt, DetectionRetrohuntInput, DetectionRetrohuntRule,
};
use ou_security_rules::real_time::{self, REAL_TIME_JOB};
use ou_testkit::or_skip;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// What is asked of the lists of [`backup`], and whether it is so.
const ASKED: [(&str, &str, bool); 22] = [
    ("observables", "Files.Example.com", true),
    ("observables", "example.com", false),
    ("observables", "10.20.0.7", true),
    ("observables", "'SVC-*'", true),
    ("observables", "'svc-?'", false),
    ("observables|cased", "files.example.com", true),
    ("observables|cased", "Files.Example.com", false),
    ("observables|startswith", "SVC-", true),
    ("observables|startswith|cased", "SVC-", false),
    ("observables|endswith", ".example.com", true),
    ("observables|contains", "Example", true),
    ("observables|contains|cased", "Example", false),
    ("observables|contains|all", "[backup, '.20.']", true),
    ("observables|all", "[svc-backup, bob]", false),
    ("observables|re", "'^svc-[a-z]+$'", true),
    ("observables|re", "'^svc-backup\u{e9}?$'", true),
    ("observables|cidr", "10.20.0.0/16", true),
    ("observables|cidr", "10.30.0.0/16", false),
    ("observables|exists", "false", false),
    ("observables", "null", false),
    ("mitreTechniques|startswith", "t1110", true),
    ("mitreTactics", "credential access", true),
];

/// A sign-in of `svc-backup` at `files.example.com`, from `10.20.0.7`.
fn backup(project: Uuid, happened: DateTime<Utc>, arrived: DateTime<Utc>) -> Value {
    let mut event = sign_in_event(project, "svc-backup", "10.20.0.7", happened, arrived);
    event["observables"] = json!(["svc-backup", "files.example.com", "10.20.0.7"]);
    event["mitreTactics"] = json!(["Credential Access"]);
    event["mitreTechniques"] = json!(["T1110.001"]);
    event
}

#[tokio::test]
async fn a_rule_finds_any_value_of_a_list_in_each_of_the_ways_it_runs() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_chdb, ch) = or_skip!(fresh_clickhouse().await?);
    let project = seed_project(&pool).await?.project_id;
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(1024));
    let deps = ExecutorDeps::new(pool.clone(), hooked_service(&pool)?, cache.clone())
        .with_clickhouse(ch.clone());
    let worker = StoredJobs::new(&deps).await?;
    let yaml = |selection: &str| {
        format!("title: T\nlevel: high\ndetection:\n  s: {{{selection}}}\n  condition: s")
    };
    let mut rules = Vec::new();
    for (field, value, holds) in ASKED {
        let selection = format!("'{field}': {value}");
        let written = yaml(&selection);
        let on_schedule = save_rule(
            &pool,
            project,
            &selection,
            &written,
            1,
            Some(false),
            None,
            Some(false),
        )
        .await?;
        // A regular expression is asked for on a schedule only.
        let as_it_arrives = if field.ends_with("|re") {
            None
        } else {
            Some(add_rule(&pool, project, &selection, 1).await?)
        };
        rules.push((selection, on_schedule, as_it_arrives, holds));
    }

    let now = Utc::now();
    let earlier = backup(
        project,
        now - Duration::minutes(5),
        now - Duration::minutes(4),
    );
    let write = [backup(project, now, now)];
    assert_eq!(real_time::screen(&pool, project, &write).await?, 1);
    store_events(&ch, &write).await?;
    store_events(&ch, &[earlier]).await?;
    let summary = evaluate_due_detection_rules(&deps, now, StdDuration::from_secs(120)).await?;
    assert_eq!(summary.rules_failed, 0, "{summary:?}");
    let ends = worker.run(REAL_TIME_JOB).await?;
    assert!(ends.iter().all(Result::is_ok), "{ends:?}");

    for (selection, on_schedule, as_it_arrives, holds) in rules {
        let has_fired = !fired(&pool, on_schedule).await?.is_empty();
        assert_eq!(has_fired, holds, "on its schedule: {selection}");
        if let Some(rule) = as_it_arrives {
            let has_fired = !fired(&pool, rule).await?.is_empty();
            assert_eq!(has_fired, holds, "as the event arrives: {selection}");
        }
        let rule = DetectionRetrohuntRule {
            sigma_rule_yaml: yaml(&selection),
            ..DetectionRetrohuntRule::default()
        };
        let past = DetectionRetrohuntInput {
            project_id: project,
            rule: &rule,
            period_in_hours_raw: 24.0,
            service_filter: &TelemetryServiceFilter::default(),
            now,
        };
        let found = run_detection_retrohunt(&pool, &ch, cache.as_ref(), &past).await?;
        assert_eq!(
            found.matched_event_count.is_some_and(|count| count > 0),
            holds,
            "over past events: {selection}"
        );
    }
    Ok(())
}
