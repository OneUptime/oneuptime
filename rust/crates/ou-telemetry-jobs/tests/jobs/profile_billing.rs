//! A profile counts against the budgets of its project as it comes in, and is billed the day after
//! from the rows that ClickHouse holds. Both go by the frames its samples were sent with, also when
//! they are stored without them, which their call stack then has (#12728). A profile goes through
//! the OTLP ingest on a real PostgreSQL and the write-ahead log into a real ClickHouse, and its day
//! is staged as the worker stages it.

use crate::common::{clickhouse_with, write_unchecked, TestResult};
use crate::exception_source_billing::{authorized, ingest_service, string, WalDir};
use chrono::{Duration, Utc};
use ou_telemetry::auth::{
    BatchCount, BudgetCharge, BudgetRefusal, BudgetSignal, IngestionBudgetGate,
};
use ou_telemetry::otlp_codec::decode_profiles_json;
use ou_telemetry_jobs::telemetry_usage::billed::UsageProduct;
use ou_telemetry_jobs::telemetry_usage::staging::{UsageCost, UsageStaging};
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// What a batch counts against the budgets of its project, once it is stored.
#[derive(Default)]
struct Counted(AtomicU64);

#[async_trait::async_trait]
impl IngestionBudgetGate for Counted {
    async fn admit(
        &self,
        _project_id: &str,
        _ingestion_key_id: &str,
        _signal: BudgetSignal,
        _bytes: u64,
    ) -> Result<Option<BudgetCharge>, BudgetRefusal> {
        Ok(None)
    }

    async fn settle_charge(&self, _charge: &BudgetCharge, stored_bytes: u64) {
        self.0.store(stored_bytes, Ordering::SeqCst);
    }
}

/// A CPU profile of the service `checkout`: ten samples of each of three stacks, 5, 15 and 25
/// frames deep.
fn profile(taken_at: chrono::DateTime<Utc>) -> Value {
    let depth = 25;
    let mut texts = vec![String::new(), "cpu".to_string(), "nanoseconds".to_string()];
    texts.extend(
        (0..depth).map(|at| format!("handleCheckoutRequest{at}@src/checkout/cart.js:{at}")),
    );
    let functions: Vec<Value> = (3..texts.len())
        .map(|name| json!({ "nameStrindex": name }))
        .collect();
    let locations: Vec<Value> = (0..depth)
        .map(|function| json!({ "line": [{ "functionIndex": function }] }))
        .collect();
    let stacks: Vec<Value> = [5, 15, depth]
        .iter()
        .map(|frames| json!({ "locationIndices": (0..*frames).collect::<Vec<_>>() }))
        .collect();
    let samples: Vec<Value> = (0..30)
        .map(|at| json!({ "stackIndex": at % 3, "value": ["10000000"] }))
        .collect();
    let nanos = taken_at.timestamp_nanos_opt().unwrap_or_default();
    json!({
        "dictionary": {
            "stringTable": texts, "functionTable": functions, "locationTable": locations,
            "stackTable": stacks,
        },
        "resourceProfiles": [{
            "resource": { "attributes": [string("service.name", "checkout")] },
            "scopeProfiles": [{ "profiles": [{
                "sampleType": { "typeStrindex": 1, "unitStrindex": 2 },
                "profileId": "11".repeat(16), "timeUnixNano": nanos.to_string(),
                "durationNano": "10000000000", "sample": samples,
            }] }],
        }],
    })
}

#[tokio::test]
async fn a_profile_is_counted_and_billed_by_the_frames_it_was_sent_with() -> TestResult {
    let tables = &["ProfileItemV3", "ProfileSampleItemV3", "ProfileStackV1"];
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_chdb, ch) = ou_testkit::or_skip!(clickhouse_with(tables).await?);
    let wal = WalDir(std::env::temp_dir().join(format!("ou-profile-billing-{}", Uuid::new_v4())));
    let mut service = ingest_service(&pool, &wal)?;
    let counts = Arc::new(Counted::default());
    service.budget_gate = counts.clone();

    let yesterday = Utc::now() - Duration::days(1);
    let sent = decode_profiles_json(profile(yesterday).to_string().as_bytes())?;
    let mut counted = Vec::new();
    let mut projects = Vec::new();
    for name in ["with-frames", "without"] {
        let project = Uuid::new_v4();
        write_unchecked(
            &pool,
            &format!(
                r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", version, name, slug, "defaultTelemetryRetentionInDays")
                   VALUES ('{project}', NOW(), NOW(), 1, '{name}', '{name}-{project}', 15)"#
            ),
        )
        .await?;
        // Its project has a budget: what a batch counts is measured only then.
        let sender = authorized(project).counted(BatchCount {
            bytes: 1,
            charge: Some(BudgetCharge {
                day_id: "today".to_string(),
                counted_bytes: 1,
                scopes: Vec::new(),
            }),
        });
        service.ingest_typed_profiles(&sender, &sent, None).await?;
        counted.push(counts.0.swap(0, Ordering::SeqCst));
        projects.push(project);
    }
    service.wal_writer.flush_and_drain(&ch).await?;
    // As the rows of a profile are that comes when its stacks are stored for ten minutes.
    ch.execute(&format!(
        "ALTER TABLE ProfileSampleItemV3Local UPDATE stacktrace = [] \
         WHERE projectId = '{}' SETTINGS mutations_sync = 2",
        projects[1]
    ))
    .await?;
    let bare = ch
        .execute("SELECT countIf(empty(stacktrace)), count() FROM ProfileSampleItemV3")
        .await?;
    assert_eq!(bare.trim(), "30\t60");

    let staging = UsageStaging {
        pool: &pool,
        clickhouse: &ch,
    };
    let mut billed: Vec<f64> = Vec::new();
    for project in projects {
        staging
            .stage_unstaged_days(
                project,
                UsageProduct::Profiles,
                None,
                UsageCost::Billed,
                Utc::now(),
            )
            .await?;
        let gigabytes: f64 = sqlx::query_scalar(
            r#"SELECT COALESCE(SUM("dataIngestedInGB"), 0)::float8 FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND "productType" = 'Profiles'"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        billed.push(gigabytes * 1024.0 * 1024.0 * 1024.0);
    }

    assert_eq!(counted[0], counted[1]);
    assert_eq!(billed[0], billed[1]);
    // The count is an estimate of the bill: a text there is some bytes more than its own.
    let share = counted[0] as f64 / billed[0];
    assert!((0.7..1.0).contains(&share), "{counted:?}, {billed:?}");
    Ok(())
}
