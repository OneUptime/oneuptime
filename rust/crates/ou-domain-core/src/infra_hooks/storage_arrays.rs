//! Storage array connections (`StorageArrayConnection`, OneUptime issue #11004: the management
//! servers - a Unisphere for PowerMax - a probe reads every array behind) and their "Test
//! connection" (`StorageArrayConnectionTest`), as Node's `StorageArrayConnectionService`,
//! `StorageArrayConnectionRules` and `StorageArrayConnectionTestService` check them.
//!
//! Every write of a setting is checked and normalized before it is saved: the platform one a
//! probe collects, the address read the one way the server, the dashboard and the probe agree
//! on (`StorageArrayConnectionAddress`: https only, the platform's port and paths, never a
//! loopback, link-local or cloud metadata host), the user name, the password and the
//! certificate fingerprint. A saved password is only sent to the address, through the probe and
//! to the certificate it was entered for, so an edit that moves any of them asks for it again.
//! Once a connection's settings are saved, the columns only the server writes follow from them -
//! the password marked saved, the status back to Pending, the next collection now, the settings
//! version moved on so a collection of the old settings cannot report over the new ones - and
//! its probe is told within seconds. A test is checked like the connection it is about to
//! become and may use the saved connection's password under the same rule.
//!
//! That the probe may collect for the project is the check every write of these tables gets
//! (`ou_model_hooks::service_references`).

use super::connection_rules::{
    as_text, collect_again, fingerprint_setting, id_in, interval_setting, is_given, is_true,
    presented_fingerprint, project_of, read_one, refuse, select_of, text, uuid_in, wake,
    wake_probe_of, what_moved, write_server_columns, Moved, SecretBinding, ServerValue,
    COLLECTION_PROBE_KEYS,
};
use super::connection_tests::active_tests;
use super::vmware_connection_tests::is_forbidden_host;
use crate::probe_pending_work::feature;
use async_trait::async_trait;
use chrono::Utc;
use ou_cache::CacheBackend;
use ou_db_pg::relation_id;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

/// What a probe collects a storage platform with (`StorageArrayProbeCollector`), as far as the
/// writes of a connection read it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StorageCollector {
    /// `StorageSystem`, as the column stores it.
    pub storage_system: &'static str,
    pub server_product_name: &'static str,
    pub server_short_name: &'static str,
    /// The port when the address names none.
    pub default_port: u16,
    /// The paths a browser shows for the server, accepted and dropped.
    pub accepted_paths: &'static [&'static str],
    pub default_minutes: i64,
    pub min_minutes: i64,
    pub max_minutes: i64,
    pub address_placeholder: &'static str,
}

/// `StorageArrayProbeCollectors`: every storage platform a probe collects, in the order listed;
/// the first is the one a connection that names none is for.
pub const STORAGE_COLLECTORS: &[StorageCollector] = &[
    StorageCollector {
        storage_system: "dell.powermax",
        server_product_name: "Unisphere for PowerMax",
        server_short_name: "Unisphere",
        default_port: 8443,
        accepted_paths: &["/", "/univmax", "/univmax/restapi", "/univmax/rest"],
        default_minutes: 5,
        min_minutes: 5,
        max_minutes: 10,
        address_placeholder: "https://unisphere.example.com:8443",
    },
    StorageCollector {
        storage_system: "hpe.3par",
        server_product_name: "HPE WSAPI",
        server_short_name: "HPE Array",
        default_port: 443,
        accepted_paths: &["/", "/api", "/api/v1"],
        default_minutes: 5,
        min_minutes: 5,
        max_minutes: 10,
        address_placeholder: "https://alletra.example.com",
    },
    StorageCollector {
        storage_system: "hpe.nimble",
        server_product_name: "HPE Nimble OS REST API",
        server_short_name: "HPE Nimble",
        default_port: 5392,
        accepted_paths: &["/", "/v1"],
        default_minutes: 5,
        min_minutes: 5,
        max_minutes: 10,
        address_placeholder: "https://alletra6000.example.com:5392",
    },
];

/// `MAX_STORAGE_ARRAY_USERNAME_LENGTH`.
pub const MAX_USERNAME_LENGTH: usize = 256;
/// `MAX_STORAGE_ARRAY_PASSWORD_LENGTH`.
pub const MAX_PASSWORD_LENGTH: usize = 256;
/// `MAX_ACTIVE_STORAGE_ARRAY_CONNECTION_TESTS_PER_PROJECT`.
const MAX_ACTIVE_TESTS_PER_PROJECT: u64 = 5;

/// `STORAGE_ARRAY_INVALID_ADDRESS_MESSAGE`.
pub const INVALID_ADDRESS_MESSAGE: &str = "Enter the server's address as you open it in a browser, such as https://unisphere.example.com:8443.";
const USERNAME_REQUIRED_MESSAGE: &str = "Enter the user name.";
const PASSWORD_REQUIRED_MESSAGE: &str = "Enter the password.";
const TOO_MANY_TESTS_MESSAGE: &str = "Several connection tests are still running in this project. Wait for them to finish, then test again.";

const TEST_PROBE_KEYS: &[&str] = &["probeId", "probe"];
const CONNECTION_KEYS: &[&str] = &["storageArrayConnectionId", "storageArrayConnection"];

/// `STORAGE_ARRAY_CONNECTION_SETTING_COLUMNS`: what a person sets that decides how the server
/// is reached.
const SETTING_COLUMNS: &[&str] = &[
    "address",
    "username",
    "password",
    "collectionProbeId",
    "collectionProbe",
    "trustedCertificateFingerprint",
    "collectionIntervalInMinutes",
    "storageSystem",
];

/// The columns only the server writes, which a new connection never starts with.
const SERVER_COLUMNS: &[&str] = &[
    "isPasswordSet",
    "credentialsUpdatedAt",
    "collectionStatus",
    "collectionErrorCode",
    "collectionError",
    "presentedCertificate",
    "collectionSummary",
    "nextCollectionAt",
    "lastCollectionAt",
    "lastSuccessfulCollectionAt",
    "collectionSettingsVersion",
];

/// What a test's probe writes once it runs: nothing a person writes on create decides it.
const TEST_RESULT_COLUMNS: &[&str] = &[
    "status",
    "errorCode",
    "errorMessage",
    "presentedCertificate",
    "summary",
    "claimedAt",
    "completedAt",
];

/// `STORAGE_ARRAY_CONNECTION_SAVED_SELECT`: what an update reads of the saved row.
const SAVED_COLUMNS: &[&str] = &[
    "_id",
    "projectId",
    "storageSystem",
    "address",
    "username",
    "isPasswordSet",
    "collectionProbeId",
    "trustedCertificateFingerprint",
    "presentedCertificate",
];

/// `StorageArrayConnectionRules.getCollector`: the platform a probe collects, named exactly.
pub fn collector(storage_system: Option<&Value>) -> Result<&'static StorageCollector, DbError> {
    let named = storage_system.and_then(Value::as_str);
    STORAGE_COLLECTORS
        .iter()
        .find(|collector| Some(collector.storage_system) == named)
        .ok_or_else(|| {
            let systems: Vec<&str> = STORAGE_COLLECTORS
                .iter()
                .map(|collector| collector.storage_system)
                .collect();
            refuse(format!(
                "Storage platform must be one of {}.",
                systems.join(", ")
            ))
        })
}

/// The collector of what a create names, or the default one when it names none.
fn collector_of_create(data: &Map<String, Value>) -> Result<&'static StorageCollector, DbError> {
    match data.get("storageSystem") {
        None | Some(Value::Null) => Ok(&STORAGE_COLLECTORS[0]),
        named => collector(named),
    }
}

/// A management server's address as it is kept (`StorageArrayAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageAddress {
    /// `https://host:port`: the port always written, since it is rarely 443.
    pub url: String,
    pub host: String,
    pub port: u16,
}

/// Whether `raw` names port 443 itself (`/:443(?:[/]|$)/`): WHATWG URL reads an explicit :443
/// as no port.
fn names_port_443(raw: &str) -> bool {
    raw.match_indices(":443")
        .any(|(at, _)| matches!(raw[at + 4..].chars().next(), None | Some('/')))
}

/// `StorageArrayConnectionAddress.normalize`: the address a person types, accepted as a browser
/// shows it and written back as the one `https://host:port` the probe connects to - or what to
/// write instead.
pub fn normalize_address(
    input: &str,
    collector: &StorageCollector,
) -> Result<StorageAddress, &'static str> {
    let raw = js::trim(input);
    if raw.is_empty() {
        return Err(
            "Enter the server's address, such as unisphere.example.com or https://10.0.0.20:8443.",
        );
    }
    if raw.chars().any(js::is_space) {
        return Err(INVALID_ADDRESS_MESSAGE);
    }
    let scheme = raw.find("://").and_then(|at| {
        let scheme = &raw[..at];
        let mut chars = scheme.chars();
        let valid = chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || "+.-".contains(c));
        valid.then(|| scheme.to_lowercase())
    });
    match scheme.as_deref() {
        Some("http") => {
            return Err("Use https://. The server's API is served over HTTPS, and OneUptime never sends a password unencrypted.")
        }
        Some("https") | None => {}
        Some(_) => return Err(INVALID_ADDRESS_MESSAGE),
    }
    let candidate = if scheme.is_some() {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("https://{raw}")
    };
    let parsed = url::Url::parse(&candidate).map_err(|_| INVALID_ADDRESS_MESSAGE)?;
    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err(
            "Leave the user name and password out of the address. They have fields of their own.",
        );
    }
    if raw.contains('?') || raw.contains('#') {
        return Err(INVALID_ADDRESS_MESSAGE);
    }
    let path = parsed.path().trim_end_matches('/').to_lowercase();
    if !path.is_empty() && path != "/" && !collector.accepted_paths.contains(&path.as_str()) {
        return Err(
            "Enter only the server's address, without a path - such as https://unisphere.example.com:8443.",
        );
    }
    let mut host = parsed.host_str().unwrap_or_default().to_lowercase();
    if host.starts_with('[') && host.ends_with(']') && host.len() >= 2 {
        host = host[1..host.len() - 1].to_string();
    }
    // A trailing dot names the same host; keep one spelling of it.
    if let Some(stripped) = host.strip_suffix('.') {
        host = stripped.to_string();
    }
    if host.is_empty() {
        return Err(INVALID_ADDRESS_MESSAGE);
    }
    if is_forbidden_host(&host) {
        return Err("Loopback, link-local and cloud metadata addresses are never used. Enter the server's own host name or IP address.");
    }
    let port = match parsed.port() {
        Some(port) => port,
        None if names_port_443(raw) => 443,
        None => collector.default_port,
    };
    let host_for_url = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    Ok(StorageAddress {
        url: format!("https://{host_for_url}:{port}"),
        host,
        port,
    })
}

/// `StorageArrayConnectionAddress.getEndpointKey`: the `host:port` a saved password is bound to.
fn endpoint_key(url: Option<&str>, collector: &StorageCollector) -> Option<String> {
    let address = normalize_address(url?, collector).ok()?;
    Some(format!("{}:{}", address.host, address.port))
}

/// `StorageArrayConnectionSettings.getIntervalRefusal`, whose figure and unit stay on one line.
fn interval_message(collector: &StorageCollector) -> String {
    format!(
        "Collect every {} to {}\u{a0}minutes, in whole minutes.",
        collector.min_minutes, collector.max_minutes
    )
}

/// `StorageArrayConnectionRules.normalizeSettings`: what the write sets of the address, user
/// name, password, fingerprint and interval, normalized; settings it leaves out are left alone.
fn normalize_settings(
    data: &mut Map<String, Value>,
    collector: &StorageCollector,
) -> Result<(), DbError> {
    if let Some(address) = data.get("address").filter(|value| !value.is_null()) {
        let address = normalize_address(&as_text(address), collector).map_err(refuse)?;
        data.insert("address".to_string(), Value::String(address.url));
    }
    if let Some(username) = data.get("username").filter(|value| !value.is_null()) {
        let username = js::trim(&as_text(username)).to_string();
        if js::length(&username) > MAX_USERNAME_LENGTH {
            return Err(refuse(format!(
                "The user name may be at most {MAX_USERNAME_LENGTH} characters."
            )));
        }
        let value = if username.is_empty() {
            Value::Null
        } else {
            Value::String(username)
        };
        data.insert("username".to_string(), value);
    }
    if text(data, "password").is_some_and(|password| js::length(password) > MAX_PASSWORD_LENGTH) {
        return Err(refuse(format!(
            "The password may be at most {MAX_PASSWORD_LENGTH} characters."
        )));
    }
    if let Some(raw) = data.get("trustedCertificateFingerprint") {
        let fingerprint = fingerprint_setting(raw)?;
        data.insert("trustedCertificateFingerprint".to_string(), fingerprint);
    }
    if let Some(raw) = data.get("collectionIntervalInMinutes") {
        let bounds = (collector.min_minutes, collector.max_minutes);
        let minutes = interval_setting(raw, bounds, &interval_message(collector))?;
        data.insert("collectionIntervalInMinutes".to_string(), minutes);
    }
    Ok(())
}

/// `requireSettings`: a connection needs an address, a user name, a password and a probe.
fn require_settings(
    data: &Map<String, Value>,
    has_saved_password: bool,
    collector: &StorageCollector,
) -> Result<(), DbError> {
    if js::is_falsy(data.get("address")) {
        return Err(refuse(format!(
            "Enter the address of {}, such as {}.",
            collector.server_product_name, collector.address_placeholder
        )));
    }
    if js::is_falsy(data.get("username")) {
        return Err(refuse(USERNAME_REQUIRED_MESSAGE));
    }
    if !is_given(data.get("password")) && !has_saved_password {
        return Err(refuse(PASSWORD_REQUIRED_MESSAGE));
    }
    if relation_id::read_consistent(data, COLLECTION_PROBE_KEYS, "Collection Probe")?.is_none() {
        return Err(refuse(format!(
            "Pick the probe that reads this server: one in a network that reaches it on TCP {}.",
            collector.default_port
        )));
    }
    Ok(())
}

/// `StorageArrayConnectionRules.getBinding`: where a connection's password was entered for.
fn binding(
    address: Option<&str>,
    probe: Option<&str>,
    fingerprint: Option<&str>,
    collector: &StorageCollector,
) -> SecretBinding {
    SecretBinding::new(endpoint_key(address, collector), probe, fingerprint)
}

/// `StorageArrayConnectionRules.getRebindRefusal`: a saved password is only sent to the
/// address, through the probe and to the certificate it was entered for - or to exactly the
/// certificate the probe found at the saved address, through the saved probe ("Trust this
/// certificate").
fn rebind_refusal(
    saved: &SecretBinding,
    next: &SecretBinding,
    presented: Option<&str>,
) -> Option<&'static str> {
    what_moved(saved, next, presented).map(|moved| match moved {
        Moved::Address => "Enter the password again: a saved password is only sent to the address it was entered for.",
        Moved::Probe => "Enter the password again: a saved password is only sent through the probe it was entered for.",
        Moved::Certificate => "Enter the password again: a saved password is only sent to the certificate that was trusted when it was entered.",
    })
}

/// `StorageArrayConnectionChange`: what a saved write means for the columns only the server
/// writes.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConnectionChange {
    connection: Option<Uuid>,
    /// The settings changed: collect again at once, as Pending.
    is_connection_changed: bool,
    is_credential_changed: bool,
    /// Whether a password is saved now; `None` when the write left it alone.
    is_password_set: Option<bool>,
}

/// `StorageArrayConnectionRules.afterWrite`: once the write is saved, the columns only the
/// server writes, as OneUptime - nobody's to write. The settings version moves on with the
/// settings.
async fn after_write(ctx: HookContext<'_>, change: &ConnectionChange) -> Result<(), DbError> {
    let Some(connection) = change.connection else {
        return Ok(());
    };
    let now = Utc::now();
    let mut values = Vec::new();
    if let Some(is_set) = change.is_password_set {
        values.push(("isPasswordSet", ServerValue::Bool(is_set)));
    }
    if change.is_credential_changed {
        values.push(("credentialsUpdatedAt", ServerValue::At(now)));
    }
    if change.is_connection_changed {
        values.extend(collect_again(now));
    }
    write_server_columns(
        ctx,
        "StorageArrayConnection",
        connection,
        values,
        change
            .is_connection_changed
            .then_some("collectionSettingsVersion"),
    )
    .await
}

/// The hooks of `StorageArrayConnection`.
#[derive(Clone, Default)]
pub struct StorageArrayConnectionHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for StorageArrayConnectionHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageArrayConnectionHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl StorageArrayConnectionHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for StorageArrayConnectionHooks {
    /// `prepareCreate`: an address, a user name, a password and a probe, all required, checked
    /// and normalized; a connection nobody named is named after its host.
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let collector = collector_of_create(data)?;
        data.insert(
            "storageSystem".to_string(),
            Value::String(collector.storage_system.to_string()),
        );
        if !data.contains_key("collectionIntervalInMinutes") {
            data.insert(
                "collectionIntervalInMinutes".to_string(),
                json!(collector.default_minutes),
            );
        }
        normalize_settings(data, collector)?;
        require_settings(data, false, collector)?;
        if project_of(data, &create_by.props).is_none() {
            return Err(refuse("The connection's project is missing."));
        }
        relation_id::read_into_id_column(data, COLLECTION_PROBE_KEYS, "Collection Probe")?;
        let is_named = text(data, "name").is_some_and(|name| !js::trim(name).is_empty());
        if !is_named {
            let host = text(data, "address")
                .and_then(|address| normalize_address(address, collector).ok())
                .map(|address| address.host);
            data.insert(
                "name".to_string(),
                host.map_or(Value::Null, Value::String),
            );
        }
        for column in SERVER_COLUMNS {
            data.remove(*column);
        }
        let change = ConnectionChange {
            connection: None,
            is_connection_changed: true,
            is_credential_changed: true,
            is_password_set: Some(true),
        };
        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(change),
        ))
    }

    /// The new connection's own columns, then its probe polls for it within seconds (#12300).
    /// The answer never holds the password: nothing needs it back.
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(mut change) = on_create.carry_forward.take::<ConnectionChange>() {
            change.connection = uuid_in(&created, "_id");
            after_write(ctx, &change).await?;
        }
        wake(
            self.cache.as_ref(),
            id_in(&created, "collectionProbeId"),
            feature::STORAGE_ARRAY,
        )
        .await;
        created.remove("password");
        Ok(created)
    }

    /// `prepareUpdate`: settings are checked against the row they change - the saved password
    /// is bound to its address, probe and certificate - and normalized in place.
    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let is_connection_write = SETTING_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column));
        if !is_connection_write {
            return Ok(OnUpdate::new(update_by));
        }
        let saved = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(SAVED_COLUMNS))
            .await?;
        let saved = match saved.as_slice() {
            [] => return Ok(OnUpdate::new(update_by)),
            [saved] => saved.clone(),
            _ => return Err(refuse("Change the settings of one connection at a time.")),
        };
        let update = &mut update_by.data;
        if let Some(platform) = update.get("storageSystem") {
            if platform.as_str() != text(&saved, "storageSystem") {
                return Err(refuse(
                    "A connection's platform is set when it is made. Connect a new one for another platform.",
                ));
            }
        }
        update.remove("storageSystem");
        let collector = collector(saved.get("storageSystem"))?;
        normalize_settings(update, collector)?;
        // An empty password in an update is "keep the saved one" - the dashboard's edit form
        // sends its empty field - never "clear it".
        let is_password_given = is_given(update.get("password"));
        if !is_password_given {
            update.remove("password");
        }
        let project =
            id_in(&saved, "projectId").or_else(|| update_by.props.normalized_tenant_id());
        let update = &mut update_by.data;
        let pick = |key: &str| update.get(key).cloned().or_else(|| saved.get(key).cloned());
        let mut next = Map::new();
        for key in ["address", "username", "trustedCertificateFingerprint"] {
            if let Some(value) = pick(key) {
                next.insert(key.to_string(), value);
            }
        }
        if is_password_given {
            if let Some(password) = update.get("password") {
                next.insert("password".to_string(), password.clone());
            }
        }
        let saved_probe = id_in(&saved, "collectionProbeId");
        let next_probe = if relation_id::is_present(update, COLLECTION_PROBE_KEYS) {
            relation_id::read_into_id_column(update, COLLECTION_PROBE_KEYS, "Collection Probe")?
        } else {
            saved_probe.clone()
        };
        if let Some(probe) = &next_probe {
            next.insert("collectionProbeId".to_string(), Value::String(probe.clone()));
        }
        require_settings(&next, is_true(&saved, "isPasswordSet"), collector)?;
        if project.is_none() {
            return Err(refuse("The connection's project is missing."));
        }
        let saved_binding = binding(
            text(&saved, "address"),
            saved_probe.as_deref(),
            text(&saved, "trustedCertificateFingerprint"),
            collector,
        );
        let next_binding = binding(
            text(&next, "address"),
            next_probe.as_deref(),
            text(&next, "trustedCertificateFingerprint"),
            collector,
        );
        if !is_password_given {
            if let Some(refusal) =
                rebind_refusal(&saved_binding, &next_binding, presented_fingerprint(&saved))
            {
                return Err(refuse(refusal));
            }
        }
        let is_username_changed = update
            .get("username")
            .is_some_and(|username| Some(username) != saved.get("username"));
        let is_credential_changed = is_password_given || is_username_changed;
        let change = ConnectionChange {
            connection: uuid_in(&saved, "_id"),
            is_credential_changed,
            is_password_set: is_password_given.then_some(true),
            is_connection_changed: is_credential_changed
                || saved_binding.endpoint_key != next_binding.endpoint_key
                || saved_binding.probe != next_binding.probe
                || saved_binding.fingerprint != next_binding.fingerprint,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(change),
        ))
    }

    /// The server's own columns of the connection the write changed; one whose settings
    /// changed waits on the probe that collects it now, which is told within seconds - one it
    /// was moved to may hold no hint of it at all (#12511).
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(change) = on_update.carry_forward.get::<ConnectionChange>().cloned() else {
            return Ok(());
        };
        let Some(connection) = change.connection.filter(|id| updated_ids.contains(id)) else {
            return Ok(());
        };
        after_write(ctx, &change).await?;
        if change.is_connection_changed {
            wake_probe_of(
                ctx,
                self.cache.as_ref(),
                connection,
                "collectionProbeId",
                feature::STORAGE_ARRAY,
            )
            .await?;
        }
        Ok(())
    }
}

/// `readUsableSavedPassword`: a test of a saved connection may use its saved password, under
/// the rule an update keeps it by. A test that brings its own password still names a
/// connection of this project, of the test's platform.
async fn saved_password(
    ctx: HookContext<'_>,
    connection: &str,
    project: &str,
    needs_password: bool,
    collector: &StorageCollector,
    next: &SecretBinding,
) -> Result<Option<String>, DbError> {
    let saved = read_one(
        ctx,
        "StorageArrayConnection",
        json!({ "_id": connection, "projectId": project }),
        &[
            "_id",
            "storageSystem",
            "address",
            "password",
            "isPasswordSet",
            "collectionProbeId",
            "trustedCertificateFingerprint",
            "presentedCertificate",
        ],
    )
    .await?
    .ok_or_else(|| refuse("Connection not found."))?;
    if text(&saved, "storageSystem") != Some(collector.storage_system) {
        return Err(refuse(
            "The test is for another platform than the connection.",
        ));
    }
    if !needs_password {
        return Ok(None);
    }
    let password = text(&saved, "password")
        .filter(|password| !password.is_empty() && is_true(&saved, "isPasswordSet"))
        .ok_or_else(|| refuse(PASSWORD_REQUIRED_MESSAGE))?;
    let saved_binding = binding(
        text(&saved, "address"),
        id_in(&saved, "collectionProbeId").as_deref(),
        text(&saved, "trustedCertificateFingerprint"),
        collector,
    );
    if let Some(refusal) = rebind_refusal(&saved_binding, next, presented_fingerprint(&saved)) {
        return Err(refuse(refusal));
    }
    Ok(Some(password.to_string()))
}

/// The hooks of `StorageArrayConnectionTest`.
#[derive(Clone, Default)]
pub struct StorageArrayConnectionTestHooks {
    cache: Option<Arc<dyn CacheBackend>>,
}

impl std::fmt::Debug for StorageArrayConnectionTestHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StorageArrayConnectionTestHooks")
            .field("cache", &self.cache.is_some())
            .finish()
    }
}

impl StorageArrayConnectionTestHooks {
    /// The hooks, waking probes through `cache` (the server's Valkey) when there is one.
    pub fn new(cache: Option<Arc<dyn CacheBackend>>) -> Self {
        Self { cache }
    }
}

#[async_trait]
impl ModelHooks for StorageArrayConnectionTestHooks {
    /// The address, account and certificate a person is about to save, checked as the
    /// connection's are, with the probe they picked and the password typed or saved.
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let project = project_of(data, &create_by.props)
            .ok_or_else(|| refuse("The test's project is missing."))?;
        let collector = collector_of_create(data)?;
        data.insert(
            "storageSystem".to_string(),
            Value::String(collector.storage_system.to_string()),
        );
        let typed = text(data, "address").unwrap_or_default().to_string();
        let address = normalize_address(&typed, collector).map_err(refuse)?;
        data.insert("address".to_string(), Value::String(address.url.clone()));
        let username = text(data, "username")
            .map(|username| js::trim(username).to_string())
            .unwrap_or_default();
        if username.is_empty() {
            return Err(refuse(USERNAME_REQUIRED_MESSAGE));
        }
        if js::length(&username) > MAX_USERNAME_LENGTH {
            return Err(refuse(format!(
                "The user name may be at most {MAX_USERNAME_LENGTH} characters."
            )));
        }
        data.insert("username".to_string(), Value::String(username));
        let fingerprint = match data.get("trustedCertificateFingerprint") {
            None => Value::Null,
            Some(raw) => fingerprint_setting(raw)?,
        };
        data.insert(
            "trustedCertificateFingerprint".to_string(),
            fingerprint.clone(),
        );
        let probe = relation_id::read_into_id_column(data, TEST_PROBE_KEYS, "Probe")?
            .ok_or_else(|| {
                refuse(format!(
                    "Pick the probe to test from: one in a network that reaches {} on TCP {}.",
                    collector.server_short_name, collector.default_port
                ))
            })?;
        let is_password_given = is_given(data.get("password"));
        if text(data, "password")
            .is_some_and(|password| js::length(password) > MAX_PASSWORD_LENGTH)
        {
            return Err(refuse(format!(
                "The password may be at most {MAX_PASSWORD_LENGTH} characters."
            )));
        }
        match relation_id::read_into_id_column(data, CONNECTION_KEYS, "Connection")? {
            Some(connection) => {
                let next = binding(
                    Some(address.url.as_str()),
                    Some(probe.as_str()),
                    fingerprint.as_str(),
                    collector,
                );
                let saved = saved_password(
                    ctx,
                    &connection,
                    &project,
                    !is_password_given,
                    collector,
                    &next,
                )
                .await?;
                if let Some(saved) = saved.filter(|_| !is_password_given) {
                    data.insert("password".to_string(), Value::String(saved));
                }
            }
            None if !is_password_given => return Err(refuse(PASSWORD_REQUIRED_MESSAGE)),
            None => {}
        }
        for column in TEST_RESULT_COLUMNS {
            data.remove(*column);
        }
        if active_tests(ctx, &project, MAX_ACTIVE_TESTS_PER_PROJECT).await?
            >= MAX_ACTIVE_TESTS_PER_PROJECT
        {
            return Err(refuse(TOO_MANY_TESTS_MESSAGE));
        }
        Ok(OnCreate::new(create_by))
    }

    /// The probe hears of the test within seconds (#12300); the answer never holds the
    /// password - for a test of a saved connection, the saved one, which whoever may test never
    /// typed and may not read.
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        wake(
            self.cache.as_ref(),
            id_in(&created, "probeId"),
            feature::STORAGE_ARRAY,
        )
        .await;
        created.remove("password");
        Ok(created)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const POWERMAX: &StorageCollector = &STORAGE_COLLECTORS[0];
    const WSAPI: &StorageCollector = &STORAGE_COLLECTORS[1];

    #[test]
    fn an_address_is_read_as_node_reads_it() {
        let url = |input: &str, collector: &StorageCollector| {
            normalize_address(input, collector).map(|address| address.url)
        };
        assert_eq!(
            url("Unisphere.Example.com", POWERMAX),
            Ok("https://unisphere.example.com:8443".to_string())
        );
        assert_eq!(
            url("https://unisphere.example.com:8443/univmax/", POWERMAX),
            Ok("https://unisphere.example.com:8443".to_string())
        );
        assert_eq!(
            url("unisphere.example.com.:443", POWERMAX),
            Ok("https://unisphere.example.com:443".to_string())
        );
        assert_eq!(
            url("https://[2001:DB8::20]:9443", POWERMAX),
            Ok("https://[2001:db8::20]:9443".to_string())
        );
        assert_eq!(
            url("alletra.example.com/api/v1", WSAPI),
            Ok("https://alletra.example.com:443".to_string())
        );
        assert_eq!(
            url("http://unisphere.example.com", POWERMAX),
            Err("Use https://. The server's API is served over HTTPS, and OneUptime never sends a password unencrypted.")
        );
        assert_eq!(
            url("https://admin:pw@unisphere.example.com", POWERMAX),
            Err("Leave the user name and password out of the address. They have fields of their own.")
        );
        assert_eq!(
            url("unisphere.example.com/univmax/other", POWERMAX),
            Err("Enter only the server's address, without a path - such as https://unisphere.example.com:8443.")
        );
        assert_eq!(
            url("169.254.169.254", POWERMAX),
            Err("Loopback, link-local and cloud metadata addresses are never used. Enter the server's own host name or IP address.")
        );
        assert_eq!(url("ftp://unisphere", POWERMAX), Err(INVALID_ADDRESS_MESSAGE));
        assert_eq!(url("unisphere.example.com?x=1", POWERMAX), Err(INVALID_ADDRESS_MESSAGE));
        assert_eq!(url("unisphere example", POWERMAX), Err(INVALID_ADDRESS_MESSAGE));
        assert_eq!(
            url("  ", POWERMAX),
            Err("Enter the server's address, such as unisphere.example.com or https://10.0.0.20:8443.")
        );
    }

    #[test]
    fn a_saved_password_stays_where_it_was_entered_for() {
        let fingerprint = "AB".repeat(32);
        let saved = binding(
            Some("https://unisphere.example.com:8443"),
            Some("PROBE"),
            None,
            POWERMAX,
        );
        let moved = binding(
            Some("https://other.example.com:8443"),
            Some("probe"),
            None,
            POWERMAX,
        );
        assert_eq!(
            rebind_refusal(&saved, &moved, None),
            Some("Enter the password again: a saved password is only sent to the address it was entered for.")
        );
        let same = binding(Some("unisphere.example.com"), Some("probe"), None, POWERMAX);
        assert_eq!(rebind_refusal(&saved, &same, None), None);
        let trusting = binding(
            Some("unisphere.example.com"),
            Some("probe"),
            Some(&fingerprint),
            POWERMAX,
        );
        assert_eq!(
            rebind_refusal(&saved, &trusting, None),
            Some("Enter the password again: a saved password is only sent to the certificate that was trusted when it was entered.")
        );
        assert_eq!(rebind_refusal(&saved, &trusting, Some(&fingerprint.to_lowercase())), None);
    }

    #[test]
    fn an_interval_is_one_the_platform_collects_at() {
        let read = |minutes: Value| {
            let mut data = Map::new();
            data.insert("collectionIntervalInMinutes".to_string(), minutes);
            normalize_settings(&mut data, POWERMAX).map(|()| data)
        };
        for minutes in [json!(5), json!(10), json!("7")] {
            assert!(read(minutes.clone()).is_ok(), "{minutes}");
        }
        for minutes in [json!(7.5), json!(4), json!(11), Value::Null] {
            assert_eq!(
                read(minutes.clone()),
                Err(refuse(
                    "Collect every 5 to 10\u{a0}minutes, in whole minutes."
                )),
                "{minutes}"
            );
        }
    }
}
