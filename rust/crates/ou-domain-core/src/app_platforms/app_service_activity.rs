//! An App Service app's instances, deployments and image, asked of Azure now (Node's
//! `Server/Utils/CloudConnection/Azure/AzureAppServiceSiteActivity.ts`, #10294):
//!
//! ```text
//! GET /api/cloud-connection/app-service-site/:cloudResourceId/activity
//! ```
//!
//! An App Platforms app names its instances and its revision only through the telemetry it
//! sends; Azure knows both for every App Service app. When an app's page shows a site its
//! connection reads, it asks Resource Manager - signed in as the connection's app, whose
//! Monitoring Reader role may read them ([`super::app_service_answers`] names the three calls)
//! - and shows what Azure says beside what the telemetry says (`CloudAppAzureReads.ts`).
//!
//! Asked by a page, not by the connection's scheduled reads, so they cost a subscription
//! nothing while nobody looks: three GETs a view, kept for a minute and counted against the
//! connection's live reads (thirty a minute, in the shared cache), so a page left open, or many
//! people on one app, never floods Azure. Each part that cannot be read says why on its own,
//! and the others are still shown. Nothing it reads is stored.
//!
//! For whoever may read the site: the row is read with the caller's own permissions, and its
//! connection, as the server, only to sign in.

use super::app_service_answers::{
    parse_azure_resource_id, read_app_service_deployments, read_app_service_image,
    read_app_service_instances, AppServiceSiteActivity, AppServiceSiteActivityPart,
    AppServiceSiteReadError, APP_SERVICE_SITE_API_VERSION,
};
use crate::cloud_savings::azure::{is_guid, is_tenant, sign_in};
use crate::cloud_savings::cloud::{CloudError, ConnectionSettings};
use crate::cloud_savings::clouds::Clouds;
use crate::shown_image_access::{build_pg_service, enrich_props_for_project, extract_row_uuid};
use crate::state::CoreDomainState;
use crate::DomainError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::InteractionProps;
use parking_lot::Mutex;
use reqwest::header::{HeaderMap, ACCEPT};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};
use url::Url;
use uuid::Uuid;

/// How long one read of a site is answered again.
pub const APP_SERVICE_ACTIVITY_CACHE_MS: i64 = 60 * 1000;

/// The most calls one read makes: three, their next pages and their tries again.
pub const APP_SERVICE_ACTIVITY_MAX_REQUESTS: u32 = 10;

/// The longest one read takes.
pub const APP_SERVICE_ACTIVITY_MAX_DURATION: Duration = Duration::from_secs(20);

/// How long one call may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// The most sites whose reads are kept at once.
pub const APP_SERVICE_MAX_CACHED_SITES: usize = 500;

/// The live reads of one connection's App Service apps a minute (Node's
/// `CLOUD_LIVE_READS_PER_MINUTE`).
pub const CLOUD_LIVE_READS_PER_MINUTE: u64 = 30;

/// Where the live reads are counted in the shared cache (Node's `CloudLiveReadRateLimit`).
const LIVE_READ_NAMESPACE: &str = "cloud-live-read";

/// The window live reads are counted in.
const LIVE_READ_WINDOW_MS: i64 = 60 * 1000;

/// How long a window's count is kept: a minute after it ends.
const LIVE_READ_COUNT_KEPT: Duration = Duration::from_secs(2 * 60);

/// The connections whose live reads this process counts at most, before the idle are dropped.
const MAX_LOCAL_ACCOUNTS: usize = 1000;

/// How many times a call Azure answers "not now" is asked again (Node's `CLOUD_RETRIES`).
const CLOUD_RETRIES: u32 = 3;

/// The most pages of one listing read.
const MAX_LIST_PAGES: usize = 50;

/// A site, and a deployment slot of one (#6793): Resource Manager answers a slot's
/// instances, deployments and configuration at the slot's own id
/// (`.../sites/<site>/slots/<slot>/instances`), as a site's at the site's.
const SITE_TYPES: [&str; 2] = ["microsoft.web/sites", "microsoft.web/sites/slots"];

/// A site the caller may not read, or that is not in the project.
pub const SITE_NOT_FOUND_MESSAGE: &str = "This cloud resource was not found in the project.";

/// A resource that is no App Service app.
pub const NOT_AN_APP_SERVICE_APP_MESSAGE: &str =
    "Only an Azure App Service app has instances and deployments to read.";

/// A site no Azure connection reads.
pub const NO_CONNECTION_MESSAGE: &str = "No cloud connection reads this App Service app, so OneUptime cannot ask Azure for its instances and deployments. Connect its subscription under Cloud > Connect.";

/// A site whose connection is off.
pub const CONNECTION_OFF_MESSAGE: &str = "This App Service app's cloud connection is turned off. Turn it on under Cloud > Connect, and its instances and deployments can be read.";

/// A connection whose live reads of this minute are spent.
pub const TOO_MANY_READS_MESSAGE: &str = "Azure was asked about this connection's App Service apps many times in the last minute. Try again in a minute.";

/// A connection whose credentials cannot be decrypted.
pub const CREDENTIALS_UNREADABLE_MESSAGE: &str = "OneUptime could not read the saved credentials of this App Service app's cloud connection. Save them again under Cloud > Connect.";

/// A server that has no client for the clouds.
pub const NO_CLOUD_CLIENT_MESSAGE: &str = "This OneUptime server has no client for the clouds, so it cannot ask Azure for this App Service app's instances and deployments.";

/// What this process keeps of the App Service reads (held by [`Clouds`]): each site's last
/// read, answered again for a minute, at most [`APP_SERVICE_MAX_CACHED_SITES`] of them (the
/// oldest go first); and each connection's live reads of the last minute, counted here while
/// the shared cache cannot be reached, so a cache that is down never lifts the limit.
#[derive(Debug, Default)]
pub struct KeptAppServiceReads {
    reads: HashMap<String, KeptRead>,
    /// The kept reads' keys, the oldest first.
    order: BTreeMap<u64, String>,
    next: u64,
    /// When each connection's live reads of the last minute were taken.
    live_reads: HashMap<String, Vec<i64>>,
}

#[derive(Debug)]
struct KeptRead {
    order: u64,
    read_at_ms: i64,
    activity: AppServiceSiteActivity,
}

impl KeptAppServiceReads {
    /// The read of `key` made less than a minute before `now_ms`.
    fn kept(&self, key: &str, now_ms: i64) -> Option<AppServiceSiteActivity> {
        let kept = self.reads.get(key)?;
        (now_ms - kept.read_at_ms < APP_SERVICE_ACTIVITY_CACHE_MS).then(|| kept.activity.clone())
    }

    /// Keeps a read of `key`, the newest; the oldest go once there are too many.
    fn keep(&mut self, key: String, read_at_ms: i64, activity: AppServiceSiteActivity) {
        if let Some(previous) = self.reads.remove(&key) {
            self.order.remove(&previous.order);
        }
        let order = self.next;
        self.next += 1;
        self.order.insert(order, key.clone());
        self.reads.insert(
            key,
            KeptRead {
                order,
                read_at_ms,
                activity,
            },
        );
        while self.reads.len() > APP_SERVICE_MAX_CACHED_SITES {
            let Some((_, oldest)) = self.order.pop_first() else {
                break;
            };
            self.reads.remove(&oldest);
        }
    }

    /// Takes one live read of `account`'s last minute, in this process (Node's
    /// `CloudLiveReadRateLimit.takeLocal`): `false` when none is left.
    pub(crate) fn take_local(&mut self, account: &str, now_ms: i64) -> bool {
        let in_the_last_minute =
            |taken_at: &i64| now_ms - taken_at < LIVE_READ_WINDOW_MS && *taken_at <= now_ms;
        let mut recent: Vec<i64> = self
            .live_reads
            .get(account)
            .map(|taken| taken.iter().copied().filter(in_the_last_minute).collect())
            .unwrap_or_default();
        let is_left =
            recent.len() < usize::try_from(CLOUD_LIVE_READS_PER_MINUTE).unwrap_or(usize::MAX);
        if is_left {
            recent.push(now_ms);
        }
        self.live_reads.insert(account.to_string(), recent);
        if self.live_reads.len() > MAX_LOCAL_ACCOUNTS {
            self.live_reads
                .retain(|_, taken| taken.iter().any(|at| now_ms - at < LIVE_READ_WINDOW_MS));
        }
        is_left
    }
}

/// Takes one of the connection's live reads of this minute: in the shared cache, where every
/// replica counts against the same window, else in this process (Node's
/// `CloudLiveReadRateLimit.take`). `false` when none is left.
async fn take_live_read(
    state: &CoreDomainState,
    clouds: &Clouds,
    connection_id: Uuid,
    now_ms: i64,
) -> bool {
    let account = format!("app-service-activity:{connection_id}");
    if let Some(cache) = state.atomic_cache.as_ref() {
        let window = now_ms.div_euclid(LIVE_READ_WINDOW_MS);
        let key = format!("{LIVE_READ_NAMESPACE}-{account}:{window}");
        match cache.increment_with_expiry(&key, LIVE_READ_COUNT_KEPT).await {
            Ok(taken) => return taken <= CLOUD_LIVE_READS_PER_MINUTE,
            Err(error) => tracing::debug!(
                "Cloud live reads of account {account} are counted in this process: the cache could not be reached ({error})."
            ),
        }
    }
    clouds.app_service_reads.lock().take_local(&account, now_ms)
}

/// The site a request names, as the caller may read it.
#[derive(Debug)]
struct Site {
    id: String,
    cloud_provider: String,
    provider_resource_id: String,
    cloud_connection_id: Option<Uuid>,
}

/// The site `cloud_resource_id` of `project_id`, read with the caller's own permissions
/// (Node's `CloudResourceService.findOneBy` with their props): none when it is not one they
/// may read.
async fn read_site_as_caller(
    state: &CoreDomainState,
    pool: &PgPool,
    project_id: &str,
    cloud_resource_id: &str,
    props: &InteractionProps,
) -> Result<Option<Site>, DomainError> {
    let table = find_table("CloudResource")
        .ok_or_else(|| DomainError::Internal("No table CloudResource is known.".to_string()))?;
    let enriched = enrich_props_for_project(pool, props, project_id).await?;
    let service = build_pg_service(
        pool,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
        state.config.billing_enabled,
    );
    let mut query = Map::new();
    query.insert(
        "_id".to_string(),
        Value::String(cloud_resource_id.to_string()),
    );
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    let select: Map<String, Value> = [
        "_id",
        "cloudProvider",
        "cloudResourceType",
        "providerResourceId",
        "cloudConnectionId",
    ]
    .into_iter()
    .map(|column| (column.to_string(), Value::Bool(true)))
    .collect();
    let found = service
        .find_by(table, query, Some(&select), None, 0, 1, &enriched, false)
        .await?;
    let Some(row) = found.rows.into_iter().next() else {
        return Ok(None);
    };
    let Some(id) = extract_row_uuid(row.get("_id")) else {
        return Ok(None);
    };
    let text = |column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    Ok(Some(Site {
        id,
        cloud_provider: text("cloudProvider"),
        provider_resource_id: text("providerResourceId"),
        cloud_connection_id: extract_row_uuid(row.get("cloudConnectionId"))
            .and_then(|id| Uuid::parse_str(&id).ok()),
    }))
}

/// A site's connection, read as the server: only to sign in.
#[derive(Debug)]
struct Connection {
    id: Uuid,
    project_id: Uuid,
    provider: String,
    config: Option<Value>,
    secrets_text: String,
    is_enabled: Option<bool>,
}

async fn read_connection(
    pool: &PgPool,
    connection_id: Uuid,
    project_id: &str,
) -> Result<Option<Connection>, DomainError> {
    let Ok(project) = Uuid::parse_str(project_id) else {
        return Ok(None);
    };
    let failed = |error: sqlx::Error| {
        DomainError::Internal(format!(
            "Failed reading the App Service app's cloud connection: {error}"
        ))
    };
    let row = sqlx::query(
        r#"SELECT "_id", "projectId", "provider", "config", "secrets"::text AS "secretsText",
                  "isEnabled"
           FROM "CloudConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(connection_id)
    .bind(project)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    let Some(row) = row else {
        return Ok(None);
    };
    Ok(Some(Connection {
        id: row.try_get("_id").map_err(failed)?,
        project_id: row.try_get("projectId").map_err(failed)?,
        provider: row
            .try_get::<Option<String>, _>("provider")
            .map_err(failed)?
            .unwrap_or_default(),
        config: row.try_get("config").map_err(failed)?,
        secrets_text: row
            .try_get::<Option<String>, _>("secretsText")
            .map_err(failed)?
            .unwrap_or_default(),
        is_enabled: row.try_get("isEnabled").map_err(failed)?,
    }))
}

/// The connection's app as Node's `AzureCloudConnector.arm` takes it - its cloud, then its
/// tenant, its app and its secret, each refused in Node's words - and whether its cloud is
/// Azure US Government.
fn read_app(settings: &ConnectionSettings) -> Result<bool, DomainError> {
    let named = settings.config_text("cloud");
    let cloud = if named.is_empty() {
        "public".to_string()
    } else {
        named.to_lowercase()
    };
    if cloud != "public" && cloud != "usgov" {
        return Err(DomainError::BadData(format!(
            "Cloud must be \"public\" or \"usgov\"; received \"{cloud}\"."
        )));
    }
    let tenant = settings.config_text("tenantId");
    if tenant.is_empty() || tenant.len() > 253 || !is_tenant(&tenant) {
        return Err(DomainError::BadData(
            "Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com.".to_string(),
        ));
    }
    if !is_guid(&settings.config_text("clientId")) {
        return Err(DomainError::BadData(
            "Application (client) ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
                .to_string(),
        ));
    }
    if settings.secret_text("clientSecret").is_empty() {
        return Err(DomainError::BadData(
            "Client secret is required.".to_string(),
        ));
    }
    Ok(cloud == "usgov")
}

/// The calls one read of a site may make (Node's `CloudReadBudget`), shared by its parts.
#[derive(Debug)]
struct ReadBudget {
    left: Mutex<u32>,
    until: Instant,
}

impl ReadBudget {
    fn new() -> Self {
        Self {
            left: Mutex::new(APP_SERVICE_ACTIVITY_MAX_REQUESTS),
            until: Instant::now() + APP_SERVICE_ACTIVITY_MAX_DURATION,
        }
    }

    /// Takes one call from the budget: `false` when none is left.
    fn take(&self) -> bool {
        if Instant::now() >= self.until {
            return false;
        }
        let mut left = self.left.lock();
        if *left == 0 {
            return false;
        }
        *left -= 1;
        true
    }
}

/// Why a call of a read failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArmFailure {
    /// The read's budget is spent.
    BudgetSpent,
    /// Azure answered outside 2xx, asking (maybe) for a wait.
    Status {
        status: u16,
        asked_wait: Option<Duration>,
    },
    /// No answer, or one that is no JSON object.
    Failed,
}

impl ArmFailure {
    /// What the page says of the part (Node's `getAppServiceSiteReadError`).
    const fn read_error(self) -> AppServiceSiteReadError {
        match self {
            Self::BudgetSpent => AppServiceSiteReadError::Busy,
            Self::Status { status, .. } => AppServiceSiteReadError::of_status(status),
            Self::Failed => AppServiceSiteReadError::Failed,
        }
    }
}

/// An answer worth asking again: a rate limit, a gateway that did not get through, or Azure
/// Monitor throttling its queries (529) (Node's `isRetryableCloudFailure`).
const fn is_retryable(status: u16) -> bool {
    matches!(status, 429 | 502 | 503 | 504 | 529)
}

/// The longest wait an answer's headers ask for (Node's `readAzureRateLimit`): `Retry-After`
/// in seconds or as a date, an `x-ms-ratelimit-*-retry-after` in seconds.
fn asked_wait(headers: &HeaderMap) -> Option<Duration> {
    const PREFIX: &str = "x-ms-ratelimit-";
    const SUFFIX: &str = "retry-after";
    let mut longest_ms: f64 = 0.0;
    for (name, value) in headers {
        let name = name.as_str();
        let is_retry_after = name == SUFFIX;
        let is_rate_limit_wait = name.len() > PREFIX.len() + SUFFIX.len()
            && name.starts_with(PREFIX)
            && name.ends_with(SUFFIX);
        if !is_retry_after && !is_rate_limit_wait {
            continue;
        }
        let Ok(text) = value.to_str() else {
            continue;
        };
        let text = text.trim();
        let wait_ms = match text.parse::<f64>() {
            Ok(seconds) if seconds.is_finite() && seconds >= 0.0 => Some(seconds * 1000.0),
            Ok(_) => None,
            Err(_) if is_retry_after => DateTime::parse_from_rfc2822(text).ok().map(|at| {
                (at.with_timezone(&Utc) - Utc::now())
                    .num_milliseconds()
                    .max(0) as f64
            }),
            Err(_) => None,
        };
        if let Some(wait_ms) = wait_ms {
            longest_ms = longest_ms.max(wait_ms);
        }
    }
    // The wait is capped by whoever waits; a minute is far past any cap.
    (longest_ms > 0.0).then(|| Duration::from_millis(longest_ms.min(60_000.0) as u64))
}

/// Whether two addresses are of one origin: the token goes to the management host alone.
fn is_same_origin(a: &Url, b: &Url) -> bool {
    a.scheme() == b.scheme()
        && a.host_str() == b.host_str()
        && a.port_or_known_default() == b.port_or_known_default()
}

/// The reads of one site, signed in as the connection's app (Node's `AzureArm`).
struct SiteReads<'a> {
    clouds: &'a Clouds,
    management: Option<Url>,
    token: String,
    budget: ReadBudget,
}

impl SiteReads<'_> {
    /// `text` as an address on the management host, or a failure: the token is sent nowhere
    /// else.
    fn on_management_host(&self, text: &str) -> Result<Url, ArmFailure> {
        let url = Url::parse(text).map_err(|_| ArmFailure::Failed)?;
        match &self.management {
            Some(management) if is_same_origin(&url, management) => Ok(url),
            _ => Err(ArmFailure::Failed),
        }
    }

    /// One GET, signed in as the app.
    async fn get_once(&self, url: &Url) -> Result<Map<String, Value>, ArmFailure> {
        let response = self
            .clouds
            .http
            .get(url.clone())
            .bearer_auth(&self.token)
            .header(ACCEPT, "application/json")
            .timeout(REQUEST_TIMEOUT)
            .send()
            .await
            .map_err(|_| ArmFailure::Failed)?;
        let status = response.status().as_u16();
        let asked_wait = asked_wait(response.headers());
        if !(200..300).contains(&status) {
            return Err(ArmFailure::Status { status, asked_wait });
        }
        match response.json::<Value>().await {
            Ok(Value::Object(answer)) => Ok(answer),
            _ => Err(ArmFailure::Failed),
        }
    }

    /// One GET, asked again while Azure answers "not now" (Node's `withCloudRetries`): each
    /// try a call of the read's budget.
    async fn get(&self, url: &Url) -> Result<Map<String, Value>, ArmFailure> {
        let mut retries = 0;
        loop {
            if !self.budget.take() {
                return Err(ArmFailure::BudgetSpent);
            }
            match self.get_once(url).await {
                Err(ArmFailure::Status { status, asked_wait })
                    if is_retryable(status) && retries < CLOUD_RETRIES =>
                {
                    retries += 1;
                    self.clouds.pause_as_asked(retries, asked_wait).await;
                }
                answered => return answered,
            }
        }
    }

    /// A GET on the management host.
    async fn get_json(&self, url: &str) -> Result<Map<String, Value>, ArmFailure> {
        let url = self.on_management_host(url)?;
        self.get(&url).await
    }

    /// Every item (`value[]`) of a listing on the management host, page by page: a next page
    /// elsewhere is not followed with the token.
    async fn list_all(&self, first: &str) -> Result<Vec<Value>, ArmFailure> {
        let mut url = self.on_management_host(first)?;
        let mut items = Vec::new();
        for _ in 0..MAX_LIST_PAGES {
            let page = self.get(&url).await?;
            if let Some(Value::Array(values)) = page.get("value") {
                items.extend(values.iter().cloned());
            }
            let next = page
                .get("nextLink")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default();
            if next.is_empty() || next == url.as_str() {
                return Ok(items);
            }
            match self.on_management_host(next) {
                Ok(next) => url = next,
                Err(_) => return Ok(items),
            }
        }
        Ok(items)
    }
}

/// A part of a read: what it answered, or why it could not.
fn part<T>(read: Result<Vec<T>, ArmFailure>) -> AppServiceSiteActivityPart<T> {
    match read {
        Ok(items) => AppServiceSiteActivityPart::read(items),
        Err(failure) => AppServiceSiteActivityPart::failed(failure.read_error()),
    }
}

/// Why signing in failed, as each part says it: Microsoft Entra's answer, as Azure's.
fn sign_in_failure(error: &CloudError) -> AppServiceSiteReadError {
    error.status.map_or(
        AppServiceSiteReadError::Failed,
        AppServiceSiteReadError::of_status,
    )
}

fn iso(ms: i64) -> String {
    DateTime::<Utc>::from_timestamp_millis(ms)
        .unwrap_or_default()
        .to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The three calls of one site, each failing on its own (Node's `readSite`).
async fn read_site(
    clouds: &Clouds,
    settings: &ConnectionSettings,
    us_government: bool,
    site_id: &str,
    now_ms: i64,
) -> AppServiceSiteActivity {
    let read_at = iso(now_ms);
    let token = match sign_in(clouds, settings, us_government).await {
        Ok(token) => token,
        Err(error) => {
            let why = sign_in_failure(&error);
            return AppServiceSiteActivity {
                read_at,
                instances: AppServiceSiteActivityPart::failed(why),
                deployments: AppServiceSiteActivityPart::failed(why),
                image: None,
            };
        }
    };
    let management = clouds.endpoints.azure_management(us_government);
    let reads = SiteReads {
        clouds,
        management: Url::parse(&management).ok(),
        token,
        budget: ReadBudget::new(),
    };
    let [instances_url, deployments_url, config_url] =
        ["/instances", "/deployments", "/config/web"].map(|path| {
            format!("{management}{site_id}{path}?api-version={APP_SERVICE_SITE_API_VERSION}")
        });
    let (instances, deployments, config) = tokio::join!(
        reads.list_all(&instances_url),
        reads.list_all(&deployments_url),
        reads.get_json(&config_url),
    );
    AppServiceSiteActivity {
        read_at,
        instances: part(instances.map(|items| read_app_service_instances(&items))),
        deployments: part(deployments.map(|items| read_app_service_deployments(&items))),
        image: config
            .ok()
            .and_then(|config| read_app_service_image(&Value::Object(config))),
    }
}

/// `GET /cloud-connection/app-service-site/:cloudResourceId/activity` once the caller is
/// known: the site's instances, deployments and image as Azure says them now - or as it said
/// them in the last minute (Node's `AzureAppServiceSiteActivity.read`).
pub async fn read_app_service_site_activity(
    state: &CoreDomainState,
    project_id: &str,
    cloud_resource_id: &str,
    props: &InteractionProps,
) -> Result<Value, DomainError> {
    let now_ms = state.now_ms();
    // A store without Postgres holds no site.
    let Some(pool) = state.store.pg_pool() else {
        return Err(DomainError::BadData(SITE_NOT_FOUND_MESSAGE.to_string()));
    };
    let site = read_site_as_caller(state, pool, project_id, cloud_resource_id, props)
        .await?
        .ok_or_else(|| DomainError::BadData(SITE_NOT_FOUND_MESSAGE.to_string()))?;
    let site_id = site.provider_resource_id.trim().to_string();
    let is_app_service_app = site.cloud_provider.to_lowercase() == "azure"
        && parse_azure_resource_id(&site_id).is_some_and(|parsed| {
            SITE_TYPES.contains(&parsed.resource_type.to_lowercase().as_str())
        });
    if !is_app_service_app {
        return Err(DomainError::BadData(
            NOT_AN_APP_SERVICE_APP_MESSAGE.to_string(),
        ));
    }
    let clouds = state
        .clouds
        .as_ref()
        .ok_or_else(|| DomainError::ServiceUnavailable(NO_CLOUD_CLIENT_MESSAGE.to_string()))?;

    let cache_key = format!("{}:{}", project_id.to_ascii_lowercase(), site.id);
    let kept = clouds.app_service_reads.lock().kept(&cache_key, now_ms);
    if let Some(kept) = kept {
        return serde_json::to_value(kept).map_err(|e| DomainError::Internal(e.to_string()));
    }

    let connection = match site.cloud_connection_id {
        Some(connection_id) => read_connection(pool, connection_id, project_id).await?,
        None => None,
    }
    .filter(|connection| connection.provider == "azure")
    .ok_or_else(|| DomainError::BadData(NO_CONNECTION_MESSAGE.to_string()))?;
    if connection.is_enabled != Some(true) {
        return Err(DomainError::BadData(CONNECTION_OFF_MESSAGE.to_string()));
    }
    if !take_live_read(state, clouds, connection.id, now_ms).await {
        return Err(DomainError::BadData(TOO_MANY_READS_MESSAGE.to_string()));
    }
    let settings = ConnectionSettings::from_row(
        connection.project_id,
        connection.id,
        &connection.provider,
        connection.config.as_ref(),
        &connection.secrets_text,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )
    .map_err(|_| DomainError::BadData(CREDENTIALS_UNREADABLE_MESSAGE.to_string()))?;
    let us_government = read_app(&settings)?;

    let activity = read_site(clouds, &settings, us_government, &site_id, now_ms).await;
    clouds
        .app_service_reads
        .lock()
        .keep(cache_key, now_ms, activity.clone());
    serde_json::to_value(activity).map_err(|e| DomainError::Internal(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::super::app_service_answers::{AppServiceInstanceState, AppServiceSiteInstance};
    use super::*;
    use reqwest::header::HeaderValue;

    fn activity(id: &str) -> AppServiceSiteActivity {
        AppServiceSiteActivity {
            read_at: "2026-11-20T12:00:00.000Z".to_string(),
            instances: AppServiceSiteActivityPart::read(vec![AppServiceSiteInstance {
                id: id.to_string(),
                state: AppServiceInstanceState::Ready,
            }]),
            deployments: AppServiceSiteActivityPart::failed(AppServiceSiteReadError::Busy),
            image: None,
        }
    }

    #[test]
    fn a_read_is_kept_for_a_minute_and_the_oldest_go_first() {
        let mut kept = KeptAppServiceReads::default();
        kept.keep("p:site".to_string(), 1_000, activity("a"));
        assert_eq!(
            kept.kept("p:site", 1_000 + APP_SERVICE_ACTIVITY_CACHE_MS - 1),
            Some(activity("a"))
        );
        assert_eq!(
            kept.kept("p:site", 1_000 + APP_SERVICE_ACTIVITY_CACHE_MS),
            None
        );
        assert_eq!(kept.kept("p:other", 1_000), None);

        for index in 0..=APP_SERVICE_MAX_CACHED_SITES {
            kept.keep(format!("p:{index}"), 2_000, activity("b"));
        }
        // Kept again, the first is the newest: the next oldest went.
        kept.keep("p:0".to_string(), 2_000, activity("c"));
        kept.keep("p:new".to_string(), 2_000, activity("d"));
        assert_eq!(kept.reads.len(), APP_SERVICE_MAX_CACHED_SITES);
        assert_eq!(kept.kept("p:0", 2_000), Some(activity("c")));
        assert_eq!(kept.kept("p:new", 2_000), Some(activity("d")));
        assert_eq!(kept.kept("p:site", 2_000), None);
        assert_eq!(kept.kept("p:1", 2_000), None);
        assert_eq!(kept.kept("p:2", 2_000), None);
        assert!(kept.kept("p:3", 2_000).is_some());
    }

    #[test]
    fn the_live_reads_counted_here_slide_with_the_minute() {
        let mut kept = KeptAppServiceReads::default();
        let limit = usize::try_from(CLOUD_LIVE_READS_PER_MINUTE).unwrap_or(usize::MAX);
        for second in 0..limit {
            let at = i64::try_from(second).unwrap_or_default() * 1_000;
            assert!(kept.take_local("app-service-activity:a", at));
        }
        assert!(!kept.take_local("app-service-activity:a", 40_000));
        // Another connection's reads are its own.
        assert!(kept.take_local("app-service-activity:b", 40_000));
        // A minute after the first, one is free again.
        assert!(kept.take_local("app-service-activity:a", 60_000));
        assert!(!kept.take_local("app-service-activity:a", 60_500));
    }

    #[test]
    fn a_wait_is_read_from_the_headers_azure_sends() {
        let headers = |pairs: &[(&'static str, &str)]| {
            let mut map = HeaderMap::new();
            for (name, value) in pairs {
                if let Ok(value) = HeaderValue::from_str(value) {
                    map.insert(*name, value);
                }
            }
            map
        };
        assert_eq!(asked_wait(&headers(&[])), None);
        assert_eq!(
            asked_wait(&headers(&[("retry-after", "2")])),
            Some(Duration::from_secs(2))
        );
        assert_eq!(
            asked_wait(&headers(&[
                ("retry-after", "1"),
                ("x-ms-ratelimit-microsoft.consumption-retry-after", "3"),
            ])),
            Some(Duration::from_secs(3))
        );
        assert_eq!(asked_wait(&headers(&[("retry-after", "0")])), None);
        assert_eq!(asked_wait(&headers(&[("retry-after", "soon")])), None);
        assert_eq!(
            asked_wait(&headers(&[("x-ms-ratelimit-retry-after", "5")])),
            None
        );
        assert_eq!(
            asked_wait(&headers(&[(
                "retry-after",
                "Wed, 21 Oct 2015 07:28:00 GMT"
            )])),
            None
        );
    }

    #[test]
    fn only_a_throttle_or_a_gateway_is_asked_again() {
        for status in [429, 502, 503, 504, 529] {
            assert!(is_retryable(status), "{status}");
        }
        for status in [400, 401, 403, 404, 409, 500] {
            assert!(!is_retryable(status), "{status}");
        }
        assert_eq!(
            ArmFailure::BudgetSpent.read_error(),
            AppServiceSiteReadError::Busy
        );
        assert_eq!(
            ArmFailure::Failed.read_error(),
            AppServiceSiteReadError::Failed
        );
    }

    #[test]
    fn the_budget_is_ten_calls() {
        let budget = ReadBudget::new();
        for _ in 0..APP_SERVICE_ACTIVITY_MAX_REQUESTS {
            assert!(budget.take());
        }
        assert!(!budget.take());
        let spent = ReadBudget {
            left: Mutex::new(5),
            until: Instant::now(),
        };
        assert!(!spent.take());
    }

    #[test]
    fn the_token_goes_to_the_management_host_alone() {
        let same = |a: &str, b: &str| match (Url::parse(a), Url::parse(b)) {
            (Ok(a), Ok(b)) => is_same_origin(&a, &b),
            _ => false,
        };
        assert!(same(
            "https://management.azure.com/subscriptions/x?api-version=1",
            "https://management.azure.com"
        ));
        assert!(same(
            "https://management.azure.com:443/x",
            "https://management.azure.com"
        ));
        assert!(!same(
            "http://management.azure.com/x",
            "https://management.azure.com"
        ));
        assert!(!same(
            "https://management.azure.com.evil.example/x",
            "https://management.azure.com"
        ));
        assert!(!same(
            "https://management.azure.comsubscriptions/x",
            "https://management.azure.com"
        ));
    }

    fn settings(config: Value, secrets: Value) -> ConnectionSettings {
        ConnectionSettings {
            project_id: Uuid::nil(),
            connection_id: Uuid::nil(),
            provider: "azure".to_string(),
            config: config.as_object().cloned().unwrap_or_default(),
            secrets: secrets.as_object().cloned().unwrap_or_default(),
        }
    }

    fn refusal_of(config: Value, secrets: Value) -> String {
        match read_app(&settings(config, secrets)) {
            Err(DomainError::BadData(message)) => message,
            other => format!("not refused: {other:?}"),
        }
    }

    #[test]
    fn the_connections_app_is_read_as_node_read_it() {
        let tenant = "b3c1b5fc-828c-45fa-a1e1-10d74f6d6e9c";
        let client = "00001111-aaaa-2222-bbbb-3333cccc4444";
        let secret = serde_json::json!({ "clientSecret": "s" });
        let config = |cloud: &str, tenant: &str, client: &str| serde_json::json!({ "cloud": cloud, "tenantId": tenant, "clientId": client });
        assert!(matches!(
            read_app(&settings(config("", tenant, client), secret.clone())),
            Ok(false)
        ));
        assert!(matches!(
            read_app(&settings(
                config(" USGOV ", "contoso.onmicrosoft.com", client),
                secret.clone()
            )),
            Ok(true)
        ));
        assert_eq!(
            refusal_of(config("china", tenant, client), secret.clone()),
            "Cloud must be \"public\" or \"usgov\"; received \"china\"."
        );
        assert_eq!(
            refusal_of(config("public", "contoso", client), secret.clone()),
            "Directory (tenant) ID must be the tenant GUID or a verified domain such as contoso.onmicrosoft.com."
        );
        assert_eq!(
            refusal_of(config("public", tenant, "app"), secret.clone()),
            "Application (client) ID must be a GUID such as 00000000-0000-0000-0000-000000000000."
        );
        assert_eq!(
            refusal_of(
                config("public", tenant, client),
                serde_json::json!({ "clientSecret": "  " })
            ),
            "Client secret is required."
        );
    }

    #[test]
    fn a_failed_sign_in_says_why_in_each_part() {
        let answered = |status| CloudError::from_status("refused", status, String::new());
        assert_eq!(
            sign_in_failure(&answered(401)),
            AppServiceSiteReadError::NoAccess
        );
        assert_eq!(
            sign_in_failure(&answered(400)),
            AppServiceSiteReadError::Failed
        );
        assert_eq!(
            sign_in_failure(&answered(429)),
            AppServiceSiteReadError::Busy
        );
        assert_eq!(
            sign_in_failure(&CloudError::settings("no token")),
            AppServiceSiteReadError::Failed
        );
    }

    #[tokio::test]
    async fn read_site_sign_in_failure_returns_failed_parts(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let clouds = Clouds::local(
            "http://127.0.0.1:1",
            crate::cloud_savings::aws::AwsKeys {
                access_key_id: "k".into(),
                secret_access_key: "s".into(),
                session_token: None,
            },
        )?;
        let set = ConnectionSettings {
            project_id: uuid::Uuid::nil(),
            connection_id: uuid::Uuid::nil(),
            provider: "azure".into(),
            config: Map::from_iter([
                (
                    "tenantId".into(),
                    serde_json::json!("11111111-2222-3333-4444-555555555555"),
                ),
                (
                    "clientId".into(),
                    serde_json::json!("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee"),
                ),
            ]),
            secrets: Map::from_iter([("clientSecret".into(), serde_json::json!("sec"))]),
        };
        let act = read_site(
            &clouds,
            &set,
            false,
            "/subscriptions/s/sites/web",
            1_766_000_000_000,
        )
        .await;
        assert!(act.image.is_none());
        assert_eq!(act.instances.error, Some(AppServiceSiteReadError::Failed));
        assert_eq!(act.deployments.error, Some(AppServiceSiteReadError::Failed));
        Ok(())
    }
}
