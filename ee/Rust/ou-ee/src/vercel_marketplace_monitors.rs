//! Uptime monitoring for the Vercel projects connected to a OneUptime resource (Node's
//! `VercelMarketplaceMonitors.ts`).
//!
//! When a team connects a Vercel project to the resource, Vercel tells OneUptime
//! (`integration-resource.project-connected`) and names the project's production domain.
//! OneUptime then watches it with a website monitor in the resource's project - checked from
//! OneUptime's probes, like one made in the Dashboard, and billed as any active monitor - and
//! adds it to the resource's status page. A project connected before its first production
//! deployment has no domain yet: its monitor is made at that deployment (`deployment.succeeded`),
//! from the domains Vercel lists for it. Disconnecting the project deletes its monitor.
//!
//! A resource whose "Monitor production domains" setting is off gets none; turning it on later
//! makes the ones still missing ([`VercelMonitors::add_missing_monitors`]). A monitor that cannot
//! be made - the plan's monitor limit, say - is logged and left out; the connection is
//! remembered, and turning the setting off and on, or the next production deployment, tries
//! again. The same goes while the server has Monitors switched off. While Status Pages is
//! switched off, a monitor is put on no status page.

use crate::cloud_marketplace_adapters::{MarketplacePurchase, PurchaseStatus};
use crate::cloud_marketplace_usage::{opt_purchase_of, select_purchases};
use crate::vercel_marketplace_billing::{said, VercelBilling};
use crate::vercel_marketplace_provider::{is_setting_on, ResourceDetails};
use ou_db_pg::server_products::{product_off_message, OffProduct, ProductKey, ServerProducts};
use ou_db_pg::{find_table, CreateBy, DbError, DeleteBy, InteractionProps, PgService};
use ou_domain_platform::tool_import::monitors::{build_monitor, MonitorDefaults};
use ou_domain_platform::tool_import::types::ImportedMonitor;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

/// The resource's setting that makes the monitors (`VERCEL_METADATA_KEYS.monitorProductionDomains`).
pub(crate) const MONITOR_PRODUCTION_DOMAINS: &str = "monitorProductionDomains";

/// The longest Vercel project name kept (`VercelMarketplaceConnection.vercelProjectName`).
const MAX_PROJECT_NAME_LENGTH: usize = 500;

/// The longest name a status page shows a monitor by (`StatusPageResource.displayName`).
const MAX_DISPLAY_NAME_LENGTH: usize = 100;

/// Why no monitor can be made in a project that lacks what its criteria need
/// (`getMonitorDefaults`).
const NO_MONITOR_DEFAULTS: &str = "The project needs an operational and an offline monitor status, an incident severity and an alert severity before monitors can be made.";

/// A Vercel project connected or disconnected (`VercelProjectConnectionEvent`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectConnectionEvent {
    pub installation_id: String,
    pub resource_id: String,
    pub vercel_project_id: String,
    pub vercel_project_name: Option<String>,
    pub production_domain: Option<String>,
}

/// A production deployment of a Vercel project (`VercelProductionDeploymentEvent`): the
/// installations and resources Vercel says it is for, when it says.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProductionDeploymentEvent {
    pub vercel_project_id: String,
    pub installation_ids: Vec<String>,
    pub resource_ids: Vec<String>,
}

/// The columns of a connected project, as [`Connection`] reads them.
macro_rules! connection_columns {
    () => {
        r#""_id", "marketplaceSubscriptionId", "vercelProjectId", "vercelProjectName",
           "productionDomain", "monitorId""#
    };
}

/// A connected project, as `VercelMarketplaceConnection` keeps it.
#[derive(Debug, Clone)]
struct Connection {
    id: Uuid,
    marketplace_subscription_id: Uuid,
    vercel_project_id: String,
    vercel_project_name: Option<String>,
    production_domain: Option<String>,
    monitor_id: Option<Uuid>,
}

impl<'r> sqlx::FromRow<'r, PgRow> for Connection {
    fn from_row(row: &'r PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            marketplace_subscription_id: row.try_get("marketplaceSubscriptionId")?,
            vercel_project_id: row.try_get("vercelProjectId")?,
            vercel_project_name: row.try_get("vercelProjectName")?,
            production_domain: row.try_get("productionDomain")?,
            monitor_id: row.try_get("monitorId")?,
        })
    }
}

macro_rules! select_connections {
    ($condition:literal) => {
        concat!(
            "SELECT ",
            connection_columns!(),
            r#" FROM "VercelMarketplaceConnection" WHERE "deletedAt" IS NULL AND "#,
            $condition
        )
    };
}

/// A trimmed, non-empty string (`readString`).
fn text(value: &Value) -> Option<String> {
    let text = value.as_str().map(str::trim);
    text.filter(|text| !text.is_empty()).map(str::to_string)
}

/// The first `max` characters of `value`.
fn first_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

/// A project connected or disconnected, as Vercel's webhook names it: none without its
/// installation, resource and project.
pub fn connection_event(payload: &Value) -> Option<ProjectConnectionEvent> {
    let installation_id =
        text(&payload["installationId"]).or_else(|| text(&payload["configuration"]["id"]))?;
    let project = &payload["project"];
    let vercel_project_id = text(&project["id"]).or_else(|| text(&payload["projectId"]))?;
    Some(ProjectConnectionEvent {
        installation_id,
        resource_id: text(&payload["resourceId"])?,
        vercel_project_id,
        vercel_project_name: text(&project["name"]),
        production_domain: text(&payload["productionDomain"]),
    })
}

/// A production deployment, as Vercel's `deployment.*` webhooks name it: none for a preview
/// deployment, or without its project. `deployment.promoted` is to production.
pub fn deployment_event(kind: &str, payload: &Value) -> Option<ProductionDeploymentEvent> {
    let is_production = kind == "deployment.promoted" || payload["target"] == json!("production");
    let vercel_project_id = text(&payload["project"]["id"]).filter(|_| is_production)?;
    let integrations = payload["integrations"].as_array().into_iter().flatten();
    let mut installation_ids = Vec::new();
    let mut resource_ids = Vec::new();
    for integration in integrations {
        installation_ids.extend(text(&integration["installationId"]));
        let resources = integration["resources"].as_array().into_iter().flatten();
        resource_ids.extend(resources.filter_map(|resource| text(&resource["externalResourceId"])));
    }
    let listed = payload["installationIds"].as_array().into_iter().flatten();
    installation_ids.extend(
        listed
            .filter_map(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_string),
    );
    Some(ProductionDeploymentEvent {
        vercel_project_id,
        installation_ids,
        resource_ids,
    })
}

/// A domain as Vercel names it (`normalizeDomain`): a host name, lowercased, without its scheme,
/// path or final dot. `None` for anything else.
pub fn normalize_domain(value: Option<&str>) -> Option<String> {
    let lowered = value?.trim().to_lowercase();
    let without_scheme = lowered
        .strip_prefix("https://")
        .or_else(|| lowered.strip_prefix("http://"))
        .unwrap_or(&lowered);
    // A domain is one line.
    if without_scheme.contains(['\n', '\r', '\u{2028}', '\u{2029}']) {
        return None;
    }
    let host = without_scheme.split('/').next().unwrap_or_default();
    let host = host.strip_suffix('.').unwrap_or(host);
    is_domain(host).then(|| host.to_string())
}

/// Whether `host` is a domain name (`DOMAIN_PATTERN`): labels of letters, digits and inner
/// hyphens, up to 63 characters each and 253 in all, the last of two or more.
fn is_domain(host: &str) -> bool {
    let is_label = |label: &&str, shortest: usize| {
        (shortest..=63).contains(&label.len())
            && label
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    let labels: Vec<&str> = host.split('.').collect();
    (1..=253).contains(&host.len())
        && labels.split_last().is_some_and(|(last, rest)| {
            !rest.is_empty() && is_label(last, 2) && rest.iter().all(|label| is_label(label, 1))
        })
}

/// What makes, moves and deletes the monitors of the projects connected to the resources a
/// server bills through Vercel.
#[derive(Debug)]
pub struct VercelMonitors<'a> {
    /// The resources and the installations' tokens.
    pub(crate) billing: VercelBilling<'a>,
    /// The server's records, with every table's hooks: a monitor is made through them, as one
    /// made in the Dashboard is.
    pub(crate) records: &'a Arc<PgService>,
    /// The `SERVER_PRODUCTS` the server starts with, and whether telemetry ingestion is
    /// stopped: whether Monitors and Status Pages are switched off is read with them.
    pub(crate) server_products: (&'a str, bool),
}

impl VercelMonitors<'_> {
    fn pool(&self) -> &PgPool {
        self.billing.marketplace.pool
    }

    /// One of the webhooks that move the monitors (`VercelMarketplaceWebhooks.handle`). One
    /// that does not name what it is about is acknowledged and ignored.
    pub async fn on_event(&self, kind: &str, payload: &Value) -> Result<(), String> {
        match (kind, connection_event(payload)) {
            ("integration-resource.project-connected", Some(event)) => {
                self.on_project_connected(&event).await
            }
            ("integration-resource.project-disconnected", Some(event)) => {
                self.on_project_disconnected(&event).await
            }
            _ => match deployment_event(kind, payload) {
                Some(event) => self.on_production_deployment(&event).await,
                None => Ok(()),
            },
        }
    }

    /// A project was connected to the resource (`onProjectConnected`): the connection is
    /// remembered - or brought up to date with the name and domain Vercel gives now - and the
    /// project's monitor made.
    pub async fn on_project_connected(&self, event: &ProjectConnectionEvent) -> Result<(), String> {
        let purchase = self
            .billing
            .find_resource(&event.installation_id, &event.resource_id)
            .await?;
        let Some((purchase, project_id)) = purchase
            .filter(|purchase| purchase.status != Some(PurchaseStatus::Cancelled))
            .and_then(|purchase| purchase.project_id.map(|project| (purchase, project)))
        else {
            return Ok(());
        };
        let domain = normalize_domain(event.production_domain.as_deref());
        let name = event
            .vercel_project_name
            .as_deref()
            .map(|name| first_chars(name, MAX_PROJECT_NAME_LENGTH));
        // Made once, also when the same webhook is delivered twice at once; one Vercel names
        // again takes the name and domain it gives now. Reviving a soft-deleted connection
        // clears any stale monitorId and domain from the prior connection.
        let connection: Connection = sqlx::query_as(concat!(
            r#"INSERT INTO "VercelMarketplaceConnection" (_id, version, "marketplaceSubscriptionId",
                   "projectId", "vercelProjectId", "vercelProjectName", "productionDomain",
                   "createdByActorType")
               VALUES ($1, 1, $2, $3, $4, $5, $6, 'System')
               ON CONFLICT ("marketplaceSubscriptionId", "vercelProjectId") DO UPDATE
               SET "monitorId" = CASE
                       WHEN "VercelMarketplaceConnection"."deletedAt" IS NOT NULL THEN NULL
                       ELSE "VercelMarketplaceConnection"."monitorId"
                   END,
                   "productionDomain" = CASE
                       WHEN "VercelMarketplaceConnection"."deletedAt" IS NOT NULL
                           THEN EXCLUDED."productionDomain"
                       ELSE COALESCE(EXCLUDED."productionDomain",
                                     "VercelMarketplaceConnection"."productionDomain")
                   END,
                   "vercelProjectName" = CASE
                       WHEN "VercelMarketplaceConnection"."deletedAt" IS NOT NULL
                           THEN EXCLUDED."vercelProjectName"
                       ELSE COALESCE(EXCLUDED."vercelProjectName",
                                     "VercelMarketplaceConnection"."vercelProjectName")
                   END,
                   "deletedAt" = NULL, "updatedAt" = NOW()
               RETURNING "#,
            connection_columns!()
        ))
        .bind(Uuid::new_v4())
        .bind(purchase.id)
        .bind(project_id)
        .bind(&event.vercel_project_id)
        .bind(name)
        .bind(domain)
        .fetch_one(self.pool())
        .await
        .map_err(said)?;
        self.ensure_monitor(&purchase, connection).await
    }

    /// A project was disconnected from the resource (`onProjectDisconnected`): its monitor is
    /// deleted - while Monitors is switched off too, since it keeps checking, and is billed as
    /// an active monitor, and nothing would delete it later - and the connection forgotten.
    pub async fn on_project_disconnected(
        &self,
        event: &ProjectConnectionEvent,
    ) -> Result<(), String> {
        let purchase = self
            .billing
            .find_resource(&event.installation_id, &event.resource_id)
            .await?;
        let connection = match purchase {
            Some(purchase) => {
                self.connection(purchase.id, &event.vercel_project_id)
                    .await?
            }
            None => None,
        };
        let Some(connection) = connection else {
            return Ok(());
        };
        if let Some(monitor) = connection.monitor_id {
            self.delete_monitor(monitor).await?;
        }
        sqlx::query(r#"DELETE FROM "VercelMarketplaceConnection" WHERE _id = $1"#)
            .bind(connection.id)
            .execute(self.pool())
            .await
            .map_err(said)?;
        Ok(())
    }

    /// A production deployment of a connected project (`onProductionDeployment`): its monitor
    /// is made now if it could not be when the project was connected, because the project had
    /// no production domain yet - read from Vercel now.
    pub async fn on_production_deployment(
        &self,
        event: &ProductionDeploymentEvent,
    ) -> Result<(), String> {
        let connections: Vec<Connection> =
            sqlx::query_as(select_connections!(r#""vercelProjectId" = $1"#))
                .bind(&event.vercel_project_id)
                .fetch_all(self.pool())
                .await
                .map_err(said)?;
        for mut connection in connections.into_iter().filter(|c| c.monitor_id.is_none()) {
            let purchase = self
                .purchase(connection.marketplace_subscription_id)
                .await?
                .filter(|purchase| is_deployed_for(purchase, event));
            let Some(purchase) = purchase else {
                continue;
            };
            if connection.production_domain.is_none() {
                connection.production_domain = self
                    .look_up_production_domain(&purchase, &connection)
                    .await?;
            }
            self.ensure_monitor(&purchase, connection).await?;
        }
        Ok(())
    }

    /// The resource's **Monitor production domains** setting was turned on (`addMissingMonitors`):
    /// a monitor for each connected project still without one.
    pub async fn add_missing_monitors(&self, purchase: &MarketplacePurchase) -> Result<(), String> {
        let connections: Vec<Connection> =
            sqlx::query_as(select_connections!(r#""marketplaceSubscriptionId" = $1"#))
                .bind(purchase.id)
                .fetch_all(self.pool())
                .await
                .map_err(said)?;
        for connection in connections {
            self.ensure_monitor(purchase, connection).await?;
        }
        Ok(())
    }

    /// The connected project's monitor (`ensureMonitor`), made unless it is there already, its
    /// domain is not known yet, the resource's setting is off, or the server has Monitors
    /// switched off. Serialized per connection with an advisory lock and guarded by a conditional
    /// `UPDATE` so concurrent webhooks never create duplicate or orphaned monitors.
    async fn ensure_monitor(
        &self,
        purchase: &MarketplacePurchase,
        connection: Connection,
    ) -> Result<(), String> {
        let details = ResourceDetails::read(purchase);
        let (None, Some(_), Some(project_id), true) = (
            connection.monitor_id,
            connection.production_domain.as_deref(),
            purchase.project_id,
            is_setting_on(&details.metadata, MONITOR_PRODUCTION_DOMAINS),
        ) else {
            return Ok(());
        };
        let mut lock_conn = self.pool().acquire().await.map_err(said)?;
        let lock_key = format!("vercel-marketplace-monitor:{}", connection.id);
        sqlx::query("SELECT pg_advisory_lock(hashtextextended($1, 0))")
            .bind(&lock_key)
            .execute(&mut *lock_conn)
            .await
            .map_err(said)?;
        let result = self
            .ensure_monitor_locked(project_id, &details, connection.id)
            .await;
        let _ = sqlx::query("SELECT pg_advisory_unlock(hashtextextended($1, 0))")
            .bind(&lock_key)
            .execute(&mut *lock_conn)
            .await;
        result
    }

    async fn ensure_monitor_locked(
        &self,
        project_id: Uuid,
        details: &ResourceDetails,
        connection_id: Uuid,
    ) -> Result<(), String> {
        let connection = self
            .connection_by_id(connection_id)
            .await?
            .filter(|connection| connection.monitor_id.is_none());
        let Some((connection, domain)) = connection.and_then(|connection| {
            let domain = connection.production_domain.clone()?;
            Some((connection, domain))
        }) else {
            return Ok(());
        };
        let name = connection.vercel_project_name.as_deref().unwrap_or(&domain);
        let not_made = format!(
            "Could not make a monitor for {domain} (Vercel project {}) in project {project_id}",
            connection.vercel_project_id
        );
        if let Some(off) = self.off_message(ProductKey::Monitors).await {
            tracing::error!("{not_made}: {off}");
            return Ok(());
        }
        let monitor = match self.create_website_monitor(project_id, name, &domain).await {
            Ok(monitor) => monitor,
            Err(err) => {
                tracing::error!("{not_made}: {err}");
                return Ok(());
            }
        };
        let updated = sqlx::query(
            r#"UPDATE "VercelMarketplaceConnection" SET "monitorId" = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND "monitorId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(connection.id)
        .bind(monitor)
        .execute(self.pool())
        .await
        .map_err(said)?;
        if updated.rows_affected() == 0 {
            self.delete_monitor(monitor).await?;
            return Ok(());
        }
        if let Some(page) = details.status_page_id.as_deref() {
            self.add_to_status_page(project_id, page, monitor, name)
                .await;
        }
        Ok(())
    }

    /// Deletes a monitor through the server's record hooks (best effort if already gone).
    async fn delete_monitor(&self, monitor: Uuid) -> Result<(), String> {
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(monitor.to_string()));
        let delete = DeleteBy::new(query, InteractionProps::root());
        let table = find_table("Monitor").ok_or("this server has no monitors")?;
        report_kept(monitor, self.records.delete_by(table, delete).await.err());
        Ok(())
    }

    /// A Website monitor of `https://{domain}`, as the Create Monitor form makes one: its
    /// default criteria, with the project's statuses and severities (`createWebsiteMonitor`).
    async fn create_website_monitor(
        &self,
        project_id: Uuid,
        name: &str,
        domain: &str,
    ) -> Result<Uuid, String> {
        let defaults = monitor_defaults(self.pool(), project_id).await?;
        let website = ImportedMonitor {
            name: name.to_string(),
            source_type: "Vercel".to_string(),
            monitor_type: Some("Website".to_string()),
            destination: Some(format!("https://{domain}")),
            ..ImportedMonitor::default()
        };
        let built = build_monitor(&website, &defaults)?;
        let mut monitor = Map::new();
        monitor.insert("projectId".to_string(), json!(project_id.to_string()));
        monitor.insert("name".to_string(), json!(name));
        monitor.insert(
            "description".to_string(),
            json!(format!(
                "The production domain of the Vercel project {name}, watched from Vercel Marketplace."
            )),
        );
        monitor.insert("monitorType".to_string(), json!(built.monitor_type));
        monitor.insert("monitorSteps".to_string(), json!(built.monitor_steps));
        let created = self.create(project_id, "Monitor", monitor).await?;
        let id = created.and_then(|id| Uuid::parse_str(&id).ok());
        id.ok_or("the new monitor has no ID")
            .map_err(str::to_string)
    }

    /// The monitor on the resource's status page (`addToStatusPage`), best effort like the page
    /// itself. Not while the server has Status Pages switched off: the monitor is made and
    /// checked, but put on no status page, now or later.
    async fn add_to_status_page(&self, project_id: Uuid, page: &str, monitor: Uuid, name: &str) {
        let not_added = format!("Could not add monitor {monitor} to status page {page}");
        if let Some(off) = self.off_message(ProductKey::StatusPages).await {
            tracing::error!("{not_added}: {off}");
            return;
        }
        let mut resource = Map::new();
        resource.insert("projectId".to_string(), json!(project_id.to_string()));
        resource.insert("statusPageId".to_string(), json!(page));
        resource.insert("monitorId".to_string(), json!(monitor.to_string()));
        resource.insert(
            "displayName".to_string(),
            json!(first_chars(name, MAX_DISPLAY_NAME_LENGTH)),
        );
        for shown in [
            "showCurrentStatus",
            "showUptimePercent",
            "showStatusHistoryChart",
        ] {
            resource.insert(shown.to_string(), json!(true));
        }
        // The page was deleted in OneUptime, or the plan allows no more resources on it.
        if let Err(err) = self
            .create(project_id, "StatusPageResource", resource)
            .await
        {
            tracing::error!("{not_added}: {err}");
        }
    }

    /// A record of `table` made in the project as OneUptime, through its hooks: its ID.
    async fn create(
        &self,
        project_id: Uuid,
        table: &str,
        record: Map<String, Value>,
    ) -> Result<Option<String>, String> {
        let props = InteractionProps {
            tenant_id: Some(project_id.to_string()),
            ..InteractionProps::root()
        };
        let descriptor = find_table(table).ok_or("this server has no such records")?;
        let created = self
            .records
            .create_with(descriptor, CreateBy::new(record, props))
            .await
            .map_err(|err| err.to_string())?;
        Ok(created
            .record
            .get("_id")
            .and_then(ou_db_pg::relation_id::read))
    }

    /// The production domain Vercel lists for the connected project, kept on its connection
    /// (`lookUpProductionDomain`). Vercel not answering is said in the log, and the monitor
    /// waits for the next deployment.
    async fn look_up_production_domain(
        &self,
        purchase: &MarketplacePurchase,
        connection: &Connection,
    ) -> Result<Option<String>, String> {
        let installation = purchase.external_customer_id.as_deref().unwrap_or_default();
        let project = &connection.vercel_project_id;
        let looked_up = self.billing.production_domain(installation, project).await;
        let domain = looked_up
            .map_err(|err| {
                tracing::error!(
                    "Could not read the production domain of Vercel project {project}: {err}"
                );
            })
            .ok()
            .and_then(|domain| normalize_domain(domain.as_deref()));
        sqlx::query(
            r#"UPDATE "VercelMarketplaceConnection"
               SET "productionDomain" = COALESCE($2, "productionDomain"), "updatedAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(connection.id)
        .bind(domain.as_deref())
        .execute(self.pool())
        .await
        .map_err(said)?;
        Ok(domain)
    }

    /// Why the server makes no record of `product` now (#10251), or `None` while it is on.
    async fn off_message(&self, product: ProductKey) -> Option<String> {
        let (starting_value, is_telemetry_ingestion_stopped) = self.server_products;
        let products = ServerProducts::new(
            Arc::clone(self.records),
            starting_value,
            is_telemetry_ingestion_stopped,
        );
        let reason = products.off_reason_of_server_work(product).await?;
        Some(product_off_message(OffProduct { product, reason }))
    }

    async fn connection(
        &self,
        purchase: Uuid,
        vercel_project_id: &str,
    ) -> Result<Option<Connection>, String> {
        sqlx::query_as(select_connections!(
            r#""marketplaceSubscriptionId" = $1 AND "vercelProjectId" = $2"#
        ))
        .bind(purchase)
        .bind(vercel_project_id)
        .fetch_optional(self.pool())
        .await
        .map_err(said)
    }

    async fn connection_by_id(&self, id: Uuid) -> Result<Option<Connection>, String> {
        sqlx::query_as(select_connections!(r#""_id" = $1"#))
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .map_err(said)
    }

    async fn purchase(&self, id: Uuid) -> Result<Option<MarketplacePurchase>, String> {
        let row = sqlx::query(select_purchases!(r#""_id" = $1"#))
            .bind(id)
            .fetch_optional(self.pool())
            .await
            .map_err(said)?;
        opt_purchase_of(row.as_ref()).map_err(said)
    }
}

/// Whether a production deployment is of the resource `purchase` is: one that has not ended, of
/// the installations and resources Vercel names, when it names them.
fn is_deployed_for(purchase: &MarketplacePurchase, event: &ProductionDeploymentEvent) -> bool {
    let installation = purchase.external_customer_id.clone().unwrap_or_default();
    purchase.status != Some(PurchaseStatus::Cancelled)
        && (event.installation_ids.is_empty() || event.installation_ids.contains(&installation))
        && (event.resource_ids.is_empty()
            || event
                .resource_ids
                .contains(&purchase.external_subscription_id))
}

/// Says that a disconnected project's monitor could not be deleted: deleted in OneUptime
/// already, most likely.
fn report_kept(monitor: Uuid, err: Option<DbError>) {
    if let Some(err) = err {
        tracing::debug!(
            "The monitor {monitor} of a disconnected Vercel project was not deleted: {err}"
        );
    }
}

/// What the project's new monitors are made with (`getMonitorDefaults`): the first operational
/// and the first offline status by priority, and the most severe incident and alert severities
/// that can be picked; Warning is the next most severe alert severity
/// (`MonitorRecommendationSeverityMapper`).
async fn monitor_defaults(pool: &PgPool, project_id: Uuid) -> Result<MonitorDefaults, String> {
    let statuses: Vec<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT "_id"::text, COALESCE("isOperationalState", false), COALESCE("isOfflineState", false)
           FROM "MonitorStatus" WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "priority" ASC NULLS LAST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(said)?;
    let incident_severities: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "IncidentSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT COALESCE("isArchived", false)
           ORDER BY "order" ASC NULLS LAST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(said)?;
    let alert_severities: Vec<String> = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "AlertSeverity"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT COALESCE("isArchived", false)
           ORDER BY "order" ASC NULLS LAST, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(said)?;
    let online = statuses
        .iter()
        .find(|status| status.1)
        .map(|status| &status.0);
    let offline = statuses
        .iter()
        .find(|status| status.2)
        .map(|status| &status.0);
    let (Some(online), Some(offline), Some(incident), Some(alert)) = (
        online,
        offline,
        incident_severities.first(),
        alert_severities.first(),
    ) else {
        return Err(NO_MONITOR_DEFAULTS.to_string());
    };
    Ok(MonitorDefaults {
        online_monitor_status_id: online.clone(),
        offline_monitor_status_id: offline.clone(),
        incident_severity_id: incident.clone(),
        alert_severity_id: alert.clone(),
        warning_alert_severity_id: Some(alert_severities.get(1).unwrap_or(alert).clone()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_domain_is_a_host_name_whatever_vercel_wraps_it_in() {
        for (given, domain) in [
            ("web.acme.test", Some("web.acme.test")),
            ("  HTTPS://Web.Acme.Test/path/to?q ", Some("web.acme.test")),
            ("http://acme.test.", Some("acme.test")),
            (
                "my-app-git-main.vercel.app",
                Some("my-app-git-main.vercel.app"),
            ),
            ("localhost", None),
            ("acme.t", None),
            ("-acme.test", None),
            ("acme-.test", None),
            ("ac_me.test", None),
            ("acme..test", None),
            ("acme.test\nevil.test", None),
            ("ftp://acme.test", None),
            ("", None),
        ] {
            assert_eq!(
                normalize_domain(Some(given)).as_deref(),
                domain,
                "{given:?}"
            );
        }
        assert_eq!(normalize_domain(None), None);
        let long_label = format!("{}.test", "a".repeat(64));
        assert_eq!(normalize_domain(Some(&long_label)), None);
        let long_name = format!("{}test", "abcdefghi.".repeat(25));
        assert_eq!(normalize_domain(Some(&long_name)), None);
    }

    #[test]
    fn vercels_webhooks_name_the_project_they_are_about() {
        let payload = json!({
            "configuration": { "id": " icfg_1 " },
            "resourceId": "res_1",
            "project": { "id": "prj_1", "name": "web" },
            "productionDomain": "web.acme.test",
        });
        assert_eq!(
            connection_event(&payload),
            Some(ProjectConnectionEvent {
                installation_id: "icfg_1".to_string(),
                resource_id: "res_1".to_string(),
                vercel_project_id: "prj_1".to_string(),
                vercel_project_name: Some("web".to_string()),
                production_domain: Some("web.acme.test".to_string()),
            })
        );
        let flat =
            json!({ "installationId": "icfg_1", "resourceId": "res_1", "projectId": "prj_2" });
        assert_eq!(
            connection_event(&flat).map(|event| event.vercel_project_id),
            Some("prj_2".to_string())
        );
        assert_eq!(connection_event(&json!({ "resourceId": "res_1" })), None);
        assert_eq!(
            connection_event(&json!({ "installationId": "icfg_1" })),
            None
        );

        let deployed = json!({
            "target": "production",
            "project": { "id": "prj_1" },
            "integrations": [
                { "installationId": "icfg_1", "resources": [{ "externalResourceId": "res_1" }, {}] },
                "not an integration",
            ],
            "installationIds": ["icfg_2", "", 3],
        });
        assert_eq!(
            deployment_event("deployment.succeeded", &deployed),
            Some(ProductionDeploymentEvent {
                vercel_project_id: "prj_1".to_string(),
                installation_ids: vec!["icfg_1".to_string(), "icfg_2".to_string()],
                resource_ids: vec!["res_1".to_string()],
            })
        );
        let preview = json!({ "target": "preview", "project": { "id": "prj_1" } });
        assert_eq!(deployment_event("deployment.ready", &preview), None);
        assert!(deployment_event("deployment.promoted", &preview).is_some());
        assert_eq!(deployment_event("deployment.promoted", &json!({})), None);
    }

    #[test]
    fn a_monitor_kept_is_said_and_stops_nothing() {
        ou_testkit::trace_everything();
        report_kept(Uuid::new_v4(), Some(DbError::NotFound("gone".to_string())));
        report_kept(Uuid::new_v4(), None);
    }
}
