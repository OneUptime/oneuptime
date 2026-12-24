//! `SecurityEntityRisk:Refresh` and `SecurityEntityRisk:RecomputeProject` on the test PostgreSQL,
//! as Node's `SecurityEntityRiskRecorder` refreshes a project's risk: a score that falls when its
//! sources go quiet, its history kept, the entities quiet for a month forgotten, the project's
//! Entity Criticality list weighing each entity by its most specific entry, and a risk that rises
//! past the project's threshold opening a case about the entity.

use crate::common::stored_jobs::StoredJobs;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::security_data_hooks::security_entity_criticality::SECURITY_ENTITY_RISK_RECOMPUTE_JOB;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use ou_domain_platform::security_entity_risk::score::Observation;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn risk(pool: &PgPool) -> TestResult<EntityRisk> {
    Ok(EntityRisk::new(deps(pool)?))
}

fn deps(pool: &PgPool) -> TestResult<ExecutorDeps> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: "security-entity-risk-refresh-test-secret".to_string(),
            ..PgServiceConfig::default()
        },
    ));
    Ok(ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1024)),
    ))
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A project, opening cases from risk at `threshold` when `cases`, with a case status and priority.
async fn seed_project(pool: &PgPool, cases: bool, threshold: i32) -> TestResult<Uuid> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSecurityRiskCases",
               "securityRiskCaseThreshold", "createdAt", "updatedAt")
           VALUES ($1, 1, 'Risk', $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(project)
    .bind(format!("risk-{}", project.simple()))
    .bind(cases)
    .bind(threshold)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color",
               "isNewStatus", "order", "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, 'New', 'new', '#ef4444', true, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color",
               "isHighPriority", "acknowledgeWithinInMinutes", "containWithinInMinutes", "order",
               "createdByActorType", "createdAt", "updatedAt")
           VALUES (gen_random_uuid(), 1, $1, 'High', 'high', '#f97316', true, 30, 120, 2, 'System', NOW(), NOW())"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    Ok(project)
}

fn contribution(key: &str, points: i64, first: DateTime<Utc>, last: DateTime<Utc>) -> Value {
    json!({
        "sourceKey": key, "source": "Detection Rule", "sourceName": key, "severity": "High",
        "points": points, "hits": 2, "firstSeenAt": iso(first), "lastSeenAt": iso(last),
        "mitreTactics": ["TA0001"], "mitreTechniques": [],
    })
}

/// A risk row of `project`.
#[allow(clippy::too_many_arguments)]
async fn seed_risk(
    pool: &PgPool,
    project: Uuid,
    (entity_type, value): (&str, &str),
    score: i32,
    contributions: Value,
    history: Value,
    expires_at: Option<DateTime<Utc>>,
    last_risk_at: Option<DateTime<Utc>>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityEntityRisk" ("_id", "version", "projectId", "entityType", "entityValue",
               "entityKey", "riskScore", "contributorCount", "contributions", "riskHistory",
               "riskExpiresAt", "lastRiskAt", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, lower($4), $5, 1, $6, $7, $8, $9, 'System', NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(entity_type)
    .bind(value)
    .bind(score)
    .bind(contributions)
    .bind(history)
    .bind(expires_at)
    .bind(last_risk_at)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn row_of(pool: &PgPool, id: Uuid) -> TestResult<Option<sqlx::postgres::PgRow>> {
    Ok(sqlx::query(
        r#"SELECT "riskScore", "contributorCount", "criticality", "riskExpiresAt", "riskHistory",
                  "riskCaseAt", "lastRiskAt", "contributions"
           FROM "SecurityEntityRisk" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

#[tokio::test]
async fn a_risk_whose_source_went_quiet_falls_and_its_history_keeps_the_change() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let risk = risk(&pool)?;
    let project = seed_project(&pool, false, 100).await?;
    let now = Utc::now();
    let quiet = now - Duration::days(8);
    let recent = now - Duration::hours(2);
    let three_days_ago = now - Duration::days(3);
    let id = seed_risk(
        &pool,
        project,
        ("User", "alice"),
        100,
        json!([
            contribution("rule:old", 50, quiet - Duration::days(1), quiet),
            contribution("rule:new", 50, recent, recent),
        ]),
        json!([{ "at": iso(three_days_ago), "score": 100 }]),
        Some(now - Duration::minutes(5)),
        Some(recent),
    )
    .await?;
    let (refreshed, forgotten) = risk.refresh_due().await;
    assert_eq!((refreshed, forgotten), (1, 0));
    let row = row_of(&pool, id).await?.ok_or("row gone")?;
    assert_eq!(row.try_get::<i32, _>("riskScore")?, 50);
    assert_eq!(row.try_get::<i32, _>("contributorCount")?, 1);
    let expires: Option<DateTime<Utc>> = row.try_get("riskExpiresAt")?;
    assert_eq!(
        expires.map(|at| at.timestamp_millis() / 1000),
        Some((recent + Duration::days(7)).timestamp_millis() / 1000)
    );
    let history: Value = row.try_get("riskHistory")?;
    let scores: Vec<i64> = history
        .as_array()
        .ok_or("no history")?
        .iter()
        .filter_map(|point| point["score"].as_i64())
        .collect();
    assert_eq!(scores, vec![100, 50]);
    Ok(())
}

#[tokio::test]
async fn entities_quiet_for_a_month_are_forgotten() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let risk = risk(&pool)?;
    let project = seed_project(&pool, false, 100).await?;
    let now = Utc::now();
    let forgotten = seed_risk(
        &pool,
        project,
        ("Host", "old-host"),
        0,
        json!([]),
        json!([]),
        None,
        Some(now - Duration::days(31)),
    )
    .await?;
    let kept = seed_risk(
        &pool,
        project,
        ("Host", "new-host"),
        0,
        json!([]),
        json!([]),
        None,
        Some(now - Duration::days(29)),
    )
    .await?;
    let still_risky = seed_risk(
        &pool,
        project,
        ("Host", "risky-host"),
        30,
        json!([]),
        json!([]),
        None,
        Some(now - Duration::days(40)),
    )
    .await?;
    let (_, count) = risk.refresh_due().await;
    assert_eq!(count, 1);
    assert!(row_of(&pool, forgotten).await?.is_none());
    assert!(row_of(&pool, kept).await?.is_some());
    assert!(row_of(&pool, still_risky).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn the_criticality_list_weighs_an_entity_and_a_rise_opens_a_case() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let risk = risk(&pool)?;
    let project = seed_project(&pool, true, 100).await?;
    let now = Utc::now();
    let recent = now - Duration::hours(1);
    let id = seed_risk(
        &pool,
        project,
        ("Host", "db-1.corp"),
        50,
        json!([contribution("rule:db", 50, recent, recent)]),
        json!([]),
        Some(recent + Duration::days(7)),
        Some(recent),
    )
    .await?;
    // A pattern for every host of the domain, and the host written out: the written-out one wins.
    for (value, entity_type, criticality) in [
        ("*.corp", Some("Host"), "Low"),
        ("db-1.corp", None, "Extreme"),
        ("db-1.corp", Some("User"), "Low"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityEntityCriticality" ("_id", "version", "projectId", "value", "entityType",
                   "criticality", "createdByActorType", "createdAt", "updatedAt")
               VALUES (gen_random_uuid(), 1, $1, $2, $3, $4, 'System', NOW(), NOW())"#,
        )
        .bind(project)
        .bind(value)
        .bind(entity_type)
        .bind(criticality)
        .execute(&pool)
        .await?;
    }
    assert_eq!(risk.refresh_project(project, true).await, 1);
    let row = row_of(&pool, id).await?.ok_or("row gone")?;
    assert_eq!(row.try_get::<i32, _>("riskScore")?, 100);
    assert_eq!(
        row.try_get::<Option<String>, _>("criticality")?.as_deref(),
        Some("Extreme")
    );
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("riskCaseAt")?
        .is_some());
    let detection: Option<(String, String)> = sqlx::query_as(
        r#"SELECT "title", "severity" FROM "SecurityDetection" WHERE "projectId" = $1 AND "fingerprint" = 'entity-risk:db-1.corp'"#,
    )
    .bind(project)
    .fetch_optional(&pool)
    .await?;
    // 50 weighed as Extreme is 100: the threshold, High (Critical from twice it).
    assert_eq!(
        detection,
        Some(("High risk — db-1.corp".to_string(), "High".to_string()))
    );
    // Recomputed again, nothing new counts since the case: no second case.
    assert_eq!(risk.refresh_project(project, true).await, 1);
    let detections: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "SecurityDetection" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(detections, 1);
    Ok(())
}

/// From an entry saved in the Entity Criticality list to the scores, through the queue (#17444).
#[tokio::test]
async fn an_entry_of_the_criticality_list_changes_the_scores() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool)?;
    let worker = StoredJobs::new(&deps).await?;
    let project = seed_project(&pool, false, 100).await?;
    let recent = Utc::now() - Duration::hours(1);
    let id = seed_risk(
        &pool,
        project,
        ("Host", "db-1.corp"),
        50,
        json!([contribution("rule:db", 50, recent, recent)]),
        json!([]),
        Some(recent + Duration::days(7)),
        Some(recent),
    )
    .await?;

    let entry = json!({ "projectId": project, "value": "db-1.corp", "criticality": "Extreme" });
    deps.service
        .create(
            ou_db_pg::metadata::find_table("SecurityEntityCriticality").ok_or("no such table")?,
            entry.as_object().cloned().unwrap_or_default(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(
        worker.run(SECURITY_ENTITY_RISK_RECOMPUTE_JOB).await?,
        [Ok(format!(
            "Worked out the risk of 1 entities of project {project} again"
        ))]
    );
    let row = row_of(&pool, id).await?.ok_or("row gone")?;
    assert_eq!(row.try_get::<i32, _>("riskScore")?, 100);
    assert_eq!(
        row.try_get::<Option<String>, _>("criticality")?.as_deref(),
        Some("Extreme")
    );
    Ok(())
}

#[tokio::test]
async fn a_finding_adds_its_points_once_a_firing() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let risk = risk(&pool)?;
    let project = seed_project(&pool, false, 100).await?;
    let now = Utc::now();
    let finding = |firing: &str| RiskFinding {
        project_id: project,
        entities: vec![
            ("User".to_string(), " Alice ".to_string()),
            ("Domain".to_string(), "evil.example".to_string()),
        ],
        observation: Observation {
            source_key: "rule:r1".to_string(),
            source: "Detection Rule".to_string(),
            source_name: "Brute force".to_string(),
            severity: "High".to_string(),
            points: 50,
            seen_at: now - Duration::minutes(1),
            firing_key: Some(firing.to_string()),
            ..Observation::default()
        },
    };
    let first = risk.record(vec![finding("f1")]).await;
    assert_eq!(first.entities_updated, 1);
    // The same firing again changes nothing; a new one counts as a hit.
    assert_eq!(risk.record(vec![finding("f1")]).await.entities_updated, 0);
    assert_eq!(risk.record(vec![finding("f2")]).await.entities_updated, 1);
    let row = sqlx::query(
        r#"SELECT "entityValue", "entityKey", "riskScore", "contributions" FROM "SecurityEntityRisk" WHERE "projectId" = $1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(row.len(), 1);
    assert_eq!(row[0].try_get::<String, _>("entityValue")?, "Alice");
    assert_eq!(row[0].try_get::<String, _>("entityKey")?, "alice");
    assert_eq!(row[0].try_get::<i32, _>("riskScore")?, 50);
    let contributions: Value = row[0].try_get("contributions")?;
    assert_eq!(contributions[0]["hits"], 2);
    assert_eq!(contributions[0]["firingKeys"], json!(["f1", "f2"]));
    Ok(())
}
