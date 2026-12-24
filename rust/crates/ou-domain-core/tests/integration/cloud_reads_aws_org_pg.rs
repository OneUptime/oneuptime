//! Live PostgreSQL tests of a cloud connection's read of an AWS Organization
//! (`CloudConnection:Read`, #14927), against a fake AWS, as Node's `AwsCloudConnector.read`
//! reads one (`readOrganization`):
//! - the organization's active accounts are listed from its management account, and each is
//!   read through the role of the same name in it, with its own read state;
//! - an account whose role is not there yet is a warning, and the others are read;
//! - each account's warnings say which account they are about;
//! - the accounts are listed again only once a day, and the account read least recently goes
//!   first;
//! - an organization with more accounts than a connection reads is told so;
//! - its inventory lists each account through its own role too, least recently listed first,
//!   and says nothing of an account whose role is not there yet;
//! - so does the read of what changed in the accounts (`readChanges`): each account through
//!   its own role, the least recently read first, and one whose role is not there yet has its
//!   turn taken.

use async_trait::async_trait;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::aws_read::{settings_for_account, NAME_TAGS_REFUSED_WARNING};
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::cloud::ConnectionSettings;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_telemetry::discovery::cloud_account_reads::account_reads_of;
use ou_testkit::or_skip;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-reads-org-test-secret";
const REGION: &str = "eu-west-1";
const MANAGEMENT: &str = "111111111111";
const MEMBER: &str = "222222222222";
const NOT_YET: &str = "333333333333";
const SUSPENDED: &str = "444444444444";
const INSTANCE: &str = "i-0222222222222222a";

struct FakeAws {
    /// The external id the roles trust.
    external_id: String,
    /// Every role signed in to with the project's external id, in order, the refused ones
    /// too. The sign-in's own check of a role first - with an external id no project has - is
    /// left out, and a session is kept for its role (`assume_role`).
    attempted: Mutex<Vec<String>>,
    /// The roles assumed.
    assumed: Mutex<Vec<String>>,
    /// The times the organization's accounts were listed.
    listings: Mutex<usize>,
}

fn role_of(account: &str) -> String {
    format!("arn:aws:iam::{account}:role/OneUptimeReader")
}

fn xml(status: StatusCode, body: String) -> Response {
    (status, [("content-type", "text/xml")], body).into_response()
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

/// The account a request was signed for: the session key names it (`ASIA<account>`).
fn signed_account(headers: &HeaderMap) -> String {
    headers
        .get("authorization")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split("Credential=").nth(1))
        .and_then(|value| value.split('/').next())
        .and_then(|key| key.strip_prefix("ASIA"))
        .unwrap_or_default()
        .to_string()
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
    let fields: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let request: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    if path.starts_with("/aws/sts/") {
        match fields.get("Action").map(String::as_str) {
            Some("AssumeRole") => {
                let role = fields.get("RoleArn").cloned().unwrap_or_default();
                let trusted = fields.get("ExternalId") == Some(&fake.external_id);
                if trusted {
                    fake.attempted.lock().push(role.clone());
                }
                let account = role.split(':').nth(4).unwrap_or_default().to_string();
                if !trusted || account == NOT_YET {
                    return xml(
                        StatusCode::FORBIDDEN,
                        "<ErrorResponse><Error><Type>Sender</Type><Code>AccessDenied</Code><Message>User is not authorized to perform: sts:AssumeRole</Message></Error></ErrorResponse>".to_string(),
                    );
                }
                fake.assumed.lock().push(role);
                return xml(
                    StatusCode::OK,
                    format!("<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIA{account}</AccessKeyId><SecretAccessKey>session-secret</SecretAccessKey><SessionToken>session-token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>"),
                );
            }
            Some("GetCallerIdentity") => {
                let account = signed_account(&headers);
                return xml(
                    StatusCode::OK,
                    format!("<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>arn:aws:sts::{account}:assumed-role/OneUptimeReader/s</Arn><UserId>AROA:s</UserId><Account>{account}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"),
                );
            }
            _ => {}
        }
    }
    if target == "AWSOrganizationsV20161128.ListAccounts" {
        *fake.listings.lock() += 1;
        return json_response(
            StatusCode::OK,
            json!({ "Accounts": [
                { "Id": MANAGEMENT, "Name": "Management", "State": "ACTIVE" },
                { "Id": MEMBER, "Name": "Production", "State": "ACTIVE" },
                { "Id": NOT_YET, "Name": "Sandbox", "State": "ACTIVE" },
                { "Id": SUSPENDED, "Name": "Old", "State": "SUSPENDED" }
            ]}),
        );
    }
    if path == format!("/aws/monitoring/{REGION}/") {
        if target == "GraniteServiceVersion20100801.ListMetrics" {
            if signed_account(&headers) == MEMBER
                && request["Namespace"] == "AWS/EC2"
                && request["MetricName"] == "CPUUtilization"
            {
                return json_response(
                    StatusCode::OK,
                    json!({ "Metrics": [{ "Namespace": "AWS/EC2", "MetricName": "CPUUtilization",
                        "Dimensions": [{ "Name": "InstanceId", "Value": INSTANCE }] }] }),
                );
            }
            return json_response(StatusCode::OK, json!({ "Metrics": [] }));
        }
        if target == "GraniteServiceVersion20100801.GetMetricData" {
            let start = request["StartTime"].as_i64().unwrap_or_default();
            let results: Vec<Value> = request["MetricDataQueries"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|query| json!({ "Id": query["Id"], "Timestamps": [start], "Values": [33.0], "StatusCode": "Complete" }))
                .collect();
            return json_response(StatusCode::OK, json!({ "MetricDataResults": results }));
        }
    }
    if target == "ResourceGroupsTaggingAPI_20170126.GetResources" {
        // The member's role may not read names: its warning names the member.
        if signed_account(&headers) == MEMBER {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "AccessDeniedException", "message": "not authorized to perform: tag:GetResources" }),
            );
        }
        return json_response(StatusCode::OK, json!({ "ResourceTagMappingList": [] }));
    }
    json_response(StatusCode::NOT_FOUND, json!({ "message": "not found" }))
}

#[derive(Debug, Default)]
struct RecordingIngest {
    imported: Mutex<Vec<Value>>,
}

#[async_trait]
impl TelemetryImporter for RecordingIngest {
    async fn import_metrics(&self, _: Uuid, _: &str, payload: &Value) -> Result<usize, String> {
        self.imported.lock().push(payload.clone());
        Ok(1)
    }

    async fn import_logs(&self, _: Uuid, _: &str, _: &Value) -> Result<usize, String> {
        Ok(0)
    }

    async fn admit(&self, _: Uuid) -> Result<bool, String> {
        Ok(true)
    }
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|at| at.with_timezone(&Utc))
        .unwrap_or_default()
}

/// A project, the fake AWS and the read's dependencies.
struct Harness {
    project_id: Uuid,
    fake: Arc<FakeAws>,
    ingest: Arc<RecordingIngest>,
    reading: CloudReading,
}

async fn harness(pool: &PgPool) -> Result<Harness, AnyError> {
    let project_id = Uuid::new_v4();
    let fake = Arc::new(FakeAws {
        external_id: external_id_for_project(&project_id.to_string()),
        attempted: Mutex::new(Vec::new()),
        assumed: Mutex::new(Vec::new()),
        listings: Mutex::new(0),
    });
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Org', $2)"#,
    )
    .bind(project_id)
    .bind(format!("org-{}", project_id.simple()))
    .execute(pool)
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
    Ok(Harness {
        project_id,
        fake,
        ingest,
        reading,
    })
}

/// An organization's connection, with the read state it starts from: its costs read an hour
/// ago and its inventory listed now, so only the resources and metrics are read.
async fn add_organization(
    pool: &PgPool,
    project_id: Uuid,
    now: DateTime<Utc>,
    state: Value,
) -> Result<Uuid, AnyError> {
    let mut pull_state = json!({ "costsReadAt": iso(now - Duration::hours(1)), "savingsReadAt": iso(now - Duration::hours(1)), "costsVersion": 4,
                                 "inventoryListedAt": iso(now) });
    if let (Some(pull_state), Some(state)) = (pull_state.as_object_mut(), state.as_object()) {
        pull_state.extend(state.clone());
    }
    let connection_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Organization', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({
        "authMethod": "aws-role",
        "roleArn": role_of(MANAGEMENT),
        "readScope": "organization",
        "regions": REGION,
    }))
    .bind(ou_crypto::encrypt(&json!({}).to_string(), SECRET))
    .bind(pull_state)
    .execute(pool)
    .await?;
    Ok(connection_id)
}

/// What the read left on the connection: its error, its summary and its read state.
async fn read_back(
    pool: &PgPool,
    connection_id: Uuid,
) -> Result<(Option<String>, Value, Value), AnyError> {
    let row = sqlx::query(
        r#"SELECT "lastError", "lastPullResult", "pullState" FROM "CloudConnection" WHERE "_id" = $1"#,
    )
    .bind(connection_id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("lastError")?,
        row.try_get::<Option<Value>, _>("lastPullResult")?
            .unwrap_or(Value::Null),
        row.try_get::<Option<Value>, _>("pullState")?
            .unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn an_organizations_accounts_are_each_read_through_their_own_role() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let harness = harness(&pool).await?;
    let connection_id = add_organization(&pool, harness.project_id, now, json!({})).await?;

    let ran = read_single_cloud_connection(
        &pool,
        connection_id,
        SECRET,
        None,
        Some(&harness.reading),
        now,
    )
    .await?;
    assert!(ran);
    let (last_error, summary, state) = read_back(&pool, connection_id).await?;
    assert_eq!(last_error, None, "{summary}");

    // Listed once from the management account - whose own read takes the session the
    // listing signed in with - then each active account through its own role, as listed
    // (none was read before); the suspended one is not listed. The read of what changed
    // takes the sessions kept and asks the role that is not there yet again, as Node's
    // `getCredentials` did: only a session is kept, never a refusal.
    assert_eq!(*harness.fake.listings.lock(), 1);
    assert_eq!(
        *harness.fake.attempted.lock(),
        vec![
            role_of(MANAGEMENT),
            role_of(MEMBER),
            role_of(NOT_YET),
            role_of(NOT_YET)
        ]
    );
    assert!(!harness
        .fake
        .assumed
        .lock()
        .iter()
        .any(|role| role.contains(SUSPENDED)));
    assert_eq!(
        state["accounts"],
        json!([MANAGEMENT, MEMBER, NOT_YET]),
        "{state}"
    );
    assert_eq!(state["organizationAccountCount"], json!(3), "{state}");
    // Each account has a read state of its own, read now; a read one knows its account.
    for account in [MANAGEMENT, MEMBER, NOT_YET] {
        assert_eq!(
            state["accountStates"][account]["metricsReadAt"],
            json!(iso(now)),
            "{state}"
        );
    }
    assert_eq!(
        state["accountStates"][MEMBER]["accounts"],
        json!([MEMBER]),
        "{state}"
    );
    assert!(
        state["accountStates"][MEMBER]["activePairs"]
            .as_array()
            .is_some_and(|pairs| !pairs.is_empty()),
        "{state}"
    );
    // The account whose role is not there yet is a warning, and the others are read; a
    // member's own warning says which account it is about.
    let warnings: Vec<String> = summary["warnings"]
        .as_array()
        .map(|warnings| {
            warnings
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    assert!(
        warnings.contains(&"Could not sign in to Sandbox (333333333333): its role is not there yet, or does not trust this OneUptime. The setup command's StackSet adds it to every account.".to_string()),
        "{warnings:?}"
    );
    assert!(
        warnings.contains(&format!("Production: {NAME_TAGS_REFUSED_WARNING}")),
        "{warnings:?}"
    );
    assert!(
        !warnings
            .iter()
            .any(|warning| warning.contains("Only the account")),
        "{warnings:?}"
    );
    assert_eq!(summary["status"], json!("success"), "{summary}");
    assert_eq!(
        summary["accounts"],
        json!([MANAGEMENT, MEMBER]),
        "{summary}"
    );
    // The member's instance, kept under the member's account, and its metrics.
    let instance: Option<String> = sqlx::query_scalar(
        r#"SELECT "cloudAccountId" FROM "CloudResource"
           WHERE "projectId" = $1 AND "cloudConnectionId" = $2 AND "providerResourceId" LIKE '%' || $3"#,
    )
    .bind(harness.project_id)
    .bind(connection_id)
    .bind(INSTANCE)
    .fetch_optional(&pool)
    .await?;
    assert_eq!(instance.as_deref(), Some(MEMBER));
    assert!(!harness.ingest.imported.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_known_organization_is_read_least_recently_read_first_and_told_its_limit() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let harness = harness(&pool).await?;
    // Listed an hour ago: 60 accounts, of which the first are kept. The management account
    // was read a minute ago, the member ten, the sandbox never.
    let connection_id = add_organization(
        &pool,
        harness.project_id,
        now,
        json!({
            "organizationAccounts": [
                { "id": MANAGEMENT, "name": "Management" },
                { "id": MEMBER, "name": "Production" },
                { "id": NOT_YET, "name": "" }
            ],
            "organizationAccountCount": 60,
            "organizationListedAt": iso(now - Duration::hours(1)),
            "accountStates": {
                MANAGEMENT: { "accounts": [MANAGEMENT], "metricsReadAt": iso(now - Duration::minutes(1)) },
                MEMBER: { "accounts": [MEMBER], "metricsReadAt": iso(now - Duration::minutes(10)) }
            }
        }),
    )
    .await?;

    let ran = read_single_cloud_connection(
        &pool,
        connection_id,
        SECRET,
        None,
        Some(&harness.reading),
        now,
    )
    .await?;
    assert!(ran);
    let (last_error, summary, state) = read_back(&pool, connection_id).await?;
    assert_eq!(last_error, None, "{summary}");

    // Not listed again within the day, and no sign-in to list them: the account never read
    // first, then the one read longest ago; then the read of what changed asks the role that
    // is not there yet again.
    assert_eq!(*harness.fake.listings.lock(), 0);
    assert_eq!(
        *harness.fake.attempted.lock(),
        vec![
            role_of(NOT_YET),
            role_of(MEMBER),
            role_of(MANAGEMENT),
            role_of(NOT_YET)
        ]
    );
    assert_eq!(
        state["organizationListedAt"],
        json!(iso(now - Duration::hours(1))),
        "{state}"
    );
    let warnings = summary["warnings"].to_string();
    assert!(
        warnings.contains("The organization has 60 accounts: this connection reads the first 50. Connect the others with a connection of their own."),
        "{warnings}"
    );
    // An account with no name is called by its id.
    assert!(
        warnings.contains("Could not sign in to 333333333333 (333333333333)"),
        "{warnings}"
    );
    for account in [MANAGEMENT, MEMBER, NOT_YET] {
        assert_eq!(
            state["accountStates"][account]["metricsReadAt"],
            json!(iso(now)),
            "{state}"
        );
        // Each account's changes were read (or tried) too: the others go first next time.
        assert_eq!(
            state["accountStates"][account]["changesReadAt"],
            json!(iso(now)),
            "{state}"
        );
    }
    Ok(())
}

#[test]
fn a_member_is_read_through_the_role_of_the_same_name_in_it() {
    let mut config = Map::new();
    config.insert(
        "roleArn".to_string(),
        Value::from("arn:aws-us-gov:iam::111111111111:role/path/OneUptimeReader"),
    );
    config.insert("readScope".to_string(), Value::from("organization"));
    let settings = ConnectionSettings {
        project_id: Uuid::new_v4(),
        connection_id: Uuid::new_v4(),
        provider: "aws".to_string(),
        config,
        secrets: Map::new(),
    };
    let member = settings_for_account(&settings, "222222222222");
    assert_eq!(
        member.config_text("roleArn"),
        "arn:aws-us-gov:iam::222222222222:role/path/OneUptimeReader"
    );
    // Everything else is the connection's.
    assert_eq!(member.config_text("readScope"), "organization");
    assert_eq!(
        settings_for_account(&settings, "111111111111").config_text("roleArn"),
        "arn:aws-us-gov:iam::111111111111:role/path/OneUptimeReader"
    );
}

#[tokio::test]
async fn an_organizations_accounts_are_each_inventoried_through_their_own_role() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let now = time("2026-12-18T10:07:30Z");
    let harness = harness(&pool).await?;
    // Its inventory is due.
    let connection_id = add_organization(
        &pool,
        harness.project_id,
        now,
        json!({ "inventoryListedAt": null }),
    )
    .await?;
    let ran = read_single_cloud_connection(
        &pool,
        connection_id,
        SECRET,
        None,
        Some(&harness.reading),
        now,
    )
    .await?;
    assert!(ran);
    let (last_error, summary, state) = read_back(&pool, connection_id).await?;
    assert_eq!(last_error, None, "{summary}");
    assert_eq!(state["inventoryListedAt"], json!(iso(now)), "{state}");
    // Each account was listed (or tried) through its own role, and goes after the others
    // next time.
    for account in [MANAGEMENT, MEMBER, NOT_YET] {
        assert_eq!(
            state["accountStates"][account]["inventoryReadAt"],
            json!(iso(now)),
            "{state}"
        );
    }
    // The clean-up (#18849) can tell something of those alone that were read.
    let told = account_reads_of(state.as_object().ok_or("no read state")?);
    let read: Vec<&str> = told.keys().map(String::as_str).collect();
    assert_eq!(read, [MANAGEMENT, MEMBER], "{told:?}");
    assert!(told.values().all(|told| told.read_at == Some(now)));
    // The inventory asked the role that is not there yet again, as Node's did, and says
    // nothing of it: the read already did. So did the read of what changed.
    assert_eq!(
        harness
            .fake
            .attempted
            .lock()
            .iter()
            .filter(|role| **role == role_of(NOT_YET))
            .count(),
        3
    );
    let warnings = summary["warnings"].to_string();
    assert!(
        !warnings.contains("Could not list the resources of Sandbox"),
        "{warnings}"
    );
    Ok(())
}
