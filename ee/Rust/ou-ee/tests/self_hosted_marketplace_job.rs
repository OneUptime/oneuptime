//! `EnterpriseMarketplace:ReportUsage` as a self-hosted installation bought on a
//! cloud marketplace runs it (`ee/Server/Marketplace/MarketplaceUsageRun.ts`):
//! the `GlobalConfig` row as the data migration and earlier runs wrote it, the
//! users the installation has, the settings the marketplace edition of the chart
//! sets, and stand-ins for AWS STS and the AWS Marketplace Metering Service. The
//! effect is the request AWS is sent, the billing state written for the next run
//! and the admin, and the license that state gives.

#[path = "support/fake_marketplace.rs"]
mod fake_marketplace;

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_marketplace::FakeMarketplace;
use ou_app::licensing::EnterpriseMarketplaceBillingState;
use ou_cache::{CacheError, DistributedLock, LockLease};
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_ee::governance::{PgAuditLogRecorder, PgGovernanceStore};
use ou_ee::license::{LicenseProvider, LicenseStatus, TrustedLicenseKeyRing};
use ou_ee::marketplace::{
    hour_start_of, idempotency_key_for, run_self_hosted_usage_job, HttpSelfHostedUsageTransport,
    MarketplaceError, SelfHostedMarketplaceConfig, SelfHostedMarketplaceSetup,
    SelfHostedUsageStore, SelfHostedUsageTransport, StoredSelfHostedBilling,
};
use ou_ee::pg_license::PgLicenseStore;
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const INSTANCE_ID: &str = "f9c1d2e0-1111-4222-8333-444455556666";
const ROLE_ARN: &str = "arn:aws:iam::123456789012:role/oneuptime-metering";
const SESSION_TOKEN: &str = "IQoJb3JpZ2luX2VjEXAMPLE-session";

/// The `GlobalConfig` row the data migration makes, as an earlier run left its billing.
async fn seed_global_config(pool: &PgPool, billing: Option<Value>) -> TestResult {
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "instanceId" = $1, "enterpriseMarketplaceBilling" = $2,
               "enterpriseEditionFirstSeenAt" = $3
           WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(Uuid::parse_str(INSTANCE_ID)?)
    .bind(billing)
    // Installed long ago: the Enterprise trial is over, only a license counts.
    .bind(Utc::now() - ChronoDuration::days(90))
    .execute(pool)
    .await?;
    Ok(())
}

/// `live` people with a login, and one whose account was deleted.
async fn seed_users(pool: &PgPool, live: usize) -> TestResult {
    for index in 0..=live {
        sqlx::query(
            r#"INSERT INTO "User" (_id, version, email, slug, "deletedAt") VALUES ($1, 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(format!("person{index}@acme.test"))
        .bind(format!("person-{index}"))
        .bind((index == live).then(Utc::now))
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn stored(pool: &PgPool) -> Result<Value, Box<dyn std::error::Error>> {
    let billing: Option<Value> = sqlx::query_scalar(
        r#"SELECT "enterpriseMarketplaceBilling" FROM "GlobalConfig" WHERE _id = '00000000-0000-0000-0000-000000000000'"#,
    )
    .fetch_one(pool)
    .await?;
    Ok(billing.unwrap_or(Value::Null))
}

/// What a master admin is shown of the stored state (`marketplaceBilling` of
/// `GET /api/global-config/license`).
async fn summary(pool: &PgPool) -> Result<Value, Box<dyn std::error::Error>> {
    let state = stored(pool).await?;
    let read = EnterpriseMarketplaceBillingState::from_json(&state).ok_or("a billing state")?;
    Ok(Value::Object(read.summarize()))
}

/// The settings the AWS edition of the chart sets on an EKS pod with an IRSA role.
fn eks_env(token_file: &str) -> EnvSource {
    EnvSource::from_pairs([
        ("ENTERPRISE_MARKETPLACE", "aws"),
        ("AWS_ROLE_ARN", ROLE_ARN),
        ("AWS_WEB_IDENTITY_TOKEN_FILE", token_file),
        ("AWS_REGION", "eu-west-1"),
        ("AWS_DEFAULT_REGION", "eu-west-1"),
    ])
}

fn license_for(pool: &PgPool, env: &EnvSource) -> Arc<LicenseProvider> {
    Arc::new(LicenseProvider::new(
        Arc::new(PgLicenseStore::from_env(pool.clone(), env)),
        TrustedLicenseKeyRing::empty(),
    ))
}

fn executor(
    pool: &PgPool,
    env: EnvSource,
    license: Arc<LicenseProvider>,
    transport: Option<Arc<dyn SelfHostedUsageTransport>>,
) -> Result<EnterpriseJobExecutor, Box<dyn std::error::Error>> {
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let context = EnterpriseJobContext::new(
        pool.clone(),
        None,
        env,
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(
            pool.clone(),
            clickhouse.clone(),
            license,
            true,
        )),
        Arc::new(PgGovernanceStore::new(pool.clone(), clickhouse, None)),
        None,
    );
    let context = match transport {
        Some(transport) => context.with_self_hosted_transport(transport),
        None => context,
    };
    Ok(EnterpriseJobExecutor::new(Arc::new(context)))
}

async fn run(executor: &EnterpriseJobExecutor) -> Result<JobExecutionResult, HandlerError> {
    // Every log line on, so what each one says is worked out as in production.
    ou_testkit::trace_everything();
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == "EnterpriseMarketplace:ReportUsage")
        .ok_or_else(|| HandlerError::Failed("no such job".to_string()))?;
    let context = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    executor.execute(spec, &context).await
}

struct Aws {
    sts: FakeMarketplace,
    metering: FakeMarketplace,
    transport: Arc<dyn SelfHostedUsageTransport>,
    env: EnvSource,
    _token_file: tempfile::NamedTempFile,
}

async fn aws() -> Result<Aws, Box<dyn std::error::Error>> {
    let token_file = tempfile::NamedTempFile::new()?;
    std::fs::write(token_file.path(), "irsa-projected-service-account-token")?;
    let env = eks_env(&token_file.path().to_string_lossy());
    let config =
        SelfHostedMarketplaceConfig::from_env(&env)?.ok_or("the EKS settings are complete")?;
    let sts = FakeMarketplace::default();
    let metering = FakeMarketplace::default();
    let transport: Arc<dyn SelfHostedUsageTransport> = Arc::new(
        HttpSelfHostedUsageTransport::from_env(config, &env)
            .with_token_origin(sts.serve().await?)
            .with_api_origin(metering.serve().await?),
    );
    Ok(Aws {
        sts,
        metering,
        transport,
        env,
        _token_file: token_file,
    })
}

fn sts_session() -> Value {
    json!({
        "AssumeRoleWithWebIdentityResponse": { "AssumeRoleWithWebIdentityResult": { "Credentials": {
            "AccessKeyId": "ASIAEXAMPLETEMP",
            "SecretAccessKey": "temporary-secret",
            "SessionToken": SESSION_TOKEN,
            "Expiration": (Utc::now() + ChronoDuration::hours(1)).timestamp(),
        } } }
    })
}

fn iso(moment: DateTime<Utc>) -> String {
    moment.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// The hour an earlier run watched, and the state it left: `max_users` seen in it,
/// and `carried` user-hours too old to report on their own.
fn watched_last_hour(max_users: u64, carried: u64) -> (DateTime<Utc>, Value) {
    let last_hour = hour_start_of(Utc::now()) - ChronoDuration::hours(1);
    let state = json!({
        "version": 1,
        "marketplace": "AWS",
        "observedHour": { "start": iso(last_hour), "maxUsers": max_users },
        "pendingReports": [],
        "carriedUserHours": carried,
        "lastAcceptedReport": null,
        "verifiedAt": null,
        "refusedAt": null,
        "refusal": null,
        "lastProblem": null,
        "lastProblemAt": null,
        "unbilledUserHours": 0,
    });
    (last_hour, state)
}

#[tokio::test]
async fn the_hour_that_ended_is_billed_to_aws_and_licenses_the_installation() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (last_hour, state) = watched_last_hour(4, 2);
    seed_global_config(&pool, Some(state)).await?;
    seed_users(&pool, 3).await?;
    let aws = aws().await?;
    aws.sts.answer_json(200, sts_session());
    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-0001" }));
    let license = license_for(&pool, &aws.env);
    assert!(!license.get_snapshot(Utc::now()).await.status.is_usable());

    let result = run(&executor(
        &pool,
        aws.env.clone(),
        Arc::clone(&license),
        Some(Arc::clone(&aws.transport)),
    )?)
    .await?;
    assert_eq!(result.records_processed, 1);
    assert!(
        result
            .summary
            .contains("AWS Marketplace: 3 user(s) noted; 1 report(s) sent (6 user-hours for"),
        "{}",
        result.summary
    );

    // AWS was sent the hour at the most users seen in it, with what was carried,
    // under the installation's own key for that hour, signed with the IRSA session.
    let meter = aws.metering.last().ok_or("AWS was sent the usage")?;
    assert_eq!(
        meter.header("x-amz-target"),
        "AWSMPMeteringService.MeterUsage"
    );
    assert_eq!(meter.header("x-amz-security-token"), SESSION_TOKEN);
    assert_eq!(
        meter.json(),
        json!({
            "ProductCode": "c8qvytt92i74r7bhzi6nxunsi",
            "Timestamp": last_hour.timestamp(),
            "UsageDimension": "users",
            "UsageQuantity": 6,
            "ClientToken": idempotency_key_for(INSTANCE_ID, last_hour),
        })
    );
    assert_eq!(
        aws.sts.last().map(|sts| sts.field("WebIdentityToken")),
        Some("irsa-projected-service-account-token".to_string())
    );

    // The state the next run and the admin read: nothing owed, the report AWS took,
    // and the hour now watched at the installation's live users.
    let summary = summary(&pool).await?;
    assert_eq!(summary["marketplace"], "AWS");
    assert_eq!(summary["pendingReportCount"], 0);
    assert_eq!(summary["pendingUserHours"], 0);
    assert_eq!(summary["lastProblem"], Value::Null);
    assert_eq!(summary["lastAcceptedReport"]["reportId"], "mr-0001");
    assert_eq!(summary["lastAcceptedReport"]["quantity"], 6);
    assert_eq!(summary["lastAcceptedReport"]["hourStart"], iso(last_hour));
    let state = stored(&pool).await?;
    assert_eq!(
        state["observedHour"]["start"],
        iso(hour_start_of(Utc::now()))
    );
    assert_eq!(state["observedHour"]["maxUsers"], 3);
    assert_eq!(state["carriedUserHours"], 0);

    // The marketplace's word is a license: every Enterprise feature, no key.
    let snapshot = license.get_snapshot(Utc::now()).await;
    assert_eq!(snapshot.status, LicenseStatus::Valid);
    assert_eq!(snapshot.reason.as_deref(), Some("marketplace"));
    Ok(())
}

#[tokio::test]
async fn a_report_aws_did_not_take_is_sent_again_as_the_same_record() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (last_hour, state) = watched_last_hour(2, 0);
    seed_global_config(&pool, Some(state)).await?;
    seed_users(&pool, 2).await?;
    let aws = aws().await?;
    aws.sts.answer_json(200, sts_session());
    aws.metering
        .answer_json(503, json!({ "__type": "InternalServiceErrorException" }));
    let license = license_for(&pool, &aws.env);
    let job = executor(
        &pool,
        aws.env.clone(),
        license,
        Some(Arc::clone(&aws.transport)),
    )?;
    let result = run(&job).await?;
    assert!(result.summary.contains("retry"), "{}", result.summary);
    let state = stored(&pool).await?;
    assert_eq!(state["pendingReports"][0]["attempts"], 1);
    assert!(state["pendingReports"][0]["lastError"]
        .as_str()
        .is_some_and(|error| error.contains("HTTP 503, InternalServiceErrorException")));
    assert!(summary(&pool).await?["lastProblem"]
        .as_str()
        .is_some_and(|problem| problem.contains("AWS Marketplace MeterUsage failed")));

    aws.metering
        .answer_json(200, json!({ "MeteringRecordId": "mr-retried" }));
    run(&job).await?;
    let sent = aws.metering.seen();
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].json(), sent[1].json());
    assert_eq!(
        sent[1].json()["ClientToken"],
        json!(idempotency_key_for(INSTANCE_ID, last_hour))
    );
    // One STS session served both runs.
    assert_eq!(aws.sts.seen().len(), 1);
    let summary = summary(&pool).await?;
    assert_eq!(summary["pendingReportCount"], 0);
    assert_eq!(summary["lastAcceptedReport"]["reportId"], "mr-retried");
    Ok(())
}

#[tokio::test]
async fn an_installation_aws_says_is_not_subscribed_loses_its_license_at_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_, mut state) = watched_last_hour(5, 0);
    state["verifiedAt"] = json!(iso(Utc::now() - ChronoDuration::hours(2)));
    seed_global_config(&pool, Some(state)).await?;
    seed_users(&pool, 5).await?;
    let aws = aws().await?;
    aws.sts.answer_json(200, sts_session());
    aws.metering.answer_json(
        400,
        json!({ "__type": "CustomerNotEntitledException", "message": "The customer is not entitled to the product." }),
    );
    let license = license_for(&pool, &aws.env);
    assert_eq!(
        license.get_snapshot(Utc::now()).await.status,
        LicenseStatus::Valid
    );
    run(&executor(
        &pool,
        aws.env.clone(),
        Arc::clone(&license),
        Some(aws.transport),
    )?)
    .await?;
    let state = stored(&pool).await?;
    assert_eq!(state["unbilledUserHours"], 5);
    assert!(state["refusal"]
        .as_str()
        .is_some_and(|refusal| refusal.contains("CustomerNotEntitledException")));
    assert_eq!(summary(&pool).await?["pendingReportCount"], 0);
    let snapshot = license.get_snapshot(Utc::now()).await;
    assert_eq!(snapshot.status, LicenseStatus::Expired);
    assert_eq!(snapshot.reason.as_deref(), Some("marketplace-refused"));
    // The administrator reads what AWS answered, and what helps.
    let said = snapshot.message.unwrap_or_default();
    for part in [
        "AWS Marketplace says this installation is not subscribed to OneUptime Enterprise (",
        "CustomerNotEntitledException",
        "Subscribe again on AWS Marketplace, or activate a license key.",
    ] {
        assert!(said.contains(part), "{said}");
    }
    Ok(())
}

#[tokio::test]
async fn usage_is_kept_while_the_settings_are_incomplete() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (last_hour, state) = watched_last_hour(3, 0);
    seed_global_config(&pool, Some(state)).await?;
    seed_users(&pool, 1).await?;
    // The service account has no IAM role: EKS sets neither variable.
    let env = EnvSource::from_pairs([
        ("ENTERPRISE_MARKETPLACE", "aws"),
        ("AWS_REGION", "eu-west-1"),
    ]);
    let license = license_for(&pool, &env);
    let result = run(&executor(&pool, env, license, None)?).await?;
    assert_eq!(result.records_processed, 0);
    assert!(result
        .summary
        .contains("cannot be reported until this is fixed"));
    let state = stored(&pool).await?;
    assert_eq!(state["pendingReports"][0]["hourStart"], iso(last_hour));
    assert_eq!(state["pendingReports"][0]["quantity"], 3);
    assert_eq!(state["pendingReports"][0]["attempts"], 0);
    assert!(summary(&pool).await?["lastProblem"].as_str().is_some_and(
        |problem| problem.starts_with("OneUptime's Kubernetes service account has no IAM role")
    ));
    Ok(())
}

#[tokio::test]
async fn a_pod_whose_role_is_no_arn_keeps_its_usage_and_says_why() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let (_, state) = watched_last_hour(2, 0);
    seed_global_config(&pool, Some(state)).await?;
    seed_users(&pool, 2).await?;
    let token_file = tempfile::NamedTempFile::new()?;
    std::fs::write(token_file.path(), "token")?;
    let env = EnvSource::from_pairs([
        ("ENTERPRISE_MARKETPLACE", "aws"),
        ("AWS_ROLE_ARN", "oneuptime-metering"),
        (
            "AWS_WEB_IDENTITY_TOKEN_FILE",
            token_file.path().to_string_lossy().as_ref(),
        ),
        ("AWS_REGION", "eu-west-1"),
    ]);
    // The live reporter the job makes, once, and keeps for the next run.
    let job = executor(&pool, env.clone(), license_for(&pool, &env), None)?;
    for _ in 0..2 {
        let result = run(&job).await?;
        assert!(result.summary.contains("setup"), "{}", result.summary);
    }
    let state = stored(&pool).await?;
    assert_eq!(state["pendingReports"][0]["attempts"], 2);
    assert!(state["lastProblem"]
        .as_str()
        .is_some_and(|problem| problem.starts_with("AWS_ROLE_ARN is not the ARN of an IAM role")));
    Ok(())
}

#[tokio::test]
async fn a_state_this_version_cannot_read_is_never_written_over() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let future =
        json!({ "version": 2, "marketplace": "AWS", "verifiedAt": "2026-12-10T09:00:00.000Z" });
    seed_global_config(&pool, Some(future.clone())).await?;
    let aws = aws().await?;
    let license = license_for(&pool, &aws.env);
    let failed = run(&executor(
        &pool,
        aws.env.clone(),
        license,
        Some(aws.transport),
    )?)
    .await;
    assert!(
        matches!(&failed, Err(HandlerError::Failed(message)) if message.contains("refusing to overwrite unreadable")),
        "{failed:?}"
    );
    assert_eq!(stored(&pool).await?, future);
    assert!(aws.metering.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_installation_moved_to_another_marketplace_starts_afresh() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let azure = json!({
        "version": 1, "marketplace": "Azure",
        "pendingReports": [{ "hourStart": "2026-12-10T09:00:00.000Z", "quantity": 4, "idempotencyKey": "k" }],
        "verifiedAt": "2026-12-10T09:00:00.000Z",
    });
    seed_global_config(&pool, Some(azure)).await?;
    seed_users(&pool, 2).await?;
    let aws = aws().await?;
    let license = license_for(&pool, &aws.env);
    run(&executor(
        &pool,
        aws.env.clone(),
        license,
        Some(aws.transport),
    )?)
    .await?;
    let summary = summary(&pool).await?;
    assert_eq!(summary["marketplace"], "AWS");
    assert_eq!(summary["pendingReportCount"], 0);
    assert_eq!(summary["verifiedAt"], Value::Null);
    assert!(aws.metering.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_hour_an_earlier_rust_build_already_billed_is_not_billed_again() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // As the previous Rust job wrote it: the watched hour as `hourStart`/`users`,
    // reported at the start of that hour.
    let last_hour = hour_start_of(Utc::now()) - ChronoDuration::hours(1);
    let earlier = json!({
        "version": 1, "marketplace": "AWS",
        "observedUsers": 0,
        "observedHour": { "hourStart": iso(last_hour), "users": 3 },
        "pendingReports": [], "carriedUserHours": 0,
        "claimedHour": iso(last_hour), "lastReportedHour": iso(last_hour),
        "lastAcceptedReport": { "hourStart": iso(last_hour), "quantity": 3, "reportId": "usage-1", "acceptedAt": iso(last_hour) },
        "verifiedAt": iso(last_hour),
    });
    seed_global_config(&pool, Some(earlier)).await?;
    seed_users(&pool, 3).await?;
    let aws = aws().await?;
    let license = license_for(&pool, &aws.env);
    let result = run(&executor(
        &pool,
        aws.env.clone(),
        license,
        Some(aws.transport),
    )?)
    .await?;
    assert_eq!(result.records_processed, 0);
    assert!(aws.metering.seen().is_empty());
    let state = stored(&pool).await?;
    assert_eq!(state["pendingReports"], json!([]));
    assert_eq!(
        state["observedHour"]["start"],
        iso(hour_start_of(Utc::now()))
    );
    // Node's shape only: what the earlier build added is gone.
    assert_eq!(state.get("claimedHour"), None);
    assert_eq!(state.get("observedUsers"), None);
    Ok(())
}

#[tokio::test]
async fn nothing_is_reported_where_no_marketplace_bills_the_installation() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Before the data migration made the GlobalConfig row: nothing to bill yet.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    let aws = aws().await?;
    let result = run(&executor(
        &pool,
        aws.env.clone(),
        license_for(&pool, &aws.env),
        Some(Arc::clone(&aws.transport)),
    )?)
    .await?;
    assert!(result
        .summary
        .contains("The GlobalConfig row does not exist yet."));
    sqlx::query(r#"INSERT INTO "GlobalConfig" (_id, version) VALUES ('00000000-0000-0000-0000-000000000000', 1)"#)
        .execute(&pool)
        .await?;
    for (env, words) in [
        (EnvSource::new(), "not billed through a marketplace"),
        (
            EnvSource::from_pairs([
                ("ENTERPRISE_MARKETPLACE", "aws"),
                ("BILLING_ENABLED", "true"),
            ]),
            "This is OneUptime Cloud",
        ),
        (
            EnvSource::from_pairs([("ENTERPRISE_MARKETPLACE", "vercel")]),
            "ENTERPRISE_MARKETPLACE is \"vercel\", which is not aws, azure or google-cloud.",
        ),
    ] {
        let license = license_for(&pool, &env);
        let result = run(&executor(
            &pool,
            env,
            license,
            Some(Arc::clone(&aws.transport)),
        )?)
        .await?;
        assert_eq!(result.records_processed, 0);
        assert!(result.summary.contains(words), "{}", result.summary);
    }
    assert_eq!(stored(&pool).await?, Value::Null);
    assert!(aws.metering.seen().is_empty());
    Ok(())
}

#[tokio::test]
async fn lock_acquire_failure_returns_transient_marketplace_error() -> TestResult {
    struct FailingLock;
    #[async_trait]
    impl DistributedLock for FailingLock {
        async fn acquire(
            &self,
            _key: &str,
            _ttl: std::time::Duration,
        ) -> Result<Option<LockLease>, CacheError> {
            Err(CacheError::Backend("valkey unreachable".to_string()))
        }
        async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
            Ok(true)
        }
    }

    #[derive(Debug)]
    struct UnusedStore;
    #[async_trait]
    impl SelfHostedUsageStore for UnusedStore {
        async fn load(&self) -> Result<Option<StoredSelfHostedBilling>, String> {
            Ok(None)
        }
        async fn count_users(&self) -> Result<u64, String> {
            Ok(0)
        }
        async fn save(
            &self,
            _state: &ou_ee::marketplace::SelfHostedUsageState,
        ) -> Result<(), String> {
            Ok(())
        }
    }

    let aws = aws().await?;
    let setup = SelfHostedMarketplaceSetup::Configured(SelfHostedMarketplaceConfig::Aws {
        product_code: "pc".to_string(),
        region: "us-east-1".to_string(),
        web_identity_token_file: "/tmp/unused".to_string(),
    });
    let transport = Arc::clone(&aws.transport);
    let err = run_self_hosted_usage_job(
        &setup,
        false,
        &move |_| Arc::clone(&transport),
        &FailingLock,
        &UnusedStore,
        Utc::now(),
    )
    .await
    .err()
    .ok_or("expected transient lock error")?;
    assert!(matches!(
        err,
        MarketplaceError::Transient(ref msg) if msg.contains("lock error")
    ));
    Ok(())
}
