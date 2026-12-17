//! App Platforms' Overview strip and an App Service app's activity on the test Postgres
//! (#14663):
//!
//! - `POST /api/cloud-resource/app-platforms-summary` counts a project's environments - by
//!   whether they report and by cloud - the instances live now, the environments' apps and
//!   those running, and the deploys of the window, each table as the caller may read it;
//! - `GET /api/cloud-connection/app-service-site/:id/activity` asks a fake Azure Resource
//!   Manager on 127.0.0.1 for the site's instances, deployments and image, signed in as the
//!   site's connection, for whoever may read the site.
//!
//! Each test checks what the Dashboard reads, what Azure was asked - paths, api-versions and
//! the token - and who is refused before anything is asked.

use axum::body::{Body, Bytes};
use axum::extract::State;
use axum::http::{HeaderMap, Method, Request, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PermissionScope, PlanType, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::app_platforms::app_service_activity::{
    CLOUD_LIVE_READS_PER_MINUTE, CONNECTION_OFF_MESSAGE, NOT_AN_APP_SERVICE_APP_MESSAGE,
    NO_CONNECTION_MESSAGE, SITE_NOT_FOUND_MESSAGE, TOO_MANY_READS_MESSAGE,
};
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_security::ManualClock;
use ou_testkit::or_skip;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type AnyError = Box<dyn std::error::Error + Send + Sync>;
type TestResult = Result<(), AnyError>;

const ENCRYPTION_SECRET: &str = "app-platforms-test-encryption-secret";
const JWT_SECRET: &str = "app-platforms-test-jwt-secret";
/// The server's clock.
const NOW: &str = "2026-12-16T12:00:00Z";
const TENANT: &str = "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c";
const CLIENT: &str = "00001111-aaaa-2222-bbbb-3333cccc4444";
const CLIENT_SECRET: &str = "client-secret~value";
const ARM_TOKEN: &str = "fake-arm-token";
const SUBSCRIPTION: &str = "8c5e2b7a-3f91-4d06-b4a8-6e1f0c9d2b57";
const NO_ACCESS: &str = "You are not authorized to access this project's data.";

fn now() -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(NOW)
        .map(|time| time.with_timezone(&Utc))
        .unwrap_or_default()
}

fn ago(minutes: i64) -> DateTime<Utc> {
    now() - Duration::minutes(minutes)
}

fn site_id(name: &str) -> String {
    format!(
        "/subscriptions/{SUBSCRIPTION}/resourceGroups/rg-shop/providers/Microsoft.Web/sites/{name}"
    )
}

// ---------------------------------------------------------------------------------------
// The fake Azure: Microsoft Entra ID's token and Resource Manager
// ---------------------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct Seen {
    method: Method,
    /// The path, percent-decoded, as Azure reads it.
    path: String,
    query: HashMap<String, String>,
    authorization: Option<String>,
    form: HashMap<String, String>,
}

#[derive(Default)]
struct FakeAzure {
    base: Mutex<String>,
    seen: Mutex<Vec<Seen>>,
    /// Answers by the end of a Resource Manager path, in place of the site's own.
    answers: Mutex<Vec<(String, StatusCode, Value)>>,
}

impl FakeAzure {
    /// The Resource Manager requests, in order.
    fn arm_requests(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.starts_with("/azure/"))
            .cloned()
            .collect()
    }

    /// The token requests, in order.
    fn token_requests(&self) -> Vec<Seen> {
        self.seen
            .lock()
            .iter()
            .filter(|seen| seen.path.starts_with("/azure-login/"))
            .cloned()
            .collect()
    }

    /// Answers every request whose path ends with `suffix` so.
    fn answer(&self, suffix: &str, status: StatusCode, body: Value) {
        self.answers.lock().push((suffix.to_string(), status, body));
    }
}

fn json_response(status: StatusCode, body: Value) -> Response {
    (
        status,
        [("content-type", "application/json")],
        body.to_string(),
    )
        .into_response()
}

async fn handle(
    State(fake): State<Arc<FakeAzure>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let path = percent_encoding::percent_decode_str(uri.path())
        .decode_utf8_lossy()
        .to_string();
    let query: HashMap<String, String> =
        url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes())
            .into_owned()
            .collect();
    fake.seen.lock().push(Seen {
        method: method.clone(),
        path: path.clone(),
        query: query.clone(),
        authorization: headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .map(str::to_string),
        form: url::form_urlencoded::parse(&body).into_owned().collect(),
    });
    if method == Method::POST && path.starts_with("/azure-login/") {
        return json_response(
            StatusCode::OK,
            json!({ "token_type": "Bearer", "access_token": ARM_TOKEN, "expires_in": 3599 }),
        );
    }
    let Some(arm) = path.strip_prefix("/azure") else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let answered = fake
        .answers
        .lock()
        .iter()
        .find(|(suffix, ..)| arm.ends_with(suffix.as_str()))
        .map(|(_, status, body)| (*status, body.clone()));
    if let Some((status, body)) = answered {
        return json_response(status, body);
    }
    if let Some(site) = arm.strip_suffix("/instances") {
        // Two pages, as Azure pages a long listing.
        if query.get("$skiptoken").map(String::as_str) == Some("2") {
            return json_response(
                StatusCode::OK,
                json!({
                    "value": [{
                        "id": format!("{site}/instances/instance-3"),
                        "name": "instance-3",
                        "type": "Microsoft.Web/sites/instances",
                        "properties": { "state": "READY" },
                    }],
                    "nextLink": null,
                }),
            );
        }
        let base = fake.base.lock().clone();
        return json_response(
            StatusCode::OK,
            json!({
                "value": [
                    {
                        "id": format!("{site}/instances/instance-1"),
                        "name": "instance-1",
                        "type": "Microsoft.Web/sites/instances",
                        "properties": { "state": "READY" },
                    },
                    {
                        "id": format!("{site}/instances/instance-2"),
                        "name": "instance-2",
                        "type": "Microsoft.Web/sites/instances",
                        "properties": { "state": "STOPPED" },
                    },
                ],
                "nextLink": format!("{base}/azure{site}/instances?api-version=2023-12-01&$skiptoken=2"),
            }),
        );
    }
    if let Some(site) = arm.strip_suffix("/deployments") {
        return json_response(
            StatusCode::OK,
            json!({
                "value": [
                    {
                        "id": format!("{site}/deployments/0a1b2c3d"),
                        "name": "shop/0a1b2c3d",
                        "type": "Microsoft.Web/sites/deployments",
                        "properties": {
                            "status": 3,
                            "message": "Bump the cart",
                            "author": "Dev Bot",
                            "deployer": "GITHUB_ZIP_DEPLOY",
                            "start_time": "2026-12-15T09:00:00.1234567Z",
                            "end_time": "2026-12-15T09:01:00.7654321Z",
                            "active": false,
                        },
                    },
                    {
                        "id": format!("{site}/deployments/4d1c9a8b"),
                        "name": "shop/4d1c9a8b",
                        "type": "Microsoft.Web/sites/deployments",
                        "properties": {
                            "id": "4d1c9a8b7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b",
                            "status": 4,
                            "message": "Merge pull request #212",
                            "author": "Ops Bot",
                            "deployer": "OneDeploy",
                            "start_time": "2026-12-16T09:31:12.6544526Z",
                            "end_time": "2026-12-16T09:31:45.2321301Z",
                            "active": true,
                        },
                    },
                ],
            }),
        );
    }
    if arm.ends_with("/config/web") {
        return json_response(
            StatusCode::OK,
            json!({
                "id": arm,
                "name": "web",
                "properties": {
                    "linuxFxVersion": "DOCKER|registry.example.com/shop:1.4.2",
                    // Never read: the reader keeps only the image.
                    "publishingUsername": "$shop",
                },
            }),
        );
    }
    json_response(
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "ResourceNotFound", "message": "Not found." } }),
    )
}

async fn start_fake_azure() -> Result<(Arc<FakeAzure>, String), AnyError> {
    let fake = Arc::new(FakeAzure::default());
    let app = Router::new().fallback(handle).with_state(Arc::clone(&fake));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    *fake.base.lock() = base.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((fake, base))
}

// ---------------------------------------------------------------------------------------
// The world: a project, its people, and the server
// ---------------------------------------------------------------------------------------

/// The people of the project, each with the permissions their name says.
struct People {
    owner: String,
    app_platform_viewer: String,
    /// Reads cloud resources carrying the project's "shop" label alone.
    shop_reader: String,
    /// Reads Cloud's resources and instances, not App Platforms' apps.
    cloud_viewer: String,
    /// Reads incidents alone.
    incident_reader: String,
    /// In another project.
    outsider: String,
}

struct World {
    pool: PgPool,
    app: Router,
    fake: Arc<FakeAzure>,
    clock: Arc<ManualClock>,
    project: Uuid,
    other_project: Uuid,
    shop_label: Uuid,
    people: People,
}

async fn insert_project(pool: &PgPool, id: Uuid, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, $2, $3, 1)"#,
    )
    .bind(id)
    .bind(name)
    .bind(format!("{}-{}", name.to_lowercase(), id.simple()))
    .execute(pool)
    .await?;
    Ok(())
}

async fn world(pool: PgPool) -> Result<World, AnyError> {
    let (fake, base) = start_fake_azure().await?;
    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    insert_project(&pool, project, "Shop").await?;
    insert_project(&pool, other_project, "Elsewhere").await?;
    let shop_label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "isArchived", "version")
           VALUES ($1, $2, 'shop', $3, '#2ecc71', false, 1)"#,
    )
    .bind(shop_label)
    .bind(project)
    .bind(format!("lbl-{shop_label}"))
    .execute(&pool)
    .await?;

    let resolver = Arc::new(InMemoryAuthResolver::new(JWT_SECRET));
    for id in [project, other_project] {
        resolver.add_project(ProjectAuthState {
            project_id: id.to_string(),
            is_blocked: false,
            current_plan: Some(PlanType::Enterprise),
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }
    let shop_only = UserPermission::allow("ReadCloudResource")
        .with_scope(PermissionScope::Labels)
        .with_labels([shop_label.to_string()]);
    let mut tokens = Vec::new();
    for (in_project, permissions) in [
        (project, vec![UserPermission::allow("ProjectOwner")]),
        (project, vec![UserPermission::allow("AppPlatformViewer")]),
        (project, vec![shop_only]),
        (project, vec![UserPermission::allow("CloudViewer")]),
        (project, vec![UserPermission::allow("ReadIncident")]),
        (other_project, vec![UserPermission::allow("ProjectOwner")]),
    ] {
        let user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "email", "name", "slug", "version") VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(user)
        .bind(format!("{}@app-platforms.test", user.simple()))
        .bind(format!("Person {}", &user.simple().to_string()[..6]))
        .bind(format!("user-{}", user.simple()))
        .execute(&pool)
        .await?;
        resolver.set_user_global_permissions(
            user.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![in_project.to_string()],
                global_permissions: vec!["User".to_string()],
            },
        );
        resolver.set_user_tenant_permissions(
            user.to_string(),
            in_project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions,
            },
            Vec::new(),
        );
        tokens.push(resolver.sign_user_jwt(&UserSessionClaims {
            user_id: user.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?);
    }
    let [owner, app_platform_viewer, shop_reader, cloud_viewer, incident_reader, outsider] =
        <[String; 6]>::try_from(tokens).map_err(|_| "six people were signed in")?;

    let mut state = CoreDomainState::with_in_memory_providers(
        CoreDomainConfig {
            encryption_secret: ENCRYPTION_SECRET.to_string(),
            ..CoreDomainConfig::default()
        },
        resolver,
        Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>,
    );
    let clock = Arc::new(ManualClock::new(
        u64::try_from(now().timestamp_millis()).unwrap_or_default(),
    ));
    state.clock = clock.clone();
    state.clouds = Some(Clouds::local(
        &base,
        AwsKeys {
            access_key_id: "AKIAUNUSED".to_string(),
            secret_access_key: "unused".to_string(),
            session_token: None,
        },
    )?);
    Ok(World {
        pool,
        app: build_router(Arc::new(state)),
        fake,
        clock,
        project,
        other_project,
        shop_label,
        people: People {
            owner,
            app_platform_viewer,
            shop_reader,
            cloud_viewer,
            incident_reader,
            outsider,
        },
    })
}

/// A cloud resource of the world to seed.
#[derive(Debug, Clone, Default)]
struct Resource<'a> {
    kind: &'a str,
    provider: Option<&'a str>,
    status: Option<&'a str>,
    last_seen: Option<DateTime<Utc>>,
    archived: bool,
    resource_type: Option<&'a str>,
    provider_resource_id: Option<String>,
    connection: Option<Uuid>,
}

impl World {
    async fn send(
        &self,
        method: Method,
        path: &str,
        token: Option<&str>,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), AnyError> {
        let mut builder = Request::builder()
            .method(method)
            .uri(path)
            .header(HEADER_PROJECT_ID, self.project.to_string());
        if let Some(token) = token {
            builder = builder.header("cookie", format!("user-token={token}"));
        }
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(Body::from(body.to_string()))?,
            None => builder.body(Body::empty())?,
        };
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let bytes = response.into_body().collect().await?.to_bytes();
        let json = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)?
        };
        Ok((status, json))
    }

    async fn summary(&self, token: &str, body: Value) -> Result<(StatusCode, Value), AnyError> {
        self.send(
            Method::POST,
            "/api/cloud-resource/app-platforms-summary",
            Some(token),
            Some(body),
        )
        .await
    }

    async fn activity(&self, token: &str, site: Uuid) -> Result<(StatusCode, Value), AnyError> {
        self.send(
            Method::GET,
            &format!("/api/cloud-connection/app-service-site/{site}/activity"),
            Some(token),
            None,
        )
        .await
    }

    /// A cloud resource of `project`.
    async fn resource(
        &self,
        project: Uuid,
        name: &str,
        resource: Resource<'_>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug",
                   "resourceIdentifier", "cloudResourceKind", "cloudProvider",
                   "otelCollectorStatus", "lastSeenAt", "isArchived", "cloudResourceType",
                   "providerResourceId", "cloudConnectionId")
               VALUES ($1, 1, $2, $3, $4, $4, $5, $6, $7, $8, $9, $10, $11, $12)"#,
        )
        .bind(id)
        .bind(project)
        .bind(name)
        .bind(format!("{name}-{}", id.simple()))
        .bind(if resource.kind.is_empty() {
            "environment"
        } else {
            resource.kind
        })
        .bind(resource.provider)
        .bind(resource.status)
        .bind(resource.last_seen)
        .bind(resource.archived)
        .bind(resource.resource_type)
        .bind(resource.provider_resource_id)
        .bind(resource.connection)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn environment(
        &self,
        name: &str,
        provider: &str,
        status: Option<&str>,
        last_seen: Option<DateTime<Utc>>,
    ) -> Result<Uuid, AnyError> {
        self.resource(
            self.project,
            name,
            Resource {
                provider: Some(provider),
                status,
                last_seen,
                ..Resource::default()
            },
        )
        .await
    }

    async fn label(&self, resource: Uuid) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "CloudResourceLabel" ("cloudResourceId", "labelId") VALUES ($1, $2)"#,
        )
        .bind(resource)
        .bind(self.shop_label)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn instance(
        &self,
        project: Uuid,
        environment: Uuid,
        last_seen: DateTime<Utc>,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "CloudResourceInstance" ("_id", "version", "projectId", "cloudResourceId",
                   "instanceName", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(environment)
        .bind(format!("instance-{}", Uuid::new_v4().simple()))
        .bind(last_seen)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    async fn app(
        &self,
        project: Uuid,
        environment: Uuid,
        last_seen: DateTime<Utc>,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudApp" ("_id", "version", "projectId", "cloudResourceId", "appKey",
                   "name", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $4, $5)"#,
        )
        .bind(id)
        .bind(project)
        .bind(environment)
        .bind(format!("app-{}", id.simple()))
        .bind(last_seen)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// A revision of `app`: a deploy when it names the revision it replaced.
    async fn revision(
        &self,
        app: Uuid,
        environment: Uuid,
        first_seen: DateTime<Utc>,
        previous: Option<&str>,
    ) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "CloudAppRevision" ("_id", "version", "projectId", "cloudResourceId",
                   "cloudAppId", "revision", "previousRevision", "firstSeenAt", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $7)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project)
        .bind(environment)
        .bind(app)
        .bind(format!("rev-{}", Uuid::new_v4().simple()))
        .bind(previous)
        .bind(first_seen)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// An Azure connection of the project, on and signed in as the test's app, unless
    /// `config` says otherwise.
    async fn azure_connection(
        &self,
        provider: &str,
        enabled: bool,
        config: Value,
    ) -> Result<Uuid, AnyError> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider",
                   "config", "secrets", "isEnabled")
               VALUES ($1, 1, $2, 'Azure', $3, $4, $5, $6)"#,
        )
        .bind(id)
        .bind(self.project)
        .bind(provider)
        .bind(config)
        .bind(ou_crypto::encrypt(
            &json!({ "clientSecret": CLIENT_SECRET }).to_string(),
            ENCRYPTION_SECRET,
        ))
        .bind(enabled)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    async fn connection(&self) -> Result<Uuid, AnyError> {
        self.azure_connection(
            "azure",
            true,
            json!({
                "authMethod": "azure-client-secret",
                "tenantId": TENANT,
                "clientId": CLIENT,
                "cloud": "public",
            }),
        )
        .await
    }

    /// An App Service app's site (or slot) of the project, read through `connection`.
    async fn site(
        &self,
        name: &str,
        provider_resource_id: String,
        connection: Option<Uuid>,
    ) -> Result<Uuid, AnyError> {
        let resource_type = if provider_resource_id.contains("/slots/") {
            "Microsoft.Web/sites/slots"
        } else {
            "Microsoft.Web/sites"
        };
        self.resource(
            self.project,
            name,
            Resource {
                kind: "resource",
                provider: Some("azure"),
                resource_type: Some(resource_type),
                provider_resource_id: Some(provider_resource_id),
                connection,
                ..Resource::default()
            },
        )
        .await
    }
}

fn message_of(answer: &Value) -> &str {
    answer
        .get("message")
        .or_else(|| answer.get("error"))
        .and_then(Value::as_str)
        .unwrap_or_default()
}

// ---------------------------------------------------------------------------------------
// POST /api/cloud-resource/app-platforms-summary
// ---------------------------------------------------------------------------------------

/// The project of `app_platforms_world`: five environments that count - two on AWS, one on
/// Google Cloud, one on Azure, one on a cloud the strip does not draw - and three that do
/// not; instances, apps and revisions in and out of the windows; and another project's.
/// The "shop" label is on the quiet AWS environment and the new Google Cloud one.
async fn app_platforms_world(pool: PgPool) -> Result<World, AnyError> {
    let w = world(pool).await?;
    let aws_live = w
        .environment("aws-live", "aws", Some("connected"), Some(ago(1)))
        .await?;
    let aws_quiet = w
        .environment("aws-quiet", "aws", Some("disconnected"), Some(ago(120)))
        .await?;
    let gcp_new = w.environment("gcp-new", "gcp", None, None).await?;
    w.environment("azure-quiet", "azure", None, Some(ago(24 * 60)))
        .await?;
    w.environment("oracle-live", "oracle", Some("connected"), Some(ago(0)))
        .await?;
    for labelled in [aws_quiet, gcp_new] {
        w.label(labelled).await?;
    }
    let archived = w
        .resource(
            w.project,
            "aws-archived",
            Resource {
                provider: Some("aws"),
                status: Some("connected"),
                last_seen: Some(ago(1)),
                archived: true,
                ..Resource::default()
            },
        )
        .await?;
    let deleted = w
        .environment("aws-deleted", "aws", Some("connected"), Some(ago(1)))
        .await?;
    sqlx::query(r#"UPDATE "CloudResource" SET "deletedAt" = NOW() WHERE "_id" = $1"#)
        .bind(deleted)
        .execute(&w.pool)
        .await?;
    // One of Cloud's resources, not an environment.
    let vm = w
        .resource(
            w.project,
            "vm",
            Resource {
                kind: "resource",
                provider: Some("aws"),
                status: Some("connected"),
                last_seen: Some(ago(1)),
                ..Resource::default()
            },
        )
        .await?;
    let elsewhere = w
        .resource(
            w.other_project,
            "elsewhere",
            Resource {
                provider: Some("aws"),
                status: Some("connected"),
                last_seen: Some(ago(1)),
                ..Resource::default()
            },
        )
        .await?;

    // Instances: every one of the project heard from in the live window counts.
    for (environment, minutes) in [
        (aws_live, 5),
        (aws_quiet, 10),
        (aws_live, 60),
        (archived, 1),
        (vm, 1),
        (gcp_new, 180),
    ] {
        w.instance(w.project, environment, ago(minutes)).await?;
    }
    w.instance(w.other_project, elsewhere, ago(1)).await?;

    // Apps: those of the environments; running while heard from in the live window.
    let live_app = w.app(w.project, aws_live, ago(2)).await?;
    let quiet_app = w.app(w.project, aws_quiet, ago(180)).await?;
    let new_app = w.app(w.project, gcp_new, ago(1)).await?;
    let archived_app = w.app(w.project, archived, ago(0)).await?;
    w.app(w.project, vm, ago(0)).await?;
    w.app(w.project, deleted, ago(0)).await?;
    w.app(w.other_project, elsewhere, ago(0)).await?;

    // Revisions: a deploy replaced another in the deploys' window.
    w.revision(live_app, aws_live, ago(60), Some("v1")).await?;
    w.revision(live_app, aws_live, ago(60), None).await?;
    w.revision(quiet_app, aws_quiet, ago(2 * 24 * 60), Some("v7"))
        .await?;
    w.revision(quiet_app, aws_quiet, ago(30), Some("v8"))
        .await?;
    w.revision(new_app, gcp_new, ago(10 * 60), Some("v2"))
        .await?;
    w.revision(archived_app, archived, ago(60), Some("x"))
        .await?;
    Ok(w)
}

#[tokio::test]
async fn the_strip_counts_the_projects_environments_instances_apps_and_deploys() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = app_platforms_world(pool).await?;

    let (status, answer) = w
        .summary(
            &w.people.owner,
            json!({ "liveWindowMinutes": 15, "deploysWindowHours": 24 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({
            "liveWindowMinutes": 15,
            "deploysWindowHours": 24,
            "environments": 5,
            "connectedEnvironments": 2,
            "waitingEnvironments": 1,
            "disconnectedEnvironments": 2,
            "environmentsByProvider": { "aws": 2, "gcp": 1, "azure": 1 },
            "liveInstances": 4,
            "apps": 3,
            "runningApps": 2,
            "deploys": 3,
        })
    );

    // The strip's own windows when the request names none.
    let (status, left_out) = w.summary(&w.people.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{left_out}");
    assert_eq!(left_out, answer);

    // Wider windows: more instances live, every app running, the older deploy too.
    let (status, wider) = w
        .summary(
            &w.people.owner,
            json!({ "liveWindowMinutes": 240, "deploysWindowHours": 72 }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{wider}");
    assert_eq!(wider["liveWindowMinutes"], 240);
    assert_eq!(wider["deploysWindowHours"], 72);
    assert_eq!(wider["environments"], 5);
    assert_eq!(wider["liveInstances"], 6);
    assert_eq!(wider["apps"], 3);
    assert_eq!(wider["runningApps"], 3);
    assert_eq!(wider["deploys"], 4);

    // App Platforms' own role reads what the owner does.
    let (status, viewer) = w.summary(&w.people.app_platform_viewer, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{viewer}");
    assert_eq!(viewer, answer);
    Ok(())
}

#[tokio::test]
async fn each_table_is_counted_as_the_caller_may_read_it() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = app_platforms_world(pool).await?;

    // Kept to the "shop" label: its two environments, and what runs in them.
    let (status, shop) = w.summary(&w.people.shop_reader, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{shop}");
    assert_eq!(
        shop,
        json!({
            "liveWindowMinutes": 15,
            "deploysWindowHours": 24,
            "environments": 2,
            "connectedEnvironments": 0,
            "waitingEnvironments": 1,
            "disconnectedEnvironments": 1,
            "environmentsByProvider": { "aws": 1, "gcp": 1, "azure": 0 },
            "liveInstances": 1,
            "apps": 2,
            "runningApps": 1,
            "deploys": 2,
        })
    );

    // Cloud's viewer reads the environments and their instances but not App Platforms'
    // apps: refused, never a strip with a guess in it.
    let (status, cloud_viewer) = w.summary(&w.people.cloud_viewer, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{cloud_viewer}");
    assert!(
        message_of(&cloud_viewer).starts_with("You do not have permission to read apps. "),
        "{cloud_viewer}"
    );
    assert!(cloud_viewer.get("environments").is_none(), "{cloud_viewer}");

    // Someone who reads none of the tables, and someone of another project.
    let (status, incidents_only) = w.summary(&w.people.incident_reader, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{incidents_only}");
    assert!(
        message_of(&incidents_only)
            .starts_with("You do not have permission to read cloud resources. "),
        "{incidents_only}"
    );
    assert!(incidents_only.get("environments").is_none());
    let (status, outsider) = w.summary(&w.people.outsider, json!({})).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{outsider}");
    assert_eq!(message_of(&outsider), NO_ACCESS);
    Ok(())
}

#[tokio::test]
async fn a_window_named_wrongly_is_refused_before_anything_is_read() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    // Before the caller is asked who they are, too.
    let (status, answer) = w
        .send(
            Method::POST,
            "/api/cloud-resource/app-platforms-summary",
            None,
            Some(json!({ "liveWindowMinutes": 0 })),
        )
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        message_of(&answer),
        "liveWindowMinutes is a whole number of minutes from 1 to 527040, such as 15. Leave it out to count in the last 15\u{00A0}minutes."
    );
    let (status, answer) = w
        .summary(&w.people.owner, json!({ "deploysWindowHours": 1.5 }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert!(message_of(&answer).starts_with("deploysWindowHours is a whole number of hours"));
    // An empty project's strip: every count none.
    let (status, empty) = w.summary(&w.people.owner, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{empty}");
    assert_eq!(empty["environments"], 0);
    assert_eq!(
        empty["environmentsByProvider"],
        json!({ "aws": 0, "gcp": 0, "azure": 0 })
    );
    assert_eq!(empty["deploys"], 0);
    Ok(())
}

// ---------------------------------------------------------------------------------------
// GET /api/cloud-connection/app-service-site/:cloudResourceId/activity
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn an_app_service_apps_activity_is_asked_of_azure_as_the_connections_app() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w.connection().await?;
    let site_path = site_id("shop");
    let site = w.site("shop", site_path.clone(), Some(connection)).await?;

    let (status, answer) = w.activity(&w.people.owner, site).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer,
        json!({
            "readAt": "2026-12-16T12:00:00.000Z",
            "instances": {
                "items": [
                    { "id": "instance-1", "state": "READY" },
                    { "id": "instance-2", "state": "STOPPED" },
                    { "id": "instance-3", "state": "READY" },
                ],
            },
            "deployments": {
                "items": [
                    {
                        "id": "4d1c9a8b7e6f5a4b3c2d1e0f9a8b7c6d5e4f3a2b",
                        "status": "succeeded",
                        "active": true,
                        "author": "Ops Bot",
                        "deployer": "OneDeploy",
                        "message": "Merge pull request #212",
                        "startTime": "2026-12-16T09:31:12.654Z",
                        "endTime": "2026-12-16T09:31:45.232Z",
                    },
                    {
                        "id": "0a1b2c3d",
                        "status": "failed",
                        "active": false,
                        "author": "Dev Bot",
                        "deployer": "GITHUB_ZIP_DEPLOY",
                        "message": "Bump the cart",
                        "startTime": "2026-12-15T09:00:00.123Z",
                        "endTime": "2026-12-15T09:01:00.765Z",
                    },
                ],
            },
            "image": "registry.example.com/shop:1.4.2",
        })
    );

    // Signed in once, as the connection's app, for Resource Manager.
    let tokens = w.fake.token_requests();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].method, Method::POST);
    assert_eq!(
        tokens[0].path,
        format!("/azure-login/{TENANT}/oauth2/v2.0/token")
    );
    assert_eq!(
        tokens[0].form.get("grant_type").map(String::as_str),
        Some("client_credentials")
    );
    assert_eq!(
        tokens[0].form.get("client_id").map(String::as_str),
        Some(CLIENT)
    );
    assert_eq!(
        tokens[0].form.get("client_secret").map(String::as_str),
        Some(CLIENT_SECRET)
    );
    assert_eq!(
        tokens[0].form.get("scope").map(String::as_str),
        Some("https://management.azure.com/.default")
    );

    // The site's three reads - and the instances' second page - at the fixed api-version,
    // with the token; never the app settings' list action.
    let arm = w.fake.arm_requests();
    let mut paths: Vec<String> = arm.iter().map(|seen| seen.path.clone()).collect();
    paths.sort();
    assert_eq!(
        paths,
        vec![
            format!("/azure{site_path}/config/web"),
            format!("/azure{site_path}/deployments"),
            format!("/azure{site_path}/instances"),
            format!("/azure{site_path}/instances"),
        ]
    );
    for seen in &arm {
        assert_eq!(seen.method, Method::GET, "{seen:?}");
        assert_eq!(
            seen.query.get("api-version").map(String::as_str),
            Some("2023-12-01"),
            "{seen:?}"
        );
        assert_eq!(
            seen.authorization.as_deref(),
            Some("Bearer fake-arm-token"),
            "{seen:?}"
        );
        assert!(
            !seen.path.to_lowercase().contains("appsettings"),
            "{seen:?}"
        );
        assert!(!seen.path.to_lowercase().contains("/list"), "{seen:?}");
    }
    assert_eq!(
        arm.iter()
            .filter(|seen| seen.query.get("$skiptoken").map(String::as_str) == Some("2"))
            .count(),
        1
    );

    // A page left open asks Azure once a minute at most.
    w.clock.advance_ms(59_999);
    let (status, kept) = w.activity(&w.people.owner, site).await?;
    assert_eq!(status, StatusCode::OK, "{kept}");
    assert_eq!(kept, answer);
    assert_eq!(w.fake.arm_requests().len(), 4);
    w.clock.advance_ms(1);
    let (status, again) = w.activity(&w.people.owner, site).await?;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["readAt"], "2026-12-16T12:01:00.000Z");
    assert_eq!(w.fake.arm_requests().len(), 8);
    Ok(())
}

#[tokio::test]
async fn each_part_azure_will_not_answer_says_why_and_the_others_are_shown() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w.connection().await?;
    let site = w.site("shop", site_id("shop"), Some(connection)).await?;
    w.fake.answer(
        "/deployments",
        StatusCode::FORBIDDEN,
        json!({ "error": { "code": "AuthorizationFailed", "message": "The client does not have authorization to perform action 'Microsoft.Web/sites/deployments/read'." } }),
    );
    w.fake.answer(
        "/config/web",
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "ResourceNotFound", "message": "Not found." } }),
    );
    let (status, answer) = w.activity(&w.people.owner, site).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["instances"]["items"].as_array().map(Vec::len),
        Some(3)
    );
    assert_eq!(
        answer["deployments"],
        json!({ "items": null, "error": "no-access" })
    );
    assert_eq!(answer["image"], Value::Null);

    // Azure throttling every try: asked again three times, then busy.
    let throttled = w
        .site("throttled", site_id("throttled"), Some(connection))
        .await?;
    w.fake.answer(
        "/throttled/instances",
        StatusCode::TOO_MANY_REQUESTS,
        json!({ "error": { "code": "TooManyRequests" } }),
    );
    let (status, answer) = w.activity(&w.people.owner, throttled).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["instances"],
        json!({ "items": null, "error": "busy" })
    );
    assert_eq!(
        w.fake
            .arm_requests()
            .iter()
            .filter(|seen| seen.path.ends_with("/throttled/instances"))
            .count(),
        4
    );
    // A site gone from Azure.
    let gone = w.site("gone", site_id("gone"), Some(connection)).await?;
    w.fake.answer(
        "/gone/instances",
        StatusCode::NOT_FOUND,
        json!({ "error": { "code": "ResourceNotFound" } }),
    );
    let (status, answer) = w.activity(&w.people.owner, gone).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["instances"],
        json!({ "items": null, "error": "not-found" })
    );
    Ok(())
}

#[tokio::test]
async fn a_deployment_slot_is_read_at_its_own_id() -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w.connection().await?;
    let slot_path = format!("{}/slots/staging", site_id("shop"));
    let slot = w
        .site("shop-staging", slot_path.clone(), Some(connection))
        .await?;
    let (status, answer) = w.activity(&w.people.owner, slot).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["image"], "registry.example.com/shop:1.4.2");
    let mut paths: Vec<String> = w
        .fake
        .arm_requests()
        .into_iter()
        .map(|seen| seen.path)
        .collect();
    paths.sort();
    paths.dedup();
    assert_eq!(
        paths,
        vec![
            format!("/azure{slot_path}/config/web"),
            format!("/azure{slot_path}/deployments"),
            format!("/azure{slot_path}/instances"),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_site_the_asker_may_not_read_or_cannot_be_asked_about_is_refused_before_azure_is_asked(
) -> TestResult {
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w.connection().await?;
    let site = w.site("shop", site_id("shop"), Some(connection)).await?;

    // Kept to the "shop" label, which the site does not carry: no such site for them.
    let (status, answer) = w.activity(&w.people.shop_reader, site).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(message_of(&answer), SITE_NOT_FOUND_MESSAGE);
    // Someone who may not read cloud resources at all, and someone of another project.
    let (status, answer) = w.activity(&w.people.incident_reader, site).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    let (status, answer) = w.activity(&w.people.outsider, site).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(message_of(&answer), NO_ACCESS);
    // Another project's site.
    let elsewhere = w
        .resource(
            w.other_project,
            "elsewhere",
            Resource {
                kind: "resource",
                provider: Some("azure"),
                resource_type: Some("Microsoft.Web/sites"),
                provider_resource_id: Some(site_id("elsewhere")),
                ..Resource::default()
            },
        )
        .await?;
    let (status, answer) = w.activity(&w.people.owner, elsewhere).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(message_of(&answer), SITE_NOT_FOUND_MESSAGE);

    // What is no App Service app: an App Service plan, and an AWS instance.
    let plan = w
        .site(
            "plan",
            site_id("shop").replace("/sites/shop", "/serverfarms/plan"),
            Some(connection),
        )
        .await?;
    let ec2 = w
        .resource(
            w.project,
            "ec2",
            Resource {
                kind: "resource",
                provider: Some("aws"),
                resource_type: Some("AWS::EC2::Instance"),
                provider_resource_id: Some(
                    "arn:aws:ec2:us-east-1:123456789012:instance/i-0abc".to_string(),
                ),
                ..Resource::default()
            },
        )
        .await?;
    for not_an_app in [plan, ec2] {
        let (status, answer) = w.activity(&w.people.owner, not_an_app).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(message_of(&answer), NOT_AN_APP_SERVICE_APP_MESSAGE);
    }

    // A site no connection reads, read by another cloud's, or whose connection is off.
    let unread = w.site("unread", site_id("unread"), None).await?;
    let aws_connection = w.azure_connection("aws", true, json!({})).await?;
    let read_by_aws = w
        .site("read-by-aws", site_id("read-by-aws"), Some(aws_connection))
        .await?;
    for site in [unread, read_by_aws] {
        let (status, answer) = w.activity(&w.people.owner, site).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
        assert_eq!(message_of(&answer), NO_CONNECTION_MESSAGE);
    }
    let off = w
        .azure_connection(
            "azure",
            false,
            json!({ "tenantId": TENANT, "clientId": CLIENT, "cloud": "public" }),
        )
        .await?;
    let site_off = w.site("off", site_id("off"), Some(off)).await?;
    let (status, answer) = w.activity(&w.people.owner, site_off).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(message_of(&answer), CONNECTION_OFF_MESSAGE);

    // A connection whose app is no app: refused in the words of its settings.
    let wrong = w
        .azure_connection(
            "azure",
            true,
            json!({ "tenantId": "contoso", "clientId": CLIENT, "cloud": "public" }),
        )
        .await?;
    let site_wrong = w.site("wrong", site_id("wrong"), Some(wrong)).await?;
    let (status, answer) = w.activity(&w.people.owner, site_wrong).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(
        message_of(&answer),
        "Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com."
    );

    let asked = w.fake.seen.lock().clone();
    assert!(asked.is_empty(), "{asked:?}");

    // The label on the site: now the "shop" reader may ask about it.
    w.label(site).await?;
    let (status, answer) = w.activity(&w.people.shop_reader, site).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["instances"]["items"].as_array().map(Vec::len),
        Some(3)
    );
    Ok(())
}

#[tokio::test]
async fn a_connections_live_reads_are_counted_and_past_the_limit_azure_is_not_asked() -> TestResult
{
    let (_pg, pool) = or_skip!(fresh_pool().await?);
    let w = world(pool).await?;
    let connection = w.connection().await?;
    let limit = usize::try_from(CLOUD_LIVE_READS_PER_MINUTE)?;
    let mut sites = Vec::new();
    for index in 0..=limit {
        let name = format!("site-{index}");
        sites.push(w.site(&name, site_id(&name), Some(connection)).await?);
    }
    // Each its own site, so none is answered from the minute's kept reads.
    for site in &sites[..limit] {
        let (status, answer) = w.activity(&w.people.owner, *site).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
    }
    let asked = w.fake.arm_requests().len();
    assert_eq!(asked, 4 * limit);
    let (status, answer) = w.activity(&w.people.owner, sites[limit]).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{answer}");
    assert_eq!(message_of(&answer), TOO_MANY_READS_MESSAGE);
    assert_eq!(w.fake.arm_requests().len(), asked);
    // A site read this minute is still answered: from what was kept, not from Azure.
    let (status, _) = w.activity(&w.people.owner, sites[0]).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(w.fake.arm_requests().len(), asked);

    // The next minute, Azure is asked again.
    w.clock.advance_ms(60_000);
    let (status, answer) = w.activity(&w.people.owner, sites[limit]).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(w.fake.arm_requests().len(), asked + 4);
    Ok(())
}
