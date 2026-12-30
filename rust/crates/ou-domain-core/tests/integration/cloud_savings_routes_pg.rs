//! The savings routes behind the Dashboard's buttons (`/api/cloud-savings/*`) on a test
//! database, against a fake cloud on 127.0.0.1, and the AWS role setup
//! (`GET /api/cloud-connection/aws-role-setup`) against a fake STS. Each test checks what
//! was answered, what was written - the change's row, its transitions, the timelines'
//! lines - what the cloud was asked, and who is refused.

use async_trait::async_trait;
use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_config::EnvSource;
use ou_db_pg::server_products::{
    product_off_message, OffProduct, ProductKey, ServerProductOffReason,
};
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::cloud_savings::actions::{
    DISMISS_REASON_REQUIRED, PULL_REQUEST_NOT_SERVED_MESSAGE,
};
use ou_domain_core::cloud_savings::api::ROUTE_REFUSED_MESSAGE;
use ou_domain_core::cloud_savings::aws::{external_id_for_project, AwsKeys};
use ou_domain_core::cloud_savings::clouds::{AwsIdentity, Clouds};
use ou_domain_core::cloud_savings::code_fix::{
    SavingsCodeTasks, NOT_DECLARED_IN_CODE, NO_REPOSITORY_FOUND,
};
use ou_domain_core::network_inventory::OPERATE_CLOUD_REFUSED_MESSAGE;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::state::InMemoryCoreStore;
use ou_domain_core::{
    build_router, CoreDomainConfig, CoreDomainState, CoreStore, AUTHENTICATION_REQUIRED_MESSAGE,
};
use ou_notifications::aws_credentials::{
    AwsChainOptions, AwsDefaultCredentialChain, AwsEnvironment,
};
use ou_notifications::aws_sts::{AwsCredentials, AwsStsClient};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_security::ManualClock;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const SECRET: &str = "cloud-savings-routes-test-secret";
const JWT_SECRET: &str = "cloud-savings-routes-jwt-secret";
const AWS_ACCOUNT: &str = "123456789012";
const INSTANCE: &str = "i-0aaaaaaaaaaaaaaa1";
const SNAPSHOT: &str = "snap-0bbbbbbbbbbbbbbb1";
/// A Wednesday, in the schedule's working hours.
const NOW: &str = "2026-12-16T12:00:00Z";

fn at(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .map(|d| d.with_timezone(&Utc))
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// The fake cloud: AWS's STS and EC2
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Seen {
    path: String,
    fields: HashMap<String, String>,
    /// The session it was signed with.
    session: String,
}

#[derive(Default)]
struct FakeCloud {
    seen: Mutex<Vec<Seen>>,
    /// Who a key is, as GetCallerIdentity answers: `(account, arn)`; `None` refuses.
    identity: Mutex<Option<(String, String)>>,
    /// The external id the customer's role trusts.
    trusted_external_id: Mutex<Option<String>>,
    ec2: Mutex<HashMap<String, String>>,
    /// An instance's type; "t3.micro" when not set.
    ec2_types: Mutex<HashMap<String, String>>,
    /// A snapshot's state: "completed", ...
    snapshots: Mutex<HashMap<String, String>>,
    /// How many sessions the role that the server runs as was given: "server-1", ...
    server_sessions: Mutex<usize>,
}

impl FakeCloud {
    /// The AWS actions asked, in order: "sts:AssumeRole", "ec2:StopInstances", ...
    fn aws_actions(&self) -> Vec<String> {
        self.seen
            .lock()
            .iter()
            .filter_map(|s| {
                let service = s.path.strip_prefix("/aws/")?.split('/').next()?.to_string();
                Some(format!("{service}:{}", s.fields.get("Action")?))
            })
            .collect()
    }

    /// The EC2 and RDS actions asked, in order: what changes or reads the resources.
    fn resource_actions(&self) -> Vec<String> {
        self.aws_actions()
            .into_iter()
            .filter(|action| !action.starts_with("sts:"))
            .collect()
    }

    /// The paths GetCallerIdentity was asked at.
    fn identity_asks(&self) -> Vec<String> {
        self.seen
            .lock()
            .iter()
            .filter(|s| s.fields.get("Action").map(String::as_str) == Some("GetCallerIdentity"))
            .map(|s| s.path.clone())
            .collect()
    }

    /// The session of each request, in order.
    fn sessions(&self) -> Vec<String> {
        let seen = self.seen.lock();
        seen.iter().map(|asked| asked.session.clone()).collect()
    }

    fn instance_state(&self, id: &str) -> Option<String> {
        self.ec2.lock().get(id).cloned()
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

/// The first session of the role that the server runs as: AWS ended it.
const ENDED_SESSION: &str = "server-1";

async fn handle(
    State(fake): State<Arc<FakeCloud>>,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = uri.path().to_string();
    if path == "/server-role" {
        let mut given = fake.server_sessions.lock();
        *given += 1;
        let name = format!("server-{given}");
        return Json(json!({
            "AccessKeyId": name, "SecretAccessKey": "server-secret", "Token": name,
            "Expiration": "2099-01-01T00:00:00Z",
        }))
        .into_response();
    }
    let fields: HashMap<String, String> = url::form_urlencoded::parse(&body).into_owned().collect();
    let session = headers.get("x-amz-security-token");
    let session = session.and_then(|it| it.to_str().ok()).unwrap_or_default();
    fake.seen.lock().push(Seen {
        path: path.clone(),
        fields: fields.clone(),
        session: session.to_string(),
    });
    if session == ENDED_SESSION {
        return aws_error(
            StatusCode::FORBIDDEN,
            "ExpiredToken",
            "The security token included in the request is expired",
        );
    }
    let action = fields.get("Action").cloned().unwrap_or_default();
    if path.starts_with("/aws/sts/") {
        if action == "GetCallerIdentity" {
            return match fake.identity.lock().clone() {
                Some((account, arn)) => xml(
                    StatusCode::OK,
                    format!("<GetCallerIdentityResponse><GetCallerIdentityResult><Arn>{arn}</Arn><UserId>AIDAEXAMPLE</UserId><Account>{account}</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"),
                ),
                None => aws_error(
                    StatusCode::FORBIDDEN,
                    "InvalidClientTokenId",
                    "The security token included in the request is invalid.",
                ),
            };
        }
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
    if path.starts_with("/aws/ec2/") && action.contains("Snapshot") {
        let id = fields
            .get("SnapshotId.1")
            .or_else(|| fields.get("SnapshotId"))
            .cloned()
            .unwrap_or_default();
        let mut snapshots = fake.snapshots.lock();
        let Some(state) = snapshots.get(&id).cloned() else {
            return aws_error(
                StatusCode::BAD_REQUEST,
                "InvalidSnapshot.NotFound",
                "The snapshot does not exist.",
            );
        };
        return match action.as_str() {
            "DescribeSnapshots" => xml(
                StatusCode::OK,
                format!("<DescribeSnapshotsResponse><snapshotSet><item><snapshotId>{id}</snapshotId><status>{state}</status></item></snapshotSet></DescribeSnapshotsResponse>"),
            ),
            "DeleteSnapshot" => {
                snapshots.remove(&id);
                xml(
                    StatusCode::OK,
                    "<DeleteSnapshotResponse><return>true</return></DeleteSnapshotResponse>"
                        .to_string(),
                )
            }
            _ => aws_error(StatusCode::BAD_REQUEST, "InvalidAction", "unknown"),
        };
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
        let instance_type = fake
            .ec2_types
            .lock()
            .get(&id)
            .cloned()
            .unwrap_or_else(|| "t3.micro".to_string());
        return match action.as_str() {
            "DescribeInstances" => xml(
                StatusCode::OK,
                format!("<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>{id}</instanceId><instanceState><code>16</code><name>{state}</name></instanceState><instanceType>{instance_type}</instanceType></item></instancesSet></item></reservationSet></DescribeInstancesResponse>"),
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

/// The clouds at `base`, for a server that runs as a role.
fn clouds_as_a_role(base: &str) -> Result<Clouds, AnyError> {
    let environment = BTreeMap::from([(
        "AWS_CONTAINER_CREDENTIALS_FULL_URI".to_string(),
        format!("{base}/server-role"),
    )]);
    let mut sts = AwsStsClient::default();
    sts.chain = Arc::new(AwsDefaultCredentialChain::new(AwsChainOptions {
        env: AwsEnvironment::Given(environment),
        ..AwsChainOptions::default()
    }));
    let identity = AwsIdentity::Server(Arc::new(EnvSource::new()), Arc::new(sts));
    Ok(Clouds::local_as(base, identity)?)
}

fn server_keys() -> AwsKeys {
    AwsKeys {
        access_key_id: "AKIASERVER".to_string(),
        secret_access_key: "server-secret".to_string(),
        session_token: None,
    }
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

/// The server's mail, set up to send through SMTP, kept in `outbox` instead.
async fn keeping_mail(pool: &PgPool, outbox: &Arc<Outbox>) -> Result<Arc<MailService>, AnyError> {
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
    .execute(pool)
    .await?;
    let store = PgEmailStore::new(Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: SECRET.to_string(),
            ..PgServiceConfig::default()
        },
    )));
    Ok(Arc::new(MailService::new(
        Arc::new(store),
        Arc::new(Keeping(Arc::clone(outbox))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings {
            branding: None,
            is_billing_enabled: false,
            server_support_email: None,
            year: None,
        },
        "https://oneuptime.example.com/admin".to_string(),
    )))
}

// ---------------------------------------------------------------------------------------
// People and requests
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Person {
    id: Uuid,
    jwt: Option<String>,
}

/// Signs in the people of a project: each with the permissions given.
fn resolver_of(
    project_id: Uuid,
    people: &[(Uuid, &[&str])],
) -> Result<(Arc<InMemoryAuthResolver>, Vec<Person>), AnyError> {
    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    let signed_in = people
        .iter()
        .map(|(id, permissions)| sign_in(&resolver, project_id, *id, permissions))
        .collect::<Result<Vec<Person>, AnyError>>()?;
    Ok((resolver, signed_in))
}

/// Signs a person in to the project, with the permissions given.
fn sign_in(
    resolver: &InMemoryAuthResolver,
    project_id: Uuid,
    id: Uuid,
    permissions: &[&str],
) -> Result<Person, AnyError> {
    let permissions = permissions.iter().copied().map(UserPermission::allow);
    sign_in_holding(resolver, project_id, id, permissions.collect())
}

fn sign_in_holding(
    resolver: &InMemoryAuthResolver,
    project_id: Uuid,
    id: Uuid,
    permissions: Vec<UserPermission>,
) -> Result<Person, AnyError> {
    resolver.set_user_global_permissions(
        id.to_string(),
        UserGlobalAccessPermission {
            project_ids: vec![project_id.to_string()],
            global_permissions: vec!["User".to_string()],
        },
    );
    resolver.set_user_tenant_permissions(
        id.to_string(),
        project_id.to_string(),
        UserTenantAccessPermission {
            is_sso_sign_in_awaited: false,
            permissions,
        },
        Vec::new(),
    );
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: id.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?;
    Ok(Person { id, jwt: Some(jwt) })
}

/// Adds a person to the server.
async fn add_user(pool: &PgPool, id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "email", "name", "slug", "isEmailVerified",
               "createdAt", "updatedAt", "version")
           VALUES ($1, $2, $3, $4, TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(id)
    .bind(format!("{}@example.com", id.simple()))
    .bind(name)
    .bind(format!("usr-{}", id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn send(
    app: &Router,
    method: Method,
    path: &str,
    who: &Person,
    project_id: Uuid,
    body: Option<Value>,
) -> Result<(StatusCode, Value), AnyError> {
    let mut builder = Request::builder()
        .method(method)
        .uri(path)
        .header(HEADER_PROJECT_ID, project_id.to_string());
    if let Some(jwt) = &who.jwt {
        builder = builder.header("cookie", format!("user-token={jwt}"));
    }
    let request = match body {
        Some(body) => builder
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?,
        None => builder.body(Body::empty())?,
    };
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    let value = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, value))
}

fn message_of(answer: &Value) -> String {
    answer
        .get("message")
        .or_else(|| answer.get("error"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

// ---------------------------------------------------------------------------------------
// The world
// ---------------------------------------------------------------------------------------

struct World {
    pool: PgPool,
    app: Router,
    fake: Arc<FakeCloud>,
    project_id: Uuid,
    owner: Person,
    member: Person,
    viewer: Person,
    account: Uuid,
    connection: Uuid,
    /// The server's clock: moved on between one press and the next.
    clock: Arc<ManualClock>,
    resolver: Arc<InMemoryAuthResolver>,
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    world_with(pool, |_| {}).await
}

/// A project with an AWS account read through a role whose Savings actions are "clean-up",
/// its owner (Project Owner), a member (Project Member) and a viewer (Viewer); the server
/// reads `NOW` off its clock and reaches the fake cloud.
async fn world_with(
    pool: PgPool,
    customize: impl FnOnce(&mut CoreDomainState),
) -> Result<World, AnyError> {
    let clouds = |base: &str| Ok(Clouds::local(base, server_keys())?);
    world_as(pool, clouds, customize).await
}

/// The same, with the `clouds` that a server reaches at the fake one's address.
async fn world_as(
    pool: PgPool,
    clouds: impl FnOnce(&str) -> Result<Clouds, AnyError>,
    customize: impl FnOnce(&mut CoreDomainState),
) -> Result<World, AnyError> {
    let (fake, base) = start_fake_cloud().await?;
    let project_id = Uuid::new_v4();
    *fake.trusted_external_id.lock() = Some(external_id_for_project(&project_id.to_string()));
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
           VALUES ($1, 'Savings', $2, NOW(), NOW(), 1)"#,
    )
    .bind(project_id)
    .bind(format!("savings-{}", project_id.simple()))
    .execute(&pool)
    .await?;
    let ids = [Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4()];
    for (id, name) in ids
        .iter()
        .zip(["Olivia Owner", "Max Member", "Vera Viewer"])
    {
        add_user(&pool, *id, name).await?;
    }
    let (resolver, people) = resolver_of(
        project_id,
        &[
            (ids[0], &["ProjectOwner"]),
            (ids[1], &["ProjectMember"]),
            (ids[2], &["Viewer"]),
        ],
    )?;
    let [owner, member, viewer] =
        <[Person; 3]>::try_from(people).map_err(|_| "three people were signed in")?;
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        resolver.clone(),
        Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>,
    );
    let clock = Arc::new(ManualClock::new(
        u64::try_from(at(NOW).timestamp_millis()).unwrap_or_default(),
    ));
    state.clock = clock.clone();
    state.clouds = Some(clouds(&base)?);
    customize(&mut state);
    let app = build_router(Arc::new(state));
    let connection = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "name", "provider", "config", "secrets", "isEnabled")
           VALUES ($1, NOW(), NOW(), 1, $2, 'AWS', 'aws', $3, $4, TRUE)"#,
    )
    .bind(connection)
    .bind(project_id)
    .bind(json!({
        "authMethod": "aws-role",
        "roleArn": format!("arn:aws:iam::{AWS_ACCOUNT}:role/OneUptimeReadOnly"),
        "savingsActions": "clean-up",
    }))
    .bind(ou_crypto::encrypt(&json!({}).to_string(), SECRET))
    .execute(&pool)
    .await?;
    let account = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudAccount" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "name", "provider", "accountId", "cloudConnectionId", "environment")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, 'aws', $3, $4, 'Unknown')"#,
    )
    .bind(account)
    .bind(project_id)
    .bind(AWS_ACCOUNT)
    .bind(connection)
    .execute(&pool)
    .await?;
    Ok(World {
        pool,
        app,
        fake,
        project_id,
        owner,
        member,
        viewer,
        account,
        connection,
        clock,
        resolver,
    })
}

impl World {
    /// Another person of the project, who holds these permissions.
    async fn person(&self, permissions: &[&str]) -> Result<Person, AnyError> {
        let id = Uuid::new_v4();
        add_user(&self.pool, id, "Pat Person").await?;
        sign_in(&self.resolver, self.project_id, id, permissions)
    }

    async fn post(
        &self,
        who: &Person,
        path: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), AnyError> {
        send(
            &self.app,
            Method::POST,
            path,
            who,
            self.project_id,
            Some(body),
        )
        .await
    }

    /// An EC2 instance in the account, running in the fake cloud.
    async fn instance(&self, name: &str, id: &str, tags: Value) -> Result<Uuid, AnyError> {
        let resource = self.resource(name, "AWS::EC2::Instance", id, tags).await?;
        self.fake
            .ec2
            .lock()
            .insert(id.to_string(), "running".to_string());
        Ok(resource)
    }

    async fn resource(
        &self,
        name: &str,
        resource_type: &str,
        provider_resource_id: &str,
        tags: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "name", "slug", "resourceIdentifier", "cloudProvider",
                   "cloudResourceType", "cloudAccountId", "cloudRegion", "providerResourceId",
                   "cloudTags")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $4, 'aws', $5, $6, 'us-east-1', $7, $8)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .bind(resource_type)
        .bind(AWS_ACCOUNT)
        .bind(provider_resource_id)
        .bind(tags)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A saving the recommender made about a resource.
    #[allow(clippy::too_many_arguments)]
    async fn saving(
        &self,
        resource: Option<Uuid>,
        resource_id: &str,
        kind: &str,
        action: &str,
        current: Option<&str>,
        recommended: Option<&str>,
        monthly_savings: f64,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudCostRecommendation" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "cloudAccountId", "cloudResourceId", "provider",
                   "recommendationId", "region", "resourceId", "resourceType", "resourceName",
                   "kind", "action", "currentConfiguration", "recommendedConfiguration",
                   "monthlySavings", "currency", "source")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, 'aws', $5, 'us-east-1', $6,
                       'AWS::EC2::Instance', $6, $7, $8, $9, $10, $11, 'USD',
                       'aws-cost-optimization-hub')"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(self.account)
        .bind(resource)
        .bind(format!("rec-{}", id.simple()))
        .bind(resource_id)
        .bind(kind)
        .bind(action)
        .bind(current)
        .bind(recommended)
        .bind(monthly_savings)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Makes `person` an owner of the resource.
    async fn owned_by(&self, resource: Uuid, person: &Person) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "CloudResourceOwnerUser" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "userId", "cloudResourceId")
               VALUES ($1, NOW(), NOW(), 1, $2, $3, $4)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id)
        .bind(person.id)
        .bind(resource)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn row(&self, id: Uuid) -> Result<Value, AnyError> {
        let row: Option<Value> = sqlx::query_scalar(
            r#"SELECT jsonb_build_object(
                   'status', "status", 'origin', "origin", 'kind', "kind",
                   'environment', "environment", 'resourceName', "resourceName",
                   'resourceId', "resourceId", 'monthlySavings', "monthlySavings"::float8,
                   'undo', "undo", 'requestedByUserId', "requestedByUserId",
                   'firstApprovedByUserId', "firstApprovedByUserId",
                   'approvedByUserId', "approvedByUserId", 'undoneByUserId', "undoneByUserId",
                   'dismissedByUserId', "dismissedByUserId", 'dismissReason', "dismissReason",
                   'cloudConnectionId', "cloudConnectionId", 'target', "target",
                   'undoProgress', "undoProgress")
               FROM "CloudSavingsAction" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        row.ok_or_else(|| format!("no change {id}").into())
    }

    async fn changes(&self) -> Result<i64, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "CloudSavingsAction" WHERE "projectId" = $1"#,
        )
        .bind(self.project_id)
        .fetch_one(&self.pool)
        .await?)
    }

    /// The resource's timeline: (event type, line, who), oldest first.
    async fn feed(&self, resource: Uuid) -> Result<Vec<(String, String, Option<Uuid>)>, AnyError> {
        Ok(sqlx::query_as(
            r#"SELECT "cloudResourceFeedEventType", "feedInfoInMarkdown", "userId"
               FROM "CloudResourceFeed"
               WHERE "cloudResourceId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(resource)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The account's timeline: its event types, oldest first.
    async fn account_feed(&self) -> Result<Vec<String>, AnyError> {
        Ok(sqlx::query_scalar(
            r#"SELECT "cloudAccountFeedEventType" FROM "CloudAccountFeed"
               WHERE "cloudAccountId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(self.account)
        .fetch_all(&self.pool)
        .await?)
    }
}

/// A change made before, as the strip reads it.
struct Past<'a> {
    status: &'a str,
    origin: &'a str,
    measurement: Option<&'a str>,
    monthly: f64,
    realised: Option<f64>,
    currency: &'a str,
    applied: Option<&'a str>,
    undone: Option<&'a str>,
    ended: Option<&'a str>,
    updated: &'a str,
    resource: Option<Uuid>,
}

impl Default for Past<'_> {
    fn default() -> Self {
        Self {
            status: "Applied",
            origin: "Person",
            measurement: None,
            monthly: 0.0,
            realised: None,
            currency: "USD",
            applied: None,
            undone: None,
            ended: None,
            updated: "2026-12-10T00:00:00Z",
            resource: None,
        }
    }
}

impl World {
    async fn past(&self, row: &Past<'_>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
                   "projectId", "cloudAccountId", "cloudResourceId", "provider", "kind",
                   "status", "origin", "resourceId", "undo", "monthlySavings", "currency",
                   "measurement", "realisedMonthlySavings", "appliedAt", "undoneAt", "endedAt")
               VALUES ($1, $2, $2, 1, $3, $4, $5, 'aws', 'StopInstance', $6, $7, $8,
                       'Undoable', $9, $10, $11, $12, $13, $14, $15)"#,
        )
        .bind(Uuid::new_v4())
        .bind(at(row.updated))
        .bind(self.project_id)
        .bind(self.account)
        .bind(row.resource)
        .bind(row.status)
        .bind(row.origin)
        .bind(INSTANCE)
        .bind(row.monthly)
        .bind(row.currency)
        .bind(row.measurement)
        .bind(row.realised)
        .bind(row.applied.map(at))
        .bind(row.undone.map(at))
        .bind(row.ended.map(at))
        .execute(&self.pool)
        .await?;
        Ok(())
    }
}

fn id_of(answer: &Value, key: &str) -> Result<Uuid, AnyError> {
    let text = answer
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("no {key} in {answer}"))?;
    Ok(Uuid::parse_str(text)?)
}

// ---------------------------------------------------------------------------------------
// Apply, approve, undo
// ---------------------------------------------------------------------------------------

/// A project owner presses Apply on an idle instance nobody owns: the dialog offers the
/// stop, the stop is made at once in the cloud through the role, and Undo starts it again.
#[tokio::test]
async fn an_owner_applies_a_stop_at_once_and_undoes_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let resource = w
        .instance("dev-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    let saving = w
        .saving(Some(resource), INSTANCE, "idle", "Stop", None, None, 42.5)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });

    let (status, offer) = w
        .post(&w.owner, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{offer}");
    assert_eq!(
        offer,
        json!({
            "cloudCostRecommendationId": saving.to_string(),
            "provider": "aws",
            "resourceName": "dev-api",
            "resourceId": INSTANCE,
            "resourceType": "AWS::EC2::Instance",
            "region": "us-east-1",
            "cloudResourceId": resource.to_string(),
            "monthlySavings": 42.5,
            "currency": "USD",
            "kind": "StopInstance",
            "restarts": false,
            "undo": "Undoable",
            "connectionState": "Ready",
            "cloudConnectionId": w.connection.to_string(),
            "savingsActionsAccess": "clean-up",
            "environment": "NonProduction",
            "environmentSource": "Tag",
            "owners": [],
            "ownerTeams": [],
            "approvedBy": "admins",
            "canApprove": true,
            "canRequest": true,
            "needsTwoApprovals": false,
        })
    );

    let (status, applied) = w
        .post(&w.owner, "/api/cloud-savings/apply", body.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{applied}");
    let change = id_of(&applied, "actionId")?;
    assert_eq!(
        applied,
        json!({
            "actionId": change.to_string(),
            "status": "Applied",
            "summary": format!("Stopped instance {INSTANCE}. Its disks are kept, and it can be started again."),
        })
    );
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("stopped"));
    let actions = w.fake.aws_actions();
    assert!(
        actions.contains(&"sts:AssumeRole".to_string()),
        "{actions:?}"
    );
    assert_eq!(
        actions.iter().filter(|a| *a == "ec2:StopInstances").count(),
        1,
        "{actions:?}"
    );
    let row = w.row(change).await?;
    assert_eq!(row["status"], "Applied");
    assert_eq!(row["origin"], "Person");
    assert_eq!(row["kind"], "StopInstance");
    assert_eq!(row["environment"], "NonProduction");
    assert_eq!(row["resourceName"], "dev-api");
    assert_eq!(row["monthlySavings"], 42.5);
    assert_eq!(row["requestedByUserId"], w.owner.id.to_string());
    assert_eq!(row["approvedByUserId"], w.owner.id.to_string());
    assert_eq!(row["cloudConnectionId"], w.connection.to_string());
    assert_eq!(row["target"]["id"], INSTANCE);
    // An approver's own request is made, not proposed: its timeline says it was made.
    let feed = w.feed(resource).await?;
    assert_eq!(
        feed.iter()
            .map(|(kind, _, _)| kind.as_str())
            .collect::<Vec<_>>(),
        ["SavingsActionApplied"]
    );
    assert_eq!(w.account_feed().await?, ["SavingsActionApplied"]);
    // Nothing is open any more: the dialog offers it again, with no change under way.
    let (_, again) = w
        .post(&w.owner, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert!(again.get("openActionId").is_none(), "{again}");

    // An hour later, the owner takes it back.
    w.clock.advance_ms(60 * 60 * 1000);
    let path = format!("/api/cloud-savings/action/{change}/undo");
    let (status, undone) = w.post(&w.owner, &path, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{undone}");
    assert_eq!(undone["actionId"], change.to_string());
    assert_eq!(undone["status"], "Undone", "{undone}");
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("running"));
    let row = w.row(change).await?;
    assert_eq!(row["status"], "Undone");
    assert_eq!(row["undoneByUserId"], w.owner.id.to_string());
    assert_eq!(row["undoProgress"]["from"], "Applied");
    let feed = w.feed(resource).await?;
    assert_eq!(
        feed.iter()
            .map(|(kind, _, _)| kind.as_str())
            .collect::<Vec<_>>(),
        ["SavingsActionApplied", "SavingsActionUndone"]
    );

    let (status, twice) = w.post(&w.owner, &path, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&twice),
        "Only a change that was made and stands can be undone. Refresh the page."
    );
    Ok(())
}

/// A member asks for a stop of a resource someone owns: it waits for the owner, nobody
/// else may approve it, and the owner's approval makes it.
#[tokio::test]
async fn a_members_request_waits_for_the_resources_owner() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let resource = w
        .instance("dev-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    w.owned_by(resource, &w.owner).await?;
    let saving = w
        .saving(Some(resource), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });

    let (_, offer) = w
        .post(&w.member, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(offer["approvedBy"], "owners");
    assert_eq!(
        offer["owners"],
        json!([{ "userId": w.owner.id.to_string(), "name": "Olivia Owner" }])
    );
    assert_eq!(offer["canApprove"], false);
    assert_eq!(offer["canRequest"], true);

    let (status, asked) = w
        .post(&w.member, "/api/cloud-savings/apply", body.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{asked}");
    let change = id_of(&asked, "actionId")?;
    assert_eq!(
        asked,
        json!({ "actionId": change.to_string(), "status": "Proposed" })
    );
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("running"));
    assert!(w.fake.aws_actions().is_empty());
    let feed = w.feed(resource).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].0, "SavingsActionProposed");
    assert_eq!(feed[0].2, Some(w.member.id));
    // Asked again, the change waiting is answered: no second one.
    let (_, again) = w
        .post(&w.member, "/api/cloud-savings/apply", body.clone())
        .await?;
    assert_eq!(again, asked);
    assert_eq!(w.changes().await?, 1);
    let (_, offer) = w
        .post(&w.member, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(offer["openActionId"], change.to_string());
    assert_eq!(offer["openActionStatus"], "Proposed");

    // A viewer may not ask; the member and the viewer may not approve.
    let (status, refused) = w
        .post(&w.viewer, "/api/cloud-savings/apply", body.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&refused), ROUTE_REFUSED_MESSAGE);
    let approve = format!("/api/cloud-savings/action/{change}/approve");
    for who in [&w.viewer, &w.member] {
        let (status, refused) = w.post(who, &approve, json!({})).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
        assert_eq!(
            message_of(&refused),
            "Only an owner of the resource can approve or undo this change."
        );
    }
    assert_eq!(w.row(change).await?["status"], "Proposed");

    let (status, approved) = w.post(&w.owner, &approve, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "Applied");
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("stopped"));
    let row = w.row(change).await?;
    assert_eq!(row["requestedByUserId"], w.member.id.to_string());
    assert_eq!(row["approvedByUserId"], w.owner.id.to_string());

    let (status, twice) = w.post(&w.owner, &approve, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&twice),
        "This change is no longer waiting for an approval. Refresh the page."
    );
    let (status, bad) = w
        .post(
            &w.owner,
            "/api/cloud-savings/action/not-an-id/approve",
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&bad), "Name the change as its id.");
    let (status, missing) = w
        .post(
            &w.owner,
            &format!("/api/cloud-savings/action/{}/approve", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&missing), "This change was not found.");
    Ok(())
}

/// Each route asks what the records it is about ask (#18827): the savings, or a cloud
/// resource read or edited. Cloud's own levels and a custom role's permission are let in, no
/// other product's role is. Node let in neither Cloud's levels nor App Platform's.
#[tokio::test]
async fn each_route_lets_in_who_may_do_the_same_with_cloud_resources() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    // Nothing goes by this id: whoever is let in is told so, or reads an empty strip.
    let none = Uuid::new_v4();
    let saving = json!({ "cloudCostRecommendationId": none.to_string() });
    let reads: &[&str] = &[
        "CloudAdmin",
        "CloudMember",
        "CloudViewer",
        "ReadCloudResource",
    ];
    let edits: &[&str] = &["CloudAdmin", "CloudMember", "EditCloudResource"];
    let app_platform: &[&str] = &["AppPlatformAdmin", "AppPlatformMember"];
    // App Platform's levels read and edit cloud resources, but no page of theirs lists savings.
    let not_savings: &[&str] = &["AppPlatformAdmin", "AppPlatformViewer"];
    let not_edits: &[&str] = &["CloudViewer", "ReadCloudResource", "AppPlatformViewer"];
    for (path, body, let_in, also, refused) in [
        (
            "offer".to_string(),
            saving.clone(),
            reads,
            &[][..],
            not_savings,
        ),
        ("summary".to_string(), json!({}), reads, &[], not_savings),
        (
            format!("schedule/{none}/preview"),
            json!({}),
            reads,
            &[],
            not_savings,
        ),
        (
            format!("action/{none}/approve"),
            json!({}),
            reads,
            app_platform,
            &[],
        ),
        (
            format!("action/{none}/dismiss"),
            json!({}),
            reads,
            app_platform,
            &[],
        ),
        (
            format!("action/{none}/undo"),
            json!({}),
            reads,
            app_platform,
            &[],
        ),
        (
            "apply".to_string(),
            saving.clone(),
            edits,
            app_platform,
            not_edits,
        ),
        (
            "fix-in-code".to_string(),
            saving.clone(),
            edits,
            app_platform,
            not_edits,
        ),
    ] {
        let path = format!("/api/cloud-savings/{path}");
        for role in let_in.iter().chain(also) {
            let who = w.person(&[role]).await?;
            let (_, answer) = w.post(&who, &path, body.clone()).await?;
            assert_ne!(
                message_of(&answer),
                ROUTE_REFUSED_MESSAGE,
                "{path} as {role}"
            );
        }
        for role in refused
            .iter()
            .chain(&["NetworkAdmin", "ReadProjectMonitor"])
        {
            let who = w.person(&[role]).await?;
            let (status, answer) = w.post(&who, &path, body.clone()).await?;
            assert_eq!(
                (status, message_of(&answer).as_str()),
                (StatusCode::UNPROCESSABLE_ENTITY, ROUTE_REFUSED_MESSAGE),
                "{path} as {role}"
            );
        }
    }
    Ok(())
}

/// A Cloud Admin runs the project's clouds, as a Project Admin does (#18827): where nobody
/// owns the resource, both approve a change of it.
#[tokio::test]
async fn a_cloud_admin_approves_where_nobody_owns_the_resource() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let resource = w
        .instance("dev-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    let saving = w
        .saving(Some(resource), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });
    let admin = w.person(&["CloudAdmin"]).await?;
    let member = w.person(&["CloudMember"]).await?;
    for (who, can_approve) in [(&admin, true), (&member, false)] {
        let (_, offer) = w
            .post(who, "/api/cloud-savings/offer", body.clone())
            .await?;
        assert_eq!(offer["canRequest"], true, "{offer}");
        assert_eq!(offer["canApprove"], can_approve, "{offer}");
    }

    let (status, asked) = w.post(&member, "/api/cloud-savings/apply", body).await?;
    assert_eq!(status, StatusCode::OK, "{asked}");
    assert_eq!(asked["status"], "Proposed");
    let change = id_of(&asked, "actionId")?;
    let approve = format!("/api/cloud-savings/action/{change}/approve");
    let (status, refused) = w.post(&member, &approve, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{refused}");
    assert_eq!(
        message_of(&refused),
        "Nobody owns this resource, so only a Project Owner, Project Admin or Cloud Admin can approve or undo this change."
    );
    let (status, approved) = w.post(&admin, &approve, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{approved}");
    assert_eq!(approved["status"], "Applied");
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("stopped"));
    let row = w.row(change).await?;
    assert_eq!(row["requestedByUserId"], member.id.to_string());
    assert_eq!(row["approvedByUserId"], admin.id.to_string());
    Ok(())
}

/// The one who asked dismisses the change with a reason: the timelines say why.
#[tokio::test]
async fn a_dismissal_says_why_on_the_timeline() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let resource = w
        .instance("dev-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    w.owned_by(resource, &w.owner).await?;
    let saving = w
        .saving(Some(resource), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let (_, asked) = w
        .post(
            &w.member,
            "/api/cloud-savings/apply",
            json!({ "cloudCostRecommendationId": saving.to_string() }),
        )
        .await?;
    let change = id_of(&asked, "actionId")?;
    let dismiss = format!("/api/cloud-savings/action/{change}/dismiss");
    w.clock.advance_ms(60 * 1000);

    let (status, refused) = w
        .post(&w.member, &dismiss, json!({ "reason": "  " }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&refused), DISMISS_REASON_REQUIRED);
    let (status, refused) = w
        .post(&w.viewer, &dismiss, json!({ "reason": "Not mine" }))
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(
        message_of(&refused),
        "Only an owner of the resource can approve or undo this change."
    );

    let (status, dismissed) = w
        .post(
            &w.member,
            &dismiss,
            json!({ "reason": " We need it for the demo " }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{dismissed}");
    assert_eq!(
        dismissed,
        json!({ "actionId": change.to_string(), "status": "Dismissed" })
    );
    let row = w.row(change).await?;
    assert_eq!(row["status"], "Dismissed");
    assert_eq!(row["dismissedByUserId"], w.member.id.to_string());
    assert_eq!(row["dismissReason"], "We need it for the demo");
    let feed = w.feed(resource).await?;
    assert_eq!(
        feed.iter()
            .map(|(kind, _, _)| kind.as_str())
            .collect::<Vec<_>>(),
        ["SavingsActionProposed", "SavingsActionDismissed"]
    );
    assert!(
        feed[1]
            .1
            .ends_with("was dismissed: We need it for the demo"),
        "{}",
        feed[1].1
    );
    assert_eq!(feed[1].2, Some(w.member.id));
    assert_eq!(
        w.account_feed().await?,
        ["SavingsActionProposed", "SavingsActionDismissed"]
    );
    assert!(w.fake.aws_actions().is_empty());

    let (status, twice) = w
        .post(&w.owner, &dismiss, json!({ "reason": "Again" }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&twice),
        "This change is no longer waiting for an approval. Refresh the page."
    );
    Ok(())
}

/// A change that cannot be undone, in a project that asks two approvals of such: the first
/// owner's approval is kept and the change waits, the same owner cannot be the second, and
/// a second owner's approval makes it in the cloud.
#[tokio::test]
async fn a_change_that_cannot_be_undone_is_made_on_a_second_approval() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "requireTwoApprovalsForRiskierFixes" = TRUE WHERE "_id" = $1"#,
    )
    .bind(w.project_id)
    .execute(&w.pool)
    .await?;
    let snapshot = w
        .resource(
            "old-backup",
            "AWS::EC2::Snapshot",
            SNAPSHOT,
            json!({"env": "dev"}),
        )
        .await?;
    w.owned_by(snapshot, &w.owner).await?;
    w.owned_by(snapshot, &w.member).await?;
    w.fake
        .snapshots
        .lock()
        .insert(SNAPSHOT.to_string(), "completed".to_string());
    let saving = w
        .saving(Some(snapshot), SNAPSHOT, "idle", "Delete", None, None, 3.0)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });
    let (_, offer) = w
        .post(&w.owner, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(offer["kind"], "DeleteSnapshot");
    assert_eq!(offer["undo"], "Never");
    assert_eq!(offer["needsTwoApprovals"], true);
    assert_eq!(offer["connectionState"], "Ready");
    assert_eq!(offer["canApprove"], true);

    // The first approval is kept, and the change waits for a second.
    let (status, first) = w
        .post(&w.owner, "/api/cloud-savings/apply", body.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{first}");
    let change = id_of(&first, "actionId")?;
    assert_eq!(
        first,
        json!({
            "actionId": change.to_string(),
            "status": "Proposed",
            "waitsForSecondApproval": true,
        })
    );
    let row = w.row(change).await?;
    assert_eq!(row["status"], "Proposed");
    assert_eq!(row["undo"], "Never");
    assert_eq!(row["requestedByUserId"], w.owner.id.to_string());
    assert_eq!(row["firstApprovedByUserId"], w.owner.id.to_string());
    assert_eq!(row["approvedByUserId"], Value::Null);
    assert!(w.fake.resource_actions().is_empty());
    assert_eq!(
        w.fake.snapshots.lock().get(SNAPSHOT).map(String::as_str),
        Some("completed")
    );

    // The same owner cannot be the second.
    let approve = format!("/api/cloud-savings/action/{change}/approve");
    let (status, refused) = w.post(&w.owner, &approve, json!({})).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&refused),
        "You approved this change already. It cannot be undone, so a second person must approve it too."
    );
    assert_eq!(w.row(change).await?["status"], "Proposed");
    assert!(w.fake.resource_actions().is_empty());

    // A second owner's approval makes it.
    let (status, made) = w.post(&w.member, &approve, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{made}");
    assert_eq!(
        made,
        json!({
            "actionId": change.to_string(),
            "status": "Applied",
            "summary": "Deleted snapshot snap-0bbbbbbbbbbbbbbb1.",
        })
    );
    let row = w.row(change).await?;
    assert_eq!(row["status"], "Applied");
    assert_eq!(row["firstApprovedByUserId"], w.owner.id.to_string());
    assert_eq!(row["approvedByUserId"], w.member.id.to_string());
    assert_eq!(
        w.fake.resource_actions(),
        vec!["ec2:DescribeSnapshots", "ec2:DeleteSnapshot"]
    );
    assert!(w.fake.snapshots.lock().is_empty());
    let feed = w.feed(snapshot).await?;
    assert_eq!(
        feed.last().map(|(kind, _, who)| (kind.as_str(), *who)),
        Some(("SavingsActionApplied", Some(w.member.id)))
    );

    // It cannot be undone.
    let (status, refused) = w
        .post(
            &w.owner,
            &format!("/api/cloud-savings/action/{change}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&refused),
        "This change cannot be undone: what it deleted or released is gone."
    );
    assert_eq!(w.row(change).await?["status"], "Applied");
    Ok(())
}

/// A resize is offered with what it changes, and refused while the connection does not
/// grant resizing, before anything is written. Granted, the resize Node left waiting for an
/// approval is approved and begins: the instance is stopped to be resized.
#[tokio::test]
async fn a_resize_is_made_once_the_connection_grants_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let instance = w
        .instance("big-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    w.fake
        .ec2_types
        .lock()
        .insert(INSTANCE.to_string(), "m5.2xlarge".to_string());
    let resize = w
        .saving(
            Some(instance),
            INSTANCE,
            "rightsize",
            "Rightsize",
            Some("m5.2xlarge"),
            Some("m5.xlarge"),
            80.0,
        )
        .await?;
    let body = json!({ "cloudCostRecommendationId": resize.to_string() });
    let (_, offer) = w
        .post(&w.owner, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(offer["kind"], "ResizeInstance");
    assert_eq!(offer["from"], "m5.2xlarge");
    assert_eq!(offer["to"], "m5.xlarge");
    assert_eq!(offer["restarts"], true);
    assert_eq!(offer["connectionState"], "ResizeNotGranted");
    let (status, refused) = w.post(&w.owner, "/api/cloud-savings/apply", body).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        message_of(&refused),
        "Set the account's cloud connection's Savings actions to \"Stop, start, clean up and resize\" and run its updated setup command: resizing restarts the resource, so it is granted on its own."
    );
    assert_eq!(w.changes().await?, 0);
    assert!(w.fake.aws_actions().is_empty());

    // Granted: the resize Node left waiting for an approval is approved, and begins.
    sqlx::query(
        r#"UPDATE "CloudConnection"
           SET "config" = "config" || '{"savingsActions":"resize"}'::jsonb WHERE "_id" = $1"#,
    )
    .bind(w.connection)
    .execute(&w.pool)
    .await?;
    let waiting = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
               "recommendationId", "provider", "kind", "status", "origin", "environment",
               "resourceId", "resourceName", "fromConfiguration", "toConfiguration", "undo",
               "monthlySavings", "currency", "target", "progress", "undoProgress",
               "requestedByUserId")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, 'rec-resize', 'aws', 'ResizeInstance',
                   'Proposed', 'Person', 'NonProduction', $6, 'big-api', 'm5.2xlarge',
                   'm5.xlarge', 'Undoable', 80, 'USD', $7, '{}'::jsonb, '{}'::jsonb, $8)"#,
    )
    .bind(waiting)
    .bind(w.project_id)
    .bind(w.account)
    .bind(w.connection)
    .bind(instance)
    .bind(INSTANCE)
    .bind(json!({"provider": "aws", "type": "Instance", "id": INSTANCE, "location": "us-east-1", "account": AWS_ACCOUNT}))
    .bind(w.member.id)
    .execute(&w.pool)
    .await?;
    let (status, begun) = w
        .post(
            &w.owner,
            &format!("/api/cloud-savings/action/{waiting}/approve"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{begun}");
    assert_eq!(
        begun,
        json!({
            "actionId": waiting.to_string(),
            "status": "Applying",
            "summary": "Stopping instance i-0aaaaaaaaaaaaaaa1 to resize it to m5.xlarge.",
        })
    );
    let row = w.row(waiting).await?;
    assert_eq!(row["status"], "Applying");
    assert_eq!(row["approvedByUserId"], w.owner.id.to_string());
    assert_eq!(
        w.fake.resource_actions(),
        vec!["ec2:DescribeInstances", "ec2:StopInstances"]
    );
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("stopped"));
    Ok(())
}

/// A person presses Undo on a stop a schedule made, and the instance cannot be started
/// again: the stop stands, saying why, and the resource's owners are emailed, as when the
/// schedule's own start fails.
#[tokio::test]
async fn a_persons_failed_start_of_a_schedules_stop_is_emailed_to_the_owners() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let outbox = Arc::new(Outbox::default());
    let mail = keeping_mail(&pool, &outbox).await?;
    let w = world_with(pool, move |state| state.savings_mail = Some(mail)).await?;
    // The instance was terminated while it was stopped.
    let resource = w
        .resource(
            "dev-worker",
            "AWS::EC2::Instance",
            INSTANCE,
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    w.owned_by(resource, &w.member).await?;
    let schedule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudOffHoursSchedule" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "name", "isEnabled", "tagKey", "tagValue", "timezone",
               "workingDays", "startTime", "stopTime")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Office hours', TRUE, 'Schedule', 'office-hours',
                   'UTC', '[1,2,3,4,5]'::jsonb, '08:00', '19:00')"#,
    )
    .bind(schedule)
    .bind(w.project_id)
    .execute(&w.pool)
    .await?;
    let stop = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudSavingsAction" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "cloudAccountId", "cloudConnectionId", "cloudResourceId",
               "cloudOffHoursScheduleId", "provider", "kind", "status", "origin",
               "environment", "resourceId", "resourceName", "undo", "monthlySavings",
               "currency", "target", "progress", "undoProgress", "appliedAt")
           VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, 'aws', 'StopInstance', 'Applied',
                   'Schedule', 'NonProduction', $7, 'dev-worker', 'Undoable', 0, 'USD', $8,
                   '{"step":"done"}'::jsonb, '{}'::jsonb, $9)"#,
    )
    .bind(stop)
    .bind(w.project_id)
    .bind(w.account)
    .bind(w.connection)
    .bind(resource)
    .bind(schedule)
    .bind(INSTANCE)
    .bind(json!({"provider": "aws", "type": "Instance", "id": INSTANCE, "location": "us-east-1", "account": AWS_ACCOUNT}))
    .bind(at("2026-12-15T19:00:00Z"))
    .execute(&w.pool)
    .await?;

    let (status, answer) = w
        .post(
            &w.member,
            &format!("/api/cloud-savings/action/{stop}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({ "actionId": stop.to_string(), "status": "Applied" })
    );
    let row = w.row(stop).await?;
    assert_eq!(row["status"], "Applied");
    assert_eq!(row["undoneByUserId"], Value::Null);
    let failure: Option<String> =
        sqlx::query_scalar(r#"SELECT "failureMessage" FROM "CloudSavingsAction" WHERE "_id" = $1"#)
            .bind(stop)
            .fetch_one(&w.pool)
            .await?;
    assert_eq!(
        failure.as_deref(),
        Some(
            "Undo failed: Instance i-0aaaaaaaaaaaaaaa1 was not found: it may have been terminated."
        )
    );
    let sent = outbox.0.lock().clone();
    assert_eq!(sent.len(), 1, "{sent:?}");
    assert_eq!(sent[0].to, format!("{}@example.com", w.member.id.simple()));
    assert_eq!(sent[0].subject, "dev-worker was not started again");
    assert!(sent[0]
        .html
        .contains("Instance i-0aaaaaaaaaaaaaaa1 was not found: it may have been terminated."));
    assert!(sent[0].html.contains("Office hours"));
    assert!(sent[0]
        .html
        .contains("It is not in your cloud any more, so OneUptime does not try again."));
    let deliveries: Vec<(String, Uuid, bool)> = sqlx::query_as(
        r#"SELECT "status", "userId", "isProjectOwner" FROM "OwnerNotificationDelivery"
           WHERE "kind" = 'CloudSavingsStartFailed' AND "eventId" = $1"#,
    )
    .bind(stop)
    .fetch_all(&w.pool)
    .await?;
    assert_eq!(deliveries, vec![("Sent".to_string(), w.member.id, false)]);

    // Pressed again: it fails again, and the owners are not told twice.
    let (status, _) = w
        .post(
            &w.member,
            &format!("/api/cloud-savings/action/{stop}/undo"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(outbox.0.lock().len(), 1);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// Fix in code: a pull request instead (#14929)
// ---------------------------------------------------------------------------------------

/// A task started in Code: who asked, where, and what.
#[derive(Debug, Clone, PartialEq)]
struct Started {
    user: Option<String>,
    project: Uuid,
    repository: Uuid,
    message: String,
}

/// OneUptime AI's Code tasks, as a saving's pull request asks them: the repository it says
/// declares a resource, the declared code and resource it was asked about, and the tasks it
/// started.
#[derive(Debug, Default)]
struct FakeCodeTasks {
    declaring: Option<(Uuid, String)>,
    asked: Mutex<Vec<(String, Option<String>, String)>>,
    started: Mutex<Vec<Started>>,
}

#[async_trait::async_trait]
impl SavingsCodeTasks for FakeCodeTasks {
    async fn declaring_repository(
        &self,
        _project_id: Uuid,
        declared: &ou_code_host::declared_code::DeclaredCode,
        resource_name: &str,
        _tags: &serde_json::Map<String, Value>,
    ) -> Result<Option<(Uuid, String)>, ou_domain_core::DomainError> {
        self.asked.lock().push((
            declared.kind.as_str().to_string(),
            declared.stack_name.clone(),
            resource_name.to_string(),
        ));
        Ok(self.declaring.clone())
    }

    async fn start(
        &self,
        props: &ou_db_pg::InteractionProps,
        project_id: Uuid,
        repository_id: Uuid,
        message: &str,
    ) -> Result<(Uuid, String), ou_domain_core::DomainError> {
        self.started.lock().push(Started {
            user: props.user_id.clone(),
            project: project_id,
            repository: repository_id,
            message: message.to_string(),
        });
        Ok((RUN, "acme/infra".to_string()))
    }
}

/// The repository OneUptime finds declares the resource.
const INFRA: Uuid = Uuid::from_u128(0x1111_1111_1111_4111_8111_1111_1111_1111);
/// The run a pull request's task is.
const RUN: Uuid = Uuid::from_u128(0x2222_2222_2222_4222_8222_2222_2222_2222);

/// A saving on a resource declared in code offers the repository that declares it, and Fix in
/// code starts a task in Code there, as the person, asking for the saving's change in Node's
/// words; a repository the person picks wins.
#[tokio::test]
async fn a_pull_request_starts_a_task_in_code_where_the_resource_is_declared() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let code = Arc::new(FakeCodeTasks {
        declaring: Some((INFRA, "acme/infra".to_string())),
        ..FakeCodeTasks::default()
    });
    let wired = Arc::clone(&code);
    let w = world_with(pool, move |state| {
        state.cloud_savings_code_tasks = Some(wired as Arc<dyn SavingsCodeTasks>);
    })
    .await?;
    let declared = w
        .instance(
            "tf-api",
            INSTANCE,
            json!({"env": "dev", "terraform": "true"}),
        )
        .await?;
    let saving = w
        .saving(Some(declared), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });
    let (_, offer) = w
        .post(&w.member, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(
        offer["declaredInCode"],
        json!({
            "managedAs": "Terraform",
            "codeRepositoryId": INFRA.to_string(),
            "codeRepositoryName": "acme/infra",
        })
    );
    assert_eq!(
        code.asked.lock().first().cloned(),
        Some(("terraform".to_string(), None, "tf-api".to_string()))
    );

    let (status, answer) = w
        .post(&w.member, "/api/cloud-savings/fix-in-code", body.clone())
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({ "aiRunId": RUN.to_string(), "codeRepositoryName": "acme/infra" })
    );
    assert_eq!(
        code.started.lock().clone(),
        vec![Started {
            user: Some(w.member.id.to_string()),
            project: w.project_id,
            repository: INFRA,
            message: format!(
                "Make this cloud cost saving in the infrastructure code that declares the resource (Terraform), so the next deploy keeps it: Stop the instance tf-api ({INSTANCE}) where the code allows it (an instance count of 0, a desired state of stopped), or remove it if nothing needs it.\n\nIt saves about 10.00\u{a0}USD a month. Change only what this needs, and leave the resource's name and everything else as it is."
            ),
        }]
    );

    // The repository the person picks, over the one OneUptime found; anything else is no pick.
    let picked = Uuid::new_v4();
    for (pick, repository) in [
        (json!(picked.to_string()), picked),
        (json!("acme/infra"), INFRA),
        (json!(7), INFRA),
    ] {
        let (status, _) = w
            .post(
                &w.member,
                "/api/cloud-savings/fix-in-code",
                json!({ "cloudCostRecommendationId": saving.to_string(), "codeRepositoryId": pick }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            code.started.lock().last().map(|started| started.repository),
            Some(repository),
            "{pick}"
        );
    }
    // OneUptime changes nothing in the cloud for it.
    assert_eq!(w.changes().await?, 0);
    Ok(())
}

/// Node's refusals come first: a resource nothing says is declared in code, one no repository
/// is found for and none is picked, someone who may not ask, and a saving named wrong. A server
/// built without OneUptime AI's Code tasks says it does not open one.
#[tokio::test]
async fn a_pull_request_is_refused_where_node_refused_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let code = Arc::new(FakeCodeTasks::default());
    let wired = Arc::clone(&code);
    let w = world_with(pool, move |state| {
        state.cloud_savings_code_tasks = Some(wired as Arc<dyn SavingsCodeTasks>);
    })
    .await?;
    let declared = w
        .instance(
            "tf-api",
            INSTANCE,
            json!({"env": "dev", "terraform": "true"}),
        )
        .await?;
    let saving = w
        .saving(Some(declared), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });
    // Nothing points to a repository: the offer names none, and a pull request needs one picked.
    let (_, offer) = w
        .post(&w.member, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(offer["declaredInCode"], json!({ "managedAs": "Terraform" }));
    let (status, refused) = w
        .post(&w.member, "/api/cloud-savings/fix-in-code", body.clone())
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&refused), NO_REPOSITORY_FOUND);

    let plain = w
        .instance("plain-api", "i-0aaaaaaaaaaaaaaa2", json!({"env": "dev"}))
        .await?;
    let other = w
        .saving(
            Some(plain),
            "i-0aaaaaaaaaaaaaaa2",
            "idle",
            "Stop",
            None,
            None,
            10.0,
        )
        .await?;
    let (status, refused) = w
        .post(
            &w.member,
            "/api/cloud-savings/fix-in-code",
            json!({ "cloudCostRecommendationId": other.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&refused), NOT_DECLARED_IN_CODE);
    let (status, refused) = w
        .post(&w.viewer, "/api/cloud-savings/fix-in-code", body.clone())
        .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&refused), ROUTE_REFUSED_MESSAGE);
    let (status, refused) = w
        .post(
            &w.member,
            "/api/cloud-savings/fix-in-code",
            json!({ "cloudCostRecommendationId": "nope" }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&refused), "Name the saving as its id.");
    assert!(code.started.lock().is_empty());
    assert_eq!(w.changes().await?, 0);
    drop(w);

    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let declared = w
        .instance(
            "tf-api",
            INSTANCE,
            json!({"env": "dev", "terraform": "true"}),
        )
        .await?;
    let saving = w
        .saving(Some(declared), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let (status, refused) = w
        .post(
            &w.member,
            "/api/cloud-savings/fix-in-code",
            json!({ "cloudCostRecommendationId": saving.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&refused), PULL_REQUEST_NOT_SERVED_MESSAGE);
    Ok(())
}

/// While Cloud is switched off on the server, a change is refused and a read is not; a
/// request from nobody is refused before either.
#[tokio::test]
async fn changes_are_refused_while_cloud_is_off() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world_with(pool, |state| {
        state.server_products_env = "monitors".to_string();
    })
    .await?;
    let resource = w
        .instance("dev-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    let saving = w
        .saving(Some(resource), INSTANCE, "idle", "Stop", None, None, 10.0)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });
    let (status, refused) = w
        .post(&w.owner, "/api/cloud-savings/apply", body.clone())
        .await?;
    assert_eq!(status, StatusCode::FORBIDDEN, "{refused}");
    assert_eq!(
        message_of(&refused),
        product_off_message(OffProduct {
            product: ProductKey::Cloud,
            reason: ServerProductOffReason::SwitchedOff,
        })
    );
    let (status, _) = w
        .post(&w.owner, "/api/cloud-savings/offer", body.clone())
        .await?;
    assert_eq!(status, StatusCode::OK);
    let (status, _) = w
        .post(&w.owner, "/api/cloud-savings/summary", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK);
    let nobody = Person {
        id: Uuid::nil(),
        jwt: None,
    };
    let (status, refused) = w.post(&nobody, "/api/cloud-savings/apply", body).await?;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    assert_eq!(message_of(&refused), AUTHENTICATION_REQUIRED_MESSAGE);
    assert_eq!(w.changes().await?, 0);
    assert!(w.fake.aws_actions().is_empty());
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The strip and a schedule's preview
// ---------------------------------------------------------------------------------------

/// The Savings page's strip: realised savings this month in the most common currency,
/// what is still measured, the hours schedules stopped, and what waits - for the reader.
#[tokio::test]
async fn the_strip_counts_what_the_bill_shows_and_what_waits() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let owned = w.instance("owned", INSTANCE, json!({})).await?;
    w.owned_by(owned, &w.owner).await?;
    let unowned = w
        .instance("unowned", "i-0aaaaaaaaaaaaaaa2", json!({}))
        .await?;
    let rows = [
        // Realised since the 4th: twelve days at 10 a day.
        Past {
            measurement: Some("Realised"),
            monthly: 50.0,
            realised: Some(304.375),
            currency: "usd",
            applied: Some("2026-12-03T15:00:00Z"),
            ..Past::default()
        },
        // Still measured: what it promises counts.
        Past {
            measurement: Some("Measuring"),
            monthly: 20.5,
            applied: Some("2026-12-14T00:00:00Z"),
            ..Past::default()
        },
        // Undone while measured: counts for nothing.
        Past {
            status: "Undone",
            measurement: Some("Measuring"),
            monthly: 99.0,
            applied: Some("2026-12-01T00:00:00Z"),
            undone: Some("2026-12-02T00:00:00Z"),
            ..Past::default()
        },
        // In another currency.
        Past {
            measurement: Some("Realised"),
            monthly: 70.0,
            realised: Some(304.375),
            currency: "EUR",
            applied: Some("2026-12-01T00:00:00Z"),
            ..Past::default()
        },
        // A schedule's stops: one ended after 13 hours, one standing for 12.
        Past {
            status: "Ended",
            origin: "Schedule",
            applied: Some("2026-12-15T19:00:00Z"),
            ended: Some("2026-12-16T08:00:00Z"),
            updated: "2026-12-16T08:00:00Z",
            ..Past::default()
        },
        Past {
            origin: "Schedule",
            applied: Some("2026-12-16T00:00:00Z"),
            updated: "2026-12-16T00:00:00Z",
            ..Past::default()
        },
        // Waiting: one for the resource's owner, one for the project's admins.
        Past {
            status: "Proposed",
            monthly: 5.0,
            resource: Some(owned),
            ..Past::default()
        },
        Past {
            status: "Proposed",
            monthly: 5.0,
            resource: Some(unowned),
            ..Past::default()
        },
    ];
    for row in &rows {
        w.past(row).await?;
    }
    let (status, strip) = w
        .post(&w.owner, "/api/cloud-savings/summary", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{strip}");
    assert_eq!(
        strip,
        json!({
            "currency": "USD",
            "savedThisMonth": 120.0,
            "realisedCount": 1,
            "measuringCount": 1,
            "promisedMonthly": 20.5,
            "scheduledHoursThisMonth": 25.0,
            "changesCount": 4,
            "waitingCount": 2,
            "waitingForYouCount": 2,
        })
    );
    let (_, theirs) = w
        .post(&w.member, "/api/cloud-savings/summary", json!({}))
        .await?;
    assert_eq!(theirs["waitingCount"], 2);
    assert_eq!(theirs["waitingForYouCount"], 0);
    Ok(())
}

/// A schedule's preview: what its tag picks, what it leaves running and why, and when its
/// hours next turn.
#[tokio::test]
async fn a_schedule_preview_says_what_it_stops_and_what_it_leaves() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let dev = w
        .instance(
            "dev-api",
            INSTANCE,
            json!({"Schedule": "office-hours", "env": "dev"}),
        )
        .await?;
    let prod = w
        .instance(
            "prod-api",
            "i-0aaaaaaaaaaaaaaa2",
            json!({"Schedule": "office-hours", "env": "prod"}),
        )
        .await?;
    w.instance(
        "other",
        "i-0aaaaaaaaaaaaaaa3",
        json!({"Schedule": "always-on", "env": "dev"}),
    )
    .await?;
    let schedule = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudOffHoursSchedule" ("_id", "createdAt", "updatedAt", "version",
               "projectId", "name", "isEnabled", "tagKey", "tagValue", "timezone",
               "workingDays", "startTime", "stopTime")
           VALUES ($1, NOW(), NOW(), 1, $2, 'Office hours', TRUE, 'Schedule', 'office-hours',
                   'UTC', '[1,2,3,4,5]'::jsonb, '08:00', '19:00')"#,
    )
    .bind(schedule)
    .bind(w.project_id)
    .execute(&w.pool)
    .await?;
    let (status, preview) = w
        .post(
            &w.viewer,
            &format!("/api/cloud-savings/schedule/{schedule}/preview"),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{preview}");
    let mut resources = preview["resources"].as_array().cloned().unwrap_or_default();
    resources.sort_by_key(|r| r["name"].as_str().unwrap_or_default().to_string());
    assert_eq!(
        resources,
        [
            json!({
                "cloudResourceId": dev.to_string(),
                "name": "dev-api",
                "resourceType": "AWS::EC2::Instance",
                "provider": "aws",
                "environment": "NonProduction",
            }),
            json!({
                "cloudResourceId": prod.to_string(),
                "name": "prod-api",
                "resourceType": "AWS::EC2::Instance",
                "provider": "aws",
                "environment": "Production",
                "skipReason": "Production",
            }),
        ]
    );
    assert_eq!(preview["runningNow"], true);
    assert_eq!(preview["nextChangeAt"], "2026-12-16T19:00:00.000Z");
    assert_eq!(preview["isCapped"], false);

    let (status, missing) = w
        .post(
            &w.viewer,
            &format!("/api/cloud-savings/schedule/{}/preview", Uuid::new_v4()),
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND);
    assert_eq!(message_of(&missing), "This schedule was not found.");
    let (status, bad) = w
        .post(
            &w.viewer,
            "/api/cloud-savings/schedule/x/preview",
            json!({}),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(message_of(&bad), "Name the schedule as its id.");
    assert!(w.fake.aws_actions().is_empty());
    Ok(())
}

/// A role that is limited to a label works with the savings of the cloud resources that carry it,
/// and a schedule shows it those resources: one over the whole project works with each.
#[tokio::test]
async fn a_role_limited_to_a_label_works_with_the_savings_it_reads() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world(pool).await?;
    let tags = json!({"Schedule": "office-hours", "env": "dev"});
    let mut savings = Vec::new();
    for (name, instance) in [
        ("web-api", INSTANCE),
        ("billing-api", "i-0aaaaaaaaaaaaaaa2"),
    ] {
        let resource = w.instance(name, instance, tags.clone()).await?;
        let saving = w.saving(Some(resource), instance, "idle", "Stop", None, None, 10.0);
        savings.push(saving.await?);
    }
    let label = Uuid::new_v4();
    sqlx::query(
        r#"WITH "label" AS (
               INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2, 'Web', 'web', '#3b82f6') RETURNING "_id"
           )
           INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId")
           SELECT r."_id", l."_id" FROM "CloudResource" r, "label" l WHERE r."name" = 'web-api'"#,
    )
    .bind(label)
    .bind(w.project_id)
    .execute(&w.pool)
    .await?;
    let somebody = Uuid::new_v4();
    add_user(&w.pool, somebody, "Pat Person").await?;
    let holds = ["ReadCloudResource", "EditCloudResource"]
        .map(|it| UserPermission::allow(it).with_labels([label.to_string()]));
    let somebody = sign_in_holding(&w.resolver, w.project_id, somebody, holds.to_vec())?;

    let not_found =
        "This saving was not found: the recommender may no longer make it. Refresh the page.";
    for (who, saving, is_read) in [
        (&somebody, savings[0], true),
        (&somebody, savings[1], false),
        (&w.member, savings[1], true),
    ] {
        let body = json!({ "cloudCostRecommendationId": saving.to_string() });
        for (action, answered) in [
            ("offer", (StatusCode::OK, "")),
            (
                "fix-in-code",
                (StatusCode::BAD_REQUEST, PULL_REQUEST_NOT_SERVED_MESSAGE),
            ),
            ("apply", (StatusCode::OK, "")),
        ] {
            let path = format!("/api/cloud-savings/{action}");
            let (status, answer) = w.post(who, &path, body.clone()).await?;
            let expected = if is_read {
                answered
            } else {
                (StatusCode::NOT_FOUND, not_found)
            };
            assert_eq!(
                (status, message_of(&answer).as_str()),
                expected,
                "{action}: {answer}"
            );
        }
    }
    assert_eq!(w.changes().await?, 2);

    let schedule: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "CloudOffHoursSchedule" ("version", "projectId", "name", "isEnabled",
               "tagKey", "tagValue", "timezone", "workingDays", "startTime", "stopTime")
           VALUES (1, $1, 'Office hours', TRUE, 'Schedule', 'office-hours', 'UTC',
                   '[1,2,3,4,5]'::jsonb, '08:00', '19:00')
           RETURNING "_id""#,
    )
    .bind(w.project_id)
    .fetch_one(&w.pool)
    .await?;
    let path = format!("/api/cloud-savings/schedule/{schedule}/preview");
    for (who, names) in [
        (&somebody, vec!["web-api"]),
        (&w.member, vec!["billing-api", "web-api"]),
    ] {
        let (status, preview) = w.post(who, &path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{preview}");
        let resources = preview["resources"].as_array().into_iter().flatten();
        let mut shown: Vec<&str> = resources.filter_map(|it| it["name"].as_str()).collect();
        shown.sort_unstable();
        assert_eq!(shown, names);
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------
// The AWS role setup
// ---------------------------------------------------------------------------------------

/// A server whose clouds are `clouds`, with an owner and a member signed in: no database.
fn role_setup_app(clouds: Clouds) -> Result<(Router, Uuid, Person, Person), AnyError> {
    let project_id = Uuid::new_v4();
    let (resolver, people) = resolver_of(
        project_id,
        &[
            (Uuid::new_v4(), &["ProjectOwner"]),
            (Uuid::new_v4(), &["ProjectMember"]),
        ],
    )?;
    let [owner, member] =
        <[Person; 2]>::try_from(people).map_err(|_| "two people were signed in")?;
    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        Arc::new(InMemoryCoreStore::new()) as Arc<dyn CoreStore>,
    );
    state.clouds = Some(clouds);
    Ok((build_router(Arc::new(state)), project_id, owner, member))
}

const ROLE_SETUP: &str = "/api/cloud-connection/aws-role-setup";

/// The Cloud Connect key's account is the principal customers' roles trust; STS is asked
/// once in us-east-1, and the answer kept.
#[tokio::test]
async fn the_role_setup_names_the_cloud_connect_keys_account() -> TestResult {
    let (fake, base) = start_fake_cloud().await?;
    *fake.identity.lock() = Some((
        "210987654321".to_string(),
        "arn:aws:iam::210987654321:user/oneuptime-connect".to_string(),
    ));
    let env = EnvSource::from_pairs([
        ("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", "AKIACONNECT"),
        ("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "connect-secret"),
    ]);
    let sts = Arc::new(AwsStsClient::default());
    let clouds = Clouds::local_as(&base, AwsIdentity::Server(Arc::new(env), sts))?;
    let (app, project_id, owner, member) = role_setup_app(clouds)?;
    let external_id = external_id_for_project(&project_id.to_string());
    for _ in 0..2 {
        let (status, setup) = send(&app, Method::GET, ROLE_SETUP, &owner, project_id, None).await?;
        assert_eq!(status, StatusCode::OK, "{setup}");
        assert_eq!(
            setup,
            json!({
                "isAvailable": true,
                "trustedPrincipalArn": "arn:aws:iam::210987654321:root",
                "externalId": external_id,
            })
        );
    }
    assert_eq!(fake.identity_asks(), ["/aws/sts/us-east-1/"]);
    let asked = fake
        .seen
        .lock()
        .first()
        .cloned()
        .ok_or("STS was not asked")?;
    assert_eq!(
        asked.fields.get("Version").map(String::as_str),
        Some("2011-06-15")
    );
    let (status, refused) = send(&app, Method::GET, ROLE_SETUP, &member, project_id, None).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(message_of(&refused), OPERATE_CLOUD_REFUSED_MESSAGE);
    Ok(())
}

/// Without a Cloud Connect key, the server's own credentials are asked about in the home
/// Region of its partition, and the principal named in that partition.
#[tokio::test]
async fn the_role_setup_names_the_servers_own_account_in_its_partition() -> TestResult {
    let (fake, base) = start_fake_cloud().await?;
    *fake.identity.lock() = Some((
        "345678901234".to_string(),
        "arn:aws-us-gov:sts::345678901234:assumed-role/oneuptime/pod".to_string(),
    ));
    let env = EnvSource::from_pairs([("AWS_REGION", "us-gov-east-1")]);
    let sts = AwsStsClient::with_override(
        "http://127.0.0.1:9",
        AwsCredentials {
            access_key_id: "ASIAPOD".to_string(),
            secret_access_key: "pod-secret".to_string(),
            session_token: Some("pod-token".to_string()),
            expires_at: None,
        },
    );
    let clouds = Clouds::local_as(&base, AwsIdentity::Server(Arc::new(env), Arc::new(sts)))?;
    let (app, project_id, owner, _) = role_setup_app(clouds)?;
    let (status, setup) = send(&app, Method::GET, ROLE_SETUP, &owner, project_id, None).await?;
    assert_eq!(status, StatusCode::OK, "{setup}");
    assert_eq!(
        setup["trustedPrincipalArn"],
        "arn:aws-us-gov:iam::345678901234:root"
    );
    assert_eq!(setup["isAvailable"], true);
    assert_eq!(fake.identity_asks(), ["/aws/sts/us-gov-west-1/"]);
    Ok(())
}

/// AWS ended the session of the role that the server runs as: the next one is asked with.
#[tokio::test]
async fn the_role_setup_is_offered_when_aws_ended_the_servers_own_session() -> TestResult {
    let (fake, base) = start_fake_cloud().await?;
    *fake.identity.lock() = Some((
        "456789012345".to_string(),
        "arn:aws:sts::456789012345:assumed-role/oneuptime/task".to_string(),
    ));
    let (app, project_id, owner, _) = role_setup_app(clouds_as_a_role(&base)?)?;
    let (status, setup) = send(&app, Method::GET, ROLE_SETUP, &owner, project_id, None).await?;
    assert_eq!(status, StatusCode::OK, "{setup}");
    assert_eq!(setup["isAvailable"], true);
    assert_eq!(
        setup["trustedPrincipalArn"],
        "arn:aws:iam::456789012345:root"
    );
    assert_eq!(fake.sessions(), ["server-1", "server-2"]);
    Ok(())
}

/// The same for a change that is made through the customer's role.
#[tokio::test]
async fn a_stop_is_made_when_aws_ended_the_servers_own_session() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let w = world_as(pool, clouds_as_a_role, |_| {}).await?;
    let resource = w
        .instance("dev-api", INSTANCE, json!({"env": "dev"}))
        .await?;
    let saving = w
        .saving(Some(resource), INSTANCE, "idle", "Stop", None, None, 42.5)
        .await?;
    let body = json!({ "cloudCostRecommendationId": saving.to_string() });
    let (status, applied) = w.post(&w.owner, "/api/cloud-savings/apply", body).await?;
    assert_eq!(status, StatusCode::OK, "{applied}");
    assert_eq!(applied["status"], "Applied", "{applied}");
    assert_eq!(w.fake.instance_state(INSTANCE).as_deref(), Some("stopped"));
    Ok(())
}

/// When AWS refuses this OneUptime's identity, the IAM role way is not offered - and AWS
/// is not asked again for five minutes.
#[tokio::test]
async fn the_role_setup_is_not_offered_when_aws_refuses_the_identity() -> TestResult {
    let (fake, base) = start_fake_cloud().await?;
    let env = EnvSource::from_pairs([
        ("CLOUD_CONNECT_AWS_ACCESS_KEY_ID", "AKIAREVOKED"),
        ("CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY", "revoked-secret"),
    ]);
    let sts = Arc::new(AwsStsClient::default());
    let clouds = Clouds::local_as(&base, AwsIdentity::Server(Arc::new(env), sts))?;
    let (app, project_id, owner, _) = role_setup_app(clouds)?;
    for _ in 0..2 {
        let (status, setup) = send(&app, Method::GET, ROLE_SETUP, &owner, project_id, None).await?;
        assert_eq!(status, StatusCode::OK, "{setup}");
        assert_eq!(
            setup,
            json!({
                "isAvailable": false,
                "externalId": external_id_for_project(&project_id.to_string()),
            })
        );
    }
    assert_eq!(fake.identity_asks(), ["/aws/sts/us-east-1/"]);
    Ok(())
}
