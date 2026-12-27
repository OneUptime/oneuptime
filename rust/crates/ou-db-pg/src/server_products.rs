//! The products this server switches off, on the server (#6815): Node's
//! `Server/Utils/ServerProducts/ServerProducts.ts`, and the pure rules it reads
//! (`Types/Product/ProductKey.ts`, `ServerProducts.ts`, `ProductRecordTables.ts`).
//!
//! What is off comes from what an admin saved (`GlobalConfig.serverProducts`), or until
//! then from the starting value (`SERVER_PRODUCTS`), and, while telemetry ingestion is
//! stopped (`DISABLE_TELEMETRY_INGESTION`), the telemetry products too. It is asked for
//! often, so [`ServerProducts`] keeps it for [`OFF_PRODUCTS_CACHE_TTL_MS`]; [`ServerProducts::forget`]
//! drops this process's copy at once, and another process's runs out within the TTL.
//!
//! A read that fails keeps nothing and answers "everything on": switching a product off is
//! about what people see, never a lock, so a database hiccup must not hide a whole server's
//! products, nor refuse every write.
//!
//! Node's `getAnswer`, `applyPreset` and `switchProduct` (Admin Dashboard > Settings >
//! Products) are not here: they are the admin routes'.

mod record_tables;

pub use record_tables::PRODUCT_RECORD_TABLES;

use crate::metadata::find_table;
use crate::props::{DbError, InteractionProps};
use crate::service::PgService;
use ou_config::{ConfigWarning, EnvSource};
use parking_lot::Mutex;
use serde_json::{Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use uuid::Uuid;

/// How long what is off is kept before it is read again (Node's `OFF_PRODUCTS_CACHE_TTL_MS`).
pub const OFF_PRODUCTS_CACHE_TTL_MS: i64 = 10_000;

/// The environment variable that sets the starting value (Node's `SERVER_PRODUCTS_ENV_VAR`).
pub const SERVER_PRODUCTS_ENV_VAR: &str = "SERVER_PRODUCTS";

/// Where a server's admin switches products on, as a person reads it (Node's
/// `SERVER_PRODUCTS_SETTINGS_PATH`).
pub const SERVER_PRODUCTS_SETTINGS_PATH: &str = "Admin Dashboard > Settings > Products";

/// What a schema without the table the settings are saved in says.
const NO_TABLE: &str = "No table is named GlobalConfig.";

macro_rules! product_keys {
    ($($variant:ident => $key:literal, $title:literal;)*) => {
        /// Every product, by the key that never changes (Node's `ProductKey`), in the order
        /// the products menu lists them.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
        pub enum ProductKey {
            $(
                #[doc = $title]
                $variant,
            )*
        }

        impl ProductKey {
            /// Every key, in the order the products menu lists its entries (Node's `PRODUCT_KEYS`).
            pub const ALL: &'static [ProductKey] = &[$(ProductKey::$variant,)*];

            /// The key, as it is stored and sent: `"data-observability"`.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(ProductKey::$variant => $key,)*
                }
            }

            /// The product's title (Node's `getProductTitle`): `"Data Observability"`.
            pub const fn title(self) -> &'static str {
                match self {
                    $(ProductKey::$variant => $title,)*
                }
            }
        }
    };
}

product_keys! {
    Monitors => "monitors", "Monitors";
    Incidents => "incidents", "Incidents";
    Alerts => "alerts", "Alerts";
    OnCall => "on-call", "On-Call";
    StatusPages => "status-pages", "Status Pages";
    ScheduledMaintenance => "scheduled-maintenance", "Scheduled Maintenance";
    Slos => "slos", "SLOs";
    Logs => "logs", "Logs";
    Metrics => "metrics", "Metrics";
    Traces => "traces", "Traces";
    Profiles => "profiles", "Profiles";
    Exceptions => "exceptions", "Exceptions";
    Llm => "llm", "LLM Observability";
    DataObservability => "data-observability", "Data Observability";
    Topology => "topology", "Topology";
    SecurityEvents => "security-events", "Security Events";
    DataSecurity => "data-security", "Data Security";
    AIChat => "ai-chat", "Ask AI";
    AIInsights => "ai-insights", "AI Insights";
    Code => "code", "Code";
    Inventory => "inventory", "Inventory";
    Services => "services", "Services";
    Databases => "databases", "Databases";
    Queues => "queues", "Queues";
    Rum => "rum", "Real User Monitoring";
    Hosts => "hosts", "Hosts";
    Kubernetes => "kubernetes", "Kubernetes";
    Docker => "docker", "Docker";
    DockerSwarm => "docker-swarm", "Docker Swarm";
    Podman => "podman", "Podman";
    Proxmox => "proxmox", "Proxmox";
    OpenStack => "openstack", "OpenStack";
    VMware => "vmware", "VMware";
    XcpNg => "xcp-ng", "XCP-ng";
    Ceph => "ceph", "Ceph";
    StorageArrays => "storage-arrays", "Storage Arrays";
    Network => "network", "Network";
    IoT => "iot", "IoT";
    Cloud => "cloud", "Cloud";
    AppPlatforms => "app-platforms", "App Platforms";
    Serverless => "serverless", "Serverless";
    Dashboards => "dashboards", "Dashboards";
    Workflows => "workflows", "Workflows";
    Runbooks => "runbooks", "Runbooks";
    Forms => "forms", "Forms";
    Users => "users", "Users";
    Teams => "teams", "Teams";
    ProjectSettings => "project-settings", "Project Settings";
}

impl ProductKey {
    /// The product a key names (Node's `isProductKey`), or none.
    pub fn parse(key: &str) -> Option<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|product| product.as_str() == key)
    }

    /// Whether a server can switch the product off (Node's `isSwitchableProduct`): every
    /// product but Users, Teams and Project Settings, which a project needs to run itself.
    pub fn is_switchable(self) -> bool {
        !matches!(self, Self::Users | Self::Teams | Self::ProjectSettings)
    }
}

impl fmt::Display for ProductKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Why a product is off on this server (Node's `ServerProductOffReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServerProductOffReason {
    /// An admin switched it off, or `SERVER_PRODUCTS` left it out.
    SwitchedOff,
    /// `DISABLE_TELEMETRY_INGESTION` is set: nothing new can reach it.
    TelemetryIngestionStopped,
}

impl ServerProductOffReason {
    /// The reason, as Node names it: `"switched-off"`, `"telemetry-ingestion-stopped"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SwitchedOff => "switched-off",
            Self::TelemetryIngestionStopped => "telemetry-ingestion-stopped",
        }
    }
}

/// A product that is off, and why: what a refused write, or work the server holds back,
/// is refused for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OffProduct {
    /// The product.
    pub product: ProductKey,
    /// Why it is off.
    pub reason: ServerProductOffReason,
}

/// What is off on a server, and why (Node's `ServerProductsOff`): a product absent is on.
pub type ServerProductsOff = BTreeMap<ProductKey, ServerProductOffReason>;

/// One click on the Admin Dashboard: the products it keeps on (Node's `ServerProductsPreset`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerProductsPreset {
    /// Monitors, incidents, on-call, status pages and scheduled maintenance.
    MonitoringAndStatusPages,
    /// What a team on call uses to answer and learn, besides.
    IncidentResponse,
    /// Every product.
    Everything,
}

impl ServerProductsPreset {
    /// The presets, smallest first, as the page offers them (Node's `SERVER_PRODUCTS_PRESETS`).
    pub const ALL: [Self; 3] = [
        Self::MonitoringAndStatusPages,
        Self::IncidentResponse,
        Self::Everything,
    ];

    /// The preset's name: `"monitoring-and-status-pages"`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MonitoringAndStatusPages => "monitoring-and-status-pages",
            Self::IncidentResponse => "incident-response",
            Self::Everything => "everything",
        }
    }

    /// The preset a name names (Node's `isServerProductsPreset`), or none.
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|preset| preset.as_str() == name)
    }

    /// The products the preset switches off, in the menu's order (Node's `getOffByPreset`).
    pub fn off(self) -> Vec<ProductKey> {
        match self {
            Self::MonitoringAndStatusPages => off_from_on(&[
                ProductKey::Monitors,
                ProductKey::Incidents,
                ProductKey::OnCall,
                ProductKey::StatusPages,
                ProductKey::ScheduledMaintenance,
            ]),
            Self::IncidentResponse => off_from_on(&[
                ProductKey::Monitors,
                ProductKey::Incidents,
                ProductKey::Alerts,
                ProductKey::OnCall,
                ProductKey::StatusPages,
                ProductKey::ScheduledMaintenance,
                ProductKey::Slos,
                ProductKey::Workflows,
                ProductKey::Runbooks,
            ]),
            Self::Everything => Vec::new(),
        }
    }
}

/// The products that show only what telemetry ingestion brings, off while
/// `DISABLE_TELEMETRY_INGESTION` is set (Node's `TELEMETRY_INGESTION_PRODUCTS`).
pub const TELEMETRY_INGESTION_PRODUCTS: [ProductKey; 5] = [
    ProductKey::Logs,
    ProductKey::Metrics,
    ProductKey::Traces,
    ProductKey::Profiles,
    ProductKey::Exceptions,
];

/// The products a server can switch off, in the menu's order (Node's `SWITCHABLE_PRODUCTS`).
pub fn switchable_products() -> impl Iterator<Item = ProductKey> {
    ProductKey::ALL
        .iter()
        .copied()
        .filter(|product| product.is_switchable())
}

/// The products a server keeps on, as the ones it switches off (Node's `getOffFromOn`).
pub fn off_from_on(on: &[ProductKey]) -> Vec<ProductKey> {
    switchable_products()
        .filter(|product| !on.contains(product))
        .collect()
}

/// The preset these products are, exactly, or none for a choice of one's own (Node's
/// `getPresetOf`).
pub fn preset_of(off: &[ProductKey]) -> Option<ServerProductsPreset> {
    let mut switched_off: Vec<ProductKey> = off
        .iter()
        .copied()
        .filter(|product| product.is_switchable())
        .collect();
    switched_off.sort_unstable();
    switched_off.dedup();
    ServerProductsPreset::ALL.into_iter().find(|preset| {
        let by_preset = preset.off();
        by_preset.len() == switched_off.len()
            && by_preset
                .iter()
                .all(|product| switched_off.contains(product))
    })
}

/// What an admin saved, as `GlobalConfig.serverProducts` holds it (Node's
/// `ServerProductsSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProductsSettings {
    /// The products switched off, in the menu's order.
    pub off: Vec<ProductKey>,
    /// When it was saved, if known.
    pub changed_at: Option<String>,
    /// By whom (a master admin's user id), if known.
    pub changed_by_user_id: Option<String>,
}

/// What an admin saved, or none when nobody has (Node's `parseServerProductsSettings`):
/// unknown products, and the ones a server can never switch off, are left out.
pub fn parse_server_products_settings(value: Option<&Value>) -> Option<ServerProductsSettings> {
    let json = value?.as_object()?;
    let listed = json.get("off")?.as_array()?;
    let text = |key: &str| json.get(key).and_then(Value::as_str).map(str::to_string);
    Some(ServerProductsSettings {
        off: switchable_products()
            .filter(|product| {
                listed
                    .iter()
                    .any(|item| item.as_str() == Some(product.as_str()))
            })
            .collect(),
        changed_at: text("changedAt"),
        changed_by_user_id: text("changedByUserId"),
    })
}

/// The starting value `SERVER_PRODUCTS` gives (Node's `ServerProductsStartingValue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerProductsStartingValue {
    /// The products it switches off, in the menu's order.
    pub off: Vec<ProductKey>,
    /// The preset it names, when it names one (or is empty: Everything).
    pub preset: Option<ServerProductsPreset>,
    /// Names it held that are neither a preset nor a product, to warn about.
    pub unknown_names: Vec<String>,
}

/// Whether `ch` is white space to JavaScript: what `\s` matches and `trim` takes away.
fn is_js_space(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

/// The starting value `SERVER_PRODUCTS` gives (Node's `parseServerProductsStartingValue`):
/// empty or `"everything"` keeps every product on; a preset's name, that preset; otherwise
/// the products to keep on, by their keys, separated by commas or spaces. Users, Teams and
/// Project Settings are always on. A value that names no product at all keeps everything
/// on - a typo must not switch a whole server off - and every name it did not know is
/// reported.
pub fn parse_server_products_starting_value(value: &str) -> ServerProductsStartingValue {
    let names: Vec<String> = value
        .split(|ch: char| ch == ',' || is_js_space(ch))
        .map(|name| name.trim_matches(is_js_space).to_lowercase())
        .filter(|name| !name.is_empty())
        .collect();
    let everything = |unknown_names: Vec<String>| ServerProductsStartingValue {
        off: Vec::new(),
        preset: Some(ServerProductsPreset::Everything),
        unknown_names,
    };
    if names.is_empty() {
        return everything(Vec::new());
    }
    if let [name] = names.as_slice() {
        if let Some(preset) = ServerProductsPreset::parse(name) {
            return ServerProductsStartingValue {
                off: preset.off(),
                preset: Some(preset),
                unknown_names: Vec::new(),
            };
        }
    }
    let mut on: Vec<ProductKey> = Vec::new();
    let mut unknown_names: Vec<String> = Vec::new();
    for name in names {
        match ProductKey::parse(&name) {
            Some(product) if !on.contains(&product) => on.push(product),
            Some(_) => {}
            None if !unknown_names.contains(&name) => unknown_names.push(name),
            None => {}
        }
    }
    on.retain(|product| product.is_switchable());
    if on.is_empty() {
        return everything(unknown_names);
    }
    let off = off_from_on(&on);
    ServerProductsStartingValue {
        preset: preset_of(&off),
        off,
        unknown_names,
    }
}

/// What is off on the server, and why (Node's `getServerProductsOff`): what an admin saved
/// or, until then, the starting value - and, while ingestion is stopped, the telemetry
/// products, for that reason, which wins.
pub fn server_products_off(
    settings: Option<&ServerProductsSettings>,
    starting_value: &[ProductKey],
    is_telemetry_ingestion_stopped: bool,
) -> ServerProductsOff {
    let switched_off = settings.map_or(starting_value, |settings| settings.off.as_slice());
    let mut off = ServerProductsOff::new();
    for product in switchable_products() {
        if is_telemetry_ingestion_stopped && TELEMETRY_INGESTION_PRODUCTS.contains(&product) {
            off.insert(product, ServerProductOffReason::TelemetryIngestionStopped);
        } else if switched_off.contains(&product) {
            off.insert(product, ServerProductOffReason::SwitchedOff);
        }
    }
    off
}

/// Why a product is off, and what to do next (Node's `getProductOffMessage`): what a
/// refused change answers. Nothing in it is anybody's data.
pub fn product_off_message(off: OffProduct) -> String {
    let title = off.product.title();
    match off.reason {
        ServerProductOffReason::TelemetryIngestionStopped => format!(
            "{title} is off because telemetry ingestion is stopped on this server. A server admin can start it again by setting DISABLE_TELEMETRY_INGESTION to false and restarting OneUptime. Nothing was deleted."
        ),
        ServerProductOffReason::SwitchedOff => format!(
            "{title} is switched off on this server. A server admin can switch it on in {SERVER_PRODUCTS_SETTINGS_PATH}. Nothing was deleted."
        ),
    }
}

/// Whether `message` is a [`product_off_message`]: it says all there is to say, so whoever passes
/// it on adds nothing to it.
pub fn is_product_off_message(message: &str) -> bool {
    ProductKey::ALL.iter().any(|&product| {
        let says = |reason| message == product_off_message(OffProduct { product, reason });
        says(ServerProductOffReason::SwitchedOff)
            || says(ServerProductOffReason::TelemetryIngestionStopped)
    })
}

/// The products whose records a table holds - one, or the few that share it - or none for
/// a table of no product, or one Node's list does not know (Node's
/// `getProductsOfRecordTable`).
pub fn products_of_record_table(table_name: &str) -> &'static [ProductKey] {
    static PRODUCTS_OF_TABLE: OnceLock<HashMap<&'static str, Vec<ProductKey>>> = OnceLock::new();
    let products_of_table = PRODUCTS_OF_TABLE.get_or_init(|| {
        let mut map: HashMap<&'static str, Vec<ProductKey>> = HashMap::new();
        for (product, tables) in PRODUCT_RECORD_TABLES {
            for table in *tables {
                // Each product once, in Node's order: a product names a table once.
                let products = map.entry(*table).or_default();
                products.push(*product);
                products.dedup();
            }
        }
        map
    });
    products_of_table.get(table_name).map_or(&[], Vec::as_slice)
}

/// The product a write to this table is refused for, given what is off (Node's
/// `getOffProductOfRecordTable`): the first product it serves, once every product it serves
/// is off. None while one of them is on, and for a table of no product.
pub fn off_product_of_record_table(
    table_name: &str,
    is_off: impl Fn(ProductKey) -> bool,
) -> Option<ProductKey> {
    let products = products_of_record_table(table_name);
    let first = *products.first()?;
    products
        .iter()
        .all(|product| is_off(*product))
        .then_some(first)
}

/// What this server was started with, for [`off_reason_in`].
static STARTED_WITH: OnceLock<ServerProductsSource> = OnceLock::new();

/// What switches products off on a server beside what an admin saved - `SERVER_PRODUCTS`'s
/// starting value and `DISABLE_TELEMETRY_INGESTION` - for code that asks what is off through a
/// `PgService` it is handed, such as a model hook, rather than through a [`ServerProducts`] of its
/// own. It keeps no copy: what an admin saved is read each time it is asked.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerProductsSource {
    /// `SERVER_PRODUCTS`, as written.
    starting_value: String,
    /// `DISABLE_TELEMETRY_INGESTION`.
    is_telemetry_ingestion_stopped: bool,
}

impl ServerProductsSource {
    /// A server started with `starting_value` as `SERVER_PRODUCTS`, its telemetry ingestion
    /// stopped or not. The default: everything on until an admin saves otherwise.
    pub fn new(starting_value: &str, is_telemetry_ingestion_stopped: bool) -> Self {
        Self {
            starting_value: starting_value.to_string(),
            is_telemetry_ingestion_stopped,
        }
    }

    /// `SERVER_PRODUCTS` and `DISABLE_TELEMETRY_INGESTION`, read from `env` as Node's
    /// `EnvironmentConfig` reads them; a value the switch refuses is said in `warnings`.
    pub fn from_env(env: &EnvSource, warnings: &mut Vec<ConfigWarning>) -> Self {
        let is_telemetry_ingestion_stopped =
            env.parse_switch("DISABLE_TELEMETRY_INGESTION", false, false, warnings);
        Self::new(
            env.get(SERVER_PRODUCTS_ENV_VAR).unwrap_or_default(),
            is_telemetry_ingestion_stopped,
        )
    }

    /// Installs it as what this server was started with (once, at boot), for [`off_reason_in`]:
    /// `false` when one already was.
    pub fn install(self) -> bool {
        STARTED_WITH.set(self).is_ok()
    }

    /// What is off on the server now, read through `service` (Node's `getOff`, with no copy
    /// kept). Everything is on when it cannot be read.
    pub async fn off_through(&self, service: &PgService) -> ServerProductsOff {
        self.off_by(saved_settings_through(service).await)
    }

    /// What is off by what an admin `saved`, as it was read. Everything is on when it was not.
    fn off_by<E: fmt::Display>(
        &self,
        saved: Result<Option<ServerProductsSettings>, E>,
    ) -> ServerProductsOff {
        match saved {
            Ok(settings) => server_products_off(
                settings.as_ref(),
                &parse_server_products_starting_value(&self.starting_value).off,
                self.is_telemetry_ingestion_stopped,
            ),
            Err(error) => {
                tracing::error!("Could not read the products switched off on this server; every product is treated as on:");
                tracing::error!("{error}");
                ServerProductsOff::new()
            }
        }
    }

    /// Of `products` some work of the server's acts on, the first that is off, with its reason
    /// (Node's `getFirstOffOfServerWork`); nothing is read for an empty list.
    pub async fn first_off_through(
        &self,
        service: &PgService,
        products: &[ProductKey],
    ) -> Option<OffProduct> {
        if products.is_empty() {
            return None;
        }
        let off = self.off_through(service).await;
        products.iter().find_map(|product| {
            off.get(product).map(|reason| OffProduct {
                product: *product,
                reason: *reason,
            })
        })
    }
}

/// Why `product` is off on the server whose database `pool` reads, for what the server does by
/// itself ([`ServerProducts::off_reason_of_server_work`]). For code that is handed the pool and
/// nothing else: it keeps no copy.
pub async fn off_reason_in(pool: &PgPool, product: ProductKey) -> Option<ServerProductOffReason> {
    let saved = sqlx::query_scalar::<_, Option<Value>>(
        r#"SELECT "serverProducts" FROM "GlobalConfig" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(Uuid::nil())
    .fetch_optional(pool)
    .await
    .map(|saved| parse_server_products_settings(saved.flatten().as_ref()));
    let started_with = STARTED_WITH.get().cloned().unwrap_or_default();
    started_with.off_by(saved).get(&product).copied()
}

/// What an admin saved, read through `service`, or none when nobody has (Node's
/// `getSavedSettings`).
async fn saved_settings_through(
    service: &PgService,
) -> Result<Option<ServerProductsSettings>, DbError> {
    let table = find_table("GlobalConfig").ok_or(DbError::Database(NO_TABLE.to_string()))?;
    let mut select = Map::new();
    select.insert("serverProducts".to_string(), Value::Bool(true));
    let config = service
        .find_one_by_id(table, Uuid::nil(), Some(&select), &InteractionProps::root())
        .await?;
    Ok(parse_server_products_settings(
        config
            .as_ref()
            .and_then(|config| config.get("serverProducts")),
    ))
}

/// What is off, as one read found it, and until when it is kept.
struct CachedOff {
    off: ServerProductsOff,
    expires_at_ms: i64,
}

/// The clock the cache is kept by, in milliseconds since the epoch.
type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;

struct Inner {
    service: Arc<PgService>,
    starting_value_text: String,
    is_telemetry_ingestion_stopped: bool,
    now_ms: NowMs,
    cached: Mutex<Option<CachedOff>>,
    /// Bumped by [`ServerProducts::forget`], so a read that was on the wire when the
    /// products changed answers its own caller but never puts the old list back.
    generation: AtomicU64,
    did_warn_about_starting_value: AtomicBool,
}

/// The products this server switches off (Node's `ServerProducts` singleton): one per
/// process, shared by cloning.
#[derive(Clone)]
pub struct ServerProducts {
    inner: Arc<Inner>,
}

impl fmt::Debug for ServerProducts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerProducts")
            .field("starting_value", &self.inner.starting_value_text)
            .field(
                "is_telemetry_ingestion_stopped",
                &self.inner.is_telemetry_ingestion_stopped,
            )
            .finish_non_exhaustive()
    }
}

impl ServerProducts {
    /// The products of a server whose records `service` reads, with `SERVER_PRODUCTS` as
    /// `starting_value` and `DISABLE_TELEMETRY_INGESTION` as `is_telemetry_ingestion_stopped`.
    pub fn new(
        service: Arc<PgService>,
        starting_value: &str,
        is_telemetry_ingestion_stopped: bool,
    ) -> Self {
        Self::with_clock(
            service,
            starting_value,
            is_telemetry_ingestion_stopped,
            Arc::new(|| chrono::Utc::now().timestamp_millis()),
        )
    }

    /// [`ServerProducts::new`], with `SERVER_PRODUCTS` and `DISABLE_TELEMETRY_INGESTION`
    /// read from `env` as Node's `EnvironmentConfig` reads them; a value the switch refuses
    /// is said in `warnings`.
    pub fn from_env(
        service: Arc<PgService>,
        env: &EnvSource,
        warnings: &mut Vec<ConfigWarning>,
    ) -> Self {
        let is_telemetry_ingestion_stopped =
            env.parse_switch("DISABLE_TELEMETRY_INGESTION", false, false, warnings);
        Self::new(
            service,
            env.get(SERVER_PRODUCTS_ENV_VAR).unwrap_or_default(),
            is_telemetry_ingestion_stopped,
        )
    }

    /// [`ServerProducts::new`], keeping what is off by `now_ms`.
    pub fn with_clock(
        service: Arc<PgService>,
        starting_value: &str,
        is_telemetry_ingestion_stopped: bool,
        now_ms: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                service,
                starting_value_text: starting_value.to_string(),
                is_telemetry_ingestion_stopped,
                now_ms,
                cached: Mutex::new(None),
                generation: AtomicU64::new(0),
                did_warn_about_starting_value: AtomicBool::new(false),
            }),
        }
    }

    /// The starting value `SERVER_PRODUCTS` gives (Node's `getStartingValue`). A name it
    /// does not know is said once in the log, so a typo does not go unnoticed.
    pub fn starting_value(&self) -> ServerProductsStartingValue {
        let starting_value = parse_server_products_starting_value(&self.inner.starting_value_text);
        if !starting_value.unknown_names.is_empty()
            && !self
                .inner
                .did_warn_about_starting_value
                .swap(true, Ordering::SeqCst)
        {
            let names = starting_value.unknown_names.join(", ");
            tracing::warn!("SERVER_PRODUCTS names something that is neither a preset nor a product, and it was left out: {names}. Use everything, monitoring-and-status-pages, incident-response, or product keys such as monitors,incidents,status-pages.");
        }
        starting_value
    }

    /// What an admin saved, or none when nobody has (Node's `getSavedSettings`).
    pub async fn saved_settings(&self) -> Result<Option<ServerProductsSettings>, DbError> {
        saved_settings_through(&self.inner.service).await
    }

    /// What is off on this server, and why (Node's `getOff`), kept for
    /// [`OFF_PRODUCTS_CACHE_TTL_MS`]. Everything is on when it cannot be read.
    pub async fn off(&self) -> ServerProductsOff {
        let now = (self.inner.now_ms)();
        if let Some(cached) = self.inner.cached.lock().as_ref() {
            if cached.expires_at_ms > now {
                return cached.off.clone();
            }
        }
        let generation = self.inner.generation.load(Ordering::SeqCst);
        let off = match self.saved_settings().await {
            Ok(settings) => server_products_off(
                settings.as_ref(),
                &self.starting_value().off,
                self.inner.is_telemetry_ingestion_stopped,
            ),
            Err(error) => {
                tracing::error!("Could not read the products switched off on this server; every product is treated as on:");
                tracing::error!("{error}");
                return ServerProductsOff::new();
            }
        };
        if generation == self.inner.generation.load(Ordering::SeqCst) {
            *self.inner.cached.lock() = Some(CachedOff {
                off: off.clone(),
                expires_at_ms: now + OFF_PRODUCTS_CACHE_TTL_MS,
            });
        }
        off
    }

    /// Why a product is off on this server, or none when it is on (Node's `getOffReason`).
    pub async fn off_reason(&self, product: ProductKey) -> Option<ServerProductOffReason> {
        self.off().await.get(&product).copied()
    }

    /// Refuses what cannot be done because a product is off (Node's `assertProductIsOn`):
    /// a 403 in [`product_off_message`]'s words (`ProductSwitchedOffException`).
    pub async fn assert_product_is_on(&self, product: ProductKey) -> Result<(), DbError> {
        match self.off_reason(product).await {
            Some(reason) => Err(refusal(OffProduct { product, reason })),
            None => Ok(()),
        }
    }

    /// The product a write to this table is refused for, with its reason (Node's
    /// `getOffProductOfTable`): every product the table serves is off. None while one of
    /// them is on, and for a table of no product, which is answered without reading what
    /// is off.
    pub async fn off_product_of_table(&self, table_name: &str) -> Option<OffProduct> {
        if products_of_record_table(table_name).is_empty() {
            return None;
        }
        let off = self.off().await;
        let product =
            off_product_of_record_table(table_name, |candidate| off.contains_key(&candidate))?;
        let reason = *off.get(&product)?;
        Some(OffProduct { product, reason })
    }

    /// Refuses a create, change or delete of a record of a product that is off (Node's
    /// `assertRecordTableIsOn`, #7479): any table of it, not only its main record.
    pub async fn assert_record_table_is_on(&self, table_name: &str) -> Result<(), DbError> {
        match self.off_product_of_table(table_name).await {
            Some(off) => Err(refusal(off)),
            None => Ok(()),
        }
    }

    /// Of the products given, the first one that is off, with its reason (Node's
    /// `getFirstOff`); none of them read for an empty list.
    pub async fn first_off(&self, products: &[ProductKey]) -> Option<OffProduct> {
        if products.is_empty() {
            return None;
        }
        let off = self.off().await;
        products.iter().find_map(|product| {
            off.get(product).map(|reason| OffProduct {
                product: *product,
                reason: *reason,
            })
        })
    }

    /// Why a product is off, for what the server does by itself (Node's
    /// `getOffReasonOfServerWork`, #9489): OneUptime AI's runs, auto-remediation, a
    /// runbook's start. Node answers none without a database to read the products from; a
    /// `ServerProducts` always has its own.
    pub async fn off_reason_of_server_work(
        &self,
        product: ProductKey,
    ) -> Option<ServerProductOffReason> {
        self.off_reason(product).await
    }

    /// The product a table's records are held back from work of the server's for (Node's
    /// `getOffProductOfServerWorkTable`, #9681): every product the table serves is off, as
    /// a person's write to it is refused. A data store's new owners are told while either
    /// of its products is on.
    pub async fn off_product_of_server_work_table(&self, table_name: &str) -> Option<OffProduct> {
        self.off_product_of_table(table_name).await
    }

    /// Of the products some work of the server's acts on, the first that is off (Node's
    /// `getFirstOffOfServerWork`).
    pub async fn first_off_of_server_work(&self, products: &[ProductKey]) -> Option<OffProduct> {
        self.first_off(products).await
    }

    /// The products off, in the menu's order (Node's `getOffProducts`, for logs and the doctor).
    #[cfg(any(test, feature = "testkit"))]
    pub async fn off_products(&self) -> Vec<ProductKey> {
        self.off().await.into_keys().collect()
    }

    /// Drops this process's copy, so the next question reads the list again (Node's `forget`).
    pub fn forget(&self) {
        self.inner.generation.fetch_add(1, Ordering::SeqCst);
        *self.inner.cached.lock() = None;
    }
}

/// The refusal of what cannot be done while `off`'s product is off: Node's
/// `ProductSwitchedOffException`, a 403.
fn refusal(off: OffProduct) -> DbError {
    DbError::Forbidden(product_off_message(off))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use std::collections::HashMap;

    #[tokio::test]
    async fn server_products_source_reads_env_and_service_settings() {
        let mut env_map = HashMap::new();
        env_map.insert(SERVER_PRODUCTS_ENV_VAR.to_string(), "monitors".to_string());
        env_map.insert(
            "DISABLE_TELEMETRY_INGESTION".to_string(),
            "true".to_string(),
        );
        let env = EnvSource::from_pairs(env_map);
        let mut warnings = Vec::new();
        let src = ServerProductsSource::from_env(&env, &mut warnings);
        assert!(warnings.is_empty());

        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let off = src.off_through(&service).await;
        assert!(off.contains_key(&ProductKey::StatusPages));
        assert!(off.contains_key(&ProductKey::Logs));

        assert!(src.first_off_through(&service, &[]).await.is_none());
        let first = src
            .first_off_through(&service, &[ProductKey::Monitors, ProductKey::StatusPages])
            .await;
        assert_eq!(first.map(|o| o.product), Some(ProductKey::StatusPages));
    }
}
