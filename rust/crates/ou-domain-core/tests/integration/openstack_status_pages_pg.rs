//! What is made for the status pages of an OpenStack cloud (#17464), through the routes its
//! page in the Dashboard calls, on PostgreSQL with the hooks the server has: the page itself, an
//! objective for each of its rows, and the private page of one of the cloud's projects.

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_base_api::{
    AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID,
};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, CreateBy, DbError, HookContext, HookRegistryError, InteractionProps, ModelHooks,
    OnCreate, PgHookRegistry, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps, ProjectBillingConfig};
use ou_domain_core::infra_jobs::openstack_notices_send::OPENSTACK_SEND_NOTICES_JOB;
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_core::openstack_notice_writer::{
    prepare_for_incident, register_notice_hooks, IncidentOnAPart,
};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_domain_incidents::hooks::IncidentsHookDeps;
use ou_jobs::PgJobQueue;
use ou_model_hooks::{DashboardUrl, ModelHookDeps};
use ou_openstack::status_page_service::STATUS_PAGE_SERVICES;
use ou_testkit::{or_skip, TestPgDatabase};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::testing::run_owed_notices;
use ou_workers::ExecutorDeps;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const SECRET: &str = "openstack-status-pages-test-secret";

const CHANGED: &str =
    "This cloud has changed since you looked. Look at what this would make again.";
const FULL: &str = "The disk is full.";

/// Permissions, each with what it lets somebody make.
type Rights = [(&'static str, &'static str)];

/// What somebody needs who makes a cloud's page.
const PAGE_RIGHTS: [(&str, &str); 6] = [
    ("CreateProjectStatusPage", "status pages"),
    ("CreateStatusPageGroup", "status page groups"),
    ("CreateStatusPageResource", "status page resources"),
    ("CreateProjectMonitor", "monitors"),
    ("CreateMonitorGroup", "monitor groups"),
    ("CreateMonitorGroupResource", "monitor group resources"),
];

/// What they need to see what is there.
const READS: [&str; 7] = [
    "ReadOpenStackCloud",
    "ReadProjectMonitor",
    "ReadMonitorGroup",
    "ReadProjectStatusPage",
    "ReadStatusPageGroup",
    "ReadStatusPageResource",
    "ReadServiceLevelObjective",
];

/// Refuses each row of a page that is called this, for as long as it is.
#[derive(Clone, Default)]
struct RefusesRow(Arc<Mutex<Option<&'static str>>>);

#[async_trait]
impl ModelHooks for RefusesRow {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = create_by.data.get("displayName").and_then(Value::as_str);
        if name.is_some() && name == *self.0.lock() {
            return Err(DbError::BadData(FULL.to_string()));
        }
        Ok(OnCreate::new(create_by))
    }
}

/// Every hook the server has for what is made here.
pub(super) fn every_hook(pool: &PgPool, secret: &str) -> Result<PgHookRegistry, HookRegistryError> {
    let mut hooks = PgHookRegistry::new();
    let postgres = ModelHookDeps::new().with_postgres(pool.clone());
    ou_model_hooks::register_model_hooks(&mut hooks, &postgres)?;
    let incidents = IncidentsHookDeps::new(false)
        .with_postgres(pool.clone())
        .with_encryption_secret(secret);
    ou_domain_incidents::hooks::register_model_hooks(&mut hooks, &incidents)?;
    let billing = ProjectBillingConfig {
        pool: Some(pool.clone()),
        ..ProjectBillingConfig::default()
    };
    let deps = CoreHookDeps {
        billing,
        ..CoreHookDeps::default()
    };
    register_model_hooks_with_deps(&mut hooks, deps)?;
    register_notice_hooks(&mut hooks)?;
    let locks = Arc::new(LocalCacheBackend::new(64));
    register_monitor_status_hooks(&mut hooks, locks, DashboardUrl::default())?;
    Ok(hooks)
}

/// The service the server saves its records through.
pub(super) fn service_with(pool: &PgPool, secret: &str, hooks: PgHookRegistry) -> Arc<PgService> {
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            encryption_secret: secret.to_string(),
            ..PgServiceConfig::default()
        },
    ))
}

/// Gives a project that was only written to the database what monitors are made with.
pub(super) async fn can_make_monitors(pool: &PgPool, project: Uuid) -> Result<(), sqlx::Error> {
    for (table, name, columns) in [
        ("MonitorStatus", "Up", r#""priority", "isOperationalState""#),
        ("MonitorStatus", "Down", r#""priority", "isOfflineState""#),
        ("IncidentSeverity", "Sev 1", r#""order", "isArchived""#),
        ("AlertSeverity", "Sev 1", r#""order", "isArchived""#),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("_id", "version", "projectId", "name", "slug", "color", {columns})
               VALUES ($1, 1, $2, $3, $4, '#3b82f6', 2, $5)"#
        )))
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(name)
        .bind(format!("s-{}", Uuid::new_v4().simple()))
        .bind(table == "MonitorStatus")
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// ProdCloud, in a project with the statuses and severities every project starts with.
struct Cloud {
    app: Router,
    pool: PgPool,
    service: Arc<PgService>,
    resolver: Arc<InMemoryAuthResolver>,
    refuses_row: RefusesRow,
    project: String,
    cloud: Uuid,
    owner: String,
    _db: TestPgDatabase,
}

impl Cloud {
    async fn start(db: TestPgDatabase, pool: PgPool) -> TestResult<Self> {
        let refuses_row = RefusesRow::default();
        let mut hooks = every_hook(&pool, SECRET)?;
        hooks.register_additional("StatusPageResource", Arc::new(refuses_row.clone()))?;
        let service = service_with(&pool, SECRET, hooks);

        let resolver = Arc::new(InMemoryAuthResolver::new("openstack-status-pages"));
        let mut state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                encryption_secret: SECRET.to_string(),
                ..CoreDomainConfig::default()
            },
            Arc::clone(&resolver) as Arc<dyn AuthResolver>,
            Arc::new(PgCoreStore::new(pool.clone())),
        );
        state.records = Some(Arc::clone(&service));

        let mut cloud = Self {
            app: build_router(Arc::new(state)),
            pool,
            service,
            resolver,
            refuses_row,
            project: String::new(),
            cloud: Uuid::new_v4(),
            owner: String::new(),
            _db: db,
        };
        cloud.project = cloud.add("Project", json!({ "name": "Acme" })).await?;
        cloud.is_on_plan(None);
        cloud.owner = cloud.somebody(&["ProjectOwner"]).await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'ProdCloud', 'prod-cloud')"#,
        )
        .bind(cloud.cloud)
        .bind(cloud.project_id()?)
        .execute(&cloud.pool)
        .await?;
        Ok(cloud)
    }

    fn project_id(&self) -> Result<Uuid, uuid::Error> {
        Uuid::parse_str(&self.project)
    }

    /// Saves a record as OneUptime does, and answers its id.
    async fn add(&self, table: &str, record: Value) -> TestResult<String> {
        let table = find_table(table).ok_or("no such table")?;
        let Value::Object(record) = record else {
            return Err("no record".into());
        };
        let made = self
            .service
            .create(table, record, &InteractionProps::root(), Vec::new())
            .await?;
        Ok(made.record["_id"].as_str().ok_or("no id")?.to_string())
    }

    /// The project's plan, or none on a server that has none.
    fn is_on_plan(&self, plan: Option<PlanType>) {
        self.resolver.add_project(ProjectAuthState {
            project_id: self.project.clone(),
            is_blocked: false,
            current_plan: plan,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
    }

    /// Somebody signed in who holds these permissions in the project, by their session's token.
    async fn somebody(&self, permissions: &[&str]) -> TestResult<String> {
        let person = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'Somebody', $2, $3)"#,
        )
        .bind(person)
        .bind(format!("{person}@example.com"))
        .bind(format!("somebody-{person}"))
        .execute(&self.pool)
        .await?;
        self.resolver.set_user_global_permissions(
            person.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![self.project.clone()],
                global_permissions: vec!["User".to_string()],
            },
        );
        self.resolver.set_user_tenant_permissions(
            person.to_string(),
            self.project.clone(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: permissions
                    .iter()
                    .map(|held| UserPermission::allow(*held))
                    .collect(),
            },
            Vec::new(),
        );
        Ok(self.resolver.sign_user_jwt(&UserSessionClaims {
            user_id: person.to_string(),
            is_master_admin: false,
            session_id: None,
            exp: None,
        })?)
    }

    /// Asks a route of the cloud's notices, as the Dashboard does.
    async fn asks(&self, who: &str, action: &str, body: Value) -> TestResult<(StatusCode, Value)> {
        let request = Request::builder()
            .method(Method::POST)
            .uri(format!(
                "/api/openstack-project-notice/{action}/{}",
                self.cloud
            ))
            .header("cookie", format!("user-token={who}"))
            .header(HEADER_PROJECT_ID, &self.project)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.app.clone().oneshot(request).await?;
        let status = response.status();
        let body = response.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?))
    }

    /// The owner is answered.
    async fn answers(&self, action: &str, body: Value) -> TestResult<Value> {
        let (status, answer) = self.asks(&self.owner, action, body).await?;
        assert_eq!(status, StatusCode::OK, "{action}: {answer}");
        Ok(answer)
    }

    /// Somebody is refused, with this status and in words that begin so.
    async fn refuses(
        &self,
        who: &str,
        action: &str,
        body: Value,
        (status, message): (StatusCode, &str),
    ) -> TestResult {
        let (answered, body) = self.asks(who, action, body).await?;
        assert_eq!(answered, status, "{action}: {body}");
        let said = body["message"].as_str().unwrap_or_default();
        assert!(said.starts_with(message), "{action}: {said}");
        Ok(())
    }

    /// The plan as it is now, and its key as the body of a make.
    async fn plan(&self) -> TestResult<(Value, Value)> {
        let answer = self.answers("status-page-plan", json!({})).await?;
        let key = json!({ "planKey": answer["planKey"] });
        Ok((answer["plan"].clone(), key))
    }

    /// A part of the cloud, of one of its projects or of none.
    async fn has(&self, kind: &str, name: &str, region: &str, of: Option<&str>) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OpenStackResource"
               ("_id", "version", "projectId", "openStackCloudId", "kind", "externalId", "name",
                "regionName", "openStackProjectId", "facts", "lastSeenAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, '{}', NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id()?)
        .bind(self.cloud)
        .bind(kind)
        .bind(match kind {
            "Project" => name.to_string(),
            _ => format!("{region}/{name}"),
        })
        .bind(name)
        .bind(region)
        .bind(of)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Compute in two regions, and Images in the first alone.
    async fn has_two_regions(&self) -> TestResult {
        self.has("Api", "compute", "RegionOne", None).await?;
        self.has("Api", "image", "RegionOne", None).await?;
        self.has("Api", "compute", "RegionTwo", None).await
    }

    /// Turns the checks from outside on that this cloud has.
    async fn is_checked_from_outside(&self) -> TestResult {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloudCheck"
               ("_id", "version", "projectId", "openStackCloudId", "isApiCheckEnabled",
                "isLifecycleCheckEnabled")
               VALUES ($1, 1, $2, $3, TRUE, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(self.project_id()?)
        .bind(self.cloud)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// The project's first record of a table that says so of itself, in the order it is shown.
    async fn first(&self, table: &str, that: &str, order: &str) -> TestResult<String> {
        let id: Uuid = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table}" WHERE "projectId" = $1 AND {that}
               ORDER BY "{order}" ASC LIMIT 1"#
        )))
        .bind(self.project_id()?)
        .fetch_one(&self.pool)
        .await?;
        Ok(id.to_string())
    }

    /// A monitor the team made from a template, for the whole of a cloud or for a region of it.
    async fn watches(
        &self,
        name: &str,
        template_id: &str,
        cloud: &str,
        region: Option<&str>,
    ) -> TestResult<String> {
        let template = catalog()?["templates"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|template| template["templateId"] == template_id)
            .cloned()
            .ok_or("no such template")?;
        let mut steps = template["monitorSteps"].to_string();
        for (placeholder, text) in [
            (
                "{{online}}",
                self.first("MonitorStatus", r#""isOperationalState""#, "priority")
                    .await?,
            ),
            (
                "{{offline}}",
                self.first("MonitorStatus", r#""isOfflineState""#, "priority")
                    .await?,
            ),
            (
                "{{incidentSeverity}}",
                self.first("IncidentSeverity", "TRUE", "order").await?,
            ),
            (
                "{{alertSeverity}}",
                self.first("AlertSeverity", "TRUE", "order").await?,
            ),
            ("{{cloud}}", cloud.to_string()),
        ] {
            steps = steps.replace(placeholder, &text);
        }
        while steps.contains("{{id}}") {
            steps = steps.replacen("{{id}}", &Uuid::new_v4().to_string(), 1);
        }
        let mut steps: Value = serde_json::from_str(&steps)?;
        if let Some(region) = region {
            steps["value"]["monitorStepsInstanceArray"][0]["value"]["openstackMonitor"]
                ["resourceFilters"]["regionName"] = json!(region);
        }
        let monitor = json!({
            "projectId": self.project,
            "name": name,
            "monitorType": "OpenStack",
            "monitorSteps": steps,
        });
        self.add("Monitor", monitor).await
    }

    /// A page's rows: its region, its service, and what backs it, a monitor group with the
    /// monitors in it.
    async fn rows_of(&self, page: &Value) -> TestResult<Vec<(String, String, String)>> {
        Ok(sqlx::query_as(
            r#"SELECT g."name", r."displayName",
                      COALESCE(m."name", b."name" || ': ' || (
                          SELECT string_agg(member."name", ', ' ORDER BY member."name")
                          FROM "MonitorGroupResource" i
                          JOIN "Monitor" member ON member."_id" = i."monitorId"
                          WHERE i."monitorGroupId" = b."_id" AND i."deletedAt" IS NULL))
               FROM "StatusPageResource" r
               JOIN "StatusPageGroup" g ON g."_id" = r."statusPageGroupId"
               LEFT JOIN "Monitor" m ON m."_id" = r."monitorId"
               LEFT JOIN "MonitorGroup" b ON b."_id" = r."monitorGroupId"
               WHERE r."statusPageId" = $1 AND g."isExpandedByDefault" AND g."showCurrentStatus"
                 AND r."showCurrentStatus" AND r."showStatusHistoryChart"
                 AND r."showUptimePercent"
               ORDER BY g."order", r."order""#,
        )
        .bind(Uuid::parse_str(page.as_str().ok_or("no page")?)?)
        .fetch_all(&self.pool)
        .await?)
    }

    /// The project's monitors by name: the region each is narrowed to, and whether it opens an
    /// incident.
    async fn monitors(&self) -> TestResult<Vec<(String, String, bool)>> {
        let monitors: Vec<(String, Option<Value>)> = sqlx::query_as(
            r#"SELECT "name", "monitorSteps" FROM "Monitor"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL ORDER BY "name""#,
        )
        .bind(self.project_id()?)
        .fetch_all(&self.pool)
        .await?;
        let read = |(name, steps): (String, Option<Value>)| {
            let step = steps
                .as_ref()
                .map(|steps| &steps["value"]["monitorStepsInstanceArray"][0]["value"]);
            let region = step.and_then(|step| {
                step["openstackMonitor"]["resourceFilters"]["regionName"].as_str()
            });
            let opens = step
                .and_then(|step| {
                    step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"].as_array()
                })
                .into_iter()
                .flatten()
                .any(|criteria| criteria["value"]["createIncidents"] == json!(true));
            (name, region.unwrap_or("-").to_string(), opens)
        };
        Ok(monitors.into_iter().map(read).collect())
    }

    /// How many records of a table the project has.
    async fn count(&self, table: &str) -> TestResult<i64> {
        Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(self.project_id()?)
        .fetch_one(&self.pool)
        .await?)
    }

    /// Nothing at all has been made.
    async fn holds_nothing(&self, after: &str) -> TestResult {
        for table in [
            "StatusPage",
            "StatusPageGroup",
            "StatusPageResource",
            "Monitor",
            "MonitorGroup",
            "ServiceLevelObjective",
            "OpenStackProjectNotice",
        ] {
            assert_eq!(self.count(table).await?, 0, "{table} after {after}");
        }
        Ok(())
    }

    /// A record as it is stored.
    async fn stored(&self, table: &str, id: &Value) -> TestResult<Map<String, Value>> {
        let id = Uuid::parse_str(id.as_str().ok_or("no id")?)?;
        let row: Value = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT to_jsonb(r) FROM "{table}" r WHERE "_id" = $1"#
        )))
        .bind(id)
        .fetch_one(&self.pool)
        .await?;
        Ok(row.as_object().cloned().unwrap_or_default())
    }
}

/// What the server makes monitors of, written by the Dashboard's own code.
fn catalog() -> Result<Value, serde_json::Error> {
    serde_json::from_str(include_str!(
        "../../src/network_inventory/openstack_status_pages.json"
    ))
}

/// The server puts the services on a page that the Dashboard says it does, and has every
/// template their monitors are made from.
#[test]
fn a_page_s_services_are_those_of_the_dashboard() -> TestResult {
    let catalog = catalog()?;
    assert_eq!(json!(STATUS_PAGE_SERVICES), catalog["services"]);
    let templates: Vec<&str> = catalog["templates"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|template| template["templateId"].as_str())
        .collect();
    for service in &STATUS_PAGE_SERVICES {
        for id in service
            .template_ids
            .iter()
            .chain(service.check_template_ids)
        {
            assert!(templates.contains(id), "{id} of {}", service.service);
        }
    }
    Ok(())
}

fn row(region: &str, service: &str, backing: &str) -> (String, String, String) {
    (region.to_string(), service.to_string(), backing.to_string())
}

/// Every service of every region has a row, backed by its one monitor or by a group of several.
/// What watches one already is used, whatever it is called; a monitor of the whole cloud says
/// nothing of one region, so each region gets its own, and that one opens no second incident.
/// Made again, nothing but the page is made.
#[tokio::test]
async fn a_page_has_a_row_for_each_service_of_each_region() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    let (api, hosts) = (
        "openstack-compute-api-down",
        "openstack-compute-service-down",
    );
    cloud
        .watches("Nova answers", api, "ProdCloud", Some("RegionOne"))
        .await?;
    cloud
        .watches("Compute hosts", hosts, "ProdCloud", None)
        .await?;
    // Another cloud's, one that is turned off, and one an archive holds say nothing of this one.
    cloud
        .watches("Test", api, "TestCloud", Some("RegionTwo"))
        .await?;
    for (name, because) in [("Off", "disableActiveMonitoring"), ("Gone", "isArchived")] {
        let monitor = cloud
            .watches(name, api, "ProdCloud", Some("RegionTwo"))
            .await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "Monitor" SET "{because}" = TRUE WHERE "_id" = $1"#
        )))
        .bind(Uuid::parse_str(&monitor)?)
        .execute(&cloud.pool)
        .await?;
    }

    let (plan, seen) = cloud.plan().await?;
    assert_eq!(plan["name"], "ProdCloud status");
    assert_eq!(plan["monitorsToMake"], 4, "{plan}");
    assert_eq!(plan["monitorsReused"], 1, "{plan}");
    let named = json!({ "planKey": seen["planKey"], "name": " Acme Cloud " });
    let made = cloud.answers("make-status-page", named).await?;
    assert_eq!(made["monitorsMade"], 4);

    let page = cloud.stored("StatusPage", &made["statusPageId"]).await?;
    assert_eq!(page["name"], "Acme Cloud");
    assert_eq!(page["pageTitle"], "Acme Cloud");
    assert_eq!(page["isPublicStatusPage"], false);
    let rows = vec![
        row(
            "RegionOne",
            "Compute",
            "ProdCloud - Compute (RegionOne): Nova answers, ProdCloud - Compute Service Down (RegionOne)",
        ),
        row("RegionOne", "Images", "ProdCloud - Image API Down (RegionOne)"),
        row(
            "RegionTwo",
            "Compute",
            "ProdCloud - Compute (RegionTwo): ProdCloud - Compute API Down (RegionTwo), ProdCloud - Compute Service Down (RegionTwo)",
        ),
    ];
    assert_eq!(cloud.rows_of(&made["statusPageId"]).await?, rows);
    let monitors = cloud.monitors().await?;
    let of = |name: &str| {
        monitors
            .iter()
            .find(|monitor| monitor.0 == name)
            .map(|(_, region, opens)| (region.as_str(), *opens))
    };
    for (name, region, opens) in [
        ("Compute hosts", "-", true),
        ("ProdCloud - Image API Down (RegionOne)", "RegionOne", true),
        (
            "ProdCloud - Compute API Down (RegionTwo)",
            "RegionTwo",
            true,
        ),
        (
            "ProdCloud - Compute Service Down (RegionOne)",
            "RegionOne",
            false,
        ),
        (
            "ProdCloud - Compute Service Down (RegionTwo)",
            "RegionTwo",
            false,
        ),
    ] {
        assert_eq!(of(name), Some((region, opens)), "{name}");
    }
    assert_eq!(monitors.len(), 9, "{monitors:?}");

    // What was seen then is no longer so.
    let old = (StatusCode::BAD_REQUEST, CHANGED);
    cloud
        .refuses(&cloud.owner, "make-status-page", seen, old)
        .await?;
    let (plan, seen) = cloud.plan().await?;
    assert_eq!(plan["monitorsToMake"], 0, "{plan}");
    assert_eq!(plan["monitorsReused"], 5, "{plan}");
    let public = json!({ "planKey": seen["planKey"], "isPublic": true });
    let again = cloud.answers("make-status-page", public).await?;
    assert_eq!(again["monitorsMade"], 0);
    let page = cloud.stored("StatusPage", &again["statusPageId"]).await?;
    assert_eq!(page["name"], "ProdCloud status");
    assert_eq!(page["isPublicStatusPage"], true);
    assert_eq!(cloud.rows_of(&again["statusPageId"]).await?, rows);
    assert_eq!(cloud.count("MonitorGroup").await?, 2);
    assert_eq!(cloud.count("Monitor").await?, 9);
    Ok(())
}

/// A monitor somebody has tuned is known by its template's name in its own; one narrowed to a
/// single host says nothing of the service.
#[tokio::test]
async fn a_tuned_monitor_gets_no_second_beside_it() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has("Api", "image", "RegionOne", None).await?;
    let template = "openstack-image-api-down";
    let tuned = cloud
        .watches(
            "ProdCloud - Image API Down (RegionOne)",
            template,
            "ProdCloud",
            Some("RegionOne"),
        )
        .await?;
    let one_host = cloud
        .watches("ProdCloud - Image API Down", template, "ProdCloud", None)
        .await?;
    let inside = r#"{value,monitorStepsInstanceArray,0,value,openstackMonitor"#;
    for (monitor, field, value) in [
        (&tuned, "metricViewConfig", json!({ "queryConfigs": [] })),
        (&one_host, "resourceFilters,hostName", json!("compute-1")),
    ] {
        sqlx::query(
            r#"UPDATE "Monitor" SET "monitorSteps" = jsonb_set("monitorSteps", $2::text[], $3)
               WHERE "_id" = $1"#,
        )
        .bind(Uuid::parse_str(monitor)?)
        .bind(format!("{inside},{field}}}"))
        .bind(value)
        .execute(&cloud.pool)
        .await?;
    }
    let (plan, _) = cloud.plan().await?;
    let monitors = &plan["groups"][0]["rows"][0]["monitors"];
    assert_eq!(monitors[0]["existingMonitorId"], json!(tuned), "{plan}");
    assert_eq!(plan["monitorsToMake"], 0, "{plan}");
    Ok(())
}

/// A cloud OneUptime sees no service of has nothing to put on a page.
#[tokio::test]
async fn a_cloud_with_no_service_gets_no_page() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    let (_, seen) = cloud.plan().await?;
    let nothing =
        "OneUptime sees none of this cloud's services yet, so there is nothing to put on a page.";
    let (owner, refused) = (&cloud.owner, (StatusCode::BAD_REQUEST, nothing));
    cloud
        .refuses(owner, "make-status-page", seen, refused)
        .await?;
    cloud
        .refuses(
            owner,
            "make-status-page",
            json!({}),
            (StatusCode::BAD_REQUEST, "planKey is required."),
        )
        .await?;
    cloud.holds_nothing("a cloud without services").await
}

/// Two clicks make one page: the second reads what the first has made, and is refused.
#[tokio::test]
async fn two_clicks_make_one_page() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    let (_, seen) = cloud.plan().await?;
    let click = || cloud.asks(&cloud.owner, "make-status-page", seen.clone());
    let (first, second) = tokio::join!(click(), click());
    let mut answers = [first?, second?];
    answers.sort_by_key(|(status, _)| *status);
    let [(made, _), (refused, why)] = &answers;
    assert_eq!((*made, *refused), (StatusCode::OK, StatusCode::BAD_REQUEST));
    assert_eq!(why["message"], CHANGED);
    assert_eq!(cloud.count("StatusPage").await?, 1);
    assert_eq!(cloud.count("Monitor").await?, 5);
    Ok(())
}

/// Each row has an objective of 99.9% over 30 days, of its monitors and of what a check from
/// outside says of it. Asked again, those that are there are left.
#[tokio::test]
async fn each_row_has_one_objective() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    cloud.is_checked_from_outside().await?;
    let (plan, seen) = cloud.plan().await?;
    // A page shows no checks, so what it says it would make counts none.
    assert_eq!(plan["monitorsToMake"], 5, "{plan}");
    let made = cloud.answers("make-objectives", seen).await?;
    assert_eq!(
        made,
        json!({ "objectivesMade": 3, "objectivesLeft": 0, "monitorsMade": 7 })
    );
    let objectives: Vec<Value> = sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
               'name', o."name", 'description', o."description", 'sliType', o."sliType",
               'multiMonitorMode', o."multiMonitorMode", 'windowType', o."windowType",
               'windowDays', o."windowDays", 'targetPercentage', o."targetPercentage"::float8,
               'monitors', (SELECT jsonb_agg(m."name" ORDER BY m."name")
                            FROM "ServiceLevelObjectiveMonitor" j
                            JOIN "Monitor" m ON m."_id" = j."monitorId"
                            WHERE j."serviceLevelObjectiveId" = o."_id"))
           FROM "ServiceLevelObjective" o WHERE "projectId" = $1 ORDER BY "name""#,
    )
    .bind(cloud.project_id()?)
    .fetch_all(&cloud.pool)
    .await?;
    let objective = |service: &str, region: &str, templates: &[&str]| {
        let monitors: Vec<String> = templates
            .iter()
            .map(|template| format!("ProdCloud - {template} ({region})"))
            .collect();
        json!({
            "name": format!("ProdCloud - {service} ({region})"),
            "description": format!("Whether {service} works in {region}, from the monitors of this OpenStack cloud."),
            "sliType": "Monitor Uptime",
            "multiMonitorMode": "Any Monitor Down",
            "windowType": "Rolling",
            "windowDays": 30,
            "targetPercentage": 99.9,
            "monitors": monitors,
        })
    };
    let compute = [
        "Compute API Down",
        "Compute Service Down",
        "Instance Boot Failing",
    ];
    assert_eq!(
        objectives,
        vec![
            objective("Compute", "RegionOne", &compute),
            objective("Compute", "RegionTwo", &compute),
            objective("Images", "RegionOne", &["Image API Down"]),
        ]
    );

    let (_, seen) = cloud.plan().await?;
    let again = cloud.answers("make-objectives", seen).await?;
    assert_eq!(
        again,
        json!({ "objectivesMade": 0, "objectivesLeft": 3, "monitorsMade": 0 })
    );
    assert_eq!(cloud.count("ServiceLevelObjective").await?, 3);
    Ok(())
}

/// A project's page is private, has a row for each service it uses in each region, with a
/// monitor of the row's own that OneUptime turns, and its notice is on. There is one of it.
#[tokio::test]
async fn a_project_s_page_shows_what_it_uses() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has("Project", "shop", "RegionOne", None).await?;
    for (kind, name, region, of) in [
        ("Instance", "web-1", "RegionOne", "shop"),
        ("Instance", "web-2", "RegionOne", "shop"),
        ("FloatingIp", "203.0.113.7", "RegionOne", "shop"),
        ("Volume", "disk-1", "RegionTwo", "shop"),
        ("LoadBalancer", "front", "RegionTwo", "bank"),
    ] {
        cloud.has(kind, name, region, Some(of)).await?;
    }
    let shop = json!({ "openStackProjectId": "shop" });
    let plan = cloud.answers("project-page-plan", shop.clone()).await?;
    assert_eq!(plan["isProjectInCloud"], true);
    assert_eq!(plan["name"], "shop status");
    let shown: Vec<(&Value, &Value, &Value)> = plan["rows"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| (&row["regionName"], &row["service"], &row["holdingCount"]))
        .collect();
    assert_eq!(
        json!(shown),
        json!([
            ["RegionOne", "Compute", 2],
            ["RegionOne", "Networking", 1],
            ["RegionTwo", "Block Storage", 1],
        ])
    );

    let made = cloud.answers("make-project-page", shop.clone()).await?;
    assert_eq!(made["monitorsMade"], 3);
    let page = cloud.stored("StatusPage", &made["statusPageId"]).await?;
    assert_eq!(page["name"], "shop status");
    assert_eq!(page["pageTitle"], "shop status");
    assert_eq!(page["isPublicStatusPage"], false);
    assert_eq!(page["onlyShowScopedIncidents"], true);
    let rows = vec![
        row("RegionOne", "Compute", "shop - Compute (RegionOne)"),
        row("RegionOne", "Networking", "shop - Networking (RegionOne)"),
        row(
            "RegionTwo",
            "Block Storage",
            "shop - Block Storage (RegionTwo)",
        ),
    ];
    assert_eq!(cloud.rows_of(&made["statusPageId"]).await?, rows);

    // The notice tells the page, and which monitor each failure turns.
    let table = find_table("OpenStackProjectNotice").ok_or("no notices")?;
    let notices = cloud
        .service
        .find_by(
            table,
            Map::new(),
            None,
            None,
            0,
            10,
            &InteractionProps::root(),
            false,
        )
        .await?
        .rows;
    let [notice] = notices.as_slice() else {
        return Err(format!("{} notices", notices.len()).into());
    };
    assert_eq!(notice["isEnabled"], true);
    assert_eq!(notice["openStackProjectId"], "shop");
    assert_eq!(notice["statusPageId"], made["statusPageId"]);
    let told = made["statusPageId"].as_str().unwrap_or_default();
    assert_eq!(notice["previewedRecipient"], format!("statusPage:{told}"));
    assert!(notice["previewSeenAt"].is_string());
    let mut turned = Vec::new();
    for told in notice["statusPageRows"].as_array().into_iter().flatten() {
        let monitor = cloud.stored("Monitor", &told["monitorId"]).await?;
        assert_eq!(monitor["monitorType"], "Manual");
        turned.push(json!([
            told["regionName"],
            told["service"],
            monitor["name"]
        ]));
    }
    assert_eq!(json!(turned), json!(rows));

    let refused = |message| (StatusCode::BAD_REQUEST, message);
    for (body, message) in [
        (shop, "This project already has its own page."),
        (
            json!({ "openStackProjectId": "nobody" }),
            "OneUptime does not see this project in the cloud.",
        ),
        (json!({}), "openStackProjectId is required."),
    ] {
        cloud
            .refuses(&cloud.owner, "make-project-page", body, refused(message))
            .await?;
    }
    assert_eq!(cloud.count("StatusPage").await?, 1);
    Ok(())
}

/// Half a page tells people less than no page: a step that fails takes it away again, and
/// whoever asked reads why. The cloud's monitors stay for the next make; a project's go with its
/// page, which is all they were for.
#[tokio::test]
async fn a_page_that_cannot_be_finished_is_taken_away() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    cloud.has("Project", "shop", "RegionOne", None).await?;
    for region in ["RegionOne", "RegionTwo"] {
        cloud.has("Instance", "web-1", region, Some("shop")).await?;
    }
    cloud
        .has("Volume", "disk-1", "RegionTwo", Some("shop"))
        .await?;
    let refused = (StatusCode::BAD_REQUEST, FULL);

    *cloud.refuses_row.0.lock() = Some("Block Storage");
    let shop = json!({ "openStackProjectId": "shop" });
    cloud
        .refuses(&cloud.owner, "make-project-page", shop.clone(), refused)
        .await?;
    cloud.holds_nothing("a project's unfinished page").await?;

    *cloud.refuses_row.0.lock() = Some("Images");
    let (_, seen) = cloud.plan().await?;
    cloud
        .refuses(&cloud.owner, "make-status-page", seen, refused)
        .await?;
    for table in ["StatusPage", "StatusPageGroup", "StatusPageResource"] {
        assert_eq!(cloud.count(table).await?, 0, "{table}");
    }
    assert_eq!(cloud.count("Monitor").await?, 5);

    *cloud.refuses_row.0.lock() = None;
    let (_, seen) = cloud.plan().await?;
    let made = cloud.answers("make-status-page", seen).await?;
    assert_eq!(made["monitorsMade"], 0);
    assert_eq!(cloud.rows_of(&made["statusPageId"]).await?.len(), 3);
    let made = cloud.answers("make-project-page", shop).await?;
    assert_eq!(made["monitorsMade"], 3);
    Ok(())
}

/// A project without a severity to make monitors with has its page taken away as well.
#[tokio::test]
async fn a_project_without_a_severity_is_told_so() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    sqlx::query(r#"UPDATE "AlertSeverity" SET "isArchived" = TRUE"#)
        .execute(&cloud.pool)
        .await?;
    let (_, seen) = cloud.plan().await?;
    let missing = "This project is missing a monitor status or a severity to make monitors with.";
    let refused = (StatusCode::BAD_REQUEST, missing);
    cloud
        .refuses(&cloud.owner, "make-status-page", seen, refused)
        .await?;
    cloud.holds_nothing("a missing severity").await
}

/// Whoever lacks the right to make one of the records is told which, and nothing is made. With
/// each of the rights and no role, everything is, in their name.
#[tokio::test]
async fn what_is_made_is_made_with_the_rights_of_who_asks() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    cloud.has("Project", "shop", "RegionOne", None).await?;
    cloud
        .has("Instance", "web-1", "RegionOne", Some("shop"))
        .await?;
    let (_, seen) = cloud.plan().await?;
    let shop = json!({ "openStackProjectId": "shop" });
    let objectives = [
        ("CreateProjectMonitor", "monitors"),
        ("CreateServiceLevelObjective", "service level objectives"),
    ];
    let project_page = [
        PAGE_RIGHTS[0],
        PAGE_RIGHTS[1],
        PAGE_RIGHTS[2],
        PAGE_RIGHTS[3],
        ("CreateOpenStackCloud", "OpenStack project notices"),
    ];
    let makes: [(&str, &Rights, &Value); 3] = [
        ("make-status-page", &PAGE_RIGHTS, &seen),
        ("make-objectives", &objectives, &seen),
        ("make-project-page", &project_page, &shop),
    ];
    for (action, rights, body) in makes {
        for (missing, records) in rights {
            let mut held = READS.to_vec();
            held.extend(rights.iter().map(|(right, _)| *right));
            held.retain(|right| right != missing);
            let member = cloud.somebody(&held).await?;
            let told = format!("You do not have permission to create {records}.");
            let refused = (StatusCode::UNPROCESSABLE_ENTITY, told.as_str());
            cloud
                .refuses(&member, action, body.clone(), refused)
                .await?;
            cloud
                .holds_nothing(&format!("{action} without {missing}"))
                .await?;
        }
    }

    for (action, rights, body) in makes {
        let mut held = READS.to_vec();
        held.extend(rights.iter().map(|(right, _)| *right));
        let member = cloud.somebody(&held).await?;
        // What the make before this one has made is another plan.
        let (_, seen) = cloud.plan().await?;
        let body = if action == "make-project-page" {
            body
        } else {
            &seen
        };
        let (status, answer) = cloud.asks(&member, action, body.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{action}: {answer}");
    }
    let by_nobody: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "Monitor" WHERE "createdByUserId" IS NULL)
                + (SELECT COUNT(*) FROM "StatusPage" WHERE "createdByUserId" IS NULL)
                + (SELECT COUNT(*) FROM "ServiceLevelObjective" WHERE "createdByUserId" IS NULL)"#,
    )
    .fetch_one(&cloud.pool)
    .await?;
    assert_eq!(by_nobody, 0);
    Ok(())
}

/// The project's plan holds: groups on a page need Growth, a monitor group behind a row Scale.
/// Who is held to it reads so before anything is made.
#[tokio::test]
async fn a_make_stays_within_the_project_s_plan() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    cloud.has_two_regions().await?;
    cloud.has("Project", "shop", "RegionOne", None).await?;
    cloud
        .has("Instance", "web-1", "RegionOne", Some("shop"))
        .await?;
    let shop = json!({ "openStackProjectId": "shop" });
    for (plan, action, needs) in [
        (PlanType::Free, "make-status-page", "Growth"),
        (PlanType::Free, "make-project-page", "Growth"),
        (PlanType::Growth, "make-status-page", "Scale"),
    ] {
        cloud.is_on_plan(Some(plan));
        let (_, seen) = cloud.plan().await?;
        let body = if action == "make-project-page" {
            shop.clone()
        } else {
            seen
        };
        let told = format!("This feature needs the {needs} plan or above.");
        let refused = (StatusCode::PAYMENT_REQUIRED, told.as_str());
        cloud.refuses(&cloud.owner, action, body, refused).await?;
        cloud
            .holds_nothing(&format!("{action} below {needs}"))
            .await?;
    }
    let made = cloud.answers("make-project-page", shop).await?;
    assert_eq!(made["monitorsMade"], 1);
    cloud.is_on_plan(Some(PlanType::Scale));
    let (_, seen) = cloud.plan().await?;
    let made = cloud.answers("make-status-page", seen).await?;
    assert_eq!(made["monitorsMade"], 5);
    Ok(())
}

/// An incident on a host turns the row of its service in its region on the page of each project
/// that runs something there, and no other row.
#[tokio::test]
async fn a_failure_on_a_host_turns_its_row_on_a_project_s_page() -> TestResult {
    let (db, pool) = or_skip!(fresh_pool().await?);
    let cloud = Cloud::start(db, pool).await?;
    PgJobQueue::new(cloud.pool.clone()).ensure_schema().await?;
    cloud.has("Project", "shop", "RegionOne", None).await?;
    cloud
        .has("Hypervisor", "compute-1", "RegionOne", None)
        .await?;
    for (kind, name, region) in [
        ("Instance", "web-1", "RegionOne"),
        ("Volume", "disk-1", "RegionOne"),
        ("Instance", "web-2", "RegionTwo"),
    ] {
        cloud.has(kind, name, region, Some("shop")).await?;
    }
    sqlx::query(
        r#"UPDATE "OpenStackResource" SET "hypervisorName" = 'compute-1'
           WHERE "name" IN ('compute-1', 'web-1')"#,
    )
    .execute(&cloud.pool)
    .await?;
    let shop = json!({ "openStackProjectId": "shop" });
    let made = cloud.answers("make-project-page", shop).await?;

    // As a monitor of the cloud's hosts opens it.
    let compute_1 = json!({
        "resource.openstack.cloud.name": "ProdCloud",
        "openstack.region.name": "RegionOne",
        "hostname": "compute-1",
    });
    let on_compute_1 = IncidentOnAPart {
        project_id: cloud.project_id()?,
        cloud_id: Some(cloud.cloud),
        is_private: false,
        series_labels: compute_1.as_object(),
        monitor_steps: None,
        now: Utc::now(),
    };
    let notices = prepare_for_incident(&cloud.service, &cloud.pool, &on_compute_1)
        .await
        .ok_or("nobody is told")?;
    let severity = cloud.first("IncidentSeverity", "TRUE", "order").await?;
    let mut incident = CreateBy::new(Map::new(), InteractionProps::root());
    for (column, value) in [
        ("projectId", json!(cloud.project)),
        ("title", json!("compute-1 is down")),
        ("incidentSeverityId", json!(severity)),
    ] {
        incident.data.insert(column.to_string(), value);
    }
    incident.misc_data_props.insert(
        "monitorCreateAdditions".to_string(),
        json!({ "monitorName": "Hosts", "openStackNotices": notices }),
    );
    let incidents = find_table("Incident").ok_or("no incidents")?;
    cloud.service.create_with(incidents, incident).await?;

    let mut env = EnvSource::new();
    env.set("ENCRYPTION_SECRET", SECRET);
    let cache = Arc::new(LocalCacheBackend::new(64));
    let deps =
        ExecutorDeps::new(cloud.pool.clone(), Arc::clone(&cloud.service), cache).with_env(env);
    let mut jobs = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut jobs, &deps);
    assert!(run_owed_notices(&jobs, &cloud.pool).await?.is_empty());
    let job = find_job_spec(OPENSTACK_SEND_NOTICES_JOB, false).ok_or("no such job")?;
    let run = WorkerJobContext::new(job.name, job.queue, json!({}), JobDeadline::none());
    jobs.resolve(job)
        .execute(job, &run)
        .await
        .map_err(|error| format!("{error:?}"))?;

    let is_red: Vec<(String, String, bool)> = sqlx::query_as(
        r#"SELECT g."name", r."displayName", COALESCE(s."isOfflineState", FALSE)
           FROM "StatusPageResource" r
           JOIN "StatusPageGroup" g ON g."_id" = r."statusPageGroupId"
           JOIN "Monitor" m ON m."_id" = r."monitorId"
           JOIN "MonitorStatus" s ON s."_id" = m."currentMonitorStatusId"
           WHERE r."statusPageId" = $1 ORDER BY r."order""#,
    )
    .bind(Uuid::parse_str(
        made["statusPageId"].as_str().ok_or("no page")?,
    )?)
    .fetch_all(&cloud.pool)
    .await?;
    assert_eq!(
        json!(is_red),
        json!([
            ["RegionOne", "Compute", true],
            ["RegionOne", "Block Storage", false],
            ["RegionTwo", "Compute", false],
        ])
    );
    Ok(())
}
