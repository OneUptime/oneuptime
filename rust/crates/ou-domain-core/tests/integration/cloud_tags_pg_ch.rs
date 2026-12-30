//! Required cloud tags on a test PostgreSQL and ClickHouse (#14468).
//!
//! `Cloud:WatchCloudTags`, run as the worker runs it: a resource its account's connection
//! listed after the account's first full listing and that lacks a required tag becomes a
//! finding; who created it is read from the account's change log; its creator and owners who
//! may read the project's cloud resources are emailed (once an hour), an alert is raised where
//! the project asks; a finding whose resource was tagged meanwhile is closed, untold; one whose
//! creator is not known is told after it waited, to the project's owners when nobody owns it;
//! an alert that could not be raised is raised by the next run, and only then does the resource
//! count as told; one that the server held back, as it opened none by itself, is raised with the
//! next notice once it does (#20674); and each account's resources are counted once a day.
//!
//! `POST /cloud-required-tag/coverage` answers what Cloud > Tags reads, as the caller may read
//! the accounts and the resources. Each test checks what was written, sent and answered.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    PermissionScope, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_tags::routes::{routes, CoverageRoutesState};
use ou_domain_core::cloud_tags::watcher::WATCH_CLOUD_TAGS_JOB;
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_jobs::PgJobQueue;
use ou_model_hooks::{register_model_hooks as register_base_model_hooks, ModelHookDeps};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_workers::catalog::{find_job_spec, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::testing::run_owed_notices;
use ou_workers::{ExecutorDeps, WorkerRuntime};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SIGNING: &str = "cloud-tags-test-signing";
const ACCOUNT: &str = "111111111111";

// ---------------------------------------------------------------------------------------
// Mail that is kept, not sent
// ---------------------------------------------------------------------------------------

#[derive(Debug, Default)]
struct Outbox(Mutex<Vec<EmailMessage>>);

impl Outbox {
    fn to(&self, address: &str) -> Vec<EmailMessage> {
        self.0
            .lock()
            .iter()
            .filter(|message| message.to == address)
            .cloned()
            .collect()
    }

    fn count(&self) -> usize {
        self.0.lock().len()
    }
}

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
        _timeout: Option<StdDuration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Keeping(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Keeping(Arc::clone(&self.0)))
    }
}

// ---------------------------------------------------------------------------------------
// The project
// ---------------------------------------------------------------------------------------

async fn team(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    permission: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(format!("team-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("_id", "projectId", "teamId", "permission", "scope", "isBlockPermission", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, 'All', FALSE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(id)
    .bind(permission)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn person(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    name: &str,
    email: &str,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "name", "email", "slug", "isEmailVerified", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(email)
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project, its mail settings and its cloud connection.
async fn project(pool: &PgPool) -> Result<(Uuid, Uuid), AnyError> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Acme', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project)
    .bind(format!("acme-{}", project.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalConfig" ("_id", "createdAt", "updatedAt", "version",
               "emailServerType", "smtpHost", "smtpPort", "smtpFromEmail", "smtpFromName")
           VALUES ($1, NOW(), NOW(), 1, 'Custom SMTP', 'smtp.example.com', 587,
                   'tags@example.com', 'OneUptime')
           ON CONFLICT ("_id") DO UPDATE SET
               "emailServerType" = EXCLUDED."emailServerType", "smtpHost" = EXCLUDED."smtpHost",
               "smtpPort" = EXCLUDED."smtpPort", "smtpFromEmail" = EXCLUDED."smtpFromEmail",
               "smtpFromName" = EXCLUDED."smtpFromName""#,
    )
    .bind(Uuid::nil())
    .execute(pool)
    .await?;
    let connection = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'AWS', 'aws', 'x', NOW(), NOW())"#,
    )
    .bind(connection)
    .bind(project)
    .execute(pool)
    .await?;
    Ok((project, connection))
}

async fn account(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    account_id: &str,
    listed_at: Option<DateTime<Utc>>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "version", "projectId", "name", "provider", "accountId",
               "inventoryListedAt", "costSummary", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, 'aws', $4, $5, $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(account_id)
    .bind(listed_at)
    .bind(json!({"state": "reading", "currency": "USD", "monthToDate": 0}))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn required_tag(
    pool: &PgPool,
    project: Uuid,
    key: &str,
    allowed: Value,
    account: Option<Uuid>,
    description: Option<&str>,
    created_at: DateTime<Utc>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "CloudRequiredTag" ("_id", "version", "projectId", "tagKey", "allowedValues",
               "cloudAccountId", "description", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $7)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(key)
    .bind(allowed)
    .bind(account)
    .bind(description)
    .bind(created_at)
    .execute(pool)
    .await?;
    Ok(())
}

/// A resource as the account's connection lists it.
struct Listed<'a> {
    name: &'a str,
    resource_type: &'a str,
    provider_resource_id: String,
    tags: Value,
    created_at: DateTime<Utc>,
}

async fn resource(
    pool: &PgPool,
    project: Uuid,
    connection: Uuid,
    account_id: &str,
    listed: Listed<'_>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudRegion", "cloudAccountId", "cloudResourceKind", "cloudResourceType",
               "providerResourceId", "cloudConnectionId", "cloudTags", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, 'aws', 'us-east-1', $6, 'resource', $7, $8, $9, $10, $11, $11)"#,
    )
    .bind(id)
    .bind(project)
    .bind(listed.name)
    .bind(format!("res-{}", id.simple()))
    .bind(format!("aws:{}", id.simple()))
    .bind(account_id)
    .bind(listed.resource_type)
    .bind(&listed.provider_resource_id)
    .bind(connection)
    .bind(listed.tags)
    .bind(listed.created_at)
    .execute(pool)
    .await?;
    Ok(id)
}

/// The project asks for an alert of new resources without their tags: its setting's row.
async fn asks_for_alerts(pool: &PgPool, project: Uuid) -> Result<Uuid, AnyError> {
    for (name, order, created, resolved) in
        [("Created", 1, true, false), ("Resolved", 2, false, true)]
    {
        sqlx::query(
            r#"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                   "isCreatedState", "isAcknowledgedState", "isResolvedState")
               VALUES ($1, 1, $2, $3, '#f59e0b', $4, $5, FALSE, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(name)
        .bind(order)
        .bind(created)
        .bind(resolved)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2, 'Low', $3, '#64748b', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(format!("s-{}", project.simple()))
    .execute(pool)
    .await?;
    let setting = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudTagSetting" ("_id", "version", "projectId", "raiseAlert", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, TRUE, NOW(), NOW())"#,
    )
    .bind(setting)
    .bind(project)
    .execute(pool)
    .await?;
    Ok(setting)
}

/// What the watcher found, and when it last told of it, is an hour longer ago.
async fn let_an_hour_pass(pool: &PgPool, setting: Uuid) -> TestResult {
    sqlx::query(r#"UPDATE "CloudTagFinding" SET "foundAt" = "foundAt" - interval '1 hour'"#)
        .execute(pool)
        .await?;
    let earlier = (Utc::now() - Duration::hours(2)).to_rfc3339_opts(SecondsFormat::Millis, true);
    sqlx::query(
        r#"UPDATE "CloudTagSetting"
           SET "watchState" = jsonb_set("watchState", '{lastDigestAt}', to_jsonb($2::text))
           WHERE "_id" = $1"#,
    )
    .bind(setting)
    .bind(earlier)
    .execute(pool)
    .await?;
    Ok(())
}

fn arn(kind: &str, account_id: &str, id: &str) -> String {
    format!("arn:aws:{kind}:us-east-1:{account_id}:{id}")
}

fn ch_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.9f").to_string()
}

async fn insert(clickhouse: &ClickHouseClient, table: &str, rows: &[Value]) -> TestResult {
    let mut body = String::new();
    for row in rows {
        body.push_str(&row.to_string());
        body.push('\n');
    }
    clickhouse
        .insert_json_each_row_bytes(table, body.as_bytes())
        .await?;
    Ok(())
}

/// A change the account's activity log recorded, as the cloud connection keeps it.
fn change_event(
    project: Uuid,
    at: DateTime<Utc>,
    operation: &str,
    actor: &str,
    names: &str,
) -> Value {
    json!({
        "projectId": project.to_string(),
        "primaryEntityId": null,
        "primaryEntityType": null,
        "time": ch_time(at),
        "eventType": "config-change",
        "title": operation,
        "description": null,
        "attributes": {
            "oneuptime.change.source": "cloud",
            "oneuptime.change.status": "succeeded",
            "cloud.provider": "aws",
            "oneuptime.cloud.operation": operation,
            "oneuptime.cloud.actor": actor,
            "oneuptime.cloud.resource_ids": names,
        },
        "retentionDate": (at + Duration::days(30)).format("%Y-%m-%d %H:%M:%S").to_string(),
        "_id": Uuid::new_v4().to_string(),
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    })
}

/// One day's cost of a resource, as the cost reader writes it.
fn cost(
    project: Uuid,
    account: Uuid,
    account_id: &str,
    resource_id: &str,
    amount: f64,
    tags: Value,
) -> Value {
    let day = format!("{} 00:00:00", Utc::now().format("%Y-%m-%d"));
    json!({
        "projectId": project.to_string(),
        "cloudAccountId": account.to_string(),
        "cloudConnectionId": "",
        "provider": "aws",
        "accountId": account_id,
        "day": day,
        "service": "Amazon Elastic Compute Cloud",
        "region": "us-east-1",
        "resourceId": resource_id,
        "cost": amount,
        "amortizedCost": amount,
        "netCost": amount,
        "currency": "USD",
        "costInUsd": amount,
        "amortizedCostInUsd": amount,
        "netCostInUsd": amount,
        "readAt": day,
        "tags": tags,
        "_id": Uuid::new_v4().to_string(),
        "createdAt": day,
    })
}

fn mail_service(service: &Arc<PgService>, outbox: &Arc<Outbox>) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(PgEmailStore::new(Arc::clone(service))),
        Arc::new(Keeping(Arc::clone(outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    ))
}

/// The stores the job is given, with the hooks alerts are created through.
async fn deps_for(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    outbox: &Arc<Outbox>,
) -> Result<ExecutorDeps, AnyError> {
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let mut hooks = PgHookRegistry::new();
    register_base_model_hooks(
        &mut hooks,
        &ModelHookDeps::default().with_postgres(pool.clone()),
    )?;
    register_model_hooks(
        &mut hooks,
        &IncidentsHookDeps::default().with_postgres(pool.clone()),
    )?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ));
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    Ok(
        ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache.clone())
            .with_pubsub(cache)
            .with_env(EnvSource::from_pairs([
                ("HOST", "oneuptime.example.com"),
                ("HTTP_PROTOCOL", "https"),
            ]))
            .with_mail_service(mail_service(&service, outbox))
            .with_clickhouse(clickhouse.clone()),
    )
}

/// Runs the job as the worker does: `ou-workers`' executors, then `ou-domain-core`'s, which
/// take it over by name.
async fn run_job(
    deps: &ExecutorDeps,
) -> Result<Result<JobExecutionResult, HandlerError>, AnyError> {
    let (stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_core::register_executors(&mut registry, deps);
    let spec = find_job_spec(WATCH_CLOUD_TAGS_JOB, false).ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(
        WATCH_CLOUD_TAGS_JOB,
        spec.queue,
        json!({}),
        JobDeadline::none(),
    );
    let result = registry.resolve(spec).execute(spec, &ctx).await;
    assert_eq!(
        stub.execution_count(WATCH_CLOUD_TAGS_JOB),
        0,
        "the stub ran"
    );
    Ok(result)
}

/// Tells people what the job wrote down that they are owed: what failed.
async fn tell(deps: &ExecutorDeps) -> Result<Vec<String>, AnyError> {
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    ou_workers::register_executors(&mut registry, deps);
    ou_domain_core::register_executors(&mut registry, deps);
    Ok(run_owed_notices(&registry, &deps.pool).await?)
}

/// A finding as the watcher wrote it.
#[derive(Debug)]
struct Finding {
    missing: Value,
    creator_actor: Option<String>,
    creator_user_id: Option<Uuid>,
    notified: bool,
    resolved: bool,
    cloud_account_id: Option<Uuid>,
}

async fn findings(pool: &PgPool, project: Uuid) -> Result<Vec<(Uuid, Finding)>, AnyError> {
    let rows = sqlx::query(
        r#"SELECT "cloudResourceId", "missingTags", "creatorActor", "creatorUserId",
                  "notifiedAt" IS NOT NULL AS "notified", "resolvedAt" IS NOT NULL AS "resolved", "cloudAccountId"
           FROM "CloudTagFinding" WHERE "projectId" = $1 ORDER BY "foundAt", "_id""#,
    )
    .bind(project)
    .fetch_all(pool)
    .await?;
    let mut found = Vec::new();
    for row in rows {
        found.push((
            row.try_get("cloudResourceId")?,
            Finding {
                missing: row
                    .try_get::<Option<Value>, _>("missingTags")?
                    .unwrap_or(Value::Null),
                creator_actor: row.try_get("creatorActor")?,
                creator_user_id: row.try_get("creatorUserId")?,
                notified: row.try_get("notified")?,
                resolved: row.try_get("resolved")?,
                cloud_account_id: row.try_get("cloudAccountId")?,
            },
        ));
    }
    Ok(found)
}

fn finding_of(found: &[(Uuid, Finding)], resource: Uuid) -> Result<&Finding, AnyError> {
    found
        .iter()
        .find(|(id, _)| *id == resource)
        .map(|(_, finding)| finding)
        .ok_or_else(|| format!("no finding of {resource}: {found:?}").into())
}

// ---------------------------------------------------------------------------------------
// The job
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn new_resources_without_their_tags_are_found_told_closed_and_counted() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let now = Utc::now();
    let (project, connection) = project(&pool).await?;

    // Who is in the project: its owner, Alice who created a VM, Bob of the team that owns
    // it, and Sam, who owns it too but reads no cloud resources.
    let owners = team(&pool, project, "Owners", "ProjectOwner").await?;
    let viewers = team(&pool, project, "Viewers", "CloudViewer").await?;
    let payments = team(&pool, project, "Payments", "CloudMember").await?;
    let support = team(&pool, project, "Support", "ReadIncident").await?;
    let olivia = person(&pool, project, owners, "Olivia Owner", "olivia@example.com").await?;
    let alice = person(&pool, project, viewers, "Alice Admin", "alice@example.com").await?;
    let _bob = person(&pool, project, payments, "Bob Payments", "bob@example.com").await?;
    let sam = person(&pool, project, support, "Sam Support", "sam@example.com").await?;
    let _ = olivia;

    // The account was first listed in full 20 hours ago; the project required its tags
    // two days ago - every account its team, and this account its environment.
    let prod = account(
        &pool,
        project,
        "prod",
        ACCOUNT,
        Some(now - Duration::hours(20)),
    )
    .await?;
    required_tag(
        &pool,
        project,
        "team",
        json!(["payments", "search"]),
        None,
        Some("Who pays for it."),
        now - Duration::days(2),
    )
    .await?;
    required_tag(
        &pool,
        project,
        "env",
        json!(["prod"]),
        Some(prod),
        None,
        now - Duration::days(2),
    )
    .await?;

    let listed_now = now - Duration::minutes(10);
    let web = resource(
        &pool,
        project,
        connection,
        ACCOUNT,
        Listed {
            name: "web-1",
            resource_type: "AWS::EC2::Instance",
            provider_resource_id: arn("ec2", ACCOUNT, "instance/i-0aaaaaaaaaaaaaaa1"),
            tags: json!({}),
            created_at: listed_now,
        },
    )
    .await?;
    let tagged = resource(
        &pool,
        project,
        connection,
        ACCOUNT,
        Listed {
            name: "web-2",
            resource_type: "AWS::EC2::Instance",
            provider_resource_id: arn("ec2", ACCOUNT, "instance/i-0aaaaaaaaaaaaaaa2"),
            tags: json!({"Team": "search", "env": "prod"}),
            created_at: listed_now,
        },
    )
    .await?;
    let db = resource(
        &pool,
        project,
        connection,
        ACCOUNT,
        Listed {
            name: "db-1",
            resource_type: "AWS::RDS::DBInstance",
            provider_resource_id: arn("rds", ACCOUNT, "db:db-1"),
            tags: json!({"team": "billing"}),
            created_at: listed_now,
        },
    )
    .await?;
    // Listed in the account's first full listing: not new.
    let old = resource(
        &pool,
        project,
        connection,
        ACCOUNT,
        Listed {
            name: "legacy-1",
            resource_type: "AWS::S3::Bucket",
            provider_resource_id: arn("s3", "", ":legacy-bucket"),
            tags: json!({}),
            created_at: now - Duration::hours(22),
        },
    )
    .await?;
    for (owner_table, column, owner) in [
        ("CloudResourceOwnerTeam", "teamId", payments),
        ("CloudResourceOwnerUser", "userId", sam),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{owner_table}" ("_id", "version", "projectId", "cloudResourceId", "{column}", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#
        )))
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(web)
        .bind(owner)
        .execute(&pool)
        .await?;
    }
    // The project asks for an alert, paging its on-call policy.
    let setting = asks_for_alerts(&pool, project).await?;
    let policy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Cloud on call', $3)"#,
    )
    .bind(policy)
    .bind(project)
    .bind(format!("ocp-{}", policy.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudTagSettingOnCallDutyPolicy" ("cloudTagSettingId", "onCallDutyPolicyId") VALUES ($1, $2)"#,
    )
    .bind(setting)
    .bind(policy)
    .execute(&pool)
    .await?;

    // CloudTrail says Alice ran the VM; someone else only tagged it.
    insert(
        &clickhouse,
        "ChangeEventV1Local",
        &[
            change_event(
                project,
                listed_now - Duration::minutes(1),
                "ec2:CreateTags",
                "tagger@example.com",
                "i-0aaaaaaaaaaaaaaa1",
            ),
            change_event(
                project,
                listed_now - Duration::minutes(2),
                "ec2:RunInstances",
                "AWSReservedSSO_Admin_0abc/Alice@Example.com",
                "r-0123\ni-0aaaaaaaaaaaaaaa1",
            ),
        ],
    )
    .await?;

    let outbox = Arc::new(Outbox::default());
    let deps = deps_for(&pool, &clickhouse, &outbox).await?;
    let ran = run_job(&deps)
        .await?
        .map_err(|e| format!("first run: {e}"))?;
    assert_eq!(ran.records_processed, 1, "{}", ran.summary);
    assert!(
        ran.summary.contains("1 to tell people of"),
        "{}",
        ran.summary
    );

    // The alert cannot be raised at first: the emails do not wait for it, and the VM does not
    // count as told before the next run raised it.
    for (from, to, failures) in [
        ("AlertSeverity", "AlertSeverityAway", 1),
        ("AlertSeverityAway", "AlertSeverity", 0),
    ] {
        assert!(!finding_of(&findings(&pool, project).await?, web)?.notified);
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"ALTER TABLE "{from}" RENAME TO "{to}""#
        )))
        .execute(&pool)
        .await?;
        let failed = tell(&deps).await?;
        assert_eq!(failed.len(), failures, "{failed:?}");
        assert_eq!(outbox.count(), 2, "{:?}", outbox.0.lock());
    }

    // The VM and the database lack tags; the tagged VM and the old bucket are no findings.
    let found = findings(&pool, project).await?;
    assert_eq!(found.len(), 2, "{found:?}");
    assert!(found.iter().all(|(id, _)| *id != tagged && *id != old));
    let vm = finding_of(&found, web)?;
    assert_eq!(vm.cloud_account_id, Some(prod));
    assert_eq!(
        vm.creator_actor.as_deref(),
        Some("AWSReservedSSO_Admin_0abc/Alice@Example.com")
    );
    assert_eq!(vm.creator_user_id, Some(alice));
    assert!(vm.notified);
    assert_eq!(
        vm.missing,
        json!([
            {"key": "env", "problem": "missing",
             "suggestion": {"key": "env", "value": "prod", "source": "only-allowed-value"},
             "command": format!("aws resourcegroupstaggingapi tag-resources --region us-east-1 --resource-arn-list {} --tags env=prod", arn("ec2", ACCOUNT, "instance/i-0aaaaaaaaaaaaaaa1"))},
            {"key": "team", "problem": "missing",
             "suggestion": {"key": "team", "value": "payments", "source": "owner-team", "detail": "Payments"},
             "command": format!("aws resourcegroupstaggingapi tag-resources --region us-east-1 --resource-arn-list {} --tags team=payments", arn("ec2", ACCOUNT, "instance/i-0aaaaaaaaaaaaaaa1"))},
        ])
    );
    // Nobody knows who made the database yet: it waits for its creator.
    let database = finding_of(&found, db)?;
    assert!(!database.notified && database.creator_actor.is_none());
    assert_eq!(
        database.missing.get(1).and_then(|item| item.get("value")),
        Some(&json!("billing")),
        "{}",
        database.missing
    );

    // Its creator and the owner team's member are emailed; Sam, who reads no cloud
    // resources, and the project's owner, who need not answer for an owned resource, are not.
    assert_eq!(outbox.count(), 2, "{:?}", outbox.0.lock());
    assert!(outbox.to("sam@example.com").is_empty());
    assert!(outbox.to("olivia@example.com").is_empty());
    for address in ["alice@example.com", "bob@example.com"] {
        let [email] = outbox
            .to(address)
            .try_into()
            .map_err(|_| format!("one email to {address}"))?;
        assert_eq!(
            email.subject,
            "A new cloud resource is missing required tags: web-1"
        );
        for words in [
            "<b>web-1 (EC2 Instance, AWS account prod)</b>",
            "Created by AWSReservedSSO_Admin_0abc/Alice@Example.com.",
            "Missing: env, suggested: prod (from the only value allowed); team, suggested: payments (from its owner team, Payments).",
            "To tag it: <code>aws resourcegroupstaggingapi tag-resources",
            "What the tags are for: <br/> team: Who pays for it.",
        ] {
            assert!(email.html.contains(words), "{address}: {words}\n{}", email.html);
        }
        assert!(
            email.html.contains(&format!(
                "https://oneuptime.example.com/dashboard/{project}/cloud/tags"
            )),
            "{}",
            email.html
        );
    }

    // One alert for the account, paging the project's policy.
    let alerts: Vec<(Uuid, String, Option<String>)> = sqlx::query_as(
        r#"SELECT "_id", "title", "seriesFingerprint" FROM "Alert" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let [(alert, title, fingerprint)] = alerts.as_slice() else {
        return Err(format!("one alert, not {alerts:?}").into());
    };
    assert_eq!(
        title,
        "A new cloud resource is missing required tags: web-1"
    );
    assert!(
        fingerprint
            .as_deref()
            .is_some_and(|f| f.starts_with(&format!("cloud-required-tags:{prod}:"))),
        "{fingerprint:?}"
    );
    let paged: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "onCallDutyPolicyId" FROM "AlertOnCallDutyPolicy" WHERE "alertId" = $1"#,
    )
    .bind(alert)
    .fetch_all(&pool)
    .await?;
    assert_eq!(paged, vec![policy]);

    // The account's resources are counted for the day: four listed, the tagged VM carries
    // every tag, and each tag is counted.
    let counted: Vec<(i32, i32, Option<Value>)> = sqlx::query_as(
        r#"SELECT "resourceCount", "coveredCount", "keyCounts" FROM "CloudTagCoverageDay" WHERE "cloudAccountId" = $1"#,
    )
    .bind(prod)
    .fetch_all(&pool)
    .await?;
    assert_eq!(counted, vec![(4, 1, Some(json!({"env": 1, "team": 1})))]);

    // The database is tagged meanwhile: its finding is closed, and nobody is told of it.
    sqlx::query(r#"UPDATE "CloudResource" SET "cloudTags" = $2 WHERE "_id" = $1"#)
        .bind(db)
        .bind(json!({"team": "Payments", "ENV": "prod"}))
        .execute(&pool)
        .await?;
    // A new cache nobody owns, whose creator the change log does not name.
    let cache = resource(
        &pool,
        project,
        connection,
        ACCOUNT,
        Listed {
            name: "cache-1",
            resource_type: "AWS::ElastiCache::CacheCluster",
            provider_resource_id: arn("elasticache", ACCOUNT, "cluster:cache-1"),
            tags: json!({"team": "search"}),
            created_at: now - Duration::minutes(5),
        },
    )
    .await?;
    let ran = run_job(&deps)
        .await?
        .map_err(|e| format!("second run: {e}"))?;
    assert_eq!(ran.records_processed, 1, "{}", ran.summary);
    assert!(tell(&deps).await?.is_empty());
    let found = findings(&pool, project).await?;
    assert_eq!(found.len(), 3, "{found:?}");
    let database = finding_of(&found, db)?;
    assert!(database.resolved && !database.notified, "{database:?}");
    assert!(!finding_of(&found, cache)?.notified);
    assert_eq!(
        outbox.count(),
        2,
        "a new finding waits for its creator, and the hour"
    );

    // An hour on, the cache waited long enough for its creator: the project's owner, as
    // nobody owns it, is told without one.
    let_an_hour_pass(&pool, setting).await?;
    let ran = run_job(&deps)
        .await?
        .map_err(|e| format!("third run: {e}"))?;
    assert_eq!(ran.records_processed, 1, "{}", ran.summary);
    assert!(tell(&deps).await?.is_empty());
    let [email] = outbox
        .to("olivia@example.com")
        .try_into()
        .map_err(|_| "one email to the project's owner")?;
    assert_eq!(
        email.subject,
        "A new cloud resource is missing required tags: cache-1"
    );
    assert!(
        email
            .html
            .contains("Missing: env, suggested: prod (from the only value allowed)."),
        "{}",
        email.html
    );
    assert!(!email.html.contains("Created by"), "{}", email.html);
    assert_eq!(outbox.count(), 3);
    assert!(finding_of(&findings(&pool, project).await?, cache)?.notified);
    let kept: Value =
        sqlx::query_scalar(r#"SELECT "watchState" FROM "CloudTagSetting" WHERE "_id" = $1"#)
            .bind(setting)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        kept["lastCountedDay"],
        json!(now.format("%Y-%m-%d").to_string())
    );
    assert!(kept["accounts"][prod.to_string()].is_string(), "{kept}");
    Ok(())
}

/// While the server opens no alert by itself people are emailed as ever, and the alert is raised
/// with the next notice once it opens them again: of the resources that lack their tags still.
#[tokio::test]
async fn an_alert_that_was_held_back_is_raised_once_the_server_opens_alerts_again() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let now = Utc::now();
    let (project, connection) = project(&pool).await?;
    let owners = team(&pool, project, "Owners", "ProjectOwner").await?;
    person(&pool, project, owners, "Olivia Owner", "olivia@example.com").await?;
    let listed_at = Some(now - Duration::hours(20));
    account(&pool, project, "prod", ACCOUNT, listed_at).await?;
    let required_at = now - Duration::days(2);
    required_tag(&pool, project, "team", json!([]), None, None, required_at).await?;
    let setting = asks_for_alerts(&pool, project).await?;
    let new_vm = |name: &'static str| {
        let listed = Listed {
            name,
            resource_type: "AWS::EC2::Instance",
            provider_resource_id: arn("ec2", ACCOUNT, &format!("instance/{name}")),
            tags: json!({}),
            created_at: now - Duration::minutes(10),
        };
        resource(&pool, project, connection, ACCOUNT, listed)
    };
    let titles = || {
        sqlx::query_scalar::<_, String>(r#"SELECT "title" FROM "Alert" WHERE "projectId" = $1"#)
            .bind(project)
            .fetch_all(&pool)
    };
    let outbox = Arc::new(Outbox::default());
    let deps = deps_for(&pool, &clickhouse, &outbox).await?;
    let no_alerts = deps.clone().with_env(EnvSource::from_pairs([
        ("HOST", "oneuptime.example.com"),
        ("DISABLE_AUTOMATIC_ALERT_CREATION", "true"),
    ]));

    // Each is found by one run, and told by the next, an hour later.
    let tagged = new_vm("web-1").await?;
    run_job(&no_alerts).await??;
    let_an_hour_pass(&pool, setting).await?;
    new_vm("web-2").await?;
    for told in 1..=2 {
        run_job(&no_alerts).await??;
        assert!(tell(&no_alerts).await?.is_empty());
        assert_eq!(outbox.to("olivia@example.com").len(), told);
        let_an_hour_pass(&pool, setting).await?;
    }
    assert!(titles().await?.is_empty());
    let found = findings(&pool, project).await?;
    assert!(found.iter().all(|(_, finding)| finding.notified));

    sqlx::query(r#"UPDATE "CloudResource" SET "cloudTags" = $2 WHERE "_id" = $1"#)
        .bind(tagged)
        .bind(json!({"team": "search"}))
        .execute(&pool)
        .await?;
    for _ in 0..2 {
        run_job(&deps).await??;
        assert!(tell(&deps).await?.is_empty());
        assert_eq!(
            titles().await?,
            ["A new cloud resource is missing required tags: web-2"]
        );
        assert_eq!(outbox.count(), 2, "{:?}", outbox.0.lock());
        let_an_hour_pass(&pool, setting).await?;
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The coverage route
// ---------------------------------------------------------------------------------------

fn grant(permission: &str) -> UserPermission {
    UserPermission {
        permission: permission.to_string(),
        label_ids: Vec::new(),
        is_block_permission: false,
        scope: None::<PermissionScope>,
        team_id: None,
        team_name: None,
    }
}

fn bearer(
    resolver: &InMemoryAuthResolver,
    project: Uuid,
    user: Uuid,
    permission: &str,
) -> Result<String, AnyError> {
    resolver.set_user_global_permissions(
        user.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project.to_string()],
            global_permissions: Vec::new(),
        },
    );
    resolver.set_user_tenant_permissions(
        user.to_string(),
        project.to_string(),
        UserTenantAccessPermission {
            permissions: vec![grant(permission)],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    let token = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: user.to_string(),
        session_id: None,
        is_master_admin: false,
        exp: None,
    })?;
    Ok(format!("Bearer {token}"))
}

async fn post(
    router: &Router,
    authorization: Option<&str>,
    project: Uuid,
    body: Value,
) -> Result<(StatusCode, Value), AnyError> {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/cloud-required-tag/coverage")
        .header("tenantid", project.to_string())
        .header("content-type", "application/json");
    if let Some(authorization) = authorization {
        request = request.header("authorization", authorization);
    }
    let response = router
        .clone()
        .oneshot(request.body(Body::from(body.to_string()))?)
        .await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

/// The coverage route of a server the project is on, and who signs its readers in.
fn coverage_routes(
    pool: &PgPool,
    clickhouse: &ClickHouseClient,
    project: Uuid,
) -> (Arc<InMemoryAuthResolver>, Router) {
    let resolver = Arc::new(InMemoryAuthResolver::new(SIGNING));
    resolver.add_project(ProjectAuthState {
        project_id: project.to_string(),
        is_blocked: false,
        current_plan: None,
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let router = routes(Arc::new(CoverageRoutesState {
        auth: resolver.clone(),
        pool: pool.clone(),
        service: Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        )),
        clickhouse: Some(clickhouse.clone()),
    }));
    (resolver, router)
}

#[tokio::test]
async fn the_coverage_route_answers_what_cloud_tags_reads_as_the_reader_may() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let now = Utc::now();
    let (project, connection) = project(&pool).await?;
    let prod = account(
        &pool,
        project,
        "prod",
        ACCOUNT,
        Some(now - Duration::days(3)),
    )
    .await?;
    let data = account(
        &pool,
        project,
        "data",
        "222222222222",
        Some(now - Duration::days(3)),
    )
    .await?;
    required_tag(
        &pool,
        project,
        "team",
        json!(["payments", "search"]),
        None,
        None,
        now - Duration::days(2),
    )
    .await?;
    required_tag(
        &pool,
        project,
        "env",
        json!(["prod"]),
        Some(prod),
        None,
        now - Duration::days(2),
    )
    .await?;

    let untagged_vm = arn("ec2", ACCOUNT, "instance/i-0bbbbbbbbbbbbbbb1");
    let tagged_vm = arn("ec2", ACCOUNT, "instance/i-0bbbbbbbbbbbbbbb2");
    let data_tagged = arn("ec2", "222222222222", "instance/i-0ccccccccccccccc1");
    let data_untagged = arn("ec2", "222222222222", "instance/i-0ccccccccccccccc2");
    let listed = now - Duration::days(1);
    let mut ids = Vec::new();
    for (name, id, tags, account_id) in [
        ("api-1", &untagged_vm, json!({}), ACCOUNT),
        (
            "api-2",
            &tagged_vm,
            json!({"team": "search", "env": "prod"}),
            ACCOUNT,
        ),
        (
            "etl-1",
            &data_tagged,
            json!({"Team": "search"}),
            "222222222222",
        ),
        (
            "etl-2",
            &data_untagged,
            json!({"owner": "x"}),
            "222222222222",
        ),
    ] {
        ids.push(
            resource(
                &pool,
                project,
                connection,
                account_id,
                Listed {
                    name,
                    resource_type: "AWS::EC2::Instance",
                    provider_resource_id: id.clone(),
                    tags,
                    created_at: listed,
                },
            )
            .await?,
        );
    }
    insert(
        &clickhouse,
        "CloudCostV1Local",
        &[
            cost(project, prod, ACCOUNT, &untagged_vm, 30.0, json!({})),
            cost(
                project,
                prod,
                ACCOUNT,
                &tagged_vm,
                10.0,
                json!({"team": "search", "env": "prod"}),
            ),
            cost(
                project,
                data,
                "222222222222",
                &data_tagged,
                5.0,
                json!({"Team": "search"}),
            ),
            cost(
                project,
                data,
                "222222222222",
                &data_untagged,
                20.0,
                json!({}),
            ),
            // Another project's cost, which no reader of this one reads.
            cost(
                Uuid::new_v4(),
                prod,
                ACCOUNT,
                &untagged_vm,
                999.0,
                json!({}),
            ),
        ],
    )
    .await?;
    let today = now
        .date_naive()
        .and_hms_opt(0, 0, 0)
        .map(|day| day.and_utc())
        .ok_or("today")?;
    sqlx::query(
        r#"INSERT INTO "CloudTagCoverageDay" ("_id", "version", "projectId", "cloudAccountId", "day", "resourceCount", "coveredCount", "keyCounts", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, 2, 1, '{}', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(prod)
    .bind(today)
    .execute(&pool)
    .await?;

    let viewers = team(&pool, project, "Viewers", "CloudViewer").await?;
    let support = team(&pool, project, "Support", "ReadIncident").await?;
    let vera = person(&pool, project, viewers, "Vera Viewer", "vera@example.com").await?;
    let sam = person(&pool, project, support, "Sam Support", "sam@example.com").await?;
    let (resolver, router) = coverage_routes(&pool, &clickhouse, project);
    let vera = bearer(&resolver, project, vera, "CloudViewer")?;
    let sam = bearer(&resolver, project, sam, "ReadIncident")?;

    let (status, coverage) = post(&router, Some(&vera), project, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{coverage}");
    assert_eq!(coverage["hasRules"], json!(true));
    assert_eq!(
        coverage["requiredTags"],
        json!([
            {"key": "team", "allowedValues": ["payments", "search"], "cloudAccountId": null},
            {"key": "env", "allowedValues": ["prod"], "cloudAccountId": prod.to_string()},
        ])
    );
    assert_eq!(coverage["currency"], json!("USD"));
    assert_eq!(coverage["periodDays"], json!(30));
    let accounts = coverage["accounts"].as_array().ok_or("accounts")?;
    // As every list without an order of its own: what was added last comes first.
    let listed: Vec<_> = accounts.iter().map(|it| &it["cloudAccountId"]).collect();
    assert_eq!(listed, [&json!(data.to_string()), &json!(prod.to_string())]);
    let of = |id: Uuid| {
        accounts
            .iter()
            .find(|account| account["cloudAccountId"] == json!(id.to_string()))
            .cloned()
            .unwrap_or(Value::Null)
    };
    let prod_coverage = of(prod);
    assert_eq!(prod_coverage["keys"], json!(["env", "team"]));
    assert_eq!(prod_coverage["spendState"], json!("measured"));
    assert_eq!(
        prod_coverage["spend"],
        json!({"all": {"covered": 10, "total": 40}, "byKey": {"env": {"covered": 10, "total": 40}, "team": {"covered": 10, "total": 40}}})
    );
    assert_eq!(
        prod_coverage["resources"],
        json!({"all": {"covered": 1, "total": 2}, "byKey": {"env": {"covered": 1, "total": 2}, "team": {"covered": 1, "total": 2}}})
    );
    // The data account requires only the project's tag: its tagged VM is covered.
    let data_coverage = of(data);
    assert_eq!(data_coverage["keys"], json!(["team"]));
    assert_eq!(
        data_coverage["spend"]["all"],
        json!({"covered": 5, "total": 25})
    );
    assert_eq!(
        data_coverage["resources"]["all"],
        json!({"covered": 1, "total": 2})
    );
    assert_eq!(
        coverage["total"],
        json!({
            "spend": {"all": {"covered": 15, "total": 65}, "byKey": {"env": {"covered": 10, "total": 40}, "team": {"covered": 15, "total": 65}}},
            "resources": {"all": {"covered": 2, "total": 4}, "byKey": {"env": {"covered": 1, "total": 2}, "team": {"covered": 2, "total": 4}}},
        })
    );
    let trend = coverage["trend"].as_array().ok_or("trend")?;
    assert_eq!(trend.len(), 12);
    let this_week = trend.last().ok_or("this week")?;
    assert_eq!(this_week["spend"], json!({"covered": 15, "total": 65}));
    assert_eq!(this_week["resources"], json!({"covered": 1, "total": 2}));
    assert_eq!(
        trend.first().map(|point| point["spend"].clone()),
        Some(Value::Null)
    );
    // The costliest untagged resource first, each with what it lacks and how to tag it.
    assert_eq!(coverage["untaggedCount"], json!(2));
    let untagged = coverage["untagged"].as_array().ok_or("untagged")?;
    let names: Vec<&str> = untagged
        .iter()
        .filter_map(|item| item["name"].as_str())
        .collect();
    assert_eq!(names, ["api-1", "etl-2"]);
    let first = untagged.first().ok_or("first")?;
    assert_eq!(
        first["cloudResourceId"],
        json!(ids.first().map(Uuid::to_string))
    );
    assert_eq!(first["spend"], json!(30));
    assert_eq!(first["accountName"], json!("prod"));
    assert_eq!(first["type"], json!("AWS::EC2::Instance"));
    assert_eq!(first["declaredCode"], Value::Null);
    assert_eq!(
        first["missing"],
        json!([
            {"key": "env", "problem": "missing",
             "suggestion": {"key": "env", "value": "prod", "source": "only-allowed-value"},
             "command": format!("aws resourcegroupstaggingapi tag-resources --region us-east-1 --resource-arn-list {untagged_vm} --tags env=prod")},
            {"key": "team", "problem": "missing"},
        ])
    );

    // One account's page counts only it, by its own tags.
    let (status, one) = post(
        &router,
        Some(&vera),
        project,
        json!({"cloudAccountId": data.to_string()}),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{one}");
    assert_eq!(
        one["requiredTags"],
        json!([{"key": "team", "allowedValues": ["payments", "search"], "cloudAccountId": null}])
    );
    assert_eq!(one["accounts"].as_array().map(Vec::len), Some(1));
    assert_eq!(one["untagged"][0]["name"], json!("etl-2"));
    assert_eq!(one["untaggedCount"], json!(1));

    // A reader of no cloud records is refused; so are no one and a malformed account.
    let (status, refused) = post(&router, Some(&sam), project, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    let (status, refused) = post(&router, None, project, json!({})).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED, "{refused}");
    let (status, refused) = post(
        &router,
        Some(&vera),
        project,
        json!({"cloudAccountId": "nope"}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{refused}");
    assert!(
        refused["message"]
            .as_str()
            .unwrap_or_default()
            .starts_with("Invalid ID format: \"nope\""),
        "{refused}"
    );
    Ok(())
}

/// Thousands of resources lack a tag and most of them cost nothing, while thousands of tagged
/// ones cost money. The list begins with the costliest that lack one, whichever the database
/// names first (#19412).
#[tokio::test]
async fn the_costliest_of_thousands_of_untagged_resources_come_first() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["CloudCostV1"]).await?);
    let listed = Utc::now() - Duration::days(1);
    let (project, connection) = project(&pool).await?;
    let prod = account(&pool, project, "prod", ACCOUNT, Some(listed)).await?;
    required_tag(&pool, project, "team", json!([]), None, None, listed).await?;
    // 2,100 machines with their tag, then 2,500 security groups without.
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudRegion", "cloudAccountId", "cloudResourceKind", "cloudResourceType",
               "providerResourceId", "cloudConnectionId", "cloudTags", "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1, 'many-' || n, 'many-' || n, 'aws:many-' || n, 'aws',
                  'us-east-1', $2, 'resource', 'AWS::EC2::Instance', $3 || n, $4,
                  CASE WHEN n <= 2100 THEN '{"team": "search"}'::jsonb ELSE '{}'::jsonb END, $5, $5
           FROM generate_series(1, 4600) AS n"#,
    )
    .bind(project)
    .bind(ACCOUNT)
    .bind(arn("ec2", ACCOUNT, "many/"))
    .bind(connection)
    .bind(listed)
    .execute(&pool)
    .await?;
    let mut costs: Vec<Value> = (1..=2100)
        .map(|n| {
            let id = arn("ec2", ACCOUNT, &format!("many/{n}"));
            cost(project, prod, ACCOUNT, &id, 5.0, json!({"team": "search"}))
        })
        .collect();
    for (name, amount) in [("small", 1.0), ("large", 90.0)] {
        let id = arn("ec2", ACCOUNT, &format!("instance/{name}"));
        costs.push(cost(project, prod, ACCOUNT, &id, amount, json!({})));
        let machine = Listed {
            name,
            resource_type: "AWS::EC2::Instance",
            provider_resource_id: id,
            tags: json!({}),
            created_at: listed,
        };
        resource(&pool, project, connection, ACCOUNT, machine).await?;
    }
    insert(&clickhouse, "CloudCostV1Local", &costs).await?;

    let viewers = team(&pool, project, "Viewers", "CloudViewer").await?;
    let vera = person(&pool, project, viewers, "Vera Viewer", "vera@example.com").await?;
    let (resolver, router) = coverage_routes(&pool, &clickhouse, project);
    let vera = bearer(&resolver, project, vera, "CloudViewer")?;
    let (status, coverage) = post(&router, Some(&vera), project, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{coverage}");
    assert_eq!(coverage["untaggedCount"], json!(2502));
    let untagged = coverage["untagged"].as_array().ok_or("untagged")?;
    assert_eq!(untagged.len(), 50);
    assert_eq!(untagged[0]["name"], json!("large"));
    assert_eq!(untagged[0]["spend"], json!(90));
    assert_eq!(untagged[1]["name"], json!("small"));
    assert_eq!(untagged[1]["spend"], json!(1));
    // The rest cost nothing.
    assert!(untagged.iter().skip(2).all(|item| item["spend"].is_null()));
    Ok(())
}
