//! Live PostgreSQL + ClickHouse tests of what is read of the clouds of an incident's or alert's
//! resources as it is investigated (Node's `CloudChangeLookBack`): the accounts and the Regions
//! those resources are in, for the time the investigation looks at, each change stored once, and
//! what it may cost.
//!
//! Fake clouds answer over HTTP; each test has a database of its own.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, SubsecRound, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::cloud_reads::changes::ChangeSink;
use ou_domain_core::cloud_reads::lanes::{run_changes, LaneAsk};
use ou_domain_core::cloud_reads::look_back::{
    read_clouds_of_record, InvestigatedClouds, LookBackDeps, LookBackOutcome,
    LOOK_BACK_MAX_DURATION, LOOK_BACK_MAX_REQUESTS,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Instant;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-look-back-test-secret";
const ACCOUNT: &str = "111122223333";
const INSTANCE: &str = "i-0abc123def4567890";
const SUBSCRIPTION: &str = "aaaaaaaa-2222-3333-4444-555555555555";
const OTHER_SUBSCRIPTION: &str = "bbbbbbbb-2222-3333-4444-555555555555";

/// The access keys whose accounts answer in a way of their own.
const REFUSED: &str = "AKIAREFUSED";
const WRONG: &str = "AKIAWRONG";
const SILENT: &str = "AKIASILENT";
const BUSY: &str = "AKIABUSY";

fn answered(status: StatusCode, body: Value) -> Response {
    let json = [("content-type", "application/x-amz-json-1.1")];
    (status, json, body.to_string()).into_response()
}

/// Clouds in whose logs somebody stopped a machine ten minutes ago: of an AWS account in the Region
/// eu-west-1, and in no other.
#[derive(Debug, Default)]
struct FakeClouds {
    /// What was asked: whose log, and what of it.
    asked: Mutex<Vec<(String, Value)>>,
}

impl FakeClouds {
    fn ask(&self, whose: String, what: Value) {
        self.asked.lock().push((whose, what));
    }
}

async fn cloud(
    State(fake): State<Arc<FakeClouds>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let at = Utc::now() - Duration::minutes(10);
    let path = uri.path();
    let asked: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if let Some(region) = path.strip_prefix("/aws/cloudtrail/") {
        let region = region.trim_end_matches('/');
        let signed = headers.get("authorization").and_then(|by| by.to_str().ok());
        let key = signed
            .and_then(|signed| signed.split_once("Credential="))
            .and_then(|(_, rest)| rest.split('/').next())
            .unwrap_or_default();
        let count = fake.asked.lock().len();
        fake.ask(format!("{key} {region}"), asked);
        let refusal = |code: &str| json!({ "__type": code, "message": "Not for this key." });
        return match key {
            REFUSED => answered(StatusCode::BAD_REQUEST, refusal("AccessDeniedException")),
            WRONG => answered(
                StatusCode::BAD_REQUEST,
                refusal("UnrecognizedClientException"),
            ),
            SILENT => std::future::pending().await,
            BUSY => answered(
                StatusCode::OK,
                json!({ "Events": [], "NextToken": count.to_string() }),
            ),
            _ if region != "eu-west-1" => answered(StatusCode::OK, json!({ "Events": [] })),
            _ => answered(
                StatusCode::OK,
                json!({ "Events": [{
                    "EventId": "e-stop", "EventName": "StopInstances",
                    "EventSource": "ec2.amazonaws.com", "EventTime": at.timestamp(),
                    "Username": "alice",
                    "Resources": [{ "ResourceType": "AWS::EC2::Instance", "ResourceName": INSTANCE }],
                    "CloudTrailEvent": json!({ "eventID": "e-stop", "awsRegion": region }).to_string(),
                }] }),
            ),
        };
    }
    if path.starts_with("/aws/health/") {
        fake.ask("AWS Health".to_string(), asked);
        return answered(
            StatusCode::BAD_REQUEST,
            json!({ "__type": "SubscriptionRequiredException", "message": "No support plan." }),
        );
    }
    if path.starts_with("/azure-login/") || path == "/gcp-token" {
        return answered(
            StatusCode::OK,
            json!({ "access_token": "token", "expires_in": 3600 }),
        );
    }
    if path.contains("/providers/Microsoft.Insights/eventtypes/management/values") {
        let subscription = path.split('/').nth(3).unwrap_or_default().to_string();
        let query = uri.query().unwrap_or_default();
        let query = percent_encoding::percent_decode_str(query).decode_utf8_lossy();
        fake.ask(subscription.clone(), Value::from(query.to_string()));
        let machine = format!("/subscriptions/{subscription}/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-1");
        return answered(
            StatusCode::OK,
            json!({ "value": [{
                "eventDataId": "a-stop", "eventTimestamp": iso(at), "resourceId": machine,
                "caller": "bob@example.com", "category": { "value": "Administrative" },
                "status": { "value": "Succeeded" },
                "operationName": { "value": "Microsoft.Compute/virtualMachines/deallocate/action" },
            }] }),
        );
    }
    if path == "/gcp-logging/entries:list" {
        let project = asked["resourceNames"][0].as_str().unwrap_or_default();
        let project = project.trim_start_matches("projects/").to_string();
        let machine = format!("projects/{project}/zones/us-central1-a/instances/web-1");
        fake.ask(project, asked);
        return answered(
            StatusCode::OK,
            json!({ "entries": [{
                "insertId": "g-stop", "timestamp": iso(at),
                "protoPayload": {
                    "methodName": "v1.compute.instances.stop", "resourceName": machine,
                    "serviceName": "compute.googleapis.com",
                    "authenticationInfo": { "principalEmail": "carol@example.com" },
                },
                "resource": { "type": "gce_instance", "labels": { "zone": "us-central1-a" } },
            }] }),
        );
    }
    fake.ask(format!("not expected: {path}"), Value::Null);
    StatusCode::NOT_FOUND.into_response()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A key of a service account that Google Cloud would take.
fn service_account() -> Result<String, AnyError> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let der = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let account = json!({
        "type": "service_account", "project_id": "shop-prod",
        "client_email": "reader@shop-prod.iam.gserviceaccount.com",
        "private_key": format!("-----BEGIN PRIVATE KEY-----\n{der}\n-----END PRIVATE KEY-----\n"),
        "token_uri": "https://oauth2.googleapis.com/token",
    });
    Ok(account.to_string())
}

/// A project with its clouds.
struct World {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    clouds: Arc<FakeClouds>,
    deps: LookBackDeps,
    project_id: Uuid,
    /// The time that is investigated: the two hours before now.
    since: DateTime<Utc>,
    until: DateTime<Utc>,
}

impl World {
    async fn new(pool: PgPool, clickhouse: ClickHouseClient) -> Result<Self, AnyError> {
        let clouds = Arc::new(FakeClouds::default());
        let app = Router::new()
            .fallback(cloud)
            .with_state(Arc::clone(&clouds));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move { axum::serve(listener, app).await });
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ($1, 1, 'Shop', $2)"#,
        )
        .bind(project_id)
        .bind(format!("shop-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        let cache = Arc::new(LocalCacheBackend::new(10_000));
        let server = AwsKeys {
            access_key_id: "AKIASERVER".to_string(),
            secret_access_key: "server-secret".to_string(),
            session_token: None,
        };
        let until = Utc::now().trunc_subsecs(0);
        Ok(Self {
            deps: LookBackDeps {
                pool: pool.clone(),
                clickhouse: clickhouse.clone(),
                clouds: Clouds::local(&base, server)?,
                claims: Arc::clone(&cache) as Arc<dyn AtomicCacheBackend>,
                cache: cache as Arc<dyn CacheBackend>,
                env: EnvSource::new(),
                encryption_secret: SECRET.to_string(),
                previous_encryption_secret: None,
                max_duration: LOOK_BACK_MAX_DURATION,
            },
            pool,
            clickhouse,
            clouds,
            project_id,
            since: until - Duration::hours(2),
            until,
        })
    }

    /// A connection that its last read left in `state`.
    async fn connection(
        &self,
        provider: &str,
        config: Value,
        secrets: Value,
        state: Value,
    ) -> Result<Uuid, AnyError> {
        let id = sqlx::query_scalar(
            r#"INSERT INTO "CloudConnection" (version, "projectId", name, provider, config, secrets, "isEnabled", "pullState")
               VALUES (1, $1, 'Production', $2, $3, $4, TRUE, $5) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .bind(state)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// A connection that reads the AWS account in three Regions with the access key `key`.
    async fn aws(&self, key: &str) -> Result<Uuid, AnyError> {
        let last_read = json!({
            "accounts": [ACCOUNT],
            "changeCursors": { format!("{ACCOUNT}|eu-west-1"): iso(self.until - Duration::minutes(8)) },
        });
        let config = json!({
            "authMethod": "aws-access-key", "accessKeyId": key,
            "regions": "eu-west-1, eu-central-1, ap-south-1",
        });
        let secrets = json!({ "secretAccessKey": "reader-secret" });
        self.connection("aws", config, secrets, last_read).await
    }

    /// The machine web-1 as `connection` lists it, in an account and a Region.
    async fn machine(
        &self,
        connection: Uuid,
        provider: &str,
        (account, region): (&str, &str),
        provider_id: &str,
    ) -> Result<Uuid, AnyError> {
        let id = sqlx::query_scalar(
            r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier",
                   "cloudResourceKind", "cloudProvider", "providerResourceId", "cloudRegion",
                   "cloudAccountId", "cloudConnectionId")
               VALUES (1, $1, 'web-1', $2, $2, 'resource', $3, $4, $5, $6, $7) RETURNING "_id""#,
        )
        .bind(self.project_id)
        .bind(format!("web-{}", Uuid::new_v4().simple()))
        .bind(provider)
        .bind(provider_id)
        .bind(region)
        .bind(account)
        .bind(connection)
        .fetch_one(&self.pool)
        .await?;
        Ok(id)
    }

    /// The machine in a Region of the AWS account that `connection` reads.
    async fn instance(&self, connection: Uuid, region: &str) -> Result<Uuid, AnyError> {
        let arn = format!("arn:aws:ec2:{region}:{ACCOUNT}:instance/{INSTANCE}");
        self.machine(connection, "aws", (ACCOUNT, region), &arn)
            .await
    }

    /// Reads the clouds of `resources` back for a record.
    async fn look_back(&self, record_id: Uuid, resources: &[Uuid]) -> LookBackOutcome {
        let about = InvestigatedClouds {
            project_id: self.project_id,
            record_id,
            cloud_resource_ids: resources,
            since: self.since,
            until: self.until,
        };
        read_clouds_of_record(&self.deps, about).await
    }

    /// Has the shared cache say `says` under `key`, as another server would.
    async fn claim(&self, key: &str, says: &str) -> TestResult {
        let for_long = std::time::Duration::from_secs(600);
        let claimed = self
            .deps
            .claims
            .set_if_absent(key, says.to_string(), for_long);
        assert!(claimed.await?, "{key} is taken");
        Ok(())
    }

    /// What the clouds were asked since the last time.
    fn asked(&self) -> Vec<(String, Value)> {
        let mut asked = std::mem::take(&mut *self.clouds.asked.lock());
        asked.sort_by(|one, other| one.0.cmp(&other.0));
        asked
    }

    /// Whose logs were asked for since the last time.
    fn logs_read(&self) -> Vec<String> {
        self.asked().into_iter().map(|(whose, _)| whose).collect()
    }

    /// The change events of the project.
    async fn stored(&self) -> Result<Vec<Value>, AnyError> {
        let sql = format!(
            "SELECT title, attributes FROM ChangeEventV1 WHERE projectId = '{}' ORDER BY title",
            self.project_id
        );
        Ok(self.clickhouse.query_json_rows(&sql).await?)
    }

    /// The whole row of a connection.
    async fn row_of(&self, connection: Uuid) -> Result<Value, AnyError> {
        let row = r#"SELECT to_jsonb(c) FROM "CloudConnection" c WHERE "_id" = $1"#;
        Ok(sqlx::query_scalar(row)
            .bind(connection)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Reads what changed in the accounts of an AWS connection as its regular read does: how many
    /// changes were new.
    async fn regular_read(&self, connection: Uuid) -> Result<usize, AnyError> {
        let row = sqlx::query(
            r#"SELECT config, secrets::text AS secrets, "pullState" FROM "CloudConnection" WHERE "_id" = $1"#,
        )
        .bind(connection)
        .fetch_one(&self.pool)
        .await?;
        let config: Value = row.try_get("config")?;
        let secrets: String = row.try_get("secrets")?;
        let state: Value = row.try_get("pullState")?;
        let settings = ConnectionSettings::from_row(
            self.project_id,
            connection,
            "aws",
            Some(&config),
            &secrets,
            SECRET,
            None,
        )
        .map_err(|error| error.message)?;
        let ask = LaneAsk {
            pool: &self.pool,
            clouds: &self.deps.clouds,
            settings: &settings,
            provider: "aws",
            project_id: self.project_id,
            connection_id: connection,
            now: Utc::now(),
            deadline: Instant::now() + std::time::Duration::from_secs(60),
        };
        let sink = ChangeSink {
            pool: &self.pool,
            claims: Some(self.deps.claims.as_ref()),
            cache: Some(self.deps.cache.as_ref()),
            clickhouse: Some(&self.clickhouse),
        };
        let mut state = state.as_object().cloned().unwrap_or_default();
        let read = run_changes(&ask, &sink, &mut state).await;
        Ok(read.map_err(|error| error.message)?.recorded)
    }
}

const NOTHING: LookBackOutcome = LookBackOutcome {
    connections: 0,
    recorded: 0,
    may_miss_changes: false,
};

#[tokio::test]
async fn a_change_that_no_regular_read_has_come_to_yet_is_stored_and_stored_once() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let w = World::new(pool, clickhouse).await?;
    let connection = w.aws("AKIAREADER").await?;
    let web = w.instance(connection, "eu-west-1").await?;
    let before = w.row_of(connection).await?;

    let one = LookBackOutcome {
        connections: 1,
        recorded: 1,
        may_miss_changes: false,
    };
    assert_eq!(w.look_back(Uuid::new_v4(), &[web]).await, one);
    // Of the three Regions the account is read in, the one the machine is in, and the home Region.
    let asked = w.asked();
    let logs: Vec<&str> = asked.iter().map(|(whose, _)| whose.as_str()).collect();
    assert_eq!(logs, ["AKIAREADER eu-west-1", "AKIAREADER us-east-1"]);
    for (whose, what) in &asked {
        assert_eq!(what["StartTime"], w.since.timestamp(), "{whose}");
        assert_eq!(what["EndTime"], w.until.timestamp(), "{whose}");
    }
    let stored = w.stored().await?;
    let [change] = stored.as_slice() else {
        return Err(format!("not one change: {stored:?}").into());
    };
    assert_eq!(change["title"], "ec2:StopInstances on web-1");
    assert_eq!(
        change["attributes"]["oneuptime.resource.id"],
        web.to_string()
    );

    // The regular read goes on from where it was, and does not store the change again. Neither
    // does a look back for another record.
    assert_eq!(w.row_of(connection).await?, before);
    assert_eq!(w.regular_read(connection).await?, 0);
    let asked = w.asked();
    let (_, of_the_region) = asked
        .iter()
        .find(|(whose, _)| whose == "AKIAREADER eu-west-1")
        .ok_or("the Region was not read")?;
    let from = w.until - Duration::minutes(8 + 20);
    assert_eq!(of_the_region["StartTime"], from.timestamp());
    let none_new = LookBackOutcome {
        connections: 1,
        ..NOTHING
    };
    assert_eq!(w.look_back(Uuid::new_v4(), &[web]).await, none_new);
    assert_eq!(w.stored().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn of_azure_and_google_cloud_the_account_of_the_resource_is_read_and_no_other() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let w = World::new(pool, clickhouse).await?;
    let azure = w
        .connection(
            "azure",
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "22222222-3333-4444-5555-666666666666",
                "subscriptionIds": format!("{OTHER_SUBSCRIPTION}, {SUBSCRIPTION}"),
            }),
            json!({ "clientSecret": "reader-secret" }),
            json!({ "accounts": [OTHER_SUBSCRIPTION, SUBSCRIPTION] }),
        )
        .await?;
    let machine = format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/web/providers/Microsoft.Compute/virtualMachines/web-1");
    // Azure writes the ids of its subscriptions in either case.
    let named = SUBSCRIPTION.to_uppercase();
    let in_azure = w
        .machine(azure, "azure", (&named, "westeurope"), &machine)
        .await?;
    let google = w
        .connection(
            "gcp",
            json!({ "projectIds": "shop-test, shop-prod" }),
            json!({ "serviceAccountJson": service_account()? }),
            json!({}),
        )
        .await?;
    let machine = "projects/shop-prod/zones/us-central1-a/instances/web-1";
    let in_google = w
        .machine(google, "gcp", ("shop-prod", "us-central1"), machine)
        .await?;

    let two = LookBackOutcome {
        connections: 2,
        recorded: 2,
        may_miss_changes: false,
    };
    assert_eq!(
        w.look_back(Uuid::new_v4(), &[in_azure, in_google]).await,
        two
    );
    let asked = w.asked();
    let [(subscription, activity), (project, audit)] = asked.as_slice() else {
        return Err(format!("not two logs: {asked:?}").into());
    };
    assert_eq!(
        (subscription.as_str(), project.as_str()),
        (SUBSCRIPTION, "shop-prod")
    );
    let (since, until) = (iso(w.since), iso(w.until));
    for (said, wanted) in [
        (
            activity,
            format!("eventTimestamp ge '{since}' and eventTimestamp le '{until}'"),
        ),
        (
            &audit["filter"],
            format!("timestamp>=\"{since}\" AND timestamp<\"{until}\""),
        ),
    ] {
        let said = said.as_str().unwrap_or_default();
        assert!(said.contains(&wanted), "{wanted}\nis not in\n{said}");
    }
    let stored = w.stored().await?;
    let of: Vec<&Value> = stored
        .iter()
        .map(|change| &change["attributes"]["oneuptime.resource.id"])
        .collect();
    assert_eq!(of.len(), 2, "{stored:?}");
    for machine in [in_azure, in_google] {
        assert!(of.contains(&&json!(machine.to_string())), "{stored:?}");
    }
    Ok(())
}

/// Five connections, twenty resources and sixty requests a connection, once in ten minutes.
#[tokio::test]
async fn a_look_back_reads_no_more_than_it_may() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let w = World::new(pool, clickhouse).await?;
    let mut machines = Vec::new();
    for number in 1..=6 {
        let connection = w.aws(&format!("AKIAREADER{number}")).await?;
        machines.push(w.instance(connection, "us-east-1").await?);
    }
    let record = Uuid::new_v4();
    assert_eq!(w.look_back(record, &machines).await.connections, 5);
    let read: Vec<String> = (1..=5)
        .map(|number| format!("AKIAREADER{number} us-east-1"))
        .collect();
    assert_eq!(w.logs_read(), read);
    // Another run of the same record, such as the decision of its fix, reads nothing more. It is
    // told of the connection that was not read.
    let sixth_not_read = LookBackOutcome {
        may_miss_changes: true,
        ..NOTHING
    };
    assert_eq!(w.look_back(record, &machines).await, sixth_not_read);
    assert_eq!(w.logs_read(), [""; 0]);

    // The resource after the first twenty is another connection's.
    let connection = w.aws("AKIATWENTY").await?;
    let mut many = Vec::new();
    for _ in 0..20 {
        many.push(w.instance(connection, "us-east-1").await?);
    }
    many.push(machines[0]);
    assert_eq!(w.look_back(Uuid::new_v4(), &many).await.connections, 1);
    assert_eq!(w.logs_read(), ["AKIATWENTY us-east-1"]);

    // Thirteen Regions and the home Region, each with more than one read takes.
    let connection = w.aws(BUSY).await?;
    let mut busy = Vec::new();
    for number in 1..=13 {
        let region = format!("eu-west-{number}");
        busy.push(w.instance(connection, &region).await?);
    }
    assert_eq!(w.look_back(Uuid::new_v4(), &busy).await.connections, 1);
    assert_eq!(w.logs_read().len(), LOOK_BACK_MAX_REQUESTS as usize);
    Ok(())
}

#[tokio::test]
async fn a_connection_that_is_off_refused_or_silent_holds_up_neither_the_others_nor_the_run(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let mut w = World::new(pool, clickhouse).await?;
    w.deps.max_duration = std::time::Duration::from_secs(4);
    let off = w.aws("AKIAOFF").await?;
    sqlx::query(r#"UPDATE "CloudConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#)
        .bind(off)
        .execute(&w.pool)
        .await?;
    let mut machines = vec![w.instance(off, "eu-west-1").await?];
    for key in [REFUSED, WRONG, SILENT, "AKIAREADER"] {
        let connection = w.aws(key).await?;
        machines.push(w.instance(connection, "eu-west-1").await?);
    }
    // The role that may not read the log is read, and has nothing to tell.
    let told = LookBackOutcome {
        connections: 2,
        recorded: 1,
        may_miss_changes: true,
    };
    assert_eq!(w.look_back(Uuid::new_v4(), &machines).await, told);
    let read = w.logs_read();
    assert!(!read.iter().any(|log| log.contains("AKIAOFF")), "{read:?}");
    assert_eq!(w.stored().await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn nothing_is_read_where_no_telemetry_is_taken_nor_of_a_time_long_past() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let mut w = World::new(pool, clickhouse).await?;
    let connection = w.aws("AKIAREADER").await?;
    let web = w.instance(connection, "eu-west-1").await?;
    let by_hand = sqlx::query_scalar::<_, Uuid>(
        r#"INSERT INTO "CloudResource" (version, "projectId", name, slug, "resourceIdentifier", "cloudAccountId")
           VALUES (1, $1, 'web-2', 'web-2', 'web-2', $2) RETURNING "_id""#,
    )
    .bind(w.project_id)
    .bind(ACCOUNT)
    .fetch_one(&w.pool)
    .await?;

    // Nothing is linked, a resource that no connection reads, and one of another project.
    assert_eq!(w.look_back(Uuid::new_v4(), &[]).await, NOTHING);
    assert_eq!(w.look_back(Uuid::new_v4(), &[by_hand]).await, NOTHING);
    let own = std::mem::replace(&mut w.project_id, Uuid::new_v4());
    assert_eq!(w.look_back(Uuid::new_v4(), &[web]).await, NOTHING);
    w.project_id = own;

    // The regular reads have long come to it.
    let record = Uuid::new_v4();
    let (since, until) = (w.since, w.until);
    (w.since, w.until) = (since - Duration::days(4), until - Duration::days(4));
    assert_eq!(w.look_back(record, &[web]).await, NOTHING);
    (w.since, w.until) = (since, until);

    // The server takes no telemetry.
    w.deps.env = EnvSource::from_pairs([("DISABLE_TELEMETRY_INGESTION", "true")]);
    assert_eq!(w.look_back(record, &[web]).await, NOTHING);
    w.deps.env = EnvSource::new();

    // The project's reseller sells none.
    let reseller: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Reseller" (version, "resellerId", name, description, username, password, "enableTelemetryFeatures")
           VALUES (1, 'reseller', 'Reseller', '', '', '', FALSE) RETURNING "_id""#,
    )
    .fetch_one(&w.pool)
    .await?;
    let sold_by = r#"UPDATE "Project" SET "resellerId" = $2 WHERE "_id" = $1"#;
    sqlx::query(sold_by)
        .bind(w.project_id)
        .bind(reseller)
        .execute(&w.pool)
        .await?;
    assert_eq!(w.look_back(record, &[web]).await, NOTHING);
    assert_eq!(w.logs_read(), [""; 0]);

    // None of these counts as a look back: once it may, it is read.
    sqlx::query(r#"UPDATE "Reseller" SET "enableTelemetryFeatures" = TRUE"#)
        .execute(&w.pool)
        .await?;
    assert_eq!(w.look_back(record, &[web]).await.recorded, 1);
    Ok(())
}

/// A change that is not stored yet is not passed over: the run is told that one may be missing,
/// and the next run of the record brings it in (#19254).
#[tokio::test]
async fn a_change_that_is_not_stored_yet_is_told_of_and_read_again() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let mut w = World::new(pool, clickhouse).await?;
    let connection = w.aws("AKIAREADER").await?;
    let web = w.instance(connection, "eu-west-1").await?;
    let one = LookBackOutcome {
        connections: 1,
        recorded: 1,
        may_miss_changes: false,
    };
    let left = LookBackOutcome {
        recorded: 0,
        may_miss_changes: true,
        ..one
    };

    // ClickHouse is away for a moment.
    let away = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:9"))?;
    let clickhouse = std::mem::replace(&mut w.deps.clickhouse, away);
    let record = Uuid::new_v4();
    assert_eq!(w.look_back(record, &[web]).await, left);
    w.deps.clickhouse = clickhouse;
    assert_eq!(w.look_back(record, &[web]).await, one);
    assert_eq!(w.stored().await?.len(), 1);
    // It is stored now, and the record's clouds were read whole.
    assert_eq!(w.look_back(record, &[web]).await, NOTHING);

    // Another read is writing the change, and stops before it has.
    let of_the_change = format!(
        "cloud-change-recorded-{}:aws:{ACCOUNT}:e-stop",
        w.project_id
    );
    let record = Uuid::new_v4();
    w.deps.cache.delete(&of_the_change).await?;
    w.claim(&of_the_change, "writing").await?;
    assert_eq!(w.look_back(record, &[web]).await, left);
    w.deps.cache.delete(&of_the_change).await?;
    assert_eq!(w.look_back(record, &[web]).await, one);

    // A run that asks while another one of its record still reads knows no more either.
    let record = Uuid::new_v4();
    let of_the_record = format!("cloud-change-look-back-{record}");
    w.claim(&of_the_record, "reading").await?;
    let not_read = LookBackOutcome {
        may_miss_changes: true,
        ..NOTHING
    };
    assert_eq!(w.look_back(record, &[web]).await, not_read);
    Ok(())
}
