//! Live PostgreSQL + ClickHouse + Valkey integration tests for `#15657`:
//!
//! 1. AWS role sign-in (`cloud_savings::aws::sign_in`) remembers temporary key IDs — never
//!    secrets or session tokens — in the shared Valkey cache (`oneuptime_aws_sessions`), and
//!    CloudTrail changes signed with that key in that session during its life are written to
//!    ClickHouse `ChangeEventV1` with `oneuptime.change.made_by = "oneuptime-cloud-connection"`,
//!    while forged keys, out-of-window calls, `sourceIdentity`, `invokedBy`, and IAM users are
//!    left unmarked.
//! 2. Cloud AI agent changes across AWS, Azure, and Google Cloud are matched against Postgres
//!    `ResourceAiAgent`, `RunnerJob`, and `AutoRemediationSuggestion` rows
//!    (`ai_change_attribution`) and written to ClickHouse `ChangeEventV1` with
//!    `oneuptime.change.made_by = "oneuptime-ai"`, `oneuptime.runner_job.id`, `oneuptime.ai.step`
//!    (`"fix"` or `"rollback"`), `oneuptime.auto_remediation_suggestion.id`, `oneuptime.ai_run.id`,
//!    and `oneuptime.incident.id` or `oneuptime.alert.id` unless that record is private, while dry
//!    runs, read jobs, and human changes on the same resource stay unmarked.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_cache::{AtomicCacheBackend, CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_ch::{testing::fresh_clickhouse_tables, ClickHouseClient};
use ou_db_pg::{testing::fresh_pool, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_reads::ai_change_attribution::AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME;
use ou_domain_core::cloud_reads::changes::{
    attribute, MADE_BY_CLOUD_CONNECTION, MADE_BY_ONEUPTIME_AI,
};
use ou_domain_core::cloud_reads::oneuptime_aws_sessions::session_cache_key;
use ou_domain_core::cloud_savings::aws::{external_id_for_project, role_session_name, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::infra_jobs::connection_reads::{read_single_cloud_connection, CloudReading};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use ou_testkit::or_skip;
use ou_workers::{ExecutorDeps, TelemetryImporter};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-change-attribution-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const AWS_REGION: &str = "us-east-1";
const AWS_ROLE_NAME: &str = "OneUptimeReadOnly";
const AWS_ROLE_ARN: &str = "arn:aws:iam::123456789012:role/OneUptimeReadOnly";
const AWS_TEMP_KEY: &str = "ASIA2ONEUPTIMESESS01";
const AWS_TEMP_SECRET: &str = "super-secret-never-cached";
const AWS_TEMP_TOKEN: &str = "super-session-token-never-cached";

const AZURE_SUB: &str = "d0cfe6b2-9ac0-4464-9919-dccaee2e48c0";
const AZURE_WRITE_OID: &str = "6d5c4b3a-2f1e-4d0c-9b8a-7f6e5d4c3b2a";
const GCP_PROJECT: &str = "acme-prod";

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

fn app_json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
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

fn build_service(pool: &PgPool) -> Result<Arc<PgService>, AnyError> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    Ok(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    )))
}

async fn seed_project(pool: &PgPool, project_id: Uuid) -> Result<(), AnyError> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Attr', $2)"#,
    )
    .bind(project_id)
    .bind(format!("attr-{}", project_id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn seed_incident_and_alert(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<(Uuid, Uuid), AnyError> {
    let inc_state = Uuid::new_v4();
    let inc_sev = Uuid::new_v4();
    let alert_state = Uuid::new_v4();
    let alert_sev = Uuid::new_v4();
    let incident_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();

    for (table, row_id) in [
        ("IncidentState", inc_state),
        ("IncidentSeverity", inc_sev),
        ("AlertSeverity", alert_sev),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ($1, 1, $2, 'One', $3, '#000000', 1)"#
        )))
        .bind(row_id)
        .bind(project_id)
        .bind(format!("{table}-{}", row_id.simple()))
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order")
           VALUES ($1, 1, $2, 'One', '#000000', 1)"#,
    )
    .bind(alert_state)
    .bind(project_id)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $2, 'Checkout slow', $3, $4, $5)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .bind(format!("inc-{}", incident_id.simple()))
    .bind(inc_state)
    .bind(inc_sev)
    .execute(pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title",
               "currentAlertStateId", "alertSeverityId")
           VALUES ($1, 1, $2, 'Queue deep', $3, $4)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(alert_state)
    .bind(alert_sev)
    .execute(pool)
    .await?;

    Ok((incident_id, alert_id))
}

async fn load_change_events_by_id(
    clickhouse: &ClickHouseClient,
    project_id: Uuid,
) -> Result<HashMap<String, Value>, AnyError> {
    let rows: Vec<Value> = clickhouse
        .query_json_rows(&format!(
            "SELECT eventType, title, description, attributes FROM ChangeEventV1 \
             WHERE projectId = '{project_id}'"
        ))
        .await?;
    let mut map = HashMap::new();
    for row in rows {
        if let Some(event_id) = row["attributes"][attribute::CLOUD_EVENT_ID].as_str() {
            map.insert(event_id.to_string(), row);
        }
    }
    Ok(map)
}

fn form_param(body: &str, key: &str) -> String {
    body.split('&')
        .find_map(|pair| {
            let (k, v) = pair.split_once('=')?;
            (k == key).then(|| {
                percent_encoding::percent_decode_str(v)
                    .decode_utf8_lossy()
                    .to_string()
            })
        })
        .unwrap_or_default()
}

fn aws_trail_event(
    id: &str,
    source: &str,
    name: &str,
    at: DateTime<Utc>,
    username: &str,
    resources: Value,
    record: Value,
) -> Value {
    json!({
        "EventId": id,
        "EventName": name,
        "EventSource": source,
        "EventTime": at.timestamp() as f64,
        "Username": username,
        "Resources": resources,
        "CloudTrailEvent": record.to_string(),
    })
}

fn service_account_json() -> Result<String, AnyError> {
    let key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let der: Pkcs8V1Der<'static> = key.as_der()?;
    let body = base64::engine::general_purpose::STANDARD.encode(der.as_ref());
    let pem = format!(
        "-----BEGIN PRIVATE KEY-----\n{}\n-----END PRIVATE KEY-----\n",
        body.as_bytes()
            .chunks(64)
            .map(|c| String::from_utf8_lossy(c).to_string())
            .collect::<Vec<_>>()
            .join("\n")
    );
    Ok(json!({
        "type": "service_account",
        "project_id": GCP_PROJECT,
        "client_email": format!("reader@{GCP_PROJECT}.iam.gserviceaccount.com"),
        "private_key": pem,
        "token_uri": "https://oauth2.googleapis.com/token",
    })
    .to_string())
}

#[tokio::test]
async fn aws_role_sign_in_remembers_key_in_valkey_and_marks_own_session_changes_on_change_event_v1(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);
    let Some(valkey_url) = ou_testkit::service_url("OU_TEST_VALKEY_URL")? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);

    let project_id = Uuid::new_v4();
    let connection_id = Uuid::new_v4();
    let expected_external_id = external_id_for_project(&project_id.to_string());
    let expected_session = role_session_name(&connection_id.to_string());
    let now = Utc::now();
    let session_expiration = now + Duration::hours(1);

    let own_arn =
        format!("arn:aws:sts::{AWS_ACCOUNT}:assumed-role/{AWS_ROLE_NAME}/{expected_session}");
    let trail_events = vec![
        // 1. OneUptime's own session: exact key, session name, role, inside session life.
        aws_trail_event(
            "e-own",
            "rds.amazonaws.com",
            "ModifyDBSnapshotAttribute",
            now + Duration::seconds(10),
            &expected_session,
            json!([{ "ResourceType": "AWS::RDS::DBSnapshot", "ResourceName": "snap-prod-1" }]),
            json!({
                "eventID": "e-own",
                "awsRegion": AWS_REGION,
                "requestParameters": {
                    "dBSnapshotIdentifier": "snap-prod-1",
                    "attributeName": "restore",
                    "valuesToRemove": ["all"]
                },
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": own_arn,
                    "accountId": AWS_ACCOUNT,
                    "principalId": format!("AROA2ONEUPTIME:{expected_session}"),
                    "accessKeyId": AWS_TEMP_KEY,
                    "sessionContext": {
                        "sessionIssuer": { "type": "Role", "arn": AWS_ROLE_ARN }
                    }
                }
            }),
        ),
        // 2. Forged session name signed with a key OneUptime never held.
        aws_trail_event(
            "e-forged-key",
            "rds.amazonaws.com",
            "ModifyDBSnapshotAttribute",
            now + Duration::seconds(11),
            &expected_session,
            json!([]),
            json!({
                "eventID": "e-forged-key",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": own_arn,
                    "accountId": AWS_ACCOUNT,
                    "principalId": format!("AROA2ONEUPTIME:{expected_session}"),
                    "accessKeyId": "ASIA2FORGEDKEY000001",
                    "sessionContext": {
                        "sessionIssuer": { "type": "Role", "arn": AWS_ROLE_ARN }
                    }
                }
            }),
        ),
        // 3. Same key, but carries sourceIdentity (which OneUptime never sets).
        aws_trail_event(
            "e-source-id",
            "rds.amazonaws.com",
            "ModifyDBSnapshotAttribute",
            now + Duration::seconds(12),
            &expected_session,
            json!([]),
            json!({
                "eventID": "e-source-id",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": own_arn,
                    "accountId": AWS_ACCOUNT,
                    "principalId": format!("AROA2ONEUPTIME:{expected_session}"),
                    "accessKeyId": AWS_TEMP_KEY,
                    "sessionContext": {
                        "sessionIssuer": { "type": "Role", "arn": AWS_ROLE_ARN },
                        "sourceIdentity": "alice@example.com"
                    }
                }
            }),
        ),
        // 4. Same key, but invokedBy an AWS service.
        aws_trail_event(
            "e-invoked-by",
            "rds.amazonaws.com",
            "ModifyDBSnapshotAttribute",
            now + Duration::seconds(13),
            &expected_session,
            json!([]),
            json!({
                "eventID": "e-invoked-by",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": own_arn,
                    "accountId": AWS_ACCOUNT,
                    "principalId": format!("AROA2ONEUPTIME:{expected_session}"),
                    "accessKeyId": AWS_TEMP_KEY,
                    "invokedBy": "cloudformation.amazonaws.com",
                    "sessionContext": {
                        "sessionIssuer": { "type": "Role", "arn": AWS_ROLE_ARN }
                    }
                }
            }),
        ),
        // 5. Same key, valid session, but timed 30 minutes BEFORE the session was issued.
        aws_trail_event(
            "e-outside-life",
            "rds.amazonaws.com",
            "ModifyDBSnapshotAttribute",
            now - Duration::minutes(30),
            &expected_session,
            json!([]),
            json!({
                "eventID": "e-outside-life",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": own_arn,
                    "accountId": AWS_ACCOUNT,
                    "principalId": format!("AROA2ONEUPTIME:{expected_session}"),
                    "accessKeyId": AWS_TEMP_KEY,
                    "sessionContext": {
                        "sessionIssuer": { "type": "Role", "arn": AWS_ROLE_ARN }
                    }
                }
            }),
        ),
        // 6. Regular IAM user.
        aws_trail_event(
            "e-human",
            "ec2.amazonaws.com",
            "RunInstances",
            now + Duration::seconds(14),
            "alice",
            json!([]),
            json!({
                "eventID": "e-human",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "IAMUser",
                    "arn": format!("arn:aws:iam::{AWS_ACCOUNT}:user/alice"),
                    "accessKeyId": "AKIAALICE"
                }
            }),
        ),
    ];

    struct FakeStsAndTrail {
        expected_external_id: String,
        expiration_iso: String,
        trail_events: Vec<Value>,
    }

    async fn handle_aws(
        State(fake): State<Arc<FakeStsAndTrail>>,
        uri: Uri,
        body: Bytes,
    ) -> Response {
        let path = uri.path();
        let text = String::from_utf8_lossy(&body);
        if path.starts_with("/aws/sts/") {
            if text.contains("Action=AssumeRole") {
                let ext = form_param(&text, "ExternalId");
                if ext != fake.expected_external_id {
                    return (
                        StatusCode::FORBIDDEN,
                        [("content-type", "text/xml")],
                        "<ErrorResponse><Error><Code>AccessDenied</Code><Message>Not authorized</Message></Error></ErrorResponse>",
                    )
                        .into_response();
                }
                return (
                    StatusCode::OK,
                    [("content-type", "text/xml")],
                    format!(
                        "<AssumeRoleResponse><AssumeRoleResult><Credentials>\
                         <AccessKeyId>{AWS_TEMP_KEY}</AccessKeyId>\
                         <SecretAccessKey>{AWS_TEMP_SECRET}</SecretAccessKey>\
                         <SessionToken>{AWS_TEMP_TOKEN}</SessionToken>\
                         <Expiration>{}</Expiration>\
                         </Credentials></AssumeRoleResult></AssumeRoleResponse>",
                        fake.expiration_iso
                    ),
                )
                    .into_response();
            }
            if text.contains("Action=GetCallerIdentity") {
                return (
                    StatusCode::OK,
                    [("content-type", "text/xml")],
                    format!(
                        "<GetCallerIdentityResponse><GetCallerIdentityResult>\
                         <Arn>arn:aws:sts::{AWS_ACCOUNT}:assumed-role/{AWS_ROLE_NAME}/session</Arn>\
                         <UserId>AROA</UserId><Account>{AWS_ACCOUNT}</Account>\
                         </GetCallerIdentityResult></GetCallerIdentityResponse>"
                    ),
                )
                    .into_response();
            }
        }
        if path.starts_with("/aws/cloudtrail/") {
            return json_response(StatusCode::OK, json!({ "Events": fake.trail_events }));
        }
        if path.starts_with("/aws/health/") {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "SubscriptionRequiredException", "message": "No support plan" }),
            );
        }
        if path.starts_with("/aws/monitoring/") {
            return json_response(StatusCode::OK, json!({ "Metrics": [] }));
        }
        if path.starts_with("/aws/tagging/") {
            return json_response(StatusCode::OK, json!({ "ResourceTagMappingList": [] }));
        }
        StatusCode::NOT_FOUND.into_response()
    }

    let state = Arc::new(FakeStsAndTrail {
        expected_external_id,
        expiration_iso: iso(session_expiration),
        trail_events,
    });
    let app = Router::new().fallback(handle_aws).with_state(state);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    seed_project(&pool, project_id).await?;
    let pull_state = json!({
        "inventoryListedAt": iso(now),
        "costsReadAt": iso(now - Duration::hours(1)),
        "costsVersion": 4,
        "savingsReadAt": iso(now - Duration::hours(1)),
        "accounts": [AWS_ACCOUNT],
    });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod AWS Role', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({
        "authMethod": "aws-role",
        "roleArn": AWS_ROLE_ARN,
        "regions": AWS_REGION,
    }))
    .bind(ou_crypto::encrypt("{}", SECRET))
    .bind(pull_state)
    .execute(&pool)
    .await?;

    let service = build_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::clone(&valkey) as Arc<dyn CacheBackend>,
    )
    .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>)
    .with_claims(Arc::new(LocalCacheBackend::new(1_000)) as Arc<dyn AtomicCacheBackend>)
    .with_clickhouse(clickhouse.clone());

    let clouds = Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "AKIASERVER".to_string(),
            secret_access_key: "server-secret".to_string(),
            session_token: None,
        },
    )?
    .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>);

    let reading = CloudReading {
        deps,
        clouds: Ok(clouds),
        base_url: "https://oneuptime.example.com".to_string(),
    };

    let cache_key = session_cache_key(&project_id.to_string(), AWS_TEMP_KEY);
    let read_result = read_single_cloud_connection(
        &pool,
        connection_id,
        SECRET,
        Some(&reading),
        now + Duration::minutes(1),
    )
    .await;

    // Inspect Valkey before cleaning up our test key.
    let cached_raw = valkey.get(&cache_key).await?;
    let _ = valkey.delete(&cache_key).await;

    assert!(read_result?, "connection should be read");

    // 1. Valkey holds ONLY the key metadata — never the secret or session token.
    let cached_text = cached_raw.ok_or("expected session key remembered in Valkey")?;
    assert!(!cached_text.contains(AWS_TEMP_SECRET), "{cached_text}");
    assert!(!cached_text.contains(AWS_TEMP_TOKEN), "{cached_text}");
    let cached_json: Value = serde_json::from_str(&cached_text)?;
    assert_eq!(cached_json["connectionId"], connection_id.to_string());
    assert_eq!(cached_json["roleArn"], AWS_ROLE_ARN);
    assert_eq!(cached_json["purpose"], "cloud-connect");

    // 2. ClickHouse ChangeEventV1 carries `oneuptime-cloud-connection` ONLY on `e-own`.
    let events = load_change_events_by_id(&clickhouse, project_id).await?;
    assert_eq!(events.len(), 6, "{events:#?}");

    let own = events.get("e-own").ok_or("missing e-own")?;
    assert_eq!(
        own["attributes"][attribute::MADE_BY],
        MADE_BY_CLOUD_CONNECTION
    );
    assert_eq!(own["attributes"][attribute::CLOUD_GRANTS_ACCESS], "false");

    for unmarked_id in [
        "e-forged-key",
        "e-source-id",
        "e-invoked-by",
        "e-outside-life",
        "e-human",
    ] {
        let row = events.get(unmarked_id).ok_or(unmarked_id)?;
        assert!(
            row["attributes"].get(attribute::MADE_BY).is_none(),
            "{unmarked_id} must not have made_by: {}",
            row["attributes"]
        );
    }

    Ok(())
}

#[tokio::test]
async fn aws_oneuptime_ai_fix_rollback_alert_and_unmatched_changes_are_attributed_on_change_event_v1(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);

    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let connection_id = Uuid::new_v4();
    let account_row_id = Uuid::new_v4();
    let service_arn = format!("arn:aws:ecs:{AWS_REGION}:{AWS_ACCOUNT}:service/prod/checkout-api");
    let ai_run_id = Uuid::new_v4();
    let fix_suggestion_id = Uuid::new_v4();
    let alert_suggestion_id = Uuid::new_v4();
    let fix_job_id = Uuid::new_v4();
    let rollback_job_id = Uuid::new_v4();
    let dry_run_job_id = Uuid::new_v4();

    seed_project(&pool, project_id).await?;
    let (incident_id, alert_id) = seed_incident_and_alert(&pool, project_id).await?;

    let pull_state = json!({
        "inventoryListedAt": iso(now),
        "costsReadAt": iso(now - Duration::hours(1)),
        "costsVersion": 4,
        "savingsReadAt": iso(now - Duration::hours(1)),
        "accounts": [AWS_ACCOUNT],
    });
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod AWS', 'aws', $3, $4, TRUE, $5)"#,
    )
    .bind(connection_id)
    .bind(project_id)
    .bind(json!({
        "authMethod": "aws-access-key",
        "accessKeyId": "AKIAREADER",
        "regions": AWS_REGION,
    }))
    .bind(ou_crypto::encrypt(
        &json!({ "secretAccessKey": "reader-secret" }).to_string(),
        SECRET,
    ))
    .bind(pull_state)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider",
               "accountId", "cloudConnectionId")
           VALUES ($1, 1, $2, 'Prod', 'aws', $3, $4)"#,
    )
    .bind(account_row_id)
    .bind(project_id)
    .bind(AWS_ACCOUNT)
    .bind(connection_id)
    .execute(&pool)
    .await?;

    let service_row_id: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudResource" ("projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudResourceType", "providerResourceId",
               "cloudRegion", "cloudAccountId", "cloudConnectionId", "version")
           VALUES ($1, 'checkout-api', 'checkout-api', 'aws:checkout-api', 'resource', 'aws',
                   'AWS::ECS::Service', $2, $3, $4, $5, 1)
           RETURNING "_id""#,
    )
    .bind(project_id)
    .bind(&service_arn)
    .bind(AWS_REGION)
    .bind(AWS_ACCOUNT)
    .bind(connection_id)
    .fetch_one(&pool)
    .await?;

    // Agent posture with a custom write role ARN alongside the default role names.
    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType",
               "resourceId", "resourceIdentifier", "posture", "connectionStatus")
           VALUES ($1, 1, $2, 'AwsAccount', $3, $4, $5, 'connected')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(account_row_id)
    .bind(AWS_ACCOUNT)
    .bind(json!({
        "resourceType": "AwsAccount",
        "resourceIdentifier": AWS_ACCOUNT,
        "allowWrites": true,
        "writeTargets": [],
        "protectedTargets": [],
        "reachable": true,
        "details": {
            "awsWriteRoleArn": format!("arn:aws:iam::{AWS_ACCOUNT}:role/platform/TeamAiWrite")
        }
    }))
    .execute(&pool)
    .await?;

    // Two AutoRemediationSuggestions: one for an Incident, one for an Alert.
    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId",
               "status", "executionMode", "aiRunId")
           VALUES ($1, 1, $2, $3, 'Executed', 'Automatic', $4)"#,
    )
    .bind(fix_suggestion_id)
    .bind(project_id)
    .bind(incident_id)
    .bind(ai_run_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "alertId",
               "status", "executionMode", "aiRunId")
           VALUES ($1, 1, $2, $3, 'Executed', 'Automatic', $4)"#,
    )
    .bind(alert_suggestion_id)
    .bind(project_id)
    .bind(alert_id)
    .bind(ai_run_id)
    .execute(&pool)
    .await?;

    // RunnerJobs: fix, rollback, and dry-run (which must never be matched).
    for (job_id, step_id, payload, suggestion_id, start, end) in [
        (
            fix_job_id,
            "ai-approved-1",
            json!({
                "resourceType": "AwsAccount",
                "program": "cloud",
                "args": ["scale-out", &service_arn, "--count", "8"],
                "tier": "SafeWrite",
            }),
            Some(fix_suggestion_id),
            now - Duration::minutes(10),
            now - Duration::minutes(8),
        ),
        (
            rollback_job_id,
            "ai-rollback-1",
            json!({
                "resourceType": "AwsAccount",
                "program": "cloud",
                "args": ["scale-in", &service_arn, "--count", "4"],
                "tier": "SafeWrite",
            }),
            Some(alert_suggestion_id),
            now - Duration::minutes(4),
            now - Duration::minutes(2),
        ),
        (
            dry_run_job_id,
            "ai-dry-run-1",
            json!({
                "resourceType": "AwsAccount",
                "program": "cloud",
                "args": ["dry-run", "scale-out", &service_arn, "--count", "8"],
                "tier": "Read",
            }),
            Some(fix_suggestion_id),
            now - Duration::minutes(20),
            now - Duration::minutes(19),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "RunnerJob" ("_id", "version", "projectId", "stepId", "status",
                   "script", "timeoutInMs", "claimDeadlineAt", "stepType", "payload", "origin",
                   "aiRunId", "autoRemediationSuggestionId", "resourceType", "resourceId",
                   "createdAt", "claimedAt", "startedAt", "completedAt")
               VALUES ($1, 1, $2, $3, 'Succeeded', '', 60000, $10, 'ResourceCommand', $4,
                       'AiRemediation', $5, $6, 'AwsAccount', $7, $8, $8, $8, $9)"#,
        )
        .bind(job_id)
        .bind(project_id)
        .bind(step_id)
        .bind(payload)
        .bind(ai_run_id)
        .bind(suggestion_id)
        .bind(account_row_id)
        .bind(start)
        .bind(end)
        .bind(end)
        .execute(&pool)
        .await?;
    }

    let trail_events = vec![
        // 1. Default write role during fix job -> Fix + Incident.
        aws_trail_event(
            "e-ai-fix",
            "ecs.amazonaws.com",
            "UpdateService",
            now - Duration::minutes(9),
            "oneuptime-ai-scale-out-1a2b3c4d",
            json!([{ "ResourceType": "AWS::ECS::Service", "ResourceName": &service_arn }]),
            json!({
                "eventID": "e-ai-fix",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": format!("arn:aws:sts::{AWS_ACCOUNT}:assumed-role/{AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}/oneuptime-ai-scale-out-1a2b3c4d")
                }
            }),
        ),
        // 2. Custom posture write role during rollback job -> Rollback + Alert.
        aws_trail_event(
            "e-ai-rollback",
            "ecs.amazonaws.com",
            "UpdateService",
            now - Duration::minutes(3),
            "oneuptime-ai-scale-in-5e6f7a8b",
            json!([{ "ResourceType": "AWS::ECS::Service", "ResourceName": &service_arn }]),
            json!({
                "eventID": "e-ai-rollback",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": format!("arn:aws:sts::{AWS_ACCOUNT}:assumed-role/TeamAiWrite/oneuptime-ai-scale-in-5e6f7a8b")
                }
            }),
        ),
        // 3. Agent change during a dry-run window only -> marked oneuptime-ai with NO job link.
        aws_trail_event(
            "e-ai-unmatched",
            "ecs.amazonaws.com",
            "UpdateService",
            now - Duration::minutes(19) - Duration::seconds(30),
            "oneuptime-ai-manual-99999999",
            json!([{ "ResourceType": "AWS::ECS::Service", "ResourceName": &service_arn }]),
            json!({
                "eventID": "e-ai-unmatched",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "AssumedRole",
                    "arn": format!("arn:aws:sts::{AWS_ACCOUNT}:assumed-role/{AWS_CLOUD_AI_AGENT_WRITE_ROLE_NAME}/oneuptime-ai-manual-99999999")
                }
            }),
        ),
        // 4. Human change on the exact same service during the fix window -> unmarked.
        aws_trail_event(
            "e-human-same-service",
            "ecs.amazonaws.com",
            "UpdateService",
            now - Duration::minutes(9),
            "maya.lopez",
            json!([{ "ResourceType": "AWS::ECS::Service", "ResourceName": &service_arn }]),
            json!({
                "eventID": "e-human-same-service",
                "awsRegion": AWS_REGION,
                "userIdentity": {
                    "type": "IAMUser",
                    "arn": format!("arn:aws:iam::{AWS_ACCOUNT}:user/maya.lopez")
                }
            }),
        ),
    ];

    async fn handle_fake_aws(
        State(events): State<Arc<Vec<Value>>>,
        uri: Uri,
        body: Bytes,
    ) -> Response {
        let path = uri.path();
        let text = String::from_utf8_lossy(&body);
        if path.starts_with("/aws/sts/") && text.contains("GetCallerIdentity") {
            return (
                StatusCode::OK,
                [("content-type", "text/xml")],
                format!(
                    "<GetCallerIdentityResponse><GetCallerIdentityResult>\
                     <Arn>arn:aws:iam::{AWS_ACCOUNT}:user/reader</Arn>\
                     <UserId>AIDA</UserId><Account>{AWS_ACCOUNT}</Account>\
                     </GetCallerIdentityResult></GetCallerIdentityResponse>"
                ),
            )
                .into_response();
        }
        if path.starts_with("/aws/cloudtrail/") {
            return json_response(StatusCode::OK, json!({ "Events": *events }));
        }
        if path.starts_with("/aws/health/") {
            return json_response(
                StatusCode::BAD_REQUEST,
                json!({ "__type": "SubscriptionRequiredException", "message": "No support plan" }),
            );
        }
        if path.starts_with("/aws/monitoring/") {
            return json_response(StatusCode::OK, json!({ "Metrics": [] }));
        }
        if path.starts_with("/aws/tagging/") {
            return json_response(StatusCode::OK, json!({ "ResourceTagMappingList": [] }));
        }
        StatusCode::NOT_FOUND.into_response()
    }

    let app = Router::new()
        .fallback(handle_fake_aws)
        .with_state(Arc::new(trail_events));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let service = build_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>)
    .with_claims(Arc::new(LocalCacheBackend::new(1_000)) as Arc<dyn AtomicCacheBackend>)
    .with_clickhouse(clickhouse.clone());

    let reading = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "unused".to_string(),
                secret_access_key: "unused".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };

    assert!(read_single_cloud_connection(&pool, connection_id, SECRET, Some(&reading), now).await?);

    let events = load_change_events_by_id(&clickhouse, project_id).await?;
    assert_eq!(events.len(), 4, "{events:#?}");

    // 1. Fix change linked to incident.
    let fix = events.get("e-ai-fix").ok_or("missing e-ai-fix")?;
    assert_eq!(fix["attributes"][attribute::MADE_BY], MADE_BY_ONEUPTIME_AI);
    assert_eq!(
        fix["attributes"][attribute::RUNNER_JOB_ID],
        fix_job_id.to_string()
    );
    assert_eq!(fix["attributes"][attribute::AI_STEP], "fix");
    assert_eq!(
        fix["attributes"][attribute::AUTO_REMEDIATION_SUGGESTION_ID],
        fix_suggestion_id.to_string()
    );
    assert_eq!(
        fix["attributes"][attribute::AI_RUN_ID],
        ai_run_id.to_string()
    );
    assert_eq!(
        fix["attributes"][attribute::INCIDENT_ID],
        incident_id.to_string()
    );
    assert!(fix["attributes"].get(attribute::ALERT_ID).is_none());
    assert_eq!(
        fix["attributes"][attribute::RESOURCE_ID],
        service_row_id.to_string()
    );
    assert_eq!(
        fix["attributes"][attribute::CLOUD_ACCOUNT_RECORD_ID],
        account_row_id.to_string()
    );

    // 2. Rollback change via custom posture write role linked to alert.
    let rollback = events.get("e-ai-rollback").ok_or("missing e-ai-rollback")?;
    assert_eq!(
        rollback["attributes"][attribute::MADE_BY],
        MADE_BY_ONEUPTIME_AI
    );
    assert_eq!(
        rollback["attributes"][attribute::RUNNER_JOB_ID],
        rollback_job_id.to_string()
    );
    assert_eq!(rollback["attributes"][attribute::AI_STEP], "rollback");
    assert_eq!(
        rollback["attributes"][attribute::AUTO_REMEDIATION_SUGGESTION_ID],
        alert_suggestion_id.to_string()
    );
    assert_eq!(
        rollback["attributes"][attribute::ALERT_ID],
        alert_id.to_string()
    );
    assert!(rollback["attributes"].get(attribute::INCIDENT_ID).is_none());

    // 3. Unmatched agent change (dry-run excluded) is marked oneuptime-ai without job linkage.
    let unmatched = events
        .get("e-ai-unmatched")
        .ok_or("missing e-ai-unmatched")?;
    assert_eq!(
        unmatched["attributes"][attribute::MADE_BY],
        MADE_BY_ONEUPTIME_AI
    );
    assert!(unmatched["attributes"]
        .get(attribute::RUNNER_JOB_ID)
        .is_none());
    assert!(unmatched["attributes"].get(attribute::AI_STEP).is_none());
    assert!(unmatched["attributes"]
        .get(attribute::AUTO_REMEDIATION_SUGGESTION_ID)
        .is_none());

    // 4. Human change on the same service in the same minute stays unmarked.
    let human = events
        .get("e-human-same-service")
        .ok_or("missing e-human-same-service")?;
    assert!(human["attributes"].get(attribute::MADE_BY).is_none());
    assert!(human["attributes"].get(attribute::RUNNER_JOB_ID).is_none());
    assert_eq!(human["attributes"][attribute::CLOUD_ACTOR], "maya.lopez");

    Ok(())
}

#[tokio::test]
async fn azure_and_gcp_oneuptime_ai_changes_are_attributed_on_change_event_v1() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let (_ch, clickhouse) = or_skip!(fresh_clickhouse_tables(&["ChangeEventV1"]).await?);

    let now = Utc::now();
    let project_id = Uuid::new_v4();
    let azure_conn_id = Uuid::new_v4();
    let gcp_conn_id = Uuid::new_v4();
    let azure_account_row = Uuid::new_v4();
    let gcp_account_row = Uuid::new_v4();
    let azure_job_id = Uuid::new_v4();
    let gcp_job_id = Uuid::new_v4();
    let azure_suggestion_id = Uuid::new_v4();
    let gcp_suggestion_id = Uuid::new_v4();
    let ai_run_id = Uuid::new_v4();

    let azure_vm = format!(
        "/subscriptions/{AZURE_SUB}/resourceGroups/prod/providers/Microsoft.Compute/virtualMachines/web-1"
    );
    let gcp_instance = format!(
        "//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/web-1"
    );

    seed_project(&pool, project_id).await?;
    let (incident_id, _) = seed_incident_and_alert(&pool, project_id).await?;
    let private_incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "isPrivate")
           SELECT $1, 1, "projectId", 'Leaked keys', $2, "currentIncidentStateId",
                  "incidentSeverityId", TRUE
           FROM "Incident" WHERE "_id" = $3"#,
    )
    .bind(private_incident_id)
    .bind(format!("inc-{}", private_incident_id.simple()))
    .bind(incident_id)
    .execute(&pool)
    .await?;

    let pull_state = json!({
        "inventoryListedAt": iso(now),
        "costsReadAt": iso(now - Duration::hours(1)),
        "costsVersion": 4,
        "savingsReadAt": iso(now - Duration::hours(1)),
    });

    // Azure connection + CloudAccount + ResourceAiAgent (write identity OID in posture).
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod Azure', 'azure', $3, $4, TRUE, $5)"#,
    )
    .bind(azure_conn_id)
    .bind(project_id)
    .bind(json!({
        "tenantId": "contoso.onmicrosoft.com",
        "clientId": "22222222-3333-4444-5555-666666666666",
        "subscriptionIds": AZURE_SUB,
    }))
    .bind(ou_crypto::encrypt(
        &json!({ "clientSecret": "azure-secret" }).to_string(),
        SECRET,
    ))
    .bind(&pull_state)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider",
               "accountId", "cloudConnectionId")
           VALUES ($1, 1, $2, 'Prod Azure', 'azure', $3, $4)"#,
    )
    .bind(azure_account_row)
    .bind(project_id)
    .bind(AZURE_SUB)
    .bind(azure_conn_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "ResourceAiAgent" ("_id", "version", "projectId", "resourceType",
               "resourceId", "resourceIdentifier", "posture", "connectionStatus")
           VALUES ($1, 1, $2, 'AzureSubscription', $3, $4, $5, 'connected')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(azure_account_row)
    .bind(AZURE_SUB)
    .bind(json!({
        "resourceType": "AzureSubscription",
        "resourceIdentifier": AZURE_SUB,
        "allowWrites": true,
        "writeTargets": [],
        "protectedTargets": [],
        "reachable": true,
        "details": {
            "azureWritePrincipalId": AZURE_WRITE_OID
        }
    }))
    .execute(&pool)
    .await?;

    // GCP connection + CloudAccount (no ResourceAiAgent row needed: default write SA matches!).
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
               "config", "secrets", "isEnabled", "pullState")
           VALUES ($1, 1, $2, 'Prod GCP', 'gcp', $3, $4, TRUE, $5)"#,
    )
    .bind(gcp_conn_id)
    .bind(project_id)
    .bind(json!({}))
    .bind(ou_crypto::encrypt(
        &json!({ "serviceAccountJson": service_account_json()? }).to_string(),
        SECRET,
    ))
    .bind(&pull_state)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider",
               "accountId", "cloudConnectionId")
           VALUES ($1, 1, $2, 'Prod GCP', 'gcp', $3, $4)"#,
    )
    .bind(gcp_account_row)
    .bind(project_id)
    .bind(GCP_PROJECT)
    .bind(gcp_conn_id)
    .execute(&pool)
    .await?;

    for (suggestion_id, for_incident, job_id, resource_type, account_row, args) in [
        (
            azure_suggestion_id,
            incident_id,
            azure_job_id,
            "AzureSubscription",
            azure_account_row,
            json!(["restart-instance", azure_vm.to_lowercase()]),
        ),
        (
            gcp_suggestion_id,
            private_incident_id,
            gcp_job_id,
            "GoogleCloudProject",
            gcp_account_row,
            json!(["restart-instance", &gcp_instance]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" ("_id", "version", "projectId", "incidentId",
                   "status", "executionMode", "aiRunId")
               VALUES ($1, 1, $2, $3, 'Executed', 'Automatic', $4)"#,
        )
        .bind(suggestion_id)
        .bind(project_id)
        .bind(for_incident)
        .bind(ai_run_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "RunnerJob" ("_id", "version", "projectId", "stepId", "status",
                   "script", "timeoutInMs", "claimDeadlineAt", "stepType", "payload", "origin",
                   "aiRunId", "autoRemediationSuggestionId", "resourceType", "resourceId",
                   "createdAt", "claimedAt", "startedAt", "completedAt")
               VALUES ($1, 1, $2, 'ai-approved-1', 'Succeeded', '', 60000, $9, 'ResourceCommand',
                       $3, 'AiRemediation', $4, $5, $6, $7, $8, $8, $8, $9)"#,
        )
        .bind(job_id)
        .bind(project_id)
        .bind(json!({
            "resourceType": resource_type,
            "program": "cloud",
            "args": args,
            "tier": "SafeWrite",
        }))
        .bind(ai_run_id)
        .bind(suggestion_id)
        .bind(resource_type)
        .bind(account_row)
        .bind(now - Duration::minutes(6))
        .bind(now - Duration::minutes(4))
        .execute(&pool)
        .await?;
    }

    struct FakeAzureAndGcp {
        now: DateTime<Utc>,
        azure_vm: String,
    }

    async fn handle_clouds(State(fake): State<Arc<FakeAzureAndGcp>>, uri: Uri) -> Response {
        let path = uri.path();
        if path.starts_with("/azure-login/") {
            return app_json_response(
                StatusCode::OK,
                json!({ "access_token": "arm-token", "expires_in": 3600 }),
            );
        }
        if path
            == format!(
                "/azure/subscriptions/{AZURE_SUB}/providers/Microsoft.Insights/eventtypes/management/values"
            )
        {
            return app_json_response(
                StatusCode::OK,
                json!({
                    "value": [
                        {
                            "eventDataId": "az-ai-restart",
                            "eventTimestamp": iso(fake.now - Duration::minutes(5)),
                            "resourceId": fake.azure_vm.to_uppercase(),
                            "caller": AZURE_WRITE_OID.to_uppercase(),
                            "category": { "value": "Administrative" },
                            "status": { "value": "Succeeded" },
                            "operationName": { "value": "Microsoft.Compute/virtualMachines/restart/action" }
                        },
                        {
                            "eventDataId": "az-human",
                            "eventTimestamp": iso(fake.now - Duration::minutes(5)),
                            "resourceId": fake.azure_vm,
                            "caller": "bob@contoso.com",
                            "category": { "value": "Administrative" },
                            "status": { "value": "Succeeded" },
                            "operationName": { "value": "Microsoft.Compute/virtualMachines/write" }
                        }
                    ]
                }),
            );
        }
        if path == format!("/azure/subscriptions/{AZURE_SUB}/resources") {
            return app_json_response(StatusCode::OK, json!({ "value": [] }));
        }
        if path == "/gcp-token" {
            return app_json_response(
                StatusCode::OK,
                json!({ "access_token": "gcp-token", "expires_in": 3600 }),
            );
        }
        if path == "/gcp-logging/entries:list" {
            return app_json_response(
                StatusCode::OK,
                json!({
                    "entries": [
                        {
                            "insertId": "gcp-ai-reset",
                            "timestamp": iso(fake.now - Duration::minutes(5)),
                            "protoPayload": {
                                "methodName": "v1.compute.instances.reset",
                                "serviceName": "compute.googleapis.com",
                                "resourceName": format!("projects/{GCP_PROJECT}/zones/us-central1-a/instances/web-1"),
                                "authenticationInfo": {
                                    "principalEmail": format!("oneuptime-ai-agent-write@{GCP_PROJECT}.iam.gserviceaccount.com")
                                }
                            },
                            "resource": { "type": "gce_instance", "labels": { "zone": "us-central1-a" } }
                        },
                        {
                            "insertId": "gcp-human",
                            "timestamp": iso(fake.now - Duration::minutes(5)),
                            "protoPayload": {
                                "methodName": "v1.compute.instances.reset",
                                "serviceName": "compute.googleapis.com",
                                "resourceName": format!("projects/{GCP_PROJECT}/zones/us-central1-a/instances/web-1"),
                                "authenticationInfo": {
                                    "principalEmail": "carol@acme.com"
                                }
                            },
                            "resource": { "type": "gce_instance", "labels": { "zone": "us-central1-a" } }
                        }
                    ]
                }),
            );
        }
        if path == format!("/gcp-service-health/projects/{GCP_PROJECT}/locations/global/events") {
            return app_json_response(StatusCode::OK, json!({ "events": [] }));
        }
        if path.starts_with("/gcp-monitoring/") {
            return app_json_response(StatusCode::OK, json!({}));
        }
        app_json_response(
            StatusCode::NOT_FOUND,
            json!({ "error": { "code": "NotFound" } }),
        )
    }

    let app = Router::new()
        .fallback(handle_clouds)
        .with_state(Arc::new(FakeAzureAndGcp {
            now,
            azure_vm: azure_vm.clone(),
        }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let service = build_service(&pool)?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service,
        Arc::new(LocalCacheBackend::new(1_000)),
    )
    .with_telemetry_importer(Arc::new(RecordingIngest) as Arc<dyn TelemetryImporter>)
    .with_claims(Arc::new(LocalCacheBackend::new(1_000)) as Arc<dyn AtomicCacheBackend>)
    .with_clickhouse(clickhouse.clone());

    let reading = CloudReading {
        deps,
        clouds: Ok(Clouds::local(
            &base,
            AwsKeys {
                access_key_id: "unused".to_string(),
                secret_access_key: "unused".to_string(),
                session_token: None,
            },
        )?),
        base_url: "https://oneuptime.example.com".to_string(),
    };

    assert!(read_single_cloud_connection(&pool, azure_conn_id, SECRET, Some(&reading), now).await?);
    assert!(read_single_cloud_connection(&pool, gcp_conn_id, SECRET, Some(&reading), now).await?);

    let events = load_change_events_by_id(&clickhouse, project_id).await?;
    assert_eq!(events.len(), 4, "{events:#?}");

    // Azure AI change attributed via posture write identity OID (case-insensitive).
    let az_ai = events.get("az-ai-restart").ok_or("missing az-ai-restart")?;
    assert_eq!(
        az_ai["attributes"][attribute::MADE_BY],
        MADE_BY_ONEUPTIME_AI
    );
    assert_eq!(
        az_ai["attributes"][attribute::RUNNER_JOB_ID],
        azure_job_id.to_string()
    );
    assert_eq!(az_ai["attributes"][attribute::AI_STEP], "fix");
    assert_eq!(
        az_ai["attributes"][attribute::AUTO_REMEDIATION_SUGGESTION_ID],
        azure_suggestion_id.to_string()
    );
    assert_eq!(
        az_ai["attributes"][attribute::INCIDENT_ID],
        incident_id.to_string()
    );

    let az_human = events.get("az-human").ok_or("missing az-human")?;
    assert!(az_human["attributes"].get(attribute::MADE_BY).is_none());

    // GCP AI change attributed via default write service account email.
    let gcp_ai = events.get("gcp-ai-reset").ok_or("missing gcp-ai-reset")?;
    assert_eq!(
        gcp_ai["attributes"][attribute::MADE_BY],
        MADE_BY_ONEUPTIME_AI
    );
    assert_eq!(
        gcp_ai["attributes"][attribute::RUNNER_JOB_ID],
        gcp_job_id.to_string()
    );
    assert_eq!(gcp_ai["attributes"][attribute::AI_STEP], "fix");
    assert_eq!(
        gcp_ai["attributes"][attribute::AUTO_REMEDIATION_SUGGESTION_ID],
        gcp_suggestion_id.to_string()
    );
    // It was for a private incident, which fewer people may read than the change.
    assert!(
        !gcp_ai
            .to_string()
            .contains(&private_incident_id.to_string()),
        "{gcp_ai}"
    );

    let gcp_human = events.get("gcp-human").ok_or("missing gcp-human")?;
    assert!(gcp_human["attributes"].get(attribute::MADE_BY).is_none());

    // Verify lastError is NULL on both connections.
    for conn_id in [azure_conn_id, gcp_conn_id] {
        let last_error: Option<String> =
            sqlx::query(r#"SELECT "lastError" FROM "CloudConnection" WHERE "_id" = $1"#)
                .bind(conn_id)
                .fetch_one(&pool)
                .await?
                .try_get("lastError")?;
        assert_eq!(last_error, None);
    }

    Ok(())
}
