//! Which entity a resource's telemetry is filed under: the `primaryEntityId`
//! and `primaryEntityType` of every row, chosen as Node's ingest chooses them
//! (`OtelIngestBaseService.selectPrimaryEntity`).
//!
//! A resource that names a service is filed under the project's `Service` row
//! of that name, found or created in Postgres as
//! `OpenTelemetryIngestService.findOrCreateTelemetryService` finds or creates
//! it, behind the same two caches: one in this process and one shared with
//! every other ingest process (Node's `service-resolution` entries, in the
//! same shape), each kept five minutes. Dashboards look a service's telemetry
//! up by that row's id, so a row filed under anything else is never found.
//!
//! A resource that names no service, and a page's or an app's telemetry (a
//! Browser or Mobile key's, or a resource that says it is a RUM client), is
//! filed under the project as `Unknown`. Node files those under the host, the
//! cluster, the RUM application or the other resource they describe when it
//! can place them; Rust has no store of those resources yet.

use crate::auth::{TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType};
use crate::otlp_codec::{AnyValue, KeyValue};
use async_trait::async_trait;
use axum::http::HeaderMap;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::Slug;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;

/// `ServiceType.OpenTelemetry`: a row filed under a `Service`.
pub const SERVICE_ENTITY_TYPE: &str = "OpenTelemetry";
/// `ServiceType.Unknown`: a row filed under its project.
pub const UNKNOWN_ENTITY_TYPE: &str = "Unknown";
/// The header a sender names the service of a batch whose resources name none in.
pub const SERVICE_NAME_HEADER: &str = "x-oneuptime-service-name";
/// The resource attribute a public key's batch is stamped with: the kind of RUM client it is from.
pub const RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE: &str = "oneuptime.rum.client.kind";

/// The namespace of the shared cache's resolutions (Node's `GlobalCache` namespace).
pub const SERVICE_RESOLUTION_CACHE_NAMESPACE: &str = "service-resolution";
/// How long a resolution is kept, in this process and in the shared cache.
pub const SERVICE_RESOLUTION_CACHE_TTL: Duration = Duration::from_secs(5 * 60);
/// How many resolutions this process keeps.
pub const SERVICE_RESOLUTION_CACHE_MAX_ENTRIES: u64 = 20_000;
/// The namespace of the shared cache's Docker container names, by container id.
pub const DOCKER_CONTAINER_NAME_CACHE_NAMESPACE: &str = "docker-container-name";
/// The namespace of the shared cache's Podman container names, by container id.
pub const PODMAN_CONTAINER_NAME_CACHE_NAMESPACE: &str = "podman-container-name";
/// How long the shared cache keeps a container's name.
pub const CONTAINER_NAME_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// How long this process remembers a container's name.
const CONTAINER_NAME_MEMO_TTL: Duration = Duration::from_secs(60);
/// How many container names this process remembers.
const CONTAINER_NAME_MEMO_MAX_ENTRIES: u64 = 10_000;

/// The longest name a `Service` row holds (`ColumnLength.ShortText`), in UTF-16 units as
/// Node counts them.
pub const SERVICE_NAME_MAX_LENGTH: usize = 100;
/// The longest slug a `Service` row holds (`ColumnLength.Slug`).
const SERVICE_SLUG_MAX_LENGTH: usize = 100;
/// The colours a new service is given one of at random (`DISTINCT_COLORS`), as stored.
pub const SERVICE_COLORS: [&str; 10] = [
    "#6366f1", "#d97706", "#0d9488", "#ec4899", "#65a30d", "#0284c7", "#ef4444", "#a855f7",
    "#16a34a", "#d946ef",
];

const FIND_BY_TELEMETRY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND LOWER("telemetryServiceName") = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const FIND_BY_NAME_SQL: &str = r#"SELECT _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND "telemetryServiceName" IS NULL AND LOWER(name) = $2 ORDER BY "createdAt" ASC LIMIT 1"#;
const CREATE_SQL: &str = r#"INSERT INTO "Service" ("projectId", name, slug, description, "telemetryServiceName", "serviceColor", version, "createdByActorType") VALUES ($1::uuid, $2, $3, $2, $2, $4, 1, 'System') RETURNING _id::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#;

/// The entity a resource's rows are filed under.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrimaryEntity {
    /// `primaryEntityId`: the `Service` row's id, or the project's.
    pub id: String,
    /// `primaryEntityType`: `OpenTelemetry` or `Unknown`.
    pub entity_type: &'static str,
}

/// The kind of RUM client a batch is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RumClientKind {
    /// A web page.
    Browser,
    /// A mobile app.
    Mobile,
}

impl RumClientKind {
    /// The kind of client a key's batches are from: a Browser key's its page's, a Mobile
    /// key's its app's, whatever the batch says; `None` for a server key.
    pub fn of_key(key_type: TelemetryIngestionKeyType) -> Option<Self> {
        match key_type {
            TelemetryIngestionKeyType::Browser => Some(Self::Browser),
            TelemetryIngestionKeyType::Mobile => Some(Self::Mobile),
            TelemetryIngestionKeyType::Server => None,
        }
    }
}

/// What a request says about the service its resources are from, past the resources.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RequestFiling<'a> {
    /// The key's pinned service name, which every resource is filed under.
    pub pinned_service_name: Option<&'a str>,
    /// The kind of client a public key's batches are from.
    pub public_key_client: Option<RumClientKind>,
    /// The `x-oneuptime-service-name` header, as Node reads it.
    pub service_name_header: Option<&'a str>,
}

impl<'a> RequestFiling<'a> {
    /// The filing of a request made with `policy`'s key and `service_name_header`.
    pub fn new(
        policy: &'a TelemetryIngestionKeyPolicy,
        service_name_header: Option<&'a str>,
    ) -> Self {
        Self {
            pinned_service_name: policy.pinned_service_name.as_deref(),
            public_key_client: RumClientKind::of_key(policy.key_type),
            service_name_header,
        }
    }
}

/// The `x-oneuptime-service-name` header as Node reads it: each of its values as Latin-1
/// text, joined with `, ` as Node's HTTP/1 and HTTP/2 servers join a repeated header.
pub fn service_name_header(headers: &HeaderMap) -> Option<String> {
    let values: Vec<String> = headers
        .get_all(SERVICE_NAME_HEADER)
        .iter()
        .map(|value| value.as_bytes().iter().copied().map(char::from).collect())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// What Node keeps of a `Service` row to file telemetry under it (its `ServiceResolution`),
/// in the shape both releases keep it in the shared cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceResolution {
    /// The `Service` row's id.
    pub service_id: String,
    /// The service's own retention, in days.
    #[serde(default)]
    pub retain_telemetry_data_for_days: Option<i64>,
    /// The service's own per-signal retention.
    #[serde(default)]
    pub telemetry_retention_config: Option<Value>,
}

/// Why a resource could not be filed under its service.
#[derive(Debug, Error)]
pub enum ServiceResolutionError {
    /// The store refused, or could not be reached.
    #[error("the service store failed: {0}")]
    Store(String),
    /// The service could be neither created nor found.
    #[error("Failed to create or find service: {0}")]
    NotFound(String),
}

/// Where a project's `Service` rows are found and created.
#[async_trait]
pub trait TelemetryServiceStore: Send + Sync {
    /// The project's service named `service_name`, as Node's `findServiceByTelemetryName`
    /// finds it: the oldest whose telemetry name is that name, case and surrounding white
    /// space aside, else the oldest with no telemetry name whose name is.
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError>;

    /// A new service named `service_name` in the project, as Node's ingest creates one.
    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError>;
}

/// The `Service` table in OneUptime's Postgres database.
#[derive(Debug, Clone)]
pub struct PgTelemetryServiceStore {
    pool: PgPool,
}

impl PgTelemetryServiceStore {
    /// A store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        Self { pool }
    }
}

type ServiceRow = (String, Option<i32>, Option<Value>);

fn resolution_of((service_id, retain, config): ServiceRow) -> ServiceResolution {
    ServiceResolution {
        service_id,
        retain_telemetry_data_for_days: retain.map(i64::from),
        telemetry_retention_config: config,
    }
}

fn store_error(err: sqlx::Error) -> ServiceResolutionError {
    ServiceResolutionError::Store(err.to_string())
}

#[async_trait]
impl TelemetryServiceStore for PgTelemetryServiceStore {
    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        // `QueryHelper.findWithSameText`: the column, lower-cased, against the name lower-cased
        // and trimmed.
        let same_text = same_text(service_name);
        for sql in [FIND_BY_TELEMETRY_NAME_SQL, FIND_BY_NAME_SQL] {
            let row: Option<ServiceRow> = sqlx::query_as(sql)
                .bind(project_id)
                .bind(&same_text)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
            if let Some(row) = row {
                return Ok(Some(resolution_of(row)));
            }
        }
        Ok(None)
    }

    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        // `checkMaxLengthOfFields`: Node refuses a name its column cannot hold, counted in
        // UTF-16 units.
        if service_name.encode_utf16().count() > SERVICE_NAME_MAX_LENGTH {
            return Err(ServiceResolutionError::Store(format!(
                "name length cannot be more than {SERVICE_NAME_MAX_LENGTH} characters"
            )));
        }
        // `generateSlug`: a name of white space alone is slugged from a random name.
        let slug_source = if js_trim(service_name).is_empty() {
            random_name()
        } else {
            service_name.to_string()
        };
        let slug = Slug::get_slug(&slug_source, Some(SERVICE_SLUG_MAX_LENGTH));
        let color = SERVICE_COLORS[rand::thread_rng().gen_range(0..SERVICE_COLORS.len())];
        let row: ServiceRow = sqlx::query_as(CREATE_SQL)
            .bind(project_id)
            .bind(service_name)
            .bind(slug)
            .bind(color)
            .fetch_one(&self.pool)
            .await
            .map_err(store_error)?;
        Ok(resolution_of(row))
    }
}

/// Files each resource's telemetry under its entity, finding or creating its service.
pub struct TelemetryServiceResolver {
    store: Arc<dyn TelemetryServiceStore>,
    shared: Arc<dyn CacheBackend>,
    resolutions: LocalCacheBackend,
    container_names: LocalCacheBackend,
}

impl std::fmt::Debug for TelemetryServiceResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryServiceResolver")
            .field("resolutions", &self.resolutions)
            .field("container_names", &self.container_names)
            .finish()
    }
}

/// The container runtimes whose containers are services of their own.
#[derive(Debug, Clone, Copy)]
enum ContainerRuntime {
    Docker,
    Podman,
}

impl ContainerRuntime {
    fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    fn cache_namespace(self) -> &'static str {
        match self {
            Self::Docker => DOCKER_CONTAINER_NAME_CACHE_NAMESPACE,
            Self::Podman => PODMAN_CONTAINER_NAME_CACHE_NAMESPACE,
        }
    }

    /// Whether a resource says it is from this runtime's container.
    fn runs(self, attributes: &[KeyValue]) -> bool {
        attributes.iter().any(|kv| {
            kv.key == "container.runtime"
                && matches!(&kv.value, AnyValue::String(runtime) if runtime == self.name())
        })
    }
}

impl TelemetryServiceResolver {
    /// A resolver over `store`, sharing what it finds with other processes through `shared`.
    pub fn new(store: Arc<dyn TelemetryServiceStore>, shared: Arc<dyn CacheBackend>) -> Self {
        Self {
            store,
            shared,
            resolutions: LocalCacheBackend::new(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES),
            container_names: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
        }
    }

    /// The entity the rows of a resource with `attributes`, in a request filed as `filing`,
    /// are filed under.
    pub async fn primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Result<PrimaryEntity, ServiceResolutionError> {
        match self.service_name(project_id, attributes, filing).await {
            Some(service_name) => {
                let resolution = self.resolve_service(project_id, &service_name).await?;
                Ok(PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: SERVICE_ENTITY_TYPE,
                })
            }
            None => Ok(PrimaryEntity {
                id: project_id.to_string(),
                entity_type: UNKNOWN_ENTITY_TYPE,
            }),
        }
    }

    /// The service a resource is from, as Node's `getServiceNameFromAttributes` reads it once
    /// the key's pin is applied: none for a RUM client's; else its `service.name`; else the
    /// `x-oneuptime-service-name` header; else the name of the Docker or Podman container it
    /// is from.
    async fn service_name(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Option<String> {
        if filing.public_key_client.is_some() || rum_client_kind_of_resource(attributes).is_some() {
            return None;
        }
        if let Some(pinned) = filing
            .pinned_service_name
            .map(js_trim)
            .filter(|pinned| !pinned.is_empty())
        {
            return Some(pinned.to_string());
        }
        let named = attributes.iter().find_map(|kv| match &kv.value {
            AnyValue::String(name) if kv.key == "service.name" && !name.is_empty() => {
                Some(name.clone())
            }
            _ => None,
        });
        if named.is_some() {
            return named;
        }
        if let Some(header) = filing.service_name_header.filter(|h| !h.is_empty()) {
            return Some(header.to_string());
        }
        for runtime in [ContainerRuntime::Docker, ContainerRuntime::Podman] {
            if runtime.runs(attributes) {
                let name = self
                    .container_service_name(project_id, attributes, runtime)
                    .await;
                if name.is_some() {
                    return name;
                }
            }
        }
        None
    }

    /// A container's service: its name, less a leading `/` and a trailing replica number.
    /// A container's metrics name it and its id, and its name is kept by id for its logs,
    /// which name only the id.
    async fn container_service_name(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        runtime: ContainerRuntime,
    ) -> Option<String> {
        let container_name = string_attribute(attributes, "container.name");
        let container_id = string_attribute(attributes, "container.id");
        let namespace = runtime.cache_namespace();
        // The shared cache's key (`GlobalCache`'s `<namespace>-<key>`), and this process's.
        let keys = |id: &str| {
            (
                format!("{namespace}-{project_id}:{id}"),
                format!("{namespace}:{project_id}:{id}"),
            )
        };

        if let (Some(id), Some(name)) = (container_id, container_name) {
            let (shared_key, memo_key) = keys(id);
            let memoed = self.container_names.get(&memo_key).await.ok().flatten();
            if memoed.as_deref() != Some(name)
                && self
                    .shared
                    .set(&shared_key, name.to_string(), CONTAINER_NAME_CACHE_TTL)
                    .await
                    .is_ok()
            {
                let _ = self
                    .container_names
                    .set(&memo_key, name.to_string(), CONTAINER_NAME_MEMO_TTL)
                    .await;
            }
        }

        if let Some(name) = container_name {
            return non_empty(normalize_container_name(name));
        }
        let (shared_key, memo_key) = keys(container_id?);
        if let Ok(Some(memoed)) = self.container_names.get(&memo_key).await {
            return non_empty(normalize_container_name(&memoed));
        }
        let cached = self
            .shared
            .get(&shared_key)
            .await
            .ok()
            .flatten()
            .filter(|cached| !cached.is_empty())?;
        let _ = self
            .container_names
            .set(&memo_key, cached.clone(), CONTAINER_NAME_MEMO_TTL)
            .await;
        non_empty(normalize_container_name(&cached))
    }

    /// The project's service named `service_name`, as Node's `findOrCreateTelemetryService`
    /// resolves it: from this process's cache, else the shared one, else Postgres, where it
    /// is created when it is not there. A create that fails (another process created it a
    /// moment before) is answered by finding it again.
    pub async fn resolve_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let key = format!("{project_id}:{}", same_text(service_name));
        if let Some(cached) = self.cached_resolution(&key).await {
            return Ok(cached);
        }
        if let Some(found) = self.store.find_service(project_id, service_name).await? {
            self.remember(&key, &found).await;
            return Ok(found);
        }
        let resolution = match self.store.create_service(project_id, service_name).await {
            Ok(created) => created,
            Err(_) => self
                .store
                .find_service(project_id, service_name)
                .await?
                .ok_or_else(|| ServiceResolutionError::NotFound(service_name.to_string()))?,
        };
        self.remember(&key, &resolution).await;
        Ok(resolution)
    }

    async fn cached_resolution(&self, key: &str) -> Option<ServiceResolution> {
        if let Some(memoed) = read_resolution(&self.resolutions, key).await {
            return Some(memoed);
        }
        let cached = read_resolution(self.shared.as_ref(), &shared_resolution_key(key)).await?;
        let _ = self
            .resolutions
            .set(
                key,
                serde_json::to_string(&cached).unwrap_or_default(),
                SERVICE_RESOLUTION_CACHE_TTL,
            )
            .await;
        Some(cached)
    }

    async fn remember(&self, key: &str, resolution: &ServiceResolution) {
        let json = serde_json::to_string(resolution).unwrap_or_default();
        let _ = self
            .resolutions
            .set(key, json.clone(), SERVICE_RESOLUTION_CACHE_TTL)
            .await;
        let _ = self
            .shared
            .set(
                &shared_resolution_key(key),
                json,
                SERVICE_RESOLUTION_CACHE_TTL,
            )
            .await;
    }
}

/// The shared cache's key of a resolution (`GlobalCache`'s `<namespace>-<key>`).
fn shared_resolution_key(key: &str) -> String {
    format!("{SERVICE_RESOLUTION_CACHE_NAMESPACE}-{key}")
}

/// A resolution `cache` holds under `key`; one it cannot read, or that names no service,
/// is none.
async fn read_resolution(cache: &dyn CacheBackend, key: &str) -> Option<ServiceResolution> {
    let json = cache.get(key).await.ok().flatten()?;
    serde_json::from_str::<ServiceResolution>(&json)
        .ok()
        .filter(|resolution| !resolution.service_id.is_empty())
}

/// The kind of RUM client a resource says it is from, as Node's `getRumClientKindOfResource`
/// reads it: the kind a public key's batch is stamped with; else a browser, for a resource
/// with a browser's platform, language or brands; else a mobile app, for one with a device's
/// id or model, or a device's make on a resource with no host's identity.
pub fn rum_client_kind_of_resource(attributes: &[KeyValue]) -> Option<RumClientKind> {
    match string_attribute(attributes, RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE) {
        Some("mobile") => return Some(RumClientKind::Mobile),
        Some("browser") => return Some(RumClientKind::Browser),
        _ => {}
    }
    let names = |key: &str| string_attribute(attributes, key).is_some();
    if names("browser.platform")
        || names("browser.language")
        || names_any_text(attributes, "browser.brands")
    {
        return Some(RumClientKind::Browser);
    }
    if names("device.id") || names("device.model.identifier") {
        return Some(RumClientKind::Mobile);
    }
    let has_host_identity = names("host.name") || names("k8s.node.name") || names("host.id");
    if names("device.manufacturer") && !has_host_identity {
        return Some(RumClientKind::Mobile);
    }
    None
}

/// The first text value of `key` that is not white space alone, trimmed (Node's
/// `getStringAttribute`).
fn string_attribute<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attributes.iter().find_map(|kv| match &kv.value {
        AnyValue::String(text) if kv.key == key && !js_trim(text).is_empty() => Some(js_trim(text)),
        _ => None,
    })
}

/// Whether `key` holds text that is not white space alone, on its own or in a list (Node's
/// `getStringArrayAttribute` finding any).
fn names_any_text(attributes: &[KeyValue], key: &str) -> bool {
    let is_text =
        |value: &AnyValue| matches!(value, AnyValue::String(text) if !js_trim(text).is_empty());
    attributes
        .iter()
        .filter(|kv| kv.key == key)
        .any(|kv| match &kv.value {
            AnyValue::Array(values) => values.iter().any(is_text),
            value => is_text(value),
        })
}

/// Node's `normalizeDockerContainerName`: the name trimmed, less one leading `/`, and less a
/// trailing `-<digits>` or `_<digits>` replica number when something is left before it.
fn normalize_container_name(name: &str) -> String {
    let trimmed = js_trim(name);
    let without_slash = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let digits = without_slash
        .bytes()
        .rev()
        .take_while(u8::is_ascii_digit)
        .count();
    let head = &without_slash[..without_slash.len() - digits];
    // `^(.+)[-_](\d+)$`: `.` matches no line terminator.
    match head.strip_suffix(|c: char| c == '-' || c == '_') {
        Some(stem)
            if digits > 0
                && !stem.is_empty()
                && !stem.contains(&['\n', '\r', '\u{2028}', '\u{2029}'][..]) =>
        {
            stem.to_string()
        }
        _ => without_slash.to_string(),
    }
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The name as Node compares names: lower-cased, then trimmed.
fn same_text(name: &str) -> String {
    js_trim(&name.to_lowercase()).to_string()
}

/// JavaScript's `trim()`: Unicode's white space less U+0085, and U+FEFF.
fn js_trim(text: &str) -> &str {
    text.trim_matches(|c: char| c == '\u{feff}' || (c != '\u{85}' && c.is_whitespace()))
}

/// `Faker.generateName()`: 10 characters picked from `a-z`, `A-Z` and `0-9`.
fn random_name() -> String {
    rand::thread_rng()
        .sample_iter(&rand::distributions::Alphanumeric)
        .take(10)
        .map(char::from)
        .collect()
}
