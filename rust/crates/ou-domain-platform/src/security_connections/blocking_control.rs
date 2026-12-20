//! Turning blocking at Cloudflare on and off (`CloudflareBlockingControl.ts`, #10343):
//!
//! - `check`: probes how blocking would be set up and whether the stored (or pasted) API token
//!   holds every write permission needed, without changing anything.
//! - `turn_on`: runs `check`; when ready, saves any pasted token through the caller's props,
//!   writes `blockingSettings` as OneUptime, and queues `SecurityBlocklist:ReconcileProject`.
//! - `turn_off`: turns blocking off, optionally requesting removal from Cloudflare, and queues a
//!   reconcile.
//! - `put_back`: re-requests setup for the named zones (or every chosen zone) when blocking is on,
//!   and queues a reconcile.

use super::connection::Connection;
use super::SecurityConnections;
use crate::dashboards_integrations::map_db_error;
use crate::security_data_hooks::common::table;
use crate::security_data_hooks::security_blocklist_jobs::queue_reconcile;
use crate::PlatformError;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::InteractionProps;
use ou_security_connectors::cloudflare::{check_blocking_write_access, BlockingCheckResult};
use ou_security_connectors::settings::merge_secrets;
use ou_security_connectors::{ConnectorSettings, Provider};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use std::sync::Arc;
use std::time::Duration;

/// Timeout per Cloudflare request during a blocking check (`CLOUDFLARE_BLOCKING_CHECK_TIMEOUT_IN_MS`).
pub const CLOUDFLARE_BLOCKING_CHECK_TIMEOUT: Duration = Duration::from_secs(20);
/// Maximum zones blocking can be enabled on for one connection (`MAX_BLOCK_ZONES`).
const MAX_BLOCK_ZONES: usize = 50;

/// Stored `blockingSettings` of a Cloudflare connection (`CloudflareBlockingSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudflareBlockingSettings {
    /// Whether blocking is enabled.
    pub is_enabled: bool,
    /// Zones blocking is on in (empty means every zone the connection reads).
    pub zone_ids: Vec<String>,
    /// When blocking was turned on.
    pub turned_on_at: Option<String>,
    /// When setup (or Put It Back) was last requested.
    pub setup_requested_at: Option<String>,
    /// Optional zone subset for Put It Back.
    pub setup_zone_ids: Option<Vec<String>>,
    /// When removal from Cloudflare was last requested.
    pub removal_requested_at: Option<String>,
}

impl CloudflareBlockingSettings {
    /// Reads `blockingSettings` from a connection's stored JSON (`readCloudflareBlockingSettings`).
    pub fn read(value: Option<&Value>) -> Self {
        let Some(obj) = value.and_then(Value::as_object) else {
            return Self::default();
        };
        let text = |key: &str| {
            obj.get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        };
        let text_list = |key: &str| -> Vec<String> {
            let Some(items) = obj.get(key).and_then(Value::as_array) else {
                return Vec::new();
            };
            let mut list = Vec::new();
            for item in items {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    let lower = s.to_lowercase();
                    if !list.contains(&lower) {
                        list.push(lower);
                    }
                }
            }
            list
        };
        Self {
            is_enabled: obj.get("isEnabled") == Some(&Value::Bool(true)),
            zone_ids: text_list("zoneIds"),
            turned_on_at: text("turnedOnAt"),
            setup_requested_at: text("setupRequestedAt"),
            setup_zone_ids: obj
                .get("setupZoneIds")
                .is_some_and(Value::is_array)
                .then(|| text_list("setupZoneIds")),
            removal_requested_at: text("removalRequestedAt"),
        }
    }

    /// Serializes `blockingSettings` to the JSON object stored in PostgreSQL.
    pub fn to_json(&self) -> Value {
        let mut obj = Map::new();
        obj.insert("isEnabled".to_owned(), json!(self.is_enabled));
        obj.insert("zoneIds".to_owned(), json!(self.zone_ids));
        if let Some(at) = &self.turned_on_at {
            obj.insert("turnedOnAt".to_owned(), json!(at));
        }
        if let Some(at) = &self.setup_requested_at {
            obj.insert("setupRequestedAt".to_owned(), json!(at));
        }
        if let Some(zones) = &self.setup_zone_ids {
            obj.insert("setupZoneIds".to_owned(), json!(zones));
        }
        if let Some(at) = &self.removal_requested_at {
            obj.insert("removalRequestedAt".to_owned(), json!(at));
        }
        Value::Object(obj)
    }
}

fn bad_data(message: impl Into<String>) -> PlatformError {
    PlatformError::Thrown {
        code: ExceptionCode::BadDataException,
        message: message.into(),
    }
}

fn iso(now: DateTime<Utc>) -> String {
    now.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn is_zone_id(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Parses and validates `zoneIds` from the request body (`readZoneIds`).
pub fn read_zone_ids(value: Option<&Value>) -> Result<Vec<String>, PlatformError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(Vec::new());
    };
    let Some(items) = value.as_array() else {
        return Err(bad_data("Zones must be a list of Cloudflare zone IDs."));
    };
    let mut zone_ids = Vec::new();
    for item in items {
        let raw = match item {
            Value::Null => String::new(),
            Value::String(s) => s.clone(),
            other => other.to_string(),
        };
        let zone_id = raw.trim().to_lowercase();
        if !is_zone_id(&zone_id) {
            return Err(bad_data(
                "Each zone must be a Cloudflare zone ID: 32 letters and digits.",
            ));
        }
        if !zone_ids.contains(&zone_id) {
            zone_ids.push(zone_id);
        }
    }
    if zone_ids.len() > MAX_BLOCK_ZONES {
        return Err(bad_data(format!(
            "Blocking can be on in at most {MAX_BLOCK_ZONES} zones of one connection."
        )));
    }
    Ok(zone_ids)
}

fn read_new_token(body: &Map<String, Value>) -> String {
    body.get("secrets")
        .and_then(Value::as_object)
        .and_then(|secrets| secrets.get("apiToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

fn ensure_cloudflare(connection: &Connection) -> Result<(), PlatformError> {
    if connection.provider != Some(Provider::Cloudflare) {
        return Err(bad_data(
            "Blocking addresses is available on Cloudflare connections only.",
        ));
    }
    Ok(())
}

fn settings_with(
    connection: &Connection,
    body: &Map<String, Value>,
) -> Result<ConnectorSettings, PlatformError> {
    let stored = connection.settings().map_err(bad_data)?;
    let api_token = read_new_token(body);
    if api_token.is_empty() {
        return Ok(stored);
    }
    let mut provided = Map::new();
    provided.insert("apiToken".to_owned(), Value::String(api_token));
    let merged = merge_secrets(
        Provider::Cloudflare.definition(),
        &stored.secrets,
        &provided,
    )
    .map_err(bad_data)?;
    Ok(ConnectorSettings {
        secrets: merged,
        ..stored
    })
}

async fn write_settings(
    runs: &SecurityConnections,
    connection: &Connection,
    settings: &CloudflareBlockingSettings,
) -> Result<(), PlatformError> {
    let connections = table("SecurityEventConnection").map_err(map_db_error)?;
    let mut data = Map::new();
    data.insert("blockingSettings".to_owned(), settings.to_json());
    runs.deps
        .service
        .update_one_by_id(
            connections,
            connection.id,
            data,
            None,
            &InteractionProps::root(),
        )
        .await
        .map_err(map_db_error)?;
    Ok(())
}

/// Checks how blocking would be set up and whether the token holds the write permissions it needs
/// (`CloudflareBlockingControl.check`).
///
/// # Errors
///
/// When the connection is not Cloudflare, `zoneIds` is invalid, or the Cloudflare settings/token
/// fail validation.
pub async fn check(
    runs: &SecurityConnections,
    connection: &Connection,
    body: &Map<String, Value>,
) -> Result<BlockingCheckResult, PlatformError> {
    ensure_cloudflare(connection)?;
    let settings = settings_with(connection, body)?;
    let block_zone_ids = read_zone_ids(body.get("zoneIds"))?;
    check_blocking_write_access(
        &settings,
        &connection.project_id.to_string(),
        &block_zone_ids,
        Arc::clone(&runs.transport),
        CLOUDFLARE_BLOCKING_CHECK_TIMEOUT,
    )
    .await
    .map_err(|error| bad_data(error.message()))
}

/// Turns Cloudflare blocking on when every non-advisory check passes
/// (`CloudflareBlockingControl.turnOn`).
///
/// # Errors
///
/// When validation fails or PostgreSQL refuses the update.
pub async fn turn_on(
    runs: &SecurityConnections,
    connection: &Connection,
    body: &Map<String, Value>,
    props: &InteractionProps,
    now: DateTime<Utc>,
) -> Result<BlockingCheckResult, PlatformError> {
    let result = check(runs, connection, body).await?;
    if !result.is_ready {
        return Ok(result);
    }

    let api_token = read_new_token(body);
    if !api_token.is_empty() {
        let connections = table("SecurityEventConnection").map_err(map_db_error)?;
        let mut data = Map::new();
        data.insert(
            "secrets".to_owned(),
            Value::String(json!({ "apiToken": api_token }).to_string()),
        );
        runs.deps
            .service
            .update_one_by_id(connections, connection.id, data, None, props)
            .await
            .map_err(map_db_error)?;
    }

    let previous = CloudflareBlockingSettings::read(connection.blocking_settings_raw());
    let now_iso = iso(now);
    let turned_on_at = if previous.is_enabled {
        previous.turned_on_at.unwrap_or_else(|| now_iso.clone())
    } else {
        now_iso.clone()
    };
    let next = CloudflareBlockingSettings {
        is_enabled: true,
        zone_ids: read_zone_ids(body.get("zoneIds"))?,
        turned_on_at: Some(turned_on_at),
        setup_requested_at: Some(now_iso),
        setup_zone_ids: None,
        removal_requested_at: None,
    };
    write_settings(runs, connection, &next).await?;
    let cache = runs.deps.valkey.as_deref().map(|v| v as &dyn CacheBackend);
    queue_reconcile(
        Some(&runs.deps.pool),
        cache,
        &connection.project_id.to_string(),
    )
    .await;
    Ok(result)
}

/// Turns Cloudflare blocking off (`CloudflareBlockingControl.turnOff`).
///
/// # Errors
///
/// When the connection is not Cloudflare, `removeFromCloudflare` is not a boolean, or the DB
/// update fails.
pub async fn turn_off(
    runs: &SecurityConnections,
    connection: &Connection,
    body: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<(), PlatformError> {
    ensure_cloudflare(connection)?;
    let Some(Value::Bool(remove_from_cloudflare)) = body.get("removeFromCloudflare") else {
        return Err(bad_data(
            "Say whether OneUptime removes its lists and rules from Cloudflare: removeFromCloudflare must be true or false.",
        ));
    };
    let previous = CloudflareBlockingSettings::read(connection.blocking_settings_raw());
    let next = CloudflareBlockingSettings {
        is_enabled: false,
        zone_ids: previous.zone_ids,
        turned_on_at: None,
        setup_requested_at: None,
        setup_zone_ids: None,
        removal_requested_at: remove_from_cloudflare.then(|| iso(now)),
    };
    write_settings(runs, connection, &next).await?;
    let cache = runs.deps.valkey.as_deref().map(|v| v as &dyn CacheBackend);
    queue_reconcile(
        Some(&runs.deps.pool),
        cache,
        &connection.project_id.to_string(),
    )
    .await;
    Ok(())
}

/// Requests setup again for what changed at Cloudflare (`CloudflareBlockingControl.putBack`).
///
/// # Errors
///
/// When the connection is not Cloudflare, blocking is currently off, `zoneIds` is invalid, or
/// the DB update fails.
pub async fn put_back(
    runs: &SecurityConnections,
    connection: &Connection,
    body: &Map<String, Value>,
    now: DateTime<Utc>,
) -> Result<(), PlatformError> {
    ensure_cloudflare(connection)?;
    let mut settings = CloudflareBlockingSettings::read(connection.blocking_settings_raw());
    if !settings.is_enabled {
        return Err(bad_data(
            "Blocking at Cloudflare is off for this connection. Turn it on to set it up.",
        ));
    }
    let zone_ids = read_zone_ids(body.get("zoneIds"))?;
    settings.setup_requested_at = Some(iso(now));
    if !zone_ids.is_empty() {
        settings.setup_zone_ids = Some(zone_ids);
    }
    write_settings(runs, connection, &settings).await?;
    let cache = runs.deps.valkey.as_deref().map(|v| v as &dyn CacheBackend);
    queue_reconcile(
        Some(&runs.deps.pool),
        cache,
        &connection.project_id.to_string(),
    )
    .await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zone_ids_validate_dedup_and_cap_at_fifty() {
        let z1 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let z2 = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB";
        assert_eq!(read_zone_ids(None).ok(), Some(vec![]));
        assert_eq!(
            read_zone_ids(Some(&json!([z1, z2, z1]))).ok(),
            Some(vec![z1.to_owned(), z2.to_lowercase()])
        );
        assert!(read_zone_ids(Some(&json!("not-a-list"))).is_err());
        assert!(read_zone_ids(Some(&json!(["short"]))).is_err());
        let fifty_one: Vec<String> = (0..51).map(|i| format!("{i:032x}")).collect();
        assert!(read_zone_ids(Some(&json!(fifty_one))).is_err());
    }
}
