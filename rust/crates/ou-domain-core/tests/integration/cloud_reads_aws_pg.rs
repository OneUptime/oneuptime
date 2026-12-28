//! Live PostgreSQL tests of a cloud connection's read of an AWS account (`CloudConnection:Read`,
//! #14927), against a fake AWS, as Node's `AwsCloudConnector.read` and
//! `CloudConnectionPullRunner` read it:
//! - the read sweeps the connection's Region for the namespaces that have resources, lists each
//!   key metric's series, keeps the resource each is about as a Cloud Resource linked to the
//!   connection - named by its Name tag - and hands its datapoints to the metrics ingest under
//!   the connection's own telemetry service;
//! - the next read carries on from where the last one stopped, adds nothing twice, and keeps the
//!   resource seen;
//! - a refused credential fails the read and keeps where it got to; metrics the ingest would not
//!   take fail it too, so the same window is read again;
//! - the instance keeps the newest value of the metrics its health is judged by and its page
//!   leads with, and the severity of what its rules find: failing status checks are critical,
//!   passing ones clear it, and readings an hour old are no longer judged;
//! - a metric a person added for every instance is listed and read with the key metrics, its
//!   unit checked in the same call and kept; one added for the instance alone is read on the
//!   series its listing found, with no listing of its own.

use super::many_cloud_resources;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{
    read_single_cloud_connection_with_audit, CloudReading,
};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::cloud_stream_readings::{
    note_delivery as note_stream_readings_delivery, to_streamed_reading_minute,
    StreamedReadingSource,
};
use ou_telemetry::discovery::cloud_monitored::MonitoredResource;
use ou_testkit::or_skip;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-test-secret";
const ACCOUNT: &str = "123456789012";
const REGION: &str = "eu-west-1";
const INSTANCE: &str = "i-0abc123def4567890";
const INSTANCE_ARN: &str = "arn:aws:ec2:eu-west-1:123456789012:instance/i-0abc123def4567890";

// ---------------------------------------------------------------------------------------
// The fake AWS
// ---------------------------------------------------------------------------------------

/// A request the fake AWS was sent: its operation and its body.
#[derive(Debug, Clone)]
struct Seen {
    target: String,
    body: Value,
}

#[derive(Default)]
struct FakeAws {
    seen: Mutex<Vec<Seen>>,
    /// Every call is refused as an unknown credential.
    refuse: Mutex<bool>,
    /// The instance reports its status checks, each point with this value.
    status_check: Mutex<Option<f64>>,
    /// The server stops, and ends this job, while its metrics are listed.
    stops_at_listing: Mutex<Option<JobDeadline>>,
}

impl FakeAws {
    fn calls_of(&self, target: &str) -> Vec<Value> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.target == target)
            .map(|seen| seen.body.clone())
            .collect()
    }
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// The instance's series of a metric, and an account-wide one of no resource.
fn listed(metric_name: &str) -> Value {
    json!({ "Metrics": [
        {
            "Namespace": "AWS/EC2",
            "MetricName": metric_name,
            "Dimensions": [{ "Name": "InstanceId", "Value": INSTANCE }],
        },
        {
            "Namespace": "AWS/EC2",
            "MetricName": metric_name,
            "Dimensions": [{ "Name": "InstanceType", "Value": "t3.micro" }],
        },
    ]})
}

/// Three points of every query, from the window's start, five minutes apart - the status
/// checks' at the value the fake is told.
fn metric_data(request: &Value, status_check: Option<f64>) -> Value {
    let start = request["StartTime"].as_i64().unwrap_or_default();
    let results: Vec<Value> = request["MetricDataQueries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|query| {
            let values = match status_check {
                Some(value)
                    if query["MetricStat"]["Metric"]["MetricName"] == "StatusCheckFailed" =>
                {
                    json!([value, value, value])
                }
                _ => json!([12.5, 40.0, 7.25]),
            };
            json!({
                "Id": query["Id"],
                "Timestamps": [start, start + 300, start + 600],
                "Values": values,
                "StatusCode": "Complete",
            })
        })
        .collect();
    json!({ "MetricDataResults": results })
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
    let request: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    fake.seen.lock().push(Seen {
        target: target.clone(),
        body: request.clone(),
    });
    if *fake.refuse.lock() {
        if path.starts_with("/aws/sts/") {
            return (
                StatusCode::FORBIDDEN,
                [("content-type", "text/xml")],
                "<ErrorResponse><Error><Type>Sender</Type><Code>InvalidClientTokenId</Code><Message>The security token included in the request is invalid.</Message></Error></ErrorResponse>",
            )
                .into_response();
        }
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"__type": "UnrecognizedClientException", "message": "The security token included in the request is invalid."}),
        );
    }
    if path.starts_with("/aws/sts/") && text.contains("GetCallerIdentity") {
        return (
            StatusCode::OK,
            [("content-type", "text/xml")],
            format!("<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:iam::{ACCOUNT}:user/reader</Arn><UserId>AIDAREADER</UserId><Account>{ACCOUNT}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"),
        )
            .into_response();
    }
    if path == format!("/aws/monitoring/{REGION}/") {
        if target == "GraniteServiceVersion20100801.ListMetrics" {
            if let Some(job) = fake.stops_at_listing.lock().take() {
                job.end(DeadlineReason::Shutdown("the server stops".to_string()));
            }
            let metric_name = request["MetricName"].as_str().unwrap_or_default();
            if request["Namespace"] == "AWS/EC2"
                && ([
                    "CPUUtilization",
                    "NetworkIn",
                    "DiskReadOps",
                    "DiskWriteBytes",
                ]
                .contains(&metric_name)
                    || (metric_name == "StatusCheckFailed" && fake.status_check.lock().is_some()))
            {
                return json_response(StatusCode::OK, listed(metric_name));
            }
            return json_response(StatusCode::OK, json!({ "Metrics": [] }));
        }
        if target == "GraniteServiceVersion20100801.GetMetricData" {
            let status_check = *fake.status_check.lock();
            return json_response(StatusCode::OK, metric_data(&request, status_check));
        }
    }
    if path == format!("/aws/tagging/{REGION}/")
        && target == "ResourceGroupsTaggingAPI_20170126.GetResources"
    {
        return json_response(
            StatusCode::OK,
            json!({ "ResourceTagMappingList": [{
                "ResourceARN": INSTANCE_ARN,
                "Tags": [{ "Key": "Name", "Value": "web-01" }, { "Key": "env", "Value": "prod" }],
            }]}),
        );
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn start_fake_aws() -> Result<(Arc<FakeAws>, String), AnyError> {
    let fake = Arc::new(FakeAws::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// The metrics ingest
// ---------------------------------------------------------------------------------------

/// What the read handed the metrics ingest; it refuses all while `refuse` is set.
#[derive(Debug, Default)]
struct RecordingIngest {
    imported: Mutex<Vec<(Uuid, String, Value)>>,
    refuse: Mutex<bool>,
}

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(
        &self,
        project_id: Uuid,
        source_id: &str,
        payload: &Value,
    ) -> Result<usize, String> {
        if *self.refuse.lock() {
            return Err("the metrics store is not answering".to_string());
        }
        self.imported
            .lock()
            .push((project_id, source_id.to_string(), payload.clone()));
        Ok(1)
    }

    async fn import_logs(
        &self,
        _project_id: Uuid,
        _source_id: &str,
        _payload: &Value,
    ) -> Result<usize, String> {
        Err("a read of AWS hands no logs".to_string())
    }

    async fn admit(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

// ---------------------------------------------------------------------------------------
// The world: a project and its AWS connection
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    fake: Arc<FakeAws>,
    ingest: Arc<RecordingIngest>,
    reading: CloudReading,
    project_id: Uuid,
    connection_id: Uuid,
}

/// What a read wrote on its connection.
#[derive(Debug)]
struct Pulled {
    last_error: Option<String>,
    summary: Value,
    state: Value,
    next_pull_at: Option<DateTime<Utc>>,
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

async fn world(pool: PgPool, now: DateTime<Utc>) -> Result<World, AnyError> {
    let (fake, base) = start_fake_aws().await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Reads', $2)"#,
    )
    .bind(project_id)
    .bind(format!("reads-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let ingest = Arc::new(RecordingIngest::default());
    let deps = ExecutorDeps::new(
        pool.clone(),
        Arc::new(service),
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::clone(&ingest) as Arc<dyn TelemetryImporter>);
    let reading = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "AKIASERVER".to_string(),
                secret_access_key: "server-secret".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };
    let connection_id = Uuid::new_v4();
    // Its costs were read an hour ago: this read is about its resources and metrics.
    let state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4 });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Production AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({
        "authMethod": "aws-access-key",
        "accessKeyId": "AKIAREADER",
        "regions": REGION,
    }))
    .bind(ou_crypto::encrypt(
        &json!({ "secretAccessKey": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(state)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        fake,
        ingest,
        reading,
        project_id,
        connection_id,
    })
}

impl World {
    /// The connection read as the worker reads it, at `now`.
    async fn read(&self, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        self.read_in(&JobDeadline::none(), now).await
    }

    /// The same, in a job that may end before the read does.
    async fn read_in(&self, job: &JobDeadline, now: DateTime<Utc>) -> Result<Pulled, AnyError> {
        let ran = read_single_cloud_connection_with_audit(
            &self.pool,
            self.connection_id,
            SECRET,
            Some(&self.reading),
            None,
            now,
            job,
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
        Ok(Pulled {
            last_error: row.try_get("lastError")?,
            summary: row
                .try_get::<Option<Value>, _>("lastPullResult")?
                .unwrap_or(Value::Null),
            state: row
                .try_get::<Option<Value>, _>("pullState")?
                .unwrap_or(Value::Null),
            next_pull_at: row.try_get("nextPullAt")?,
        })
    }

    /// The connection's cloud resources: name, type, provider id, linked connection, and when
    /// it was last seen.
    async fn resources(
        &self,
    ) -> Result<
        Vec<(
            String,
            String,
            String,
            Option<Uuid>,
            Option<DateTime<Utc>>,
            Value,
        )>,
        AnyError,
    > {
        let rows = sqlx::query(
            r#"SELECT "name", "cloudResourceType", "providerResourceId", "cloudConnectionId",
                      "lastSeenAt", "telemetryAttributes"
               FROM "CloudResource"
               WHERE "projectId" = $1 AND "cloudResourceKind" = 'resource'
               ORDER BY "name""#,
        )
        .bind(self.project_id)
        .fetch_all(&self.pool)
        .await?;
        let mut resources = Vec::new();
        for row in rows {
            resources.push((
                row.try_get::<String, _>("name")?,
                row.try_get::<Option<String>, _>("cloudResourceType")?
                    .unwrap_or_default(),
                row.try_get::<Option<String>, _>("providerResourceId")?
                    .unwrap_or_default(),
                row.try_get("cloudConnectionId")?,
                row.try_get("lastSeenAt")?,
                row.try_get::<Option<Value>, _>("telemetryAttributes")?
                    .unwrap_or(Value::Null),
            ));
        }
        Ok(resources)
    }

    /// The connection's telemetry service, by name.
    async fn service_name(&self) -> Result<Option<String>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT s."name" FROM "CloudConnection" c
               JOIN "Service" s ON s."_id" = c."serviceId"
               WHERE c."_id" = $1"#,
        )
        .bind(self.connection_id)
        .fetch_optional(&self.pool)
        .await?)
    }
}

/// The points of a metric in an export, by the instance they are of.
fn points_of(payload: &Value, metric: &str) -> Vec<f64> {
    payload["resourceMetrics"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .flat_map(|resource| {
            resource["scopeMetrics"][0]["metrics"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter(|entry| entry["name"] == metric)
        .flat_map(|entry| {
            entry["gauge"]["dataPoints"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .filter_map(|point| point["asDouble"].as_f64())
        .collect()
}

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// The read
// ---------------------------------------------------------------------------------------

/// A first read finds the instance from its metrics, keeps it named by its Name tag and linked
/// to the connection, and hands its datapoints to the metrics ingest under the connection's own
/// service, as a CloudWatch receiver writes them.
#[tokio::test]
async fn a_read_keeps_the_accounts_resources_and_hands_their_metrics_to_the_ingest() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let summary = &pulled.summary;
    assert_eq!(summary["status"], "success", "{summary}");
    assert_eq!(summary["accounts"], json!([ACCOUNT]));
    assert_eq!(summary["resourceCount"], 1);
    assert_eq!(
        summary["resourceTypes"],
        json!([{ "type": "AWS::EC2::Instance", "count": 1 }])
    );
    assert_eq!(
        summary["regions"],
        json!([{ "region": REGION, "count": 1 }])
    );
    assert_eq!(summary["newResources"], 1);
    assert_eq!(summary["pointsWritten"], 6);
    assert!(summary["requestCount"]
        .as_u64()
        .is_some_and(|count| count > 40));
    assert_eq!(
        pulled.next_pull_at,
        Some(now + Duration::minutes(10)),
        "read again on its interval"
    );

    // Where it got to: the cursor of its five-minute metrics, the pairs with resources.
    let state = &pulled.state;
    assert_eq!(state["cursors"]["300"], "2026-12-18T09:55:00.000Z");
    assert_eq!(state["activePairs"], json!([format!("{REGION}|AWS/EC2")]));
    assert_eq!(state["accounts"], json!([ACCOUNT]));
    assert_eq!(state["inventoryAt"], iso(now));
    assert_eq!(state["costsVersion"], 4, "the costs lane's state is kept");

    // The instance, named by its Name tag, linked, seen, and filed as its metrics are.
    let resources = w.resources().await?;
    assert_eq!(resources.len(), 1, "{resources:?}");
    let (name, resource_type, provider_id, linked, seen, attributes) = &resources[0];
    assert_eq!(name, "web-01");
    assert_eq!(resource_type, "AWS::EC2::Instance");
    assert_eq!(provider_id, INSTANCE_ARN);
    assert_eq!(*linked, Some(w.connection_id));
    assert!(seen.is_some());
    assert_eq!(
        attributes,
        &json!({
            "Namespace": "AWS/EC2",
            "Dimensions.InstanceId": INSTANCE,
            "resource.cloud.account.id": ACCOUNT,
            "resource.cloud.region": REGION,
        })
    );

    // The account it read, kept, with its resources counted.
    let (count, counted): (Option<i32>, Option<Value>) = sqlx::query_as(
        r#"SELECT "resourceCount", "resourceSummary" FROM "CloudAccount"
           WHERE "projectId" = $1 AND "provider" = 'aws' AND "accountId" = $2"#,
    )
    .bind(w.project_id)
    .bind(ACCOUNT)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(count, Some(1));
    assert_eq!(
        counted,
        Some(json!({
            "resourceCount": 1,
            "types": [{ "type": "AWS::EC2::Instance", "count": 1 }],
            "regions": [{ "region": REGION, "count": 1 }],
        }))
    );

    // The metrics, under the connection's service, from the window's start.
    let service = w.service_name().await?;
    assert_eq!(service.as_deref(), Some("Production AWS"));
    let imported = w.ingest.imported.lock().clone();
    assert_eq!(imported.len(), 1, "{imported:?}");
    let (project, source, payload) = &imported[0];
    assert_eq!(*project, w.project_id);
    assert_eq!(*source, w.connection_id.to_string());
    let resource = &payload["resourceMetrics"][0]["resource"]["attributes"];
    assert_eq!(
        resource,
        &json!([
            { "key": "service.name", "value": { "stringValue": "Production AWS" } },
            { "key": "cloud.provider", "value": { "stringValue": "aws" } },
            { "key": "oneuptime.cloud.connection.id", "value": { "stringValue": w.connection_id.to_string() } },
            { "key": "cloud.account.id", "value": { "stringValue": ACCOUNT } },
            { "key": "cloud.region", "value": { "stringValue": REGION } },
        ])
    );
    assert_eq!(
        points_of(payload, "amazonaws.com/AWS/EC2/CPUUtilization"),
        vec![12.5, 40.0, 7.25]
    );
    assert_eq!(
        points_of(payload, "amazonaws.com/AWS/EC2/NetworkIn").len(),
        3
    );

    // The window asked: the hour before CloudWatch's delay, one statistic per series.
    let data = w
        .fake
        .calls_of("GraniteServiceVersion20100801.GetMetricData");
    assert_eq!(data.len(), 1);
    assert_eq!(
        data[0]["StartTime"],
        time("2026-12-18T08:55:00Z").timestamp()
    );
    assert_eq!(data[0]["EndTime"], time("2026-12-18T09:55:00Z").timestamp());
    let queries: Vec<(Value, Value)> = data[0]["MetricDataQueries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|query| {
            (
                query["MetricStat"]["Metric"]["MetricName"].clone(),
                query["MetricStat"]["Stat"].clone(),
            )
        })
        .collect();
    assert_eq!(
        queries,
        vec![
            (json!("CPUUtilization"), json!("Average")),
            (json!("NetworkIn"), json!("Sum")),
        ]
    );
    Ok(())
}

/// When the server stops, the read asks AWS nothing more and says nothing of itself. The next one,
/// a minute later, reads what an undisturbed read would have (#19308).
#[tokio::test]
async fn a_read_that_the_server_s_stop_ends_goes_on_a_minute_later() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let job = JobDeadline::none();
    *w.fake.stops_at_listing.lock() = Some(job.clone());
    let pulled = w.read_in(&job, now).await?;
    assert!(job.has_passed());
    assert_eq!((pulled.last_error, pulled.summary), (None, Value::Null));
    assert_eq!(pulled.next_pull_at, Some(now + Duration::minutes(1)));
    assert_eq!(pulled.state["cursors"], json!({}));
    let data = "GraniteServiceVersion20100801.GetMetricData";
    assert_eq!(w.fake.calls_of(data).len(), 0);
    assert_eq!(w.ingest.imported.lock().len(), 0);

    let later = now + Duration::minutes(1);
    let pulled = w.read(later).await?;
    let summary = &pulled.summary;
    assert_eq!(pulled.last_error, None, "{summary}");
    assert_eq!(summary["status"], "success", "{summary}");
    assert_eq!(summary["pointsWritten"], 6, "{summary}");
    assert_eq!(pulled.next_pull_at, Some(later + Duration::minutes(10)));
    Ok(())
}

/// The next read carries on from where the last stopped: it asks the window after the cursor,
/// adds no resource again, keeps the name a person gave it, and keeps it seen.
#[tokio::test]
async fn the_next_read_carries_on_from_its_cursor_and_adds_nothing_twice() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    w.read(now).await?;
    // That a resource is seen is written once a minute at most, by the server's own clock. The
    // server's cache and this process both know that it was written a moment ago: they forget it.
    ou_telemetry::server_cache::configure(Arc::new(LocalCacheBackend::new(100)));
    ou_telemetry::inventory::heartbeat::clear_memo();
    sqlx::query(
        r#"UPDATE "CloudResource" SET "name" = 'checkout web', "lastSeenAt" = $2
           WHERE "projectId" = $1"#,
    )
    .bind(w.project_id)
    .bind(now - Duration::days(3))
    .execute(&w.pool)
    .await?;
    w.fake.seen.lock().clear();

    let later = now + Duration::minutes(10);
    let pulled = w.read(later).await?;
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    assert_eq!(pulled.summary["newResources"], 0);
    assert_eq!(pulled.summary["resourceCount"], 1);
    assert_eq!(pulled.state["cursors"]["300"], "2026-12-18T10:05:00.000Z");
    let data = w
        .fake
        .calls_of("GraniteServiceVersion20100801.GetMetricData");
    assert_eq!(data.len(), 1);
    assert_eq!(
        data[0]["StartTime"],
        time("2026-12-18T09:55:00Z").timestamp()
    );
    // Within the hour, no sweep and no names: the pairs and the account are kept.
    assert!(w
        .fake
        .calls_of("ResourceGroupsTaggingAPI_20170126.GetResources")
        .is_empty());
    let resources = w.resources().await?;
    assert_eq!(resources.len(), 1);
    assert_eq!(resources[0].0, "checkout web");
    assert!(resources[0]
        .4
        .is_some_and(|seen| seen > now - Duration::days(1)));
    assert_eq!(w.ingest.imported.lock().len(), 2);
    Ok(())
}

/// A refused credential fails the read: the list keeps what the connection held, the error
/// says why, the read state is kept, and the next read waits an hour.
#[tokio::test]
async fn a_refused_credential_fails_the_read_and_keeps_where_it_got_to() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let first = w.read(now).await?;
    *w.fake.refuse.lock() = true;

    let later = now + Duration::hours(2);
    let pulled = w.read(later).await?;
    assert_eq!(pulled.summary["status"], "failed", "{}", pulled.summary);
    assert_eq!(pulled.summary["failureKind"], "authentication");
    assert_eq!(
        pulled.summary["resourceCount"], 1,
        "what it held stays listed"
    );
    assert!(pulled
        .last_error
        .as_deref()
        .is_some_and(|error| error.contains("InvalidClientTokenId")));
    assert_eq!(pulled.state, first.state);
    assert_eq!(pulled.next_pull_at, Some(later + Duration::hours(1)));
    Ok(())
}

/// Metrics the ingest would not take fail the read, and its cursors stay: the next read reads
/// the same window again, so no datapoint is lost.
#[tokio::test]
async fn metrics_the_ingest_refuses_are_read_again() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.ingest.refuse.lock() = true;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.summary["status"], "failed", "{}", pulled.summary);
    assert!(pulled
        .last_error
        .as_deref()
        .is_some_and(|error| error.contains("The metrics could not be written")));
    assert!(pulled.state.get("cursors").is_none(), "{}", pulled.state);

    *w.ingest.refuse.lock() = false;
    w.fake.seen.lock().clear();
    let later = now + Duration::minutes(15);
    let pulled = w.read(later).await?;
    assert_eq!(pulled.summary["status"], "success", "{}", pulled.summary);
    let data = w
        .fake
        .calls_of("GraniteServiceVersion20100801.GetMetricData");
    assert_eq!(
        data[0]["StartTime"],
        time("2026-12-18T09:10:00Z").timestamp(),
        "a first read's window again, an hour back from now"
    );
    Ok(())
}

/// The connection's added metrics, as an instance's page keeps them.
async fn set_added(w: &World, metrics: Value) -> TestResult {
    sqlx::query(r#"UPDATE "CloudConnection" SET "addedMetrics" = $2 WHERE "_id" = $1"#)
        .bind(w.connection_id)
        .bind(json!({ "metrics": metrics }))
        .execute(&w.pool)
        .await?;
    Ok(())
}

/// Every query the read's GetMetricData calls asked.
fn queries_asked(w: &World) -> Vec<Value> {
    w.fake
        .calls_of("GraniteServiceVersion20100801.GetMetricData")
        .iter()
        .flat_map(|call| {
            call["MetricDataQueries"]
                .as_array()
                .cloned()
                .unwrap_or_default()
        })
        .collect()
}

#[tokio::test]
async fn a_metric_added_for_every_instance_is_read_with_the_key_metrics_and_its_unit_checked(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    let key = "type|aws::ec2::instance||aws/ec2|diskreadops";
    set_added(
        &w,
        json!([{
            "key": key, "provider": "aws", "scope": "type", "resourceType": "AWS::EC2::Instance",
            "namespace": "AWS/EC2", "name": "DiskReadOps", "aggregation": "Sum", "unit": "",
            "addedAt": "2026-12-18T09:00:00.000Z"
        }]),
    )
    .await?;
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // Listed like a key metric of the namespace.
    assert!(w
        .fake
        .calls_of("GraniteServiceVersion20100801.ListMetrics")
        .iter()
        .any(|call| call["MetricName"] == "DiskReadOps"));
    let queries = queries_asked(&w);
    let own: Vec<&Value> = queries
        .iter()
        .filter(|query| query["MetricStat"]["Metric"]["MetricName"] == "DiskReadOps")
        .collect();
    // Its own query, with its statistic, and one of the unit AWS documents for it.
    assert_eq!(own.len(), 2, "{queries:?}");
    assert_eq!(own[0]["MetricStat"]["Stat"], "Sum");
    assert!(own[0]["MetricStat"].get("Unit").is_none());
    assert_eq!(own[1]["Id"], "u0x14");
    assert_eq!(own[1]["MetricStat"]["Stat"], "SampleCount");
    assert_eq!(own[1]["MetricStat"]["Unit"], "Count");
    let imported = w.ingest.imported.lock().clone();
    let payload = &imported[0].2;
    assert_eq!(
        points_of(payload, "amazonaws.com/AWS/EC2/DiskReadOps"),
        vec![12.5, 40.0, 7.25]
    );
    // The unit query's answer is no series of the read's.
    assert_eq!(pulled.summary["pointsWritten"], 9, "{}", pulled.summary);
    assert_eq!(
        pulled.state["awsAddedMetricUnits"][key]["unit"], "Count",
        "{}",
        pulled.state
    );
    assert_eq!(
        pulled.state["awsAddedMetricUnits"][key]["checkedAt"],
        iso(now)
    );
    Ok(())
}

#[tokio::test]
async fn a_metric_added_for_the_instance_alone_is_read_on_its_series_without_a_listing(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    // The first read finds the instance in its Region.
    w.read(now).await?;
    set_added(
        &w,
        json!([{
            "key": "resource|aws::ec2::instance|c1|aws/ec2|diskwritebytes",
            "provider": "aws", "scope": "resource", "resourceType": "AWS::EC2::Instance",
            "cloudResourceId": "c1d2e3f4-0000-4000-8000-000000000001",
            "accountId": ACCOUNT, "region": REGION, "namespace": "AWS/EC2",
            "dimensions": [{ "name": "InstanceId", "value": INSTANCE }],
            "name": "DiskWriteBytes", "aggregation": "Average", "unit": "Bytes",
            "addedAt": "2026-12-18T09:00:00.000Z"
        }]),
    )
    .await?;
    let listed_before = w
        .fake
        .calls_of("GraniteServiceVersion20100801.ListMetrics")
        .len();
    let later = now + Duration::minutes(15);
    let pulled = w.read(later).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    assert!(!w
        .fake
        .calls_of("GraniteServiceVersion20100801.ListMetrics")
        .iter()
        .skip(listed_before)
        .any(|call| call["MetricName"] == "DiskWriteBytes"));
    let queries = queries_asked(&w);
    assert!(
        queries.iter().any(|query| {
            query["Id"].as_str().is_some_and(|id| id.starts_with('q'))
                && query["MetricStat"]["Metric"]["MetricName"] == "DiskWriteBytes"
                && query["MetricStat"]["Metric"]["Dimensions"]
                    == json!([{ "Name": "InstanceId", "Value": INSTANCE }])
                && query["MetricStat"]["Stat"] == "Average"
        }),
        "{queries:?}"
    );
    let imported = w.ingest.imported.lock().clone();
    let Some((_, _, payload)) = imported.last() else {
        return Ok(());
    };
    assert_eq!(
        points_of(payload, "amazonaws.com/AWS/EC2/DiskWriteBytes"),
        vec![12.5, 40.0, 7.25]
    );
    Ok(())
}

/// The instance's readings, when they were written, and its severity.
async fn health_of(w: &World) -> Result<(Value, Option<DateTime<Utc>>, Option<String>), AnyError> {
    let row = sqlx::query(
        r#"SELECT "cloudReadings", "cloudReadingsAt", "healthSeverity" FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "cloudResourceKind" = 'resource'
             AND "isArchived" = FALSE"#,
    )
    .bind(w.project_id)
    .bind(w.connection_id)
    .fetch_one(&w.pool)
    .await?;
    Ok((
        row.try_get::<Option<Value>, _>("cloudReadings")?
            .unwrap_or(Value::Null),
        row.try_get("cloudReadingsAt")?,
        row.try_get("healthSeverity")?,
    ))
}

/// An autoscaling group makes new instances for years: the ones that are gone hide none of the
/// ones there now (#17561).
#[tokio::test]
async fn an_instance_has_its_readings_however_many_went_before_it() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    many_cloud_resources::add(&w.pool, w.connection_id, ACCOUNT, 10_000, true).await?;
    *w.fake.status_check.lock() = Some(1.0);
    w.read(now).await?;
    let (readings, at, severity) = health_of(&w).await?;
    assert_eq!(
        readings["aws/ec2/statuscheckfailed"]["value"], 1,
        "{readings}"
    );
    assert_eq!((at, severity.as_deref()), (Some(now), Some("critical")));
    Ok(())
}

#[tokio::test]
async fn an_instance_keeps_its_readings_and_failing_status_checks_are_critical() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let w = world(pool, now).await?;
    *w.fake.status_check.lock() = Some(1.0);
    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    let (readings, at, severity) = health_of(&w).await?;
    // The newest point of each metric its rules judge and its page leads with.
    assert_eq!(
        readings["aws/ec2/statuscheckfailed"]["value"], 1,
        "{readings}"
    );
    assert_eq!(
        readings["aws/ec2/cpuutilization"]["value"], 7.25,
        "{readings}"
    );
    assert_eq!(
        readings["aws/ec2/cpuutilization"]["time"], "2026-12-18T09:05:00.000Z",
        "{readings}"
    );
    assert_eq!(at, Some(now));
    assert_eq!(severity.as_deref(), Some("critical"));

    // Its checks pass again: it is well, and says so at the next read.
    *w.fake.status_check.lock() = Some(0.0);
    let later = now + Duration::minutes(10);
    w.read(later).await?;
    let (readings, at, severity) = health_of(&w).await?;
    assert_eq!(
        readings["aws/ec2/statuscheckfailed"]["value"], 0,
        "{readings}"
    );
    assert_eq!(at, Some(later));
    assert_eq!(severity, None);

    // Failing again, then nothing read for over an hour: its severity is cleared.
    *w.fake.status_check.lock() = Some(1.0);
    let failing = later + Duration::minutes(10);
    w.read(failing).await?;
    assert_eq!(health_of(&w).await?.2.as_deref(), Some("critical"));
    sqlx::query(
        r#"UPDATE "CloudResource" SET "cloudReadingsAt" = $2
           WHERE "projectId" = $1 AND "cloudConnectionId" = $3"#,
    )
    .bind(w.project_id)
    .bind(failing - Duration::hours(2))
    .bind(w.connection_id)
    .execute(&w.pool)
    .await?;
    *w.fake.status_check.lock() = None;
    // A read that brings nothing of it: the old readings stand, but are no longer judged.
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "pullState" = jsonb_set("pullState", '{activePairs}', '[]'::jsonb)
           WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .execute(&w.pool)
    .await?;
    w.read(failing + Duration::minutes(10)).await?;
    assert_eq!(health_of(&w).await?.2, None);
    Ok(())
}

/// What the stream delivered is not asked of CloudWatch once more, on a server without Valkey
/// too (#17583).
#[tokio::test]
async fn a_streaming_aws_account_leaves_streamed_key_metrics_to_its_stream_and_judges_health_from_it(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:12:00Z");
    let w = world(pool, now).await?;

    // Mark connection as actively streaming AWS/EC2 with template 2 + everyMetric: true,
    // and add an extra AWS/EC2 metric (which must ALSO be skipped because everyMetric is true).
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "streamKeyCreatedAt" = $2,
               "streamSummary" = $3,
               "addedMetrics" = $4,
               "pullState" = jsonb_set("pullState", '{inventoryListedAt}', to_jsonb($5::text))
           WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .bind(now - Duration::hours(1))
    .bind(json!({
        "lastDeliveryAt": iso(now - Duration::minutes(1)),
        "metricSources": [{
            "accountId": ACCOUNT,
            "region": REGION,
            "namespaces": ["AWS/EC2"],
            "lastAt": iso(now - Duration::minutes(1)),
            "templateVersion": 2,
            "everyMetric": true
        }],
        "logSources": []
    }))
    .bind(json!([{
        "key": "ec2-disk-write",
        "provider": "aws",
        "scope": "type",
        "resourceType": "AWS::EC2::Instance",
        "namespace": "AWS/EC2",
        "name": "DiskWriteBytes",
        "statistic": "Average",
        "unit": "Bytes",
        "addedAt": iso(now - Duration::minutes(30))
    }]))
    .bind(iso(now))
    .execute(&w.pool)
    .await?;

    // What the stream delivered for the settled 10:00..10:05 period, and a fresh source.
    let period_ms = time("2026-12-18T10:00:00Z").timestamp_millis();
    let ec2 = MonitoredResource::of(
        "amazonaws.com/AWS/EC2/CPUUtilization",
        &BTreeMap::from([
            ("Namespace".to_string(), "AWS/EC2".to_string()),
            ("Dimensions.InstanceId".to_string(), INSTANCE.to_string()),
            ("resource.cloud.account.id".to_string(), ACCOUNT.to_string()),
            ("resource.cloud.region".to_string(), REGION.to_string()),
        ]),
    )
    .ok_or("expected EC2 MonitoredResource")?;
    let dims = BTreeMap::from([("InstanceId".to_string(), INSTANCE.to_string())]);
    let mut minutes = Vec::new();
    for offset in 0..5i64 {
        if let Some(m) = to_streamed_reading_minute(
            &ec2,
            "amazonaws.com/AWS/EC2/CPUUtilization",
            &dims,
            period_ms + offset * 60_000,
            2.0,
            85.0,
            Some(40.0),
            Some(45.0),
        ) {
            minutes.push(m);
        }
        if let Some(m) = to_streamed_reading_minute(
            &ec2,
            "amazonaws.com/AWS/EC2/StatusCheckFailed",
            &dims,
            period_ms + offset * 60_000,
            1.0,
            if offset == 4 { 1.0 } else { 0.0 },
            Some(0.0),
            Some(if offset == 4 { 1.0 } else { 0.0 }),
        ) {
            minutes.push(m);
        }
    }
    note_stream_readings_delivery(
        w.reading.deps.cache.as_ref(),
        &w.connection_id.to_string(),
        &minutes,
        &[StreamedReadingSource {
            account_id: ACCOUNT.to_string(),
            region: REGION.to_string(),
            newest_ms: Some(now.timestamp_millis() - 2 * 60_000),
        }],
    )
    .await;

    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);
    // Zero GetMetricData calls (every EC2 key metric + added metric is left to the stream)!
    assert!(
        w.fake
            .calls_of("GraniteServiceVersion20100801.GetMetricData")
            .is_empty(),
        "expected no GetMetricData calls while the stream's readings are fresh"
    );
    // Zero duplicate payloads written to TelemetryImporter!
    assert!(w.ingest.imported.lock().is_empty());
    assert_eq!(pulled.summary["pointsWritten"], 0);
    // No streamed-health fallback warning (the readings were fresh).
    let warnings: Vec<&str> = pulled.summary["warnings"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(
        !warnings
            .iter()
            .any(|w| w.contains("The streams sent no resource health")),
        "{warnings:?}"
    );
    // Cursor 300 still advanced so a stream that later goes quiet does not backfill hours.
    assert!(pulled.state["cursors"]["300"].is_string());
    // Resource health & readings were judged directly from the stream's settled 5-minute period!
    let (readings, at, severity) = health_of(&w).await?;
    assert_eq!(
        readings["aws/ec2/cpuutilization"]["value"], 42.5,
        "{readings}"
    );
    assert_eq!(
        readings["aws/ec2/statuscheckfailed"]["value"], 1.0,
        "{readings}"
    );
    assert_eq!(at, Some(now));
    assert_eq!(severity.as_deref(), Some("critical"));
    Ok(())
}

#[tokio::test]
async fn a_streaming_aws_account_with_stale_streamed_readings_reads_health_from_cloudwatch_without_writing_duplicates(
) -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:12:00Z");
    let w = world(pool, now).await?;
    *w.fake.status_check.lock() = Some(1.0);

    // Active AWS/EC2 stream of template 2 that delivered no readings lately.
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "streamKeyCreatedAt" = $2,
               "streamSummary" = $3,
               "pullState" = jsonb_set("pullState", '{inventoryListedAt}', to_jsonb($4::text))
           WHERE "_id" = $1"#,
    )
    .bind(w.connection_id)
    .bind(now - Duration::hours(1))
    .bind(json!({
        "lastDeliveryAt": iso(now - Duration::minutes(1)),
        "metricSources": [{
            "accountId": ACCOUNT,
            "region": REGION,
            "namespaces": ["AWS/EC2"],
            "lastAt": iso(now - Duration::minutes(1)),
            "templateVersion": 2,
            "everyMetric": false
        }],
        "logSources": []
    }))
    .bind(iso(now))
    .execute(&w.pool)
    .await?;

    let pulled = w.read(now).await?;
    assert_eq!(pulled.last_error, None, "{:?}", pulled.summary);

    // GetMetricData was called ONLY for EC2 health/headline readings (CPUUtilization,
    // StatusCheckFailed, etc.), NOT non-health metrics like NetworkOut/EBSReadBytes.
    let metric_calls = w
        .fake
        .calls_of("GraniteServiceVersion20100801.GetMetricData");
    assert!(!metric_calls.is_empty());
    let queried_names: Vec<String> = metric_calls
        .iter()
        .flat_map(|body| {
            body["MetricDataQueries"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
        })
        .filter_map(|q| {
            q["MetricStat"]["Metric"]["MetricName"]
                .as_str()
                .map(str::to_string)
        })
        .collect();
    assert!(
        queried_names.iter().any(|n| n == "StatusCheckFailed"),
        "{queried_names:?}"
    );
    assert!(
        !queried_names.iter().any(|n| n == "EBSReadBytes"),
        "non-health streamed metric should not be queried: {queried_names:?}"
    );

    // Zero duplicate points written to TelemetryImporter (without_streamed_metrics strips them!).
    assert!(w.ingest.imported.lock().is_empty());
    assert_eq!(pulled.summary["pointsWritten"], 0);
    // Exact warning explaining why health was read from CloudWatch.
    let warnings: Vec<&str> = pulled.summary["warnings"]
        .as_array()
        .map(|arr| arr.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    assert!(
        warnings.contains(
            &"The streams sent no resource health from eu-west-1 lately, so it was read from CloudWatch."
        ),
        "{warnings:?}"
    );
    // Health was still updated from the CloudWatch fallback read!
    let (readings, _, severity) = health_of(&w).await?;
    assert_eq!(
        readings["aws/ec2/statuscheckfailed"]["value"], 1.0,
        "{readings}"
    );
    assert_eq!(severity.as_deref(), Some("critical"));
    Ok(())
}
