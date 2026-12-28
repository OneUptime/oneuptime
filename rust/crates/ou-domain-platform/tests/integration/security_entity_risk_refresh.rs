//! `SecurityEntityRisk:Refresh` and `SecurityEntityRisk:RecomputeProject` on the test PostgreSQL,
//! as Node's `SecurityEntityRiskRecorder` refreshes a project's risk: a score that falls when its
//! sources go quiet, its history kept, the entities quiet for a month forgotten, the project's
//! Entity Criticality list weighing each entity by its most specific entry, and a risk that rises
//! past the project's threshold opening a case about the entity. And what the issues that Data
//! Security opens add to the risk of their stores.

use crate::common::stored_jobs::StoredJobs;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::data_security::integrations::{start_elsewhere, OpenedOnStore};
use ou_domain_platform::data_security::risk::{Sensitivity, Severity};
use ou_domain_platform::data_security::settings::Settings;
use ou_domain_platform::security_data_hooks::security_entity_criticality::SECURITY_ENTITY_RISK_RECOMPUTE_JOB;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_entity_risk::recorder::{EntityRisk, RiskFinding};
use ou_domain_platform::security_entity_risk::score::Observation;
use ou_domain_platform::testing::refused_writes::{refuse_inserts, PASSES};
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

/// A finding about alice that alone reaches a threshold of 100.
fn severe_finding(project: Uuid) -> RiskFinding {
    RiskFinding {
        project_id: project,
        entities: vec![("User".to_string(), "alice".to_string())],
        observation: Observation {
            source_key: "rule:r1".to_string(),
            source: "Detection Rule".to_string(),
            source_name: "Brute force".to_string(),
            severity: "Critical".to_string(),
            points: 100,
            seen_at: Utc::now() - Duration::minutes(1),
            firing_key: Some("f1".to_string()),
            ..Observation::default()
        },
    }
}

/// Without them its score would be a wrong one, or raise no case (#18740).
#[tokio::test]
async fn a_risk_waits_for_the_settings_and_the_criticality_list_it_is_worked_out_by() -> TestResult
{
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let risk = risk(&pool)?;
    let project = seed_project(&pool, true, 100).await?;
    let rename = |from: &str, to: &str| {
        let sql = format!(r#"ALTER TABLE "{from}" RENAME TO "{to}""#);
        let pool = pool.clone();
        async move { sqlx::raw_sql(sqlx::AssertSqlSafe(sql)).execute(&pool).await }
    };
    for table in ["Project", "SecurityEntityCriticality"] {
        rename(table, "Unread").await?;
        let recorded = risk.record(vec![severe_finding(project)]).await;
        assert_eq!(recorded.entities_updated, 0, "{table}");
        rename("Unread", table).await?;
    }
    let recorded = risk.record(vec![severe_finding(project)]).await;
    assert_eq!(
        (recorded.entities_updated, recorded.risk_cases_raised),
        (1, 1)
    );
    assert_eq!(cases_of(&pool, project).await?, [json!(["Entity Risk"])]);
    Ok(())
}

/// The risk is recorded, and due a refresh until its case is there (#18740).
#[tokio::test]
async fn a_risk_whose_case_could_not_be_written_raises_it_with_a_later_refresh() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let risk = risk(&pool)?;
    let project = seed_project(&pool, true, 100).await?;
    refuse_inserts(&pool, "SecurityDetection", "", 2, PASSES).await?;
    let recorded = risk.record(vec![severe_finding(project)]).await;
    assert_eq!(
        (recorded.entities_updated, recorded.risk_cases_raised),
        (1, 0)
    );
    assert_eq!(risk.refresh_due().await, (1, 0));
    assert!(cases_of(&pool, project).await?.is_empty());

    // The one that could write it is the last that is due, and there is one case.
    for refreshed in [1, 0] {
        assert_eq!(risk.refresh_due().await, (refreshed, 0));
        assert_eq!(cases_of(&pool, project).await?, [json!(["Entity Risk"])]);
    }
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

/// Of a list longer than one read, what somebody wrote counts before the data stores that Data
/// Security lists (#18163).
#[tokio::test]
async fn an_entry_somebody_wrote_counts_however_many_oneuptime_keeps_in_the_list() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = seed_project(&pool, false, 100).await?;
    for (values, maker) in [
        ("'data-store:' || generate_series(1, 10000)", "System"),
        ("'db-1.corp'", "User"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "SecurityEntityCriticality" ("version", "projectId", "value", "criticality",
                   "createdByActorType")
               SELECT 1, $1, {values}, 'High', $2"#
        )))
        .bind(project)
        .bind(maker)
        .execute(&pool)
        .await?;
    }
    let rules = risk(&pool)?.criticality_rules(project).await?;
    assert_eq!(rules.len(), 10_000);
    assert!(rules.iter().any(|rule| rule.value == "db-1.corp"));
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

/// An issue: `check` failed on the store `key`.
fn issue(check: &str, severity: Severity, (store, key): (Uuid, &str)) -> OpenedOnStore {
    OpenedOnStore {
        issue_id: Uuid::new_v4(),
        check_id: check.to_string(),
        title: format!("It fails {check}"),
        severity,
        data_store_id: store,
        data_store_name: "Customers".to_string(),
        data_store_key: key.to_string(),
        sensitivity: Sensitivity::Restricted,
        cloud_resource_id: None,
        database_server_id: None,
        service_id: None,
        opened_at: None,
    }
}

/// Each case of `project`: the sources of its detections.
async fn cases_of(pool: &PgPool, project: Uuid) -> TestResult<Vec<Value>> {
    Ok(sqlx::query_scalar(
        r#"SELECT jsonb_agg("source" ORDER BY "source") FROM "SecurityDetection"
           WHERE "projectId" = $1 GROUP BY "securityCaseId""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?)
}

/// (#18120)
#[tokio::test]
async fn an_issue_adds_to_the_risk_of_its_store_and_each_check_counts_once_a_week() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool)?;
    let project = seed_project(&pool, true, 100).await?;
    let settings = Settings {
        open_cases_for_critical_issues: true,
        ..Settings::default()
    };
    let customers = (Uuid::new_v4(), "cloud:aws:Customers");
    let logs = (Uuid::new_v4(), "cloud:aws:logs");
    let first = [
        issue("public-read", Severity::Critical, customers),
        issue("no-backups", Severity::High, customers),
        issue("old-tls", Severity::Medium, logs),
    ];
    // Then the store is without backups again, and after that it fails another check.
    let again = [issue("no-backups", Severity::High, customers)];
    let another = [issue("old-tls", Severity::Low, customers)];

    let read = json!(["It fails public-read", "Critical", 75, 1]);
    let backups = |fired: i64| json!(["It fails no-backups", "High", 50, fired]);
    let tls = json!(["It fails old-tls", "Low", 10, 1]);
    for (opened, score, sources) in [
        (first.as_slice(), 125, json!([read, backups(1)])),
        (again.as_slice(), 125, json!([read, backups(2)])),
        (another.as_slice(), 135, json!([read, backups(2), tls])),
    ] {
        start_elsewhere(&deps, project, &settings, opened, Utc::now()).await?;
        let risks: Vec<Value> = sqlx::query_scalar(
            r#"SELECT jsonb_build_array(r."entityType", r."entityValue", r."riskScore",
                      (SELECT jsonb_agg(jsonb_build_array(s->'sourceName', s->'severity', s->'points',
                                                          s->'hits') ORDER BY (s->>'points')::int DESC)
                       FROM jsonb_array_elements(r."contributions") s))
               FROM "SecurityEntityRisk" r WHERE r."projectId" = $1 ORDER BY r."riskScore" DESC"#,
        )
        .bind(project)
        .fetch_all(&pool)
        .await?;
        assert_eq!(
            risks,
            [
                json!([
                    "Data Store",
                    "data-store:cloud:aws:Customers",
                    score,
                    sources
                ]),
                json!([
                    "Data Store",
                    "data-store:cloud:aws:logs",
                    25,
                    [["It fails old-tls", "Medium", 25, 1]]
                ]),
            ]
        );
        // The risk reached the threshold at once, and joined the case of the Critical issue.
        assert_eq!(
            cases_of(&pool, project).await?,
            [json!(["Data Security", "Entity Risk"])]
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_first_evaluation_adds_to_every_store_and_opens_one_risk_case_a_store() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool)?;
    let project = seed_project(&pool, true, 100).await?;
    // Three stores fail 40 checks each, and 500 others one.
    let stores: Vec<(Uuid, String)> = (0..503)
        .map(|index| (Uuid::new_v4(), format!("cloud:aws:bucket-{index}")))
        .collect();
    let issues: Vec<OpenedOnStore> = stores
        .iter()
        .enumerate()
        .flat_map(|(index, (store, key))| {
            let checks = if index < 3 { 40 } else { 1 };
            (0..checks)
                .map(move |check| issue(&format!("check-{check}"), Severity::Medium, (*store, key)))
        })
        .collect();
    // Each store's issues have a job of their own.
    for of_store in issues.chunk_by(|a, b| a.data_store_id == b.data_store_id) {
        start_elsewhere(&deps, project, &Settings::default(), of_store, Utc::now()).await?;
    }
    let scores: Vec<(i32, i64)> = sqlx::query_as(
        r#"SELECT "riskScore", COUNT(*) FROM "SecurityEntityRisk" WHERE "projectId" = $1
           GROUP BY 1 ORDER BY 1"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(scores, [(25, 500), (1000, 3)]);
    let one = json!(["Entity Risk"]);
    assert_eq!(
        cases_of(&pool, project).await?,
        [one.clone(), one.clone(), one]
    );
    Ok(())
}

/// A risk case for a Data Store names the store cleanly and links to it, while keeping the
/// internal `data-store:<key>` entity value and fingerprint for grouping (#21798).
#[tokio::test]
async fn data_store_risk_case_uses_store_name_and_link_in_title_and_body() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool)?;
    let project = seed_project(&pool, true, 100).await?;
    let store_id = Uuid::new_v4();
    let store_key = "cloud:aws:AWS S3 Bucket:arn:aws:s3:::s3-site";
    let entity_value = format!("data-store:{store_key}");

    sqlx::query(
        r#"INSERT INTO "DataStore" (
               "_id", "version", "projectId", "name", "kind", "storeKey",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 's3-site', 'AWS S3 Bucket', $3, NOW(), NOW())"#,
    )
    .bind(store_id)
    .bind(project)
    .bind(store_key)
    .execute(&pool)
    .await?;

    let now = Utc::now();
    let risk = EntityRisk::new(deps);
    let finding = RiskFinding {
        project_id: project,
        entities: vec![("Data Store".to_string(), entity_value.clone())],
        observation: Observation {
            source_key: "data-security:public-read".to_string(),
            source: "Data Security".to_string(),
            source_name: "Public S3 bucket".to_string(),
            severity: "Critical".to_string(),
            points: 200,
            seen_at: now - Duration::minutes(1),
            firing_key: Some("ds-1".to_string()),
            ..Observation::default()
        },
    };
    risk.record(vec![finding]).await;

    let (det_title, det_desc, det_fp, case_title): (String, String, String, String) =
        sqlx::query_as(
            r#"SELECT d."title", COALESCE(d."description", ''), d."fingerprint", c."title"
               FROM "SecurityDetection" AS d
               JOIN "SecurityCase" AS c ON c."_id" = d."securityCaseId"
               WHERE d."projectId" = $1 AND d."source" = 'Entity Risk'
               LIMIT 1"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;

    assert_eq!(det_title, "High risk — S3 bucket s3-site");
    assert_eq!(case_title, "High risk — S3 bucket s3-site");
    assert_eq!(
        det_fp,
        format!("entity-risk:{}", entity_value.to_lowercase())
    );
    assert!(
        det_desc.contains(&format!(
            "[S3 bucket s3-site](http://localhost/dashboard/{project}/data-security/stores/{store_id})"
        )),
        "expected store link in risk case markdown, got: {det_desc}"
    );
    assert!(
        !det_desc.contains(&entity_value),
        "risk case markdown should not expose internal data-store key: {det_desc}"
    );

    let stored_entity_value: String = sqlx::query_scalar(
        r#"SELECT "entityValue" FROM "SecurityEntityRisk" WHERE "projectId" = $1 LIMIT 1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_entity_value, entity_value);
    Ok(())
}
