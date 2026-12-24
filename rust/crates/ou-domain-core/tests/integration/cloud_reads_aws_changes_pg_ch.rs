//! Live PostgreSQL + ClickHouse tests of what an AWS connection's read keeps of what changed in
//! its accounts (Node's `CloudConnectionLanes.runChanges`, `AwsChanges.ts`,
//! `CloudChangeRecorder`): CloudTrail's written calls and AWS Health's events, each one
//! `ChangeEventV1` row, written once, filed under the resource it names.
//!
//! A fake AWS answers over HTTP; each test has a database of its own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use super::many_cloud_resources;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::{AtomicCacheBackend, LocalCacheBackend};
use ou_db_ch::{testing::fresh_clickhouse_tables, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{
    read_single_cloud_connection, CloudReading, OWN_DATABASE_NOT_READ_MESSAGE,
    READ_NOT_IN_PLAN_MESSAGE,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

/// What makes the connections due that were put off for their project's plan.
const READ_THOSE_PUT_OFF: &str = include_str!(
    "../../../ou-db-pg/migrations/1809358430000-ReadCloudConnectionsPutOffForTheirPlan.sql"
);
const SECRET: &str = "cloud-reads-aws-changes-test-secret";
const ACCOUNT: &str = "123456789012";
const REGION: &str = "eu-west-1";
const INSTANCE: &str = "i-0abc123def4567890";
const HEALTH_ARN: &str =
    "arn:aws:health:us-east-1::event/EC2/AWS_EC2_INSTANCE_SCHEDULED_RETIREMENT/AWS_EC2_INSTANCE_SCHEDULED_RETIREMENT_abc";

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_default()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/x-amz-json-1.1")],
        body.to_string(),
    )
        .into_response()
}

/// What the fake AWS says, and what it was asked.
#[derive(Default)]
struct FakeAws {
    /// The time the trail's events are dated from.
    at: Mutex<Option<DateTime<Utc>>>,
    /// Each LookupEvents asked: its Region and body.
    lookups: Mutex<Vec<(String, Value)>>,
    /// Each Health call asked: its target.
    health_calls: Mutex<Vec<String>>,
    /// CloudTrail refuses the role.
    trail_refused: Mutex<bool>,
    /// The account has no Health API.
    no_health_api: Mutex<bool>,
}

fn trail_event(
    id: &str,
    source: &str,
    name: &str,
    at: DateTime<Utc>,
    resources: Value,
    record: Value,
) -> Value {
    json!({
        "EventId": id,
        "EventName": name,
        "EventSource": source,
        "EventTime": at.timestamp() as f64,
        "Username": "alice",
        "Resources": resources,
        "CloudTrailEvent": record.to_string(),
    })
}

impl FakeAws {
    fn trail(&self, region: &str) -> Response {
        if *self.trail_refused.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "AccessDeniedException", "message": "User is not authorized to perform: cloudtrail:LookupEvents" }),
            );
        }
        let at = self.at.lock().unwrap_or_default();
        if region != REGION {
            return json_response(StatusCode::OK, json!({ "Events": [] }));
        }
        json_response(
            StatusCode::OK,
            json!({ "Events": [
                trail_event("e-run", "ec2.amazonaws.com", "RunInstances", at - Duration::minutes(5),
                    json!([{ "ResourceType": "AWS::EC2::Instance", "ResourceName": INSTANCE }]),
                    json!({ "eventID": "e-run", "awsRegion": REGION })),
                trail_event("e-terminate", "ec2.amazonaws.com", "TerminateInstances", at - Duration::minutes(4),
                    json!([{ "ResourceType": "AWS::EC2::Instance", "ResourceName": "i-0unknown" }]),
                    json!({ "eventID": "e-terminate", "awsRegion": REGION, "errorCode": "Client.UnauthorizedOperation" })),
                trail_event("e-share", "rds.amazonaws.com", "ModifyDBSnapshotAttribute", at - Duration::minutes(3),
                    json!([{ "ResourceType": "AWS::RDS::DBSnapshot", "ResourceName": "snap-1" }]),
                    json!({ "eventID": "e-share", "awsRegion": REGION,
                            "requestParameters": { "dBSnapshotIdentifier": "snap-1", "attributeName": "restore", "valuesToAdd": ["all"] } })),
                // What AWS does on its own: never a change.
                trail_event("e-assume", "sts.amazonaws.com", "AssumeRole", at - Duration::minutes(2),
                    json!([]), json!({ "eventID": "e-assume" })),
                trail_event("e-tags", "ec2.amazonaws.com", "CreateTags", at - Duration::minutes(1),
                    json!([]), json!({ "eventID": "e-tags" })),
            ] }),
        )
    }

    fn health(&self, target: &str) -> Response {
        if *self.no_health_api.lock() {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "SubscriptionRequiredException", "message": "Your account is not subscribed to AWS Business Support." }),
            );
        }
        let at = self.at.lock().unwrap_or_default();
        match target {
            "AWSHealth_20160804.DescribeEvents" => json_response(
                StatusCode::OK,
                json!({ "events": [{
                    "arn": HEALTH_ARN, "eventTypeCode": "AWS_EC2_INSTANCE_SCHEDULED_RETIREMENT",
                    "statusCode": "open", "region": REGION,
                    "lastUpdatedTime": (at - Duration::minutes(10)).timestamp() as f64,
                }] }),
            ),
            _ => json_response(
                StatusCode::OK,
                json!({ "successfulSet": [{
                    "event": { "arn": HEALTH_ARN },
                    "eventDescription": { "latestDescription": "The instance is scheduled for retirement." },
                }] }),
            ),
        }
    }
}

async fn handle(
    State(fake): State<Arc<FakeAws>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let target = headers
        .get("x-amz-target")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let text = String::from_utf8_lossy(&body).to_string();
    if path.starts_with("/aws/sts/") && text.contains("GetCallerIdentity") {
        return (
            StatusCode::OK,
            [("content-type", "text/xml")],
            format!("<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{ACCOUNT}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"),
        )
            .into_response();
    }
    if let Some(region) = path.strip_prefix("/aws/cloudtrail/") {
        let region = region.trim_end_matches('/').to_string();
        fake.lookups.lock().push((
            region.clone(),
            serde_json::from_str(&text).unwrap_or(Value::Null),
        ));
        return fake.trail(&region);
    }
    if path.starts_with("/aws/health/") {
        fake.health_calls.lock().push(target.clone());
        return fake.health(&target);
    }
    if path.starts_with("/aws/monitoring/") {
        return json_response(StatusCode::OK, json!({ "Metrics": [] }));
    }
    if path.starts_with("/aws/tagging/") {
        return json_response(StatusCode::OK, json!({ "ResourceTagMappingList": [] }));
    }
    StatusCode::NOT_FOUND.into_response()
}

#[derive(Debug, Default)]
struct RecordingIngest;

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn admit(&self, _: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

struct World {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    fake: Arc<FakeAws>,
    base: String,
    claims: Arc<LocalCacheBackend>,
    project_id: Uuid,
    connection_id: Uuid,
    instance_row: Uuid,
}

impl World {
    fn reading(&self, with_clickhouse: bool) -> Result<CloudReading, AnyError> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(self.pool.clone()),
        )?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(self.pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let mut deps = ExecutorDeps::new(
            self.pool.clone(),
            Arc::new(service),
            Arc::new(LocalCacheBackend::new(1_000)),
        )
        .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>)
        .with_claims(Arc::clone(&self.claims) as Arc<dyn AtomicCacheBackend>);
        if with_clickhouse {
            deps = deps.with_clickhouse(self.clickhouse.clone());
        }
        Ok(CloudReading {
            deps,
            clouds: Ok(Clouds::local(
                &self.base,
                AwsKeys {
                    access_key_id: "AKIASERVER".to_string(),
                    secret_access_key: "server-secret".to_string(),
                    session_token: None,
                },
            )?),
            base_url: "https://oneuptime.example.com".to_string(),
        })
    }

    async fn read(&self, now: DateTime<Utc>, with_clickhouse: bool) -> Result<Value, AnyError> {
        let read = self.run(now, with_clickhouse).await?;
        assert_eq!(read["lastError"], Value::Null);
        Ok(read)
    }

    /// One read, whatever came of it: what the connection holds after it.
    async fn run(&self, now: DateTime<Utc>, with_clickhouse: bool) -> Result<Value, AnyError> {
        *self.fake.at.lock() = Some(now);
        let reading = self.reading(with_clickhouse)?;
        let ran = read_single_cloud_connection(
            &self.pool,
            self.connection_id,
            SECRET,
            None,
            Some(&reading),
            now,
        )
        .await?;
        assert!(ran, "the connection is read");
        let row = sqlx::query(
            r#"SELECT "lastError", "lastPullResult", "pullState", "nextPullAt"
               FROM "CloudConnection" WHERE "_id" = $1"#,
        )
        .bind(self.connection_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(json!({
            "lastError": row.try_get::<Option<String>, _>("lastError")?,
            "nextPullAt": row.try_get::<Option<DateTime<Utc>>, _>("nextPullAt")?.map(iso),
            "summary": row.try_get::<Option<Value>, _>("lastPullResult")?,
            "state": row.try_get::<Option<Value>, _>("pullState")?,
        }))
    }

    /// The change events written, oldest first.
    async fn changes(&self) -> Result<Vec<Value>, AnyError> {
        Ok(self
            .clickhouse
            .query_json_rows(&format!(
                "SELECT eventType, title, description, attributes, toString(time) AS time FROM ChangeEventV1 \
                 WHERE projectId = '{}' ORDER BY time ASC, title ASC",
                self.project_id
            ))
            .await?)
    }
}

async fn world(
    pool: PgPool,
    clickhouse: ClickHouseClient,
    now: DateTime<Utc>,
) -> Result<World, AnyError> {
    let fake = Arc::new(FakeAws::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Changes', $2)"#,
    )
    .bind(project_id)
    .bind(format!("changes-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let connection_id = Uuid::new_v4();
    // Listed just now, its costs and savings read an hour ago: only what changed is due.
    let state = json!({ "inventoryListedAt": iso(now), "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)),
                        "costsVersion": 4, "savingsReadAt": iso(now - Duration::hours(1)) });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Production AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({ "authMethod": "aws-access-key", "accessKeyId": "AKIAREADER", "regions": REGION }))
    .bind(ou_crypto::encrypt(
        &json!({ "secretAccessKey": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(state)
    .execute(&pool)
    .await?;
    // The instance the inventory keeps, by its ARN.
    let instance_row: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudResourceType", "providerResourceId",
               "cloudRegion", "cloudAccountId", "cloudConnectionId", "version")
           VALUES ($1, 'web-1', 'web-1', 'aws:web-1', 'resource', 'aws', 'AWS::EC2::Instance', $2,
                   $3, $4, $5, 1)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(format!(
        "arn:aws:ec2:{REGION}:{ACCOUNT}:instance/{INSTANCE}"
    ))
    .bind(REGION)
    .bind(ACCOUNT)
    .bind(connection_id)
    .fetch_one(&pool)
    .await?;
    Ok(World {
        pool,
        clickhouse,
        fake,
        base,
        claims: Arc::new(LocalCacheBackend::new(10_000)),
        project_id,
        connection_id,
        instance_row,
    })
}

fn attribute<'a>(change: &'a Value, key: &str) -> &'a Value {
    &change["attributes"][key]
}

#[tokio::test]
async fn what_changed_in_the_account_is_kept_once_each_filed_under_its_resource() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, now).await?;
    let pulled = w.read(now, true).await?;
    assert_eq!(pulled["summary"]["changesRecorded"], 4, "{pulled}");

    // The trail of the Region named and of the partition's home Region, from two hours back.
    let lookups = w.fake.lookups.lock().clone();
    let regions: Vec<&str> = lookups.iter().map(|(region, _)| region.as_str()).collect();
    assert!(
        regions.contains(&REGION) && regions.contains(&"us-east-1"),
        "{regions:?}"
    );
    let (_, body) = lookups
        .iter()
        .find(|(region, _)| region == REGION)
        .ok_or("no lookup")?;
    assert_eq!(body["StartTime"], (now - Duration::hours(2)).timestamp());
    assert_eq!(body["EndTime"], now.timestamp());
    assert_eq!(body["LookupAttributes"][0]["AttributeKey"], "ReadOnly");

    let changes = w.changes().await?;
    assert_eq!(changes.len(), 4, "{changes:#?}");
    let health = &changes[0];
    assert_eq!(health["eventType"], "provider-event");
    assert_eq!(
        health["title"],
        "AWS Health: EC2 instance scheduled retirement (open)"
    );
    assert_eq!(
        health["description"],
        "The instance is scheduled for retirement."
    );
    assert_eq!(attribute(health, "oneuptime.change.source"), "cloud-health");

    let run = &changes[1];
    assert_eq!(run["title"], "ec2:RunInstances on web-1");
    assert_eq!(run["eventType"], "config-change");
    assert_eq!(
        run["description"],
        format!("alice ran ec2:RunInstances in account {ACCOUNT} ({REGION}), on {INSTANCE}.")
    );
    assert_eq!(attribute(run, "oneuptime.change.source"), "cloud");
    assert_eq!(attribute(run, "oneuptime.change.status"), "succeeded");
    assert_eq!(attribute(run, "oneuptime.resource.type"), "CloudResource");
    assert_eq!(
        attribute(run, "oneuptime.resource.id"),
        &json!(w.instance_row.to_string())
    );
    assert_eq!(attribute(run, "oneuptime.cloud.resource_name"), "web-1");
    assert_eq!(
        attribute(run, "oneuptime.cloud.operation"),
        "ec2:RunInstances"
    );
    assert_eq!(attribute(run, "oneuptime.cloud.event_id"), "e-run");
    assert_eq!(attribute(run, "cloud.provider"), "aws");
    assert_eq!(attribute(run, "cloud.account.id"), ACCOUNT);
    assert_eq!(attribute(run, "cloud.region"), REGION);
    assert_eq!(
        attribute(run, "oneuptime.cloud.resource_ids"),
        &json!(INSTANCE.to_lowercase())
    );

    // A call refused is kept as failed; a resource the account does not hold is named as is.
    let terminate = &changes[2];
    assert_eq!(
        terminate["title"],
        "Failed: ec2:TerminateInstances on i-0unknown"
    );
    assert_eq!(attribute(terminate, "oneuptime.change.status"), "failed");
    assert_eq!(attribute(terminate, "oneuptime.resource.id"), &Value::Null);

    // A snapshot shared with everyone grants access.
    let share = &changes[3];
    assert_eq!(attribute(share, "oneuptime.cloud.grants_access"), "true");

    // Where each place got to.
    let state = &pulled["state"];
    assert_eq!(
        state["changeCursors"][format!("{ACCOUNT}|{REGION}")],
        iso(now),
        "{state}"
    );
    assert_eq!(state["healthReadAt"], iso(now));
    assert_eq!(state["accountHealthReadAt"][ACCOUNT], iso(now));
    assert!(state["recentChanges"][format!("{ACCOUNT}|{REGION}")]["e-run"].is_number());

    // Five minutes later the trail gives the same calls again: none is written twice, and the
    // read starts twenty minutes before where the last one stopped.
    let later = now + Duration::minutes(5);
    let again = w.read(later, true).await?;
    assert_eq!(again["summary"]["changesRecorded"], 0, "{again}");
    assert_eq!(w.changes().await?.len(), 4);
    let lookups = w.fake.lookups.lock().clone();
    let (_, second) = lookups
        .iter()
        .filter(|(region, _)| region == REGION)
        .nth(1)
        .ok_or("no second lookup")?;
    assert_eq!(
        second["StartTime"],
        (now - Duration::minutes(20)).timestamp()
    );
    // Health is read every quarter hour.
    assert_eq!(
        w.fake
            .health_calls
            .lock()
            .iter()
            .filter(|target| target.ends_with("DescribeEvents"))
            .count(),
        1
    );
    Ok(())
}

/// The instances that went before it do not keep a change from the instance it was made to, nor
/// from one that was archived just now (#17561).
#[tokio::test]
async fn a_change_finds_its_resource_however_many_went_before_it() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, now).await?;
    many_cloud_resources::add(&w.pool, w.connection_id, ACCOUNT, 10_000, true).await?;
    let just_gone: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudResourceType", "providerResourceId",
               "cloudRegion", "cloudAccountId", "cloudConnectionId", "isArchived", "archivedAt",
               "autoArchivedAt", "version")
           VALUES ($1, 'web-2', 'web-2', 'aws:web-2', 'resource', 'aws', 'AWS::EC2::Instance', $2,
                   $3, $4, $5, TRUE, now(), now(), 1)
           RETURNING "_id""#,
    )
    .bind(w.project_id)
    .bind(format!(
        "arn:aws:ec2:{REGION}:{ACCOUNT}:instance/i-0unknown"
    ))
    .bind(REGION)
    .bind(ACCOUNT)
    .bind(w.connection_id)
    .fetch_one(&w.pool)
    .await?;
    w.read(now, true).await?;
    let changes = w.changes().await?;
    for (event, resource) in [("e-run", w.instance_row), ("e-terminate", just_gone)] {
        let change = changes
            .iter()
            .find(|change| attribute(change, "oneuptime.cloud.event_id") == event)
            .ok_or("the change")?;
        assert_eq!(
            attribute(change, "oneuptime.resource.id"),
            &json!(resource.to_string()),
            "{event}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn changes_that_cannot_be_written_are_read_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, now).await?;
    // No ClickHouse to write to: told, and the window stays where it was.
    let pulled = w.read(now, false).await?;
    let warnings = pulled["summary"]["warnings"].to_string();
    assert!(
        warnings.contains(
            "Some changes could not be saved this time: they are read again on the next read."
        ),
        "{warnings}"
    );
    assert_eq!(pulled["summary"]["changesRecorded"], 0);
    assert!(
        pulled["state"]["changeCursors"]
            .get(format!("{ACCOUNT}|{REGION}"))
            .is_none(),
        "{pulled}"
    );
    // The next read reads them again, and writes them: their claims were let go.
    let again = w.read(now + Duration::minutes(1), true).await?;
    assert_eq!(again["summary"]["changesRecorded"], 4, "{again}");
    assert_eq!(w.changes().await?.len(), 4);
    Ok(())
}

#[tokio::test]
async fn a_role_that_may_not_read_cloudtrail_is_told_and_an_account_without_health_waits_a_day(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, now).await?;
    *w.fake.trail_refused.lock() = true;
    *w.fake.no_health_api.lock() = true;
    let pulled = w.read(now, true).await?;
    let warnings = pulled["summary"]["warnings"].to_string();
    assert!(
        warnings.contains("The role may not read CloudTrail (cloudtrail:LookupEvents). Run the setup command again to allow it."),
        "{warnings}"
    );
    assert_eq!(
        pulled["state"]["healthPausedAccounts"][ACCOUNT],
        iso(now + Duration::hours(24)),
        "{pulled}"
    );
    assert!(w.changes().await?.is_empty());
    // A quarter hour later Health is not asked again.
    let calls = w.fake.health_calls.lock().len();
    w.read(now + Duration::minutes(16), true).await?;
    assert_eq!(w.fake.health_calls.lock().len(), calls);
    Ok(())
}

/// A plan that could not be read is not a plan without cloud connections: the connection says
/// whose trouble it was, is read again after its interval, and goes on where it had stopped
/// (#18818).
#[tokio::test]
async fn a_read_that_could_not_read_the_plan_is_made_again_after_the_interval() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, clickhouse, now).await?;
    let before = w.read(now, true).await?;
    let asked = w.fake.lookups.lock().len();

    // The question for the plan fails once: one of its tables is away for this read.
    let interval = Duration::minutes(10);
    let later = now + interval;
    sqlx::query(r#"ALTER TABLE "Reseller" RENAME TO "ResellerAway""#)
        .execute(&w.pool)
        .await?;
    let failed = w.run(later, true).await?;
    sqlx::query(r#"ALTER TABLE "ResellerAway" RENAME TO "Reseller""#)
        .execute(&w.pool)
        .await?;
    assert_eq!(
        failed["lastError"], OWN_DATABASE_NOT_READ_MESSAGE,
        "{failed}"
    );
    assert_eq!(failed["summary"]["status"], "failed", "{failed}");
    assert_eq!(failed["nextPullAt"], iso(later + interval));
    assert_eq!(failed["state"], before["state"], "it keeps where it was");
    assert_eq!(
        w.fake.lookups.lock().len(),
        asked,
        "the cloud is asked nothing"
    );

    // The next read starts where the one before the failure stopped, less the usual overlap.
    w.read(later + interval, true).await?;
    let lookups = w.fake.lookups.lock().clone();
    let (_, body) = lookups
        .iter()
        .skip(asked)
        .find(|(region, _)| region == REGION)
        .ok_or("no lookup")?;
    assert_eq!(body["StartTime"], (now - Duration::minutes(20)).timestamp());
    Ok(())
}

/// Only the database's own answer puts a connection off for a day. The update reads those that
/// were put off at once, for some of them were by a plan that could not be read (#18818).
#[tokio::test]
async fn a_connection_put_off_for_its_plan_is_due_with_the_update() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let now = Utc::now();
    let w = world(pool, clickhouse, now).await?;
    let reseller_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Reseller" ("_id", "version", "name", "description", "username",
               "password", "resellerId", "enableTelemetryFeatures")
           VALUES ($1, 1, 'R', 'Without telemetry', 'reseller-user', 'reseller-pw', 'r-1', FALSE)"#,
    )
    .bind(reseller_id)
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"UPDATE "Project" SET "resellerId" = $2 WHERE "_id" = $1"#)
        .bind(w.project_id)
        .bind(reseller_id)
        .execute(&w.pool)
        .await?;
    let off = w.run(now, true).await?;
    assert_eq!(off["lastError"], READ_NOT_IN_PLAN_MESSAGE, "{off}");
    assert_eq!(off["nextPullAt"], iso(now + Duration::hours(24)));
    assert!(w.fake.lookups.lock().is_empty());

    let is_due = r#"SELECT "nextPullAt" <= now() FROM "CloudConnection" WHERE "_id" = $1"#;
    sqlx::raw_sql(READ_THOSE_PUT_OFF).execute(&w.pool).await?;
    let due: bool = sqlx::query_scalar(is_due)
        .bind(w.connection_id)
        .fetch_one(&w.pool)
        .await?;
    assert!(due, "the connection is read with the next tick");

    // One that waits for anything else keeps its time.
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "lastError" = 'The role was refused.', "nextPullAt" = now() + interval '50 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .execute(&w.pool)
    .await?;
    sqlx::raw_sql(READ_THOSE_PUT_OFF).execute(&w.pool).await?;
    let due: bool = sqlx::query_scalar(is_due)
        .bind(w.connection_id)
        .fetch_one(&w.pool)
        .await?;
    assert!(!due, "a refused role still waits");
    Ok(())
}
