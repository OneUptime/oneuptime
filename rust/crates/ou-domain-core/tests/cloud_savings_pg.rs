//! Off-hours schedules and savings changes on a test database, against a fake cloud: what
//! a schedule stops when working hours end, what it starts again when they begin, the
//! stops the release before left standing, and the owners told when a stop cannot be
//! started again. Each test checks what was written and what the cloud was asked.

use async_trait::async_trait;
use aws_lc_rs::encoding::{AsDer, Pkcs8V1Der};
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{Method, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::cloud_savings::runner::Engine;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-savings-test-secret";
const AWS_ACCOUNT: &str = "123456789012";
const SUBSCRIPTION: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const GCP_PROJECT: &str = "office-dev-1";

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// The fake cloud
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Seen {
    method: String,
    path: String,
    fields: HashMap<String, String>,
}

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<Seen>>,
    /// The external id the role trusts; `None` trusts any.
    trusted_external_id: Mutex<Option<String>>,
    ec2: Mutex<HashMap<String, String>>,
    rds: Mutex<HashMap<String, String>>,
    azure: Mutex<HashMap<String, String>>,
    gcp: Mutex<HashMap<String, String>>,
}

impl FakeCloud {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().clone()
    }

    /// The AWS actions asked, in order: "ec2:StopInstances", "sts:AssumeRole", ...
    fn aws_actions(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter_map(|s| {
                let service = s.path.strip_prefix("/aws/")?.split('/').next()?.to_string();
                Some(format!("{service}:{}", s.fields.get("Action")?))
            })
            .collect()
    }

    /// The Azure and Google calls that change something: "POST /azure/.../deallocate".
    fn writes(&self) -> Vec<String> {
        self.seen()
            .into_iter()
            .filter(|s| {
                s.method == "POST" && (s.path.starts_with("/azure/") || s.path.starts_with("/gcp/"))
            })
            .map(|s| format!("{} {}", s.method, s.path))
            .collect()
    }
}

fn xml(status: StatusCode, body: String) -> Response {
    (status, [("content-type", "text/xml")], body).into_response()
}

fn aws_error(status: StatusCode, code: &str, message: &str) -> Response {
    xml(
        status,
        format!("<ErrorResponse><Error><Type>Sender</Type><Code>{code}</Code><Message>{message}</Message></Error><RequestId>r</RequestId></ErrorResponse>"),
    )
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (status, axum::Json(body)).into_response()
}

async fn handle(
    State(fake): State<Arc<FakeCloud>>,
    method: Method,
    uri: Uri,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    let fields: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    fake.seen.lock().push(Seen {
        method: method.to_string(),
        path: path.clone(),
        fields: fields.clone(),
    });
    let action = fields.get("Action").cloned().unwrap_or_default();
    if path.starts_with("/aws/sts/") {
        let external_id = fields.get("ExternalId").cloned().unwrap_or_default();
        let trusted = fake.trusted_external_id.lock().clone();
        if trusted.is_some_and(|id| id != external_id) {
            return aws_error(
                StatusCode::FORBIDDEN,
                "AccessDenied",
                "User is not authorized to perform: sts:AssumeRole",
            );
        }
        return xml(
            StatusCode::OK,
            "<AssumeRoleResponse><AssumeRoleResult><Credentials><AccessKeyId>ASIASESSION</AccessKeyId><SecretAccessKey>session-secret</SecretAccessKey><SessionToken>session-token</SessionToken><Expiration>2099-01-01T00:00:00Z</Expiration></Credentials></AssumeRoleResult></AssumeRoleResponse>".to_string(),
        );
    }
    if path.starts_with("/aws/ec2/") {
        let id = fields.get("InstanceId.1").cloned().unwrap_or_default();
        let mut ec2 = fake.ec2.lock();
        let Some(state) = ec2.get(&id).cloned() else {
            return aws_error(
                StatusCode::BAD_REQUEST,
                "InvalidInstanceID.NotFound",
                "The instance ID does not exist",
            );
        };
        return match action.as_str() {
            "DescribeInstances" => xml(
                StatusCode::OK,
                format!("<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>{id}</instanceId><instanceState><code>16</code><name>{state}</name></instanceState><instanceType>t3.micro</instanceType></item></instancesSet></item></reservationSet></DescribeInstancesResponse>"),
            ),
            "StopInstances" => {
                ec2.insert(id, "stopped".to_string());
                xml(StatusCode::OK, "<StopInstancesResponse/>".to_string())
            }
            "StartInstances" => {
                ec2.insert(id, "running".to_string());
                xml(StatusCode::OK, "<StartInstancesResponse/>".to_string())
            }
            _ => aws_error(StatusCode::BAD_REQUEST, "InvalidAction", "unknown"),
        };
    }
    if path.starts_with("/aws/rds/") {
        let id = fields
            .get("DBInstanceIdentifier")
            .cloned()
            .unwrap_or_default();
        let mut rds = fake.rds.lock();
        let Some(status) = rds.get(&id).cloned() else {
            return aws_error(StatusCode::NOT_FOUND, "DBInstanceNotFound", "not found");
        };
        return match action.as_str() {
            "DescribeDBInstances" => xml(
                StatusCode::OK,
                format!("<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance><DBInstanceIdentifier>{id}</DBInstanceIdentifier><DBInstanceStatus>{status}</DBInstanceStatus><PendingModifiedValues><DBInstanceStatus>x</DBInstanceStatus></PendingModifiedValues></DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>"),
            ),
            "StopDBInstance" => {
                rds.insert(id, "stopped".to_string());
                xml(StatusCode::OK, "<StopDBInstanceResponse/>".to_string())
            }
            "StartDBInstance" => {
                rds.insert(id, "available".to_string());
                xml(StatusCode::OK, "<StartDBInstanceResponse/>".to_string())
            }
            _ => aws_error(StatusCode::BAD_REQUEST, "InvalidAction", "unknown"),
        };
    }
    if path.starts_with("/azure-login/") || path == "/gcp-token" {
        return json_response(
            StatusCode::OK,
            json!({"access_token": "fake-token", "expires_in": 3600}),
        );
    }
    if let Some(arm) = path.strip_prefix("/azure") {
        let mut azure = fake.azure.lock();
        let (vm, verb) = match arm.rsplit_once('/') {
            Some((vm, verb)) if method == Method::POST => (vm.to_lowercase(), Some(verb)),
            _ => (arm.to_lowercase(), None),
        };
        let Some(state) = azure.get(&vm).cloned() else {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({"error": {"code": "ResourceNotFound", "message": "not found"}}),
            );
        };
        return match verb {
            None => json_response(
                StatusCode::OK,
                json!({"properties": {"instanceView": {"statuses": [
                    {"code": "ProvisioningState/succeeded"},
                    {"code": format!("PowerState/{state}")}
                ]}}}),
            ),
            Some("deallocate") => {
                azure.insert(vm, "deallocated".to_string());
                StatusCode::ACCEPTED.into_response()
            }
            Some("start") => {
                azure.insert(vm, "running".to_string());
                StatusCode::ACCEPTED.into_response()
            }
            Some(_) => StatusCode::BAD_REQUEST.into_response(),
        };
    }
    if let Some(instance) = path.strip_prefix("/gcp/") {
        let mut gcp = fake.gcp.lock();
        let (name, verb) = match instance.rsplit_once('/') {
            Some((name, verb)) if method == Method::POST => (name.to_string(), Some(verb)),
            _ => (instance.to_string(), None),
        };
        let Some(status) = gcp.get(&name).cloned() else {
            return json_response(
                StatusCode::NOT_FOUND,
                json!({"error": {"code": 404, "message": "not found"}}),
            );
        };
        return match verb {
            None => json_response(StatusCode::OK, json!({ "status": status })),
            Some("stop") => {
                gcp.insert(name, "TERMINATED".to_string());
                json_response(StatusCode::OK, json!({"kind": "compute#operation"}))
            }
            Some("start") => {
                gcp.insert(name, "RUNNING".to_string());
                json_response(StatusCode::OK, json!({"kind": "compute#operation"}))
            }
            Some(_) => StatusCode::BAD_REQUEST.into_response(),
        };
    }
    StatusCode::NOT_FOUND.into_response()
}

async fn start_fake_cloud() -> Result<(Arc<FakeCloud>, String), AnyError> {
    let fake = Arc::new(FakeCloud::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, format!("http://{address}")))
}

// ---------------------------------------------------------------------------------------
// Mail that is kept, not sent
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Outbox(Mutex<Vec<EmailMessage>>);

#[derive(Debug)]
struct Keeping(Arc<Outbox>);

#[async_trait]
impl MailTransport for Keeping {
    fn provider_name(&self) -> &'static str {
        "Keeping"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0 .0.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for Keeping {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Keeping(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Keeping(Arc::clone(&self.0)))
    }
}

// ---------------------------------------------------------------------------------------
// The world
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    engine: Engine,
    fake: Arc<FakeCloud>,
    outbox: Arc<Outbox>,
    project_id: Uuid,
    owner_id: Uuid,
}

fn service_of(pool: &PgPool) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    let (fake, base) = start_fake_cloud().await?;
    let project_id = Uuid::new_v4();
    let owner_id = Uuid::new_v4();
    *fake.trusted_external_id.lock() = Some(external_id_for_project(&project_id.to_string()));
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Savings', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("savings-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, 'owner@example.com', $2, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(owner_id)
    .bind(format!("usr-{}", owner_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'alerts@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(&pool)
    .await?;
    let outbox = Arc::new(Outbox::default());
    let mail = MailService::new(
        Arc::new(PgEmailStore::new(service_of(&pool))),
        Arc::new(Keeping(Arc::clone(&outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    );
    let clouds = Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "AKIASERVER".to_string(),
            secret_access_key: "server-secret".to_string(),
            session_token: None,
        },
    )?;
    let engine = Engine::new(
        pool.clone(),
        clouds,
        SECRET.to_string(),
        None,
        Some(Arc::new(mail)),
    );
    Ok(World {
        pool,
        engine,
        fake,
        outbox,
        project_id,
        owner_id,
    })
}

impl World {
    async fn account(
        &self,
        provider: &str,
        account_id: &str,
        environment: &str,
        connection_id: Option<Uuid>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudAccount" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "provider", "accountId", "cloudConnectionId", "environment")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $3, $5, $6)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(account_id)
        .bind(provider)
        .bind(connection_id)
        .bind(environment)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn connection(
        &self,
        provider: &str,
        config: Value,
        secrets: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $3, $4, $5, TRUE)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(&secrets.to_string(), SECRET))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    #[allow(clippy::too_many_arguments)]
    async fn resource(
        &self,
        name: &str,
        provider: &str,
        resource_type: &str,
        account_id: &str,
        region: &str,
        provider_resource_id: &str,
        tags: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "slug", "resourceIdentifier", "cloudProvider",
                   "cloudResourceType", "cloudAccountId", "cloudRegion", "providerResourceId",
                   "cloudTags")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $4, $5, $6, $7, $8, $9, $10)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .bind(provider)
        .bind(resource_type)
        .bind(account_id)
        .bind(region)
        .bind(provider_resource_id)
        .bind(tags)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn label(&self, resource_id: Uuid, name: &str) -> Result<(), AnyError> {
        let label_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "createdAt", "updatedAt", "version", "projectId",
                   "name", "slug", "color")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, '#000000')"#,
        )
        .bind(label_id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("label-{}", label_id.simple()))
        .execute(&self.pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(resource_id)
        .bind(label_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn schedule(
        &self,
        enabled: bool,
        last_run_summary: Option<Value>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudOffHoursSchedule" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "isEnabled", "tagKey", "tagValue", "timezone",
                   "workingDays", "startTime", "stopTime", "lastRunSummary")
               VALUES ($1, NOW(), NOW(), 1, $2, 'Office hours', $3, 'Schedule', 'office-hours',
                       'UTC', '[1,2,3,4,5]'::jsonb, '08:00', '19:00', $4)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(enabled)
        .bind(last_run_summary)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A stop a schedule made that still stands, as the release before left it.
    #[allow(clippy::too_many_arguments)]
    async fn standing_stop(
        &self,
        schedule_id: Option<Uuid>,
        account: Uuid,
        connection: Uuid,
        resource: Uuid,
        provider: &str,
        resource_id: &str,
        target: Value,
        applied_at: &str,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
                   "cloudOffHoursScheduleId", "provider", "kind", "status", "origin",
                   "environment", "resourceId", "resourceName", "undo", "monthlySavings",
                   "currency", "target", "progress", "undoProgress", "appliedAt")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, 'StopInstance', 'Applied',
                       'Schedule', 'NonProduction', $8,
                       (SELECT "name" FROM "CloudResource" WHERE "_id" = $5),
                       'Undoable', 0, 'USD', $9, '{"step":"done"}'::jsonb, '{}'::jsonb, $10)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(account)
        .bind(connection)
        .bind(resource)
        .bind(schedule_id)
        .bind(provider)
        .bind(resource_id)
        .bind(target)
        .bind(at(applied_at))
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn action_state(&self, id: Uuid) -> Result<(String, Option<String>), AnyError> {
        Ok(sqlx::query_as(
            r#"SELECT "status", "failureMessage" FROM "CloudSavingsAction" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await?)
    }

    async fn summary_of(&self, schedule_id: Uuid) -> Result<Value, AnyError> {
        let summary: Option<Value> = sqlx::query_scalar(
            r#"SELECT "lastRunSummary" FROM "CloudOffHoursSchedule" WHERE "_id" = $1"#,
        )
        .bind(schedule_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(summary.unwrap_or(Value::Null))
    }

    async fn feed_types(&self, resource_id: Uuid) -> Result<Vec<String>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "cloudResourceFeedEventType" FROM "CloudResourceFeed"
               WHERE "cloudResourceId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(resource_id)
        .fetch_all(&self.pool)
        .await?)
    }
}

async fn aws_world(pool: PgPool) -> Result<(World, Uuid, Uuid), AnyError> {
    let world = world(pool).await?;
    let connection = world
        .connection(
            "aws",
            json!({
                "authMethod": "aws-role",
                "roleArn": format!("arn:aws:iam::{AWS_ACCOUNT}:role/OneUptimeReadOnly"),
                "savingsActions": "clean-up",
            }),
            json!({}),
        )
        .await?;
    let account = world
        .account("aws", AWS_ACCOUNT, "Unknown", Some(connection))
        .await?;
    Ok((world, connection, account))
}

// ---------------------------------------------------------------------------------------
// The tests
// ---------------------------------------------------------------------------------------

/// Working hours end: the schedule stops each non-production instance and database its tag
/// picks, through the role, with the project's external id once the role is seen to
/// require it; production and resources only labels call non-production keep running.
/// Working hours begin: it starts again exactly what it stopped.
#[tokio::test]
async fn a_schedule_stops_non_production_at_night_and_starts_it_again_in_the_morning() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, _connection, _account) = aws_world(pool).await?;
    let dev = w
        .resource(
            "dev-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0aaaaaaaaaaaaaaa1",
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    let prod = w
        .resource(
            "prod-api",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0aaaaaaaaaaaaaaa2",
            json!({"Schedule": "office-hours", "env": "prod"}),
        )
        .await?;
    let labelled = w
        .resource(
            "labelled",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0aaaaaaaaaaaaaaa3",
            json!({" schedule ": " office-hours "}),
        )
        .await?;
    w.label(labelled, "Staging").await?;
    let database = w
        .resource(
            "orders-dev",
            "aws",
            "AWS::RDS::DBInstance",
            AWS_ACCOUNT,
            "us-east-1",
            &format!("arn:aws:rds:us-east-1:{AWS_ACCOUNT}:db:orders-dev"),
            json!({"Schedule": "office-hours", "Environment": "staging"}),
        )
        .await?;
    w.resource(
        "other",
        "aws",
        "AWS::EC2::Instance",
        AWS_ACCOUNT,
        "us-east-1",
        "i-0aaaaaaaaaaaaaaa4",
        json!({"Schedule": "always-on", "env": "dev"}),
    )
    .await?;
    for id in [
        "i-0aaaaaaaaaaaaaaa1",
        "i-0aaaaaaaaaaaaaaa2",
        "i-0aaaaaaaaaaaaaaa3",
        "i-0aaaaaaaaaaaaaaa4",
    ] {
        w.fake
            .ec2
            .lock()
            .insert(id.to_string(), "running".to_string());
    }
    w.fake
        .rds
        .lock()
        .insert("orders-dev".to_string(), "available".to_string());
    let schedule = w.schedule(true, None).await?;

    // Wednesday 20:00 UTC: after working hours, the schedule's first run.
    let evening = at("2026-12-16T20:00:00Z");
    w.engine.run_all_schedules(evening, None).await?;

    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa1")
            .map(String::as_str),
        Some("stopped")
    );
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa2")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa3")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa4")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.rds.lock().get("orders-dev").map(String::as_str),
        Some("stopped")
    );
    let actions = w.fake.aws_actions();
    // The role is checked once (with an id no project has), then signed in to once.
    assert_eq!(
        actions.iter().filter(|a| *a == "sts:AssumeRole").count(),
        2,
        "{actions:?}"
    );
    let sign_ins: Vec<Seen> = w
        .fake
        .seen()
        .into_iter()
        .filter(|s| s.path.starts_with("/aws/sts/"))
        .collect();
    assert_eq!(
        sign_ins
            .first()
            .and_then(|s| s.fields.get("DurationSeconds"))
            .map(String::as_str),
        Some("900")
    );
    assert_ne!(
        sign_ins
            .first()
            .and_then(|s| s.fields.get("ExternalId"))
            .cloned(),
        Some(external_id_for_project(&w.project_id.to_string()))
    );
    assert_eq!(
        sign_ins
            .get(1)
            .and_then(|s| s.fields.get("ExternalId"))
            .cloned(),
        Some(external_id_for_project(&w.project_id.to_string()))
    );
    assert!(actions.contains(&"ec2:StopInstances".to_string()));
    assert!(actions.contains(&"rds:StopDBInstance".to_string()));
    assert!(!w
        .fake
        .seen()
        .iter()
        .any(|s| s.fields.get("InstanceId.1").map(String::as_str) == Some("i-0aaaaaaaaaaaaaaa2")));

    let stops: Vec<(Uuid, String, String, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "cloudResourceId", "status", "kind", "appliedAt" FROM "CloudSavingsAction"
           WHERE "cloudOffHoursScheduleId" = $1 ORDER BY "kind""#,
    )
    .bind(schedule)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(stops.len(), 2, "{stops:?}");
    assert!(stops
        .iter()
        .all(|(_, status, _, applied)| status == "Applied" && *applied == Some(evening)));
    assert_eq!(
        stops.iter().map(|(r, ..)| *r).collect::<Vec<_>>(),
        vec![database, dev]
    );
    assert_eq!(w.feed_types(dev).await?, vec!["SavingsActionApplied"]);
    assert!(w.feed_types(prod).await?.is_empty());
    let summary = w.summary_of(schedule).await?;
    assert_eq!(summary["runningNow"], json!(false));
    assert_eq!(summary["matched"], json!(4));
    assert_eq!(summary["stopped"], json!(2));
    assert_eq!(summary["skippedProduction"], json!(1));
    assert_eq!(summary["skippedNotKnown"], json!(1));
    assert_eq!(summary["skippedNoAccess"], json!(0));
    assert_eq!(summary["nextChangeAt"], json!("2026-12-17T08:00:00.000Z"));

    // Five minutes later nothing turned: nothing is asked of the cloud.
    let asked = w.fake.seen().len();
    w.engine
        .run_all_schedules(at("2026-12-16T20:05:00Z"), None)
        .await?;
    assert_eq!(w.fake.seen().len(), asked);

    // Thursday 08:01 UTC: working hours began: both are started again.
    let morning = at("2026-12-17T08:01:00Z");
    w.engine.run_all_schedules(morning, None).await?;
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0aaaaaaaaaaaaaaa1")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(
        w.fake.rds.lock().get("orders-dev").map(String::as_str),
        Some("available")
    );
    let ended: Vec<(String, Option<f64>)> = sqlx::query_as(
        r#"SELECT "status", "savedHours"::float8 FROM "CloudSavingsAction"
           WHERE "cloudOffHoursScheduleId" = $1"#,
    )
    .bind(schedule)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(
        ended,
        vec![
            ("Ended".to_string(), Some(12.02)),
            ("Ended".to_string(), Some(12.02))
        ]
    );
    let summary = w.summary_of(schedule).await?;
    assert_eq!(summary["runningNow"], json!(true));
    assert_eq!(summary["started"], json!(2));
    assert_eq!(summary["failed"], json!(0));
    assert_eq!(summary["hoursThisMonth"], json!(24.0));
    assert_eq!(summary["nextChangeAt"], json!("2026-12-17T19:00:00.000Z"));
    Ok(())
}

/// The release before wrote `{"status":"evaluated"}` over every schedule's last run, so no
/// run knows whether its hours turned; in working hours what it stopped is started again.
/// A stop whose schedule was deleted is started at once; one whose schedule was switched
/// off, in that schedule's working hours.
#[tokio::test]
async fn stops_the_release_before_left_standing_are_started_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    // Azure, for the schedule whose last run the release before overwrote.
    let azure_connection = w
        .connection(
            "azure",
            json!({
                "tenantId": "contoso.onmicrosoft.com",
                "clientId": "11111111-2222-3333-4444-555555555555",
                "savingsActions": "clean-up",
            }),
            json!({"clientSecret": "app-secret"}),
        )
        .await?;
    let azure_account = w
        .account(
            "azure",
            SUBSCRIPTION,
            "NonProduction",
            Some(azure_connection),
        )
        .await?;
    let arm = format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/dev-rg/providers/Microsoft.Compute/virtualMachines/web-01");
    let vm = w
        .resource(
            "web-01",
            "azure",
            "Microsoft.Compute/virtualMachines",
            SUBSCRIPTION,
            "westeurope",
            &arm,
            json!({"Schedule": "office-hours"}),
        )
        .await?;
    w.fake
        .azure
        .lock()
        .insert(arm.to_lowercase(), "deallocated".to_string());
    let overwritten = w
        .schedule(true, Some(json!({"status": "evaluated"})))
        .await?;
    let azure_target = json!({
        "provider": "azure", "type": "Instance", "id": "web-01", "location": "",
        "account": SUBSCRIPTION, "resourceGroup": "dev-rg", "armId": arm,
    });
    let azure_stop = w
        .standing_stop(
            Some(overwritten),
            azure_account,
            azure_connection,
            vm,
            "azure",
            &arm,
            azure_target,
            "2026-12-16T19:00:00Z",
        )
        .await?;

    // Google Cloud, for a deleted schedule and a switched-off one.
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
    let gcp_connection = w
        .connection(
            "gcp",
            json!({"projectIds": GCP_PROJECT, "savingsActions": "clean-up"}),
            json!({"serviceAccountJson": json!({
                "type": "service_account",
                "project_id": GCP_PROJECT,
                "client_email": "savings@office-dev-1.iam.gserviceaccount.com",
                "private_key": pem,
                "token_uri": "https://oauth2.googleapis.com/token",
            }).to_string()}),
        )
        .await?;
    let gcp_account = w
        .account("gcp", GCP_PROJECT, "NonProduction", Some(gcp_connection))
        .await?;
    let mut gcp_stops = Vec::new();
    for name in ["batch-1", "batch-2"] {
        let full = format!(
            "//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/{name}"
        );
        let resource = w
            .resource(
                name,
                "gcp",
                "gce_instance",
                GCP_PROJECT,
                "us-central1",
                &full,
                json!({}),
            )
            .await?;
        w.fake.gcp.lock().insert(
            format!("projects/{GCP_PROJECT}/zones/us-central1-a/instances/{name}"),
            "TERMINATED".to_string(),
        );
        gcp_stops.push((name, resource));
    }
    let deleted = w.schedule(true, None).await?;
    sqlx::query(r#"UPDATE "CloudOffHoursSchedule" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&w.pool)
        .await?;
    let switched_off = w
        .schedule(false, Some(json!({"runningNow": false})))
        .await?;
    let mut stop_ids = Vec::new();
    for ((name, resource), schedule) in gcp_stops.iter().zip([deleted, switched_off]) {
        let target = json!({
            "provider": "gcp", "type": "Instance", "id": name, "location": "us-central1-a",
            "account": GCP_PROJECT, "gcpScope": "zone",
        });
        stop_ids.push(
            w.standing_stop(
                Some(schedule),
                gcp_account,
                gcp_connection,
                *resource,
                "gcp",
                &format!("//compute.googleapis.com/projects/{GCP_PROJECT}/zones/us-central1-a/instances/{name}"),
                target,
                "2026-12-16T19:00:00Z",
            )
            .await?,
        );
    }

    // Saturday 03:00: no schedule's working hours: only the deleted schedule's stop starts.
    w.engine
        .run_all_schedules(at("2026-12-19T03:00:00Z"), None)
        .await?;
    assert_eq!(w.action_state(stop_ids[0]).await?.0, "Ended");
    assert_eq!(w.action_state(stop_ids[1]).await?.0, "Applied");
    assert_eq!(w.action_state(azure_stop).await?.0, "Applied");
    assert_eq!(
        w.fake.writes(),
        vec![format!(
            "POST /gcp/projects/{GCP_PROJECT}/zones/us-central1-a/instances/batch-1/start"
        )]
    );

    // Monday 09:00: the switched-off schedule's stop, and the overwritten one's, start.
    w.engine
        .run_all_schedules(at("2026-12-21T09:00:00Z"), None)
        .await?;
    assert_eq!(w.action_state(stop_ids[1]).await?.0, "Ended");
    assert_eq!(w.action_state(azure_stop).await?.0, "Ended");
    assert_eq!(
        w.fake
            .azure
            .lock()
            .get(&arm.to_lowercase())
            .map(String::as_str),
        Some("running")
    );
    assert!(w.fake.writes().contains(&format!("POST /azure{arm}/start")));
    let summary = w.summary_of(overwritten).await?;
    assert_eq!(summary["runningNow"], json!(true));
    assert_eq!(summary["started"], json!(1));
    // The switched-off schedule's last run is its own to keep: nothing ran it.
    assert_eq!(
        w.summary_of(switched_off).await?,
        json!({"runningNow": false})
    );
    Ok(())
}

/// A stop that cannot be started again stays stopped, says why, and its owners are emailed:
/// once a day, however often the schedule tries.
#[tokio::test]
async fn a_stop_that_cannot_be_started_again_is_told_to_its_owners() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let resource = w
        .resource(
            "dev-worker",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0bbbbbbbbbbbbbbb1",
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResourceOwnerUser" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "userId", "cloudResourceId")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(w.project_id)
    .bind(w.owner_id)
    .bind(resource)
    .execute(&w.pool)
    .await?;
    w.fake
        .ec2
        .lock()
        .insert("i-0bbbbbbbbbbbbbbb1".to_string(), "stopped".to_string());
    // The schedule was deleted, and savings actions were turned off on the connection.
    let stop = w
        .standing_stop(
            None,
            account,
            connection,
            resource,
            "aws",
            "i-0bbbbbbbbbbbbbbb1",
            json!({"provider": "aws", "type": "Instance", "id": "i-0bbbbbbbbbbbbbbb1",
                   "location": "us-east-1", "account": AWS_ACCOUNT}),
            "2026-12-16T19:00:00Z",
        )
        .await?;
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "config" = "config" || '{"savingsActions":"off"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(connection)
    .execute(&w.pool)
    .await?;

    w.engine
        .run_all_schedules(at("2026-12-17T08:00:00Z"), None)
        .await?;
    let (status, failure) = w.action_state(stop).await?;
    assert_eq!(status, "Applied");
    assert_eq!(
        failure.as_deref(),
        Some("Undo failed: Savings actions are off on the account's cloud connection, so nothing was changed. Turn them on and run its setup command again.")
    );
    assert!(w.fake.aws_actions().is_empty(), "nothing was asked of AWS");
    assert_eq!(w.feed_types(resource).await?, vec!["SavingsActionFailed"]);
    let sent = w.outbox.0.lock().clone();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].to, "owner@example.com");
    assert_eq!(sent[0].subject, "dev-worker was not started again");
    assert!(sent[0].html.contains("Savings actions are off"));
    assert!(!sent[0].html.contains("Undo failed"));
    assert!(sent[0]
        .html
        .contains("Its schedule was deleted: OneUptime tries again every five minutes."));
    let deliveries: Vec<(String, Uuid, bool)> = sqlx::query_as(
        r#"SELECT "status", "userId", "isProjectOwner" FROM "OwnerNotificationDelivery"
           WHERE "kind" = 'CloudSavingsStartFailed' AND "eventId" = $1"#,
    )
    .bind(stop)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(deliveries, vec![("Sent".to_string(), w.owner_id, false)]);

    // Five minutes later it is tried again, and fails again: told once that day.
    w.engine
        .run_all_schedules(at("2026-12-17T08:05:00Z"), None)
        .await?;
    assert_eq!(w.feed_types(resource).await?.len(), 2);
    assert_eq!(w.outbox.0.lock().len(), 1);
    Ok(())
}

/// A role that lets OneUptime in with any external id is not used: the stop fails saying
/// so, and no instance is touched. A resource that turned production before its stop was
/// made is left running.
#[tokio::test]
async fn a_role_without_the_external_id_condition_is_refused_and_production_is_held() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    *w.fake.trusted_external_id.lock() = None;
    let resource = w
        .resource(
            "dev-batch",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0ccccccccccccccc1",
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    w.fake
        .ec2
        .lock()
        .insert("i-0ccccccccccccccc1".to_string(), "running".to_string());
    let schedule = w.schedule(true, None).await?;
    w.engine
        .run_all_schedules(at("2026-12-16T20:00:00Z"), None)
        .await?;
    let (status, failure): (String, Option<String>) = sqlx::query_as(
        r#"SELECT "status", "failureMessage" FROM "CloudSavingsAction"
           WHERE "cloudOffHoursScheduleId" = $1"#,
    )
    .bind(schedule)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(status, "Failed");
    let failure = failure.unwrap_or_default();
    assert!(
        failure.starts_with("This role lets OneUptime sign in without your project's external ID"),
        "{failure}"
    );
    assert_eq!(w.fake.aws_actions(), vec!["sts:AssumeRole".to_string()]);
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0ccccccccccccccc1")
            .map(String::as_str),
        Some("running")
    );
    assert_eq!(w.summary_of(schedule).await?["failed"], json!(1));

    // An approved stop of a resource that is production now is held before its first step.
    let held = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
               "provider", "kind", "status", "origin", "resourceId", "undo",
               "monthlySavings", "currency", "target", "progress", "undoProgress", "nextStepAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'aws', 'StopInstance', 'Applying',
                   'Rule', 'i-0ccccccccccccccc1', 'Undoable', 12.5, 'USD',
                   '{"provider":"aws","type":"Instance","id":"i-0ccccccccccccccc1","location":"us-east-1","account":"123456789012"}'::jsonb,
                   '{}'::jsonb, '{}'::jsonb, $6)"#,
    )
    .bind(held)
    .bind(w.project_id)
    .bind(account)
    .bind(connection)
    .bind(resource)
    .bind(at("2026-12-16T20:00:00Z"))
    .execute(&w.pool)
    .await?;
    sqlx::query(r#"UPDATE "CloudResource" SET "cloudTags" = '{"env":"production"}'::jsonb WHERE "_id" = $1"#)
        .bind(resource)
        .execute(&w.pool)
        .await?;
    let asked = w.fake.seen().len();
    w.engine.run_due(at("2026-12-16T20:01:00Z"), None).await?;
    let (status, _) = w.action_state(held).await?;
    assert_eq!(status, "Proposed");
    assert_eq!(w.fake.seen().len(), asked);
    assert!(w
        .feed_types(resource)
        .await?
        .contains(&"SavingsActionProposed".to_string()));
    Ok(())
}

/// A start that waits on its cloud is taken again a minute later, and finishes; one that
/// waited an hour fails, saying to check the cloud's console; a change of a kind this
/// server does not make yet fails saying so.
#[tokio::test]
async fn steps_wait_on_the_cloud_and_unported_kinds_fail_honestly() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let resource = w
        .resource(
            "dev-db",
            "aws",
            "AWS::RDS::DBInstance",
            AWS_ACCOUNT,
            "us-east-1",
            &format!("arn:aws:rds:us-east-1:{AWS_ACCOUNT}:db:dev-db"),
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .rds
        .lock()
        .insert("dev-db".to_string(), "stopping".to_string());
    let insert = |id: Uuid, kind: &'static str, status: &'static str, undo_progress: Value| {
        let pool = w.pool.clone();
        let project = w.project_id;
        async move {
            sqlx::query(
                r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                       "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
                       "provider", "kind", "status", "origin", "resourceId", "undo",
                       "monthlySavings", "currency", "target", "progress", "undoProgress",
                       "nextStepAt", "appliedAt", "approvedByUserId")
                   VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'aws', $6, $7, 'Person',
                           'dev-db', 'Undoable', 30, 'USD',
                           '{"provider":"aws","type":"Database","id":"dev-db","location":"us-east-1","account":"123456789012"}'::jsonb,
                           '{"step":"done"}'::jsonb, $8, $9, $9, NULL)"#,
            )
            .bind(id)
            .bind(project)
            .bind(account)
            .bind(connection)
            .bind(resource)
            .bind(kind)
            .bind(status)
            .bind(undo_progress)
            .bind(at("2026-12-16T10:00:00Z"))
            .execute(&pool)
            .await
        }
    };
    let waiting = Uuid::new_v4();
    insert(
        waiting,
        "StopDatabase",
        "Undoing",
        json!({"from": "Applied"}),
    )
    .await?;
    w.engine.run_due(at("2026-12-16T10:00:00Z"), None).await?;
    let (progress, next): (Value, Option<DateTime<Utc>>) = sqlx::query_as(
        r#"SELECT "undoProgress", "nextStepAt" FROM "CloudSavingsAction" WHERE "_id" = $1"#,
    )
    .bind(waiting)
    .fetch_one(&w.pool)
    .await?;
    assert_eq!(progress, json!({"from": "Applied", "waits": 1}));
    assert_eq!(next, Some(at("2026-12-16T10:01:00Z")));
    assert_eq!(w.action_state(waiting).await?.0, "Undoing");

    // It stopped: the next step starts it, and the change is undone.
    w.fake
        .rds
        .lock()
        .insert("dev-db".to_string(), "stopped".to_string());
    w.engine.run_due(at("2026-12-16T10:01:00Z"), None).await?;
    assert_eq!(w.action_state(waiting).await?.0, "Undone");
    assert!(w
        .fake
        .aws_actions()
        .contains(&"rds:StartDBInstance".to_string()));
    assert_eq!(w.feed_types(resource).await?, vec!["SavingsActionUndone"]);

    // Waited an hour already: failed, back to made.
    w.fake
        .rds
        .lock()
        .insert("dev-db".to_string(), "stopping".to_string());
    let stuck = Uuid::new_v4();
    insert(
        stuck,
        "StopDatabase",
        "Undoing",
        json!({"from": "Applied", "waits": 60}),
    )
    .await?;
    w.engine.run_due(at("2026-12-16T11:00:00Z"), None).await?;
    let (status, failure) = w.action_state(stuck).await?;
    assert_eq!(status, "Applied");
    assert_eq!(
        failure.as_deref(),
        Some("Undo failed: Waiting for database dev-db to stop. It did not finish within an hour, so OneUptime stopped waiting; check it in your cloud's console.")
    );

    // A resize left half made by the release before: failed honestly, nothing asked.
    let resize = Uuid::new_v4();
    insert(resize, "ResizeDatabase", "Applying", json!({})).await?;
    sqlx::query(
        r#"UPDATE "CloudConnection" SET "config" = "config" || '{"savingsActions":"resize"}'::jsonb
           WHERE "_id" = $1"#,
    )
    .bind(connection)
    .execute(&w.pool)
    .await?;
    let asked = w.fake.seen().len();
    w.engine.run_due(at("2026-12-16T11:01:00Z"), None).await?;
    let (status, failure) = w.action_state(resize).await?;
    assert_eq!(status, "Failed");
    assert!(
        failure
            .as_deref()
            .unwrap_or("")
            .contains("does not make a change of this kind yet (ResizeDatabase)"),
        "{failure:?}"
    );
    // Refused before anything was asked of AWS.
    assert_eq!(w.fake.seen().len(), asked);
    Ok(())
}

/// A start a schedule claimed is its own to step: the step job does not take it at the
/// same time (a second step would find the machine already starting and could record the
/// stop as never made), unless the claimer died and its lease ran out.
#[tokio::test]
async fn a_claimed_start_is_left_to_its_claimer_until_the_lease_runs_out() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (w, connection, account) = aws_world(pool).await?;
    let resource = w
        .resource(
            "dev-cache",
            "aws",
            "AWS::EC2::Instance",
            AWS_ACCOUNT,
            "us-east-1",
            "i-0ddddddddddddddd1",
            json!({"env": "dev"}),
        )
        .await?;
    w.fake
        .ec2
        .lock()
        .insert("i-0ddddddddddddddd1".to_string(), "stopped".to_string());
    let schedule = w.schedule(true, Some(json!({"runningNow": false}))).await?;
    let stop = w
        .standing_stop(
            Some(schedule),
            account,
            connection,
            resource,
            "aws",
            "i-0ddddddddddddddd1",
            json!({"provider": "aws", "type": "Instance", "id": "i-0ddddddddddddddd1",
                   "location": "us-east-1", "account": AWS_ACCOUNT}),
            "2026-12-16T19:00:00Z",
        )
        .await?;
    assert!(
        w.engine
            .claim_start(stop, at("2026-12-17T08:00:00Z"))
            .await?
    );
    assert!(
        !w.engine
            .claim_start(stop, at("2026-12-17T08:00:00Z"))
            .await?
    );
    assert_eq!(w.engine.run_due(at("2026-12-17T08:00:00Z"), None).await?, 0);
    assert_eq!(w.engine.run_due(at("2026-12-17T08:04:59Z"), None).await?, 0);
    assert!(w.fake.seen().is_empty());
    // The claimer died: five minutes on, the step job takes it.
    assert_eq!(w.engine.run_due(at("2026-12-17T08:05:00Z"), None).await?, 1);
    assert_eq!(w.action_state(stop).await?.0, "Ended");
    assert_eq!(
        w.fake
            .ec2
            .lock()
            .get("i-0ddddddddddddddd1")
            .map(String::as_str),
        Some("running")
    );
    Ok(())
}

/// The server's registry runs this crate's executors for the two jobs, not the stubs that
/// wrote over every schedule's last run.
#[tokio::test]
async fn the_server_runs_the_savings_jobs_with_these_executors() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool.clone()).await?;
    let schedule = w.schedule(false, Some(json!({"runningNow": true}))).await?;
    let deps = ExecutorDeps::new(
        pool.clone(),
        service_of(&pool),
        Arc::new(LocalCacheBackend::new(64)),
    );
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps);
    for job in [
        "CloudSavings:RunOffHoursSchedules",
        "CloudSavings:StepActions",
    ] {
        let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
        let ctx = WorkerJobContext::new(job, spec.queue, json!({}), JobDeadline::none());
        let ran = registry
            .resolve(spec)
            .execute(spec, &ctx)
            .await
            .map_err(|e| format!("{job}: {e:?}"))?;
        assert_eq!(ran.records_processed, 0, "{job}");
    }
    assert_eq!(w.summary_of(schedule).await?, json!({"runningNow": true}));
    Ok(())
}
