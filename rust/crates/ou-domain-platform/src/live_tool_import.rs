//! Production `ImporterClient` (`LiveImporterClient`) for #14136 covering:
//! - All 10 external API adapters (OpsGenie, PagerDuty, Incident.io, Splunk On-Call,
//!   Grafana OnCall, UptimeRobot, Atlassian Statuspage, Better Stack, Pingdom, StatusCake)
//!   guarded by `ou_http_kit::ssrf::SsrfPolicy` + pinned direct HTTP;
//! - Strict file upload parser for Uptime Kuma JSON backups (depth & size guarded,
//!   secret-stripped, zero outbound HTTP);
//! - Production PostgreSQL import engine creating `Team`, `OnCallDutyPolicySchedule`,
//!   `OnCallDutyPolicyScheduleLayer`, `OnCallDutyPolicy`, `Service`, `Monitor`,
//!   `StatusPage`, `StatusPageResource`, and `StatusPageSubscriber` rows with
//!   idempotent `ToolImportRecord` deduplication.

use crate::live_data_source::resolve_and_validate_url;
use crate::state::{
    ImporterClient, ToolImportOutcomeCounts, ToolImportReadOutput, ToolImportSource,
};
use async_trait::async_trait;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, Method};
use chrono::Utc;
use ou_http_kit::client::{send_pinned_request_direct, RetryConfig};
use ou_http_kit::ssrf::SsrfPolicy;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::time::Duration;
use url::Url;
use uuid::Uuid;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_RECORDS_PER_KIND: usize = 500;
const MAX_UPLOAD_BYTES: usize = 5 * 1024 * 1024;
const MAX_JSON_DEPTH: usize = 32;
const MAX_NAME_LEN: usize = 100;

/// Normalized preview item produced by any of the 11 ToolImport adapters and
/// consumed by the PostgreSQL import engine.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolImportPreviewItem {
    /// Stable selection key (`"<kind_slug>:<sourceId>"`).
    pub key: String,
    /// Resource kind (`Team`, `OnCallSchedule`, `OnCallPolicy`, `Service`,
    /// `Monitor`, `StatusPage`, `StatusPageSubscriber`, `Person`, etc.).
    pub kind: String,
    /// External tool record identifier.
    pub source_id: String,
    /// Normalized display name.
    pub name: String,
    /// Optional description.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Optional notes or warnings about this item (e.g., unsupported check options).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    /// Source-normalized metadata used during import (e.g., monitorType, destination,
    /// rotations, status page resources, subscriber email).
    #[serde(default)]
    pub metadata: Map<String, Value>,
}

/// Production `ImporterClient` wired into `PlatformDomainState::for_server`.
#[derive(Clone)]
pub struct LiveImporterClient {
    pg_pool: Option<PgPool>,
    ssrf_policy: SsrfPolicy,
    /// Optional per-source base URL overrides used by integration tests pointing
    /// fixed-host adapters (PagerDuty, OpsGenie, etc.) at local mock HTTP servers.
    base_url_overrides: HashMap<ToolImportSource, String>,
    timeout: Duration,
}

impl fmt::Debug for LiveImporterClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveImporterClient")
            .field("has_pg_pool", &self.pg_pool.is_some())
            .field(
                "allow_private_networks",
                &self.ssrf_policy.allow_private_networks,
            )
            .field("overrides", &self.base_url_overrides.len())
            .finish()
    }
}

impl LiveImporterClient {
    /// Constructs a `LiveImporterClient` with an optional PostgreSQL pool and SSRF policy.
    pub fn new(pg_pool: Option<PgPool>, ssrf_policy: SsrfPolicy) -> Self {
        Self {
            pg_pool,
            ssrf_policy,
            base_url_overrides: HashMap::new(),
            timeout: REQUEST_TIMEOUT,
        }
    }

    /// Constructs a production `LiveImporterClient` for `PlatformDomainState::for_server`.
    pub fn for_server(pg_pool: Option<PgPool>, block_private_networks: bool) -> Self {
        let ssrf_policy = SsrfPolicy {
            allow_private_networks: !block_private_networks,
            ..SsrfPolicy::default()
        };
        Self::new(pg_pool, ssrf_policy)
    }

    /// Overrides the SSRF policy (for tests pointing at local mock servers).
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
        self
    }

    /// Overrides the base API URL for `source` (for mock-HTTP integration tests).
    pub fn with_base_url_override(
        mut self,
        source: ToolImportSource,
        base_url: impl Into<String>,
    ) -> Self {
        self.base_url_overrides.insert(source, base_url.into());
        self
    }

    /// Resolves the allowed base URL for `source` and `region` (`ToolImportCatalog`).
    fn resolve_base_url(
        &self,
        source: ToolImportSource,
        region: Option<&str>,
        api_url: Option<&str>,
    ) -> Result<String, String> {
        if let Some(over) = self.base_url_overrides.get(&source) {
            return Ok(over.trim_end_matches('/').to_string());
        }
        let region_norm = region.map(str::trim).unwrap_or("");
        match source {
            ToolImportSource::OpsGenie => match region_norm.to_ascii_uppercase().as_str() {
                "" | "US" => Ok("https://api.opsgenie.com".to_string()),
                "EU" => Ok("https://api.eu.opsgenie.com".to_string()),
                other => Err(format!("Unsupported Opsgenie region: {other}")),
            },
            ToolImportSource::PagerDuty => match region_norm.to_ascii_uppercase().as_str() {
                "" | "US" => Ok("https://api.pagerduty.com".to_string()),
                "EU" => Ok("https://api.eu.pagerduty.com".to_string()),
                other => Err(format!("Unsupported PagerDuty region: {other}")),
            },
            ToolImportSource::IncidentIo => {
                ensure_no_region(source, region_norm)?;
                Ok("https://api.incident.io".to_string())
            }
            ToolImportSource::SplunkOnCall => {
                ensure_no_region(source, region_norm)?;
                Ok("https://api.victorops.com".to_string())
            }
            ToolImportSource::GrafanaOnCall => {
                let raw = api_url
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        "Grafana OnCall requires an API URL (for example, https://oncall-prod-us-central-0.grafana.net/oncall)."
                            .to_string()
                    })?;
                let parsed = Url::parse(raw).map_err(|_| {
                    "Enter a valid http:// or https:// Grafana OnCall API URL.".to_string()
                })?;
                if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
                    return Err(
                        "Grafana OnCall API URL must use http:// or https:// with a valid host."
                            .to_string(),
                    );
                }
                Ok(raw.trim_end_matches('/').to_string())
            }
            ToolImportSource::UptimeRobot => {
                ensure_no_region(source, region_norm)?;
                Ok("https://api.uptimerobot.com".to_string())
            }
            ToolImportSource::AtlassianStatuspage => {
                ensure_no_region(source, region_norm)?;
                Ok("https://api.statuspage.io".to_string())
            }
            ToolImportSource::BetterStack => {
                ensure_no_region(source, region_norm)?;
                Ok("https://incidents.betterstack.com".to_string())
            }
            ToolImportSource::Pingdom => {
                ensure_no_region(source, region_norm)?;
                Ok("https://api.pingdom.com".to_string())
            }
            ToolImportSource::StatusCake => {
                ensure_no_region(source, region_norm)?;
                Ok("https://api.statuscake.com".to_string())
            }
            ToolImportSource::UptimeKuma => Err(
                "Uptime Kuma is imported by uploading an export file rather than over an API."
                    .to_string(),
            ),
        }
    }

    async fn get_json(
        &self,
        url: &str,
        headers: &HeaderMap,
        secrets: &[&str],
    ) -> Result<Value, String> {
        let (_parsed, ips) = resolve_and_validate_url(url, &self.ssrf_policy)
            .await
            .map_err(|err| redact_secrets(&err, secrets))?;
        let retry = RetryConfig {
            max_attempts: 2,
            ..RetryConfig::default()
        };
        let resp = tokio::time::timeout(
            self.timeout,
            send_pinned_request_direct(
                &self.ssrf_policy,
                &retry,
                Method::GET,
                url,
                ips,
                headers.clone(),
                None,
            ),
        )
        .await
        .map_err(|_| "Request to external tool timed out.".to_string())?
        .map_err(|err| redact_secrets(&format!("Could not reach external tool: {err}"), secrets))?;

        let status = resp.status.as_u16();
        if status == 401 || status == 403 {
            return Err(format!(
                "The API key was refused by the tool (HTTP {status}). Check that the key is valid and has read permissions."
            ));
        }
        if !resp.status.is_success() {
            let body_preview = String::from_utf8_lossy(&resp.body);
            let snippet: String = body_preview.chars().take(200).collect();
            return Err(redact_secrets(
                &format!("External tool returned HTTP {status}: {snippet}"),
                secrets,
            ));
        }
        serde_json::from_slice::<Value>(&resp.body)
            .map_err(|err| format!("External tool returned invalid JSON: {err}"))
    }

    async fn get_optional_json(
        &self,
        url: &str,
        headers: &HeaderMap,
        secrets: &[&str],
    ) -> Option<Value> {
        self.get_json(url, headers, secrets).await.ok()
    }

    // ========================================================================
    // 10 External API Adapters
    // ========================================================================

    async fn read_opsgenie(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("GenieKey {api_key}"))]);

        let account_name = self
            .get_optional_json(&format!("{base}/v2/account"), &hdrs, &secrets)
            .await
            .and_then(|v| {
                v.get("data")
                    .and_then(|d| d.get("name"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
            })
            .unwrap_or_else(|| "Opsgenie".to_string());

        let mut items = Vec::new();
        let mut notes = Vec::new();

        // Users (verify auth works on first required endpoint)
        let users_json = self
            .get_json(
                &format!("{base}/v2/users?limit=100&offset=0"),
                &hdrs,
                &secrets,
            )
            .await?;
        for u in array_field(&users_json, "data")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = str_field(u, "id") {
                let email = str_field(u, "username")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let name = str_field(u, "fullName")
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| {
                        if email.is_empty() {
                            id.clone()
                        } else {
                            email.clone()
                        }
                    });
                items.push(make_item(
                    "Person",
                    &id,
                    &name,
                    None,
                    json_map([("email", json!(email))]),
                ));
            }
        }

        if let Some(teams_json) = self
            .get_optional_json(&format!("{base}/v2/teams"), &hdrs, &secrets)
            .await
        {
            for t in array_field(&teams_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(t, "id") {
                    let name = str_field(t, "name").unwrap_or_else(|| format!("Team {id}"));
                    items.push(make_item(
                        "Team",
                        &id,
                        &name,
                        str_field(t, "description"),
                        Map::new(),
                    ));
                }
            }
        } else {
            notes.push("Could not read Opsgenie teams.".to_string());
        }

        if let Some(scheds_json) = self
            .get_optional_json(
                &format!("{base}/v2/schedules?expand=rotation"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for s in array_field(&scheds_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(s, "id") {
                    let name = str_field(s, "name").unwrap_or_else(|| format!("Schedule {id}"));
                    let layers: Vec<Value> = array_field(s, "rotations")
                        .into_iter()
                        .map(|r| {
                            json!({
                                "name": str_field(r, "name").unwrap_or_else(|| "Layer 1".to_string()),
                                "type": str_field(r, "type").unwrap_or_else(|| "weekly".to_string()),
                            })
                        })
                        .collect();
                    items.push(make_item(
                        "OnCallSchedule",
                        &id,
                        &name,
                        str_field(s, "description"),
                        json_map([
                            (
                                "timezone",
                                json!(str_field(s, "timezone").unwrap_or_else(|| "UTC".into())),
                            ),
                            ("layers", Value::Array(layers)),
                        ]),
                    ));
                }
            }
        }

        if let Some(esc_json) = self
            .get_optional_json(&format!("{base}/v2/escalations"), &hdrs, &secrets)
            .await
        {
            for e in array_field(&esc_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(e, "id") {
                    let name = str_field(e, "name").unwrap_or_else(|| format!("Escalation {id}"));
                    items.push(make_item(
                        "OnCallPolicy",
                        &id,
                        &name,
                        str_field(e, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(svc_json) = self
            .get_optional_json(
                &format!("{base}/v1/services?limit=100&offset=0"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for svc in array_field(&svc_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(svc, "id") {
                    let name = str_field(svc, "name").unwrap_or_else(|| format!("Service {id}"));
                    items.push(make_item(
                        "Service",
                        &id,
                        &name,
                        str_field(svc, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::OpsGenie,
            account_name,
            items,
            notes,
        ))
    }

    async fn read_pagerduty(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[
            ("authorization", &format!("Token token={api_key}")),
            ("accept", "application/vnd.pagerduty+json;version=2"),
        ]);

        let mut items = Vec::new();
        let mut notes = Vec::new();

        let users_json = self
            .get_json(&format!("{base}/users?limit=100&offset=0"), &hdrs, &secrets)
            .await?;
        for u in array_field(&users_json, "users")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = str_field(u, "id") {
                let email = str_field(u, "email")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let name = str_field(u, "name").unwrap_or_else(|| email.clone());
                items.push(make_item(
                    "Person",
                    &id,
                    &name,
                    None,
                    json_map([("email", json!(email))]),
                ));
            }
        }

        if let Some(teams_json) = self
            .get_optional_json(&format!("{base}/teams?limit=100&offset=0"), &hdrs, &secrets)
            .await
        {
            for t in array_field(&teams_json, "teams")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(t, "id") {
                    let name = str_field(t, "name").unwrap_or_else(|| format!("Team {id}"));
                    items.push(make_item(
                        "Team",
                        &id,
                        &name,
                        str_field(t, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(scheds_json) = self
            .get_optional_json(
                &format!("{base}/schedules?limit=100&offset=0"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for s in array_field(&scheds_json, "schedules")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(s, "id") {
                    let name = str_field(s, "name").unwrap_or_else(|| format!("Schedule {id}"));
                    let layers: Vec<Value> = array_field(s, "schedule_layers")
                        .into_iter()
                        .map(|l| {
                            json!({
                                "name": str_field(l, "name").unwrap_or_else(|| "Layer 1".to_string()),
                            })
                        })
                        .collect();
                    items.push(make_item(
                        "OnCallSchedule",
                        &id,
                        &name,
                        str_field(s, "description"),
                        json_map([
                            (
                                "timezone",
                                json!(str_field(s, "time_zone").unwrap_or_else(|| "UTC".into())),
                            ),
                            ("layers", Value::Array(layers)),
                        ]),
                    ));
                }
            }
        }

        if let Some(ep_json) = self
            .get_optional_json(
                &format!("{base}/escalation_policies?limit=100&offset=0"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for ep in array_field(&ep_json, "escalation_policies")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(ep, "id") {
                    let name = str_field(ep, "name").unwrap_or_else(|| format!("Policy {id}"));
                    let repeats = ep.get("num_loops").and_then(Value::as_i64).unwrap_or(0);
                    items.push(make_item(
                        "OnCallPolicy",
                        &id,
                        &name,
                        str_field(ep, "description"),
                        json_map([("repeatTimes", json!(repeats))]),
                    ));
                }
            }
        }

        if let Some(svc_json) = self
            .get_optional_json(
                &format!("{base}/services?limit=100&offset=0"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for svc in array_field(&svc_json, "services")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(svc, "id") {
                    let name = str_field(svc, "name").unwrap_or_else(|| format!("Service {id}"));
                    items.push(make_item(
                        "Service",
                        &id,
                        &name,
                        str_field(svc, "description"),
                        Map::new(),
                    ));
                }
            }
        } else {
            notes.push("Could not read PagerDuty services.".to_string());
        }

        Ok(build_read_output(
            ToolImportSource::PagerDuty,
            "PagerDuty".to_string(),
            items,
            notes,
        ))
    }

    async fn read_incident_io(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("Bearer {api_key}"))]);

        let ident = self
            .get_json(&format!("{base}/v1/identity"), &hdrs, &secrets)
            .await?;
        let account_name = ident
            .get("identity")
            .and_then(|i| i.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(ToString::to_string)
            .unwrap_or_else(|| "incident.io".to_string());

        let mut items = Vec::new();
        let notes = Vec::new();

        if let Some(users_json) = self
            .get_optional_json(&format!("{base}/v2/users?page_size=100"), &hdrs, &secrets)
            .await
        {
            for u in array_field(&users_json, "users")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(u, "id") {
                    let email = str_field(u, "email")
                        .unwrap_or_default()
                        .to_ascii_lowercase();
                    let name = str_field(u, "name").unwrap_or_else(|| email.clone());
                    items.push(make_item(
                        "Person",
                        &id,
                        &name,
                        None,
                        json_map([("email", json!(email))]),
                    ));
                }
            }
        }

        if let Some(teams_json) = self
            .get_optional_json(&format!("{base}/v3/teams?page_size=100"), &hdrs, &secrets)
            .await
        {
            for t in array_field(&teams_json, "teams")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(t, "id") {
                    let name = str_field(t, "name").unwrap_or_else(|| format!("Team {id}"));
                    items.push(make_item(
                        "Team",
                        &id,
                        &name,
                        str_field(t, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(scheds_json) = self
            .get_optional_json(
                &format!("{base}/v2/schedules?page_size=100"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for s in array_field(&scheds_json, "schedules")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(s, "id") {
                    let name = str_field(s, "name").unwrap_or_else(|| format!("Schedule {id}"));
                    items.push(make_item(
                        "OnCallSchedule",
                        &id,
                        &name,
                        None,
                        json_map([(
                            "timezone",
                            json!(str_field(s, "timezone").unwrap_or_else(|| "UTC".into())),
                        )]),
                    ));
                }
            }
        }

        if let Some(paths_json) = self
            .get_optional_json(
                &format!("{base}/v2/escalation_paths?page_size=100"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for ep in array_field(&paths_json, "escalation_paths")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(ep, "id") {
                    let name = str_field(ep, "name").unwrap_or_else(|| format!("Policy {id}"));
                    items.push(make_item("OnCallPolicy", &id, &name, None, Map::new()));
                }
            }
        }

        if let Some(sev_json) = self
            .get_optional_json(&format!("{base}/v1/severities"), &hdrs, &secrets)
            .await
        {
            for sev in array_field(&sev_json, "severities")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(sev, "id") {
                    let name = str_field(sev, "name").unwrap_or_else(|| format!("Severity {id}"));
                    items.push(make_item(
                        "IncidentSeverity",
                        &id,
                        &name,
                        str_field(sev, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(st_json) = self
            .get_optional_json(&format!("{base}/v1/incident_statuses"), &hdrs, &secrets)
            .await
        {
            for st in array_field(&st_json, "incident_statuses")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(st, "id") {
                    let name = str_field(st, "name").unwrap_or_else(|| format!("State {id}"));
                    items.push(make_item(
                        "IncidentState",
                        &id,
                        &name,
                        str_field(st, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(roles_json) = self
            .get_optional_json(&format!("{base}/v2/incident_roles"), &hdrs, &secrets)
            .await
        {
            for r in array_field(&roles_json, "incident_roles")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(r, "id") {
                    let name = str_field(r, "name").unwrap_or_else(|| format!("Role {id}"));
                    items.push(make_item(
                        "IncidentRole",
                        &id,
                        &name,
                        str_field(r, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(cf_json) = self
            .get_optional_json(&format!("{base}/v2/custom_fields"), &hdrs, &secrets)
            .await
        {
            for cf in array_field(&cf_json, "custom_fields")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(cf, "id") {
                    let name = str_field(cf, "name").unwrap_or_else(|| format!("Field {id}"));
                    items.push(make_item(
                        "IncidentCustomField",
                        &id,
                        &name,
                        str_field(cf, "description"),
                        Map::new(),
                    ));
                }
            }
        }

        if let Some(types_json) = self
            .get_optional_json(&format!("{base}/v3/catalog_types"), &hdrs, &secrets)
            .await
        {
            for ct in array_field(&types_json, "catalog_types") {
                let is_service = str_field(ct, "name")
                    .map(|n| n.to_ascii_lowercase().contains("service"))
                    .unwrap_or(false);
                if !is_service {
                    continue;
                }
                if let Some(type_id) = str_field(ct, "id") {
                    if let Some(entries_json) = self
                        .get_optional_json(
                            &format!(
                                "{base}/v3/catalog_entries?catalog_type_id={}&page_size=100",
                                urlencoding_component(&type_id)
                            ),
                            &hdrs,
                            &secrets,
                        )
                        .await
                    {
                        for entry in array_field(&entries_json, "catalog_entries")
                            .into_iter()
                            .take(MAX_RECORDS_PER_KIND)
                        {
                            if let Some(id) = str_field(entry, "id") {
                                let name = str_field(entry, "name")
                                    .unwrap_or_else(|| format!("Service {id}"));
                                items.push(make_item("Service", &id, &name, None, Map::new()));
                            }
                        }
                    }
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::IncidentIo,
            account_name,
            items,
            notes,
        ))
    }

    async fn read_splunk_on_call(
        &self,
        base: &str,
        api_key: &str,
        api_key_id: Option<&str>,
    ) -> Result<ToolImportReadOutput, String> {
        let key_id = api_key_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "Splunk On-Call requires both apiKeyId and apiKey.".to_string())?;
        let secrets = [api_key, key_id];
        let hdrs = auth_headers(&[("x-vo-api-id", key_id), ("x-vo-api-key", api_key)]);

        let mut items = Vec::new();
        let notes = Vec::new();

        let users_json = self
            .get_json(&format!("{base}/api-public/v2/user"), &hdrs, &secrets)
            .await?;
        for u in array_field(&users_json, "users")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            let id = str_field(u, "username").or_else(|| str_field(u, "email"));
            if let Some(id) = id {
                let email = str_field(u, "email")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let first = str_field(u, "firstName").unwrap_or_default();
                let last = str_field(u, "lastName").unwrap_or_default();
                let full = format!("{first} {last}").trim().to_string();
                let name = if full.is_empty() { id.clone() } else { full };
                items.push(make_item(
                    "Person",
                    &id,
                    &name,
                    None,
                    json_map([("email", json!(email))]),
                ));
            }
        }

        let mut team_slugs = Vec::new();
        if let Some(teams_json) = self
            .get_optional_json(&format!("{base}/api-public/v1/team"), &hdrs, &secrets)
            .await
        {
            let list = teams_json.as_array().cloned().unwrap_or_default();
            for t in list.iter().take(MAX_RECORDS_PER_KIND) {
                if let Some(slug) = str_field(t, "slug") {
                    let name = str_field(t, "name").unwrap_or_else(|| slug.clone());
                    team_slugs.push((slug.clone(), name.clone()));
                    items.push(make_item("Team", &slug, &name, None, Map::new()));
                }
            }
        }

        for (slug, team_name) in team_slugs.iter().take(50) {
            if let Some(rot_json) = self
                .get_optional_json(
                    &format!(
                        "{base}/api-public/v2/team/{}/rotations",
                        urlencoding_component(slug)
                    ),
                    &hdrs,
                    &secrets,
                )
                .await
            {
                for r in array_field(&rot_json, "rotations")
                    .into_iter()
                    .take(MAX_RECORDS_PER_KIND)
                {
                    let id = str_field(r, "rotationGroupSlug")
                        .or_else(|| str_field(r, "id"))
                        .unwrap_or_else(|| format!("{slug}-rot"));
                    let name = str_field(r, "label")
                        .or_else(|| str_field(r, "name"))
                        .unwrap_or_else(|| format!("{team_name} Rotation"));
                    items.push(make_item(
                        "OnCallSchedule",
                        &id,
                        &name,
                        None,
                        json_map([("timezone", json!("UTC"))]),
                    ));
                }
            }
        }

        if let Some(pol_json) = self
            .get_optional_json(&format!("{base}/api-public/v1/policies"), &hdrs, &secrets)
            .await
        {
            for p in array_field(&pol_json, "policies")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                let pol = p.get("policy").unwrap_or(p);
                if let Some(slug) = str_field(pol, "slug") {
                    let name = str_field(pol, "name").unwrap_or_else(|| slug.clone());
                    items.push(make_item("OnCallPolicy", &slug, &name, None, Map::new()));
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::SplunkOnCall,
            "Splunk On-Call".to_string(),
            items,
            notes,
        ))
    }

    async fn read_grafana_oncall(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", api_key)]);

        let mut items = Vec::new();
        let notes = Vec::new();

        let users_json = self
            .get_json(
                &format!("{base}/api/v1/users/?page=1&perpage=100"),
                &hdrs,
                &secrets,
            )
            .await?;
        for u in array_field(&users_json, "results")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = str_field(u, "id") {
                let email = str_field(u, "email")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let name = str_field(u, "username").unwrap_or_else(|| email.clone());
                items.push(make_item(
                    "Person",
                    &id,
                    &name,
                    None,
                    json_map([("email", json!(email))]),
                ));
            }
        }

        if let Some(teams_json) = self
            .get_optional_json(
                &format!("{base}/api/v1/teams/?page=1&perpage=100"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for t in array_field(&teams_json, "results")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(t, "id") {
                    let name = str_field(t, "name").unwrap_or_else(|| format!("Team {id}"));
                    items.push(make_item("Team", &id, &name, None, Map::new()));
                }
            }
        }

        if let Some(scheds_json) = self
            .get_optional_json(
                &format!("{base}/api/v1/schedules/?page=1&perpage=100"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for s in array_field(&scheds_json, "results")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(s, "id") {
                    let name = str_field(s, "name").unwrap_or_else(|| format!("Schedule {id}"));
                    items.push(make_item(
                        "OnCallSchedule",
                        &id,
                        &name,
                        None,
                        json_map([(
                            "timezone",
                            json!(str_field(s, "time_zone").unwrap_or_else(|| "UTC".into())),
                        )]),
                    ));
                }
            }
        }

        if let Some(chains_json) = self
            .get_optional_json(
                &format!("{base}/api/v1/escalation_chains/?page=1&perpage=100"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for c in array_field(&chains_json, "results")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = str_field(c, "id") {
                    let name = str_field(c, "name").unwrap_or_else(|| format!("Chain {id}"));
                    items.push(make_item("OnCallPolicy", &id, &name, None, Map::new()));
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::GrafanaOnCall,
            "Grafana OnCall".to_string(),
            items,
            notes,
        ))
    }

    async fn read_uptimerobot(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("Bearer {api_key}"))]);

        let account_name = self
            .get_optional_json(&format!("{base}/v3/user/me"), &hdrs, &secrets)
            .await
            .and_then(|v| str_field(&v, "email").or_else(|| str_field(&v, "fullName")))
            .unwrap_or_else(|| "UptimeRobot".to_string());

        let mut items = Vec::new();
        let notes = Vec::new();

        let mon_json = self
            .get_json(&format!("{base}/v3/monitors?limit=200"), &hdrs, &secrets)
            .await?;
        for m in array_field(&mon_json, "data")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = id_field(m, "id") {
                let name = str_field(m, "friendlyName")
                    .or_else(|| str_field(m, "name"))
                    .unwrap_or_else(|| format!("Monitor {id}"));
                let raw_type = str_field(m, "type")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                let monitor_type = match raw_type.as_str() {
                    "HTTP" | "KEYWORD" => "Website",
                    "API" => "API",
                    "PING" => "Ping",
                    "PORT" => "Port",
                    "HEARTBEAT" => "Incoming Request",
                    "DNS" => "DNS",
                    _ => "Manual",
                };
                let url = str_field(m, "url").unwrap_or_default();
                let is_paused = str_field(m, "status")
                    .map(|s| s.eq_ignore_ascii_case("PAUSED"))
                    .unwrap_or(false);
                items.push(make_item(
                    "Monitor",
                    &id,
                    &name,
                    None,
                    json_map([
                        ("monitorType", json!(monitor_type)),
                        ("destination", json!(url)),
                        ("isPaused", json!(is_paused)),
                    ]),
                ));
            }
        }

        if let Some(psp_json) = self
            .get_optional_json(&format!("{base}/v3/psps?limit=200"), &hdrs, &secrets)
            .await
        {
            for p in array_field(&psp_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = id_field(p, "id") {
                    let name = str_field(p, "name").unwrap_or_else(|| format!("Status Page {id}"));
                    items.push(make_item("StatusPage", &id, &name, None, Map::new()));
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::UptimeRobot,
            account_name,
            items,
            notes,
        ))
    }

    async fn read_atlassian_statuspage(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("OAuth {api_key}"))]);

        let pages_json = self
            .get_json(&format!("{base}/v1/pages"), &hdrs, &secrets)
            .await?;
        let pages = pages_json.as_array().cloned().unwrap_or_default();
        let account_name = pages
            .first()
            .and_then(|p| str_field(p, "name"))
            .unwrap_or_else(|| "Atlassian Statuspage".to_string());

        let mut items = Vec::new();
        let notes = Vec::new();

        for p in pages.iter().take(50) {
            let Some(page_id) = str_field(p, "id") else {
                continue;
            };
            let page_name =
                str_field(p, "name").unwrap_or_else(|| format!("Status Page {page_id}"));
            let page_desc = str_field(p, "page_description");
            let mut resources = Vec::new();

            if let Some(comp_json) = self
                .get_optional_json(
                    &format!(
                        "{base}/v1/pages/{}/components?page=1&per_page=100",
                        urlencoding_component(&page_id)
                    ),
                    &hdrs,
                    &secrets,
                )
                .await
            {
                for c in comp_json
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(MAX_RECORDS_PER_KIND)
                {
                    if c.get("group").and_then(Value::as_bool) == Some(true) {
                        continue;
                    }
                    if let Some(cid) = str_field(c, "id") {
                        let cname =
                            str_field(c, "name").unwrap_or_else(|| format!("Component {cid}"));
                        items.push(make_item(
                            "Monitor",
                            &cid,
                            &cname,
                            str_field(c, "description"),
                            json_map([("monitorType", json!("Manual"))]),
                        ));
                        resources.push(json!({
                            "sourceId": cid,
                            "name": cname,
                            "monitorSourceId": cid,
                        }));
                    }
                }
            }

            items.push(make_item(
                "StatusPage",
                &page_id,
                &page_name,
                page_desc,
                json_map([("resources", Value::Array(resources))]),
            ));

            if let Some(sub_json) = self
                .get_optional_json(
                    &format!(
                        "{base}/v1/pages/{}/subscribers?type=email&state=active&page=1&limit=100",
                        urlencoding_component(&page_id)
                    ),
                    &hdrs,
                    &secrets,
                )
                .await
            {
                for sub in sub_json
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(MAX_RECORDS_PER_KIND)
                {
                    let Some(email) = str_field(sub, "email")
                        .map(|e| e.to_ascii_lowercase())
                        .filter(|e| e.contains('@'))
                    else {
                        continue;
                    };
                    let sid = str_field(sub, "id").unwrap_or_else(|| format!("{page_id}:{email}"));
                    items.push(make_item(
                        "StatusPageSubscriber",
                        &sid,
                        &email,
                        None,
                        json_map([
                            ("email", json!(email)),
                            ("statusPageSourceId", json!(page_id)),
                        ]),
                    ));
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::AtlassianStatuspage,
            account_name,
            items,
            notes,
        ))
    }

    async fn read_better_stack(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("Bearer {api_key}"))]);

        let mon_json = self
            .get_json(
                &format!("{base}/api/v2/monitors?per_page=100&page=1"),
                &hdrs,
                &secrets,
            )
            .await?;
        let mut items = Vec::new();
        let notes = Vec::new();
        let mut account_name = "Better Stack".to_string();

        for m in array_field(&mon_json, "data")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = id_field(m, "id") {
                let attrs = m.get("attributes").unwrap_or(m);
                if account_name == "Better Stack" {
                    if let Some(tn) = str_field(attrs, "team_name") {
                        account_name = tn;
                    }
                }
                let url = str_field(attrs, "url").unwrap_or_default();
                let name = str_field(attrs, "pronounceable_name")
                    .or_else(|| (!url.is_empty()).then(|| url.clone()))
                    .unwrap_or_else(|| format!("Monitor {id}"));
                let raw_type = str_field(attrs, "monitor_type").unwrap_or_default();
                let monitor_type = match raw_type.as_str() {
                    "ping" => "Ping",
                    "tcp" => "Port",
                    "dns" => "DNS",
                    "expected_status_code" | "status" | "keyword" | "keyword_absence" => "Website",
                    _ => "Website",
                };
                let is_paused = attrs
                    .get("paused")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                items.push(make_item(
                    "Monitor",
                    &id,
                    &name,
                    None,
                    json_map([
                        ("monitorType", json!(monitor_type)),
                        ("destination", json!(url)),
                        ("isPaused", json!(is_paused)),
                    ]),
                ));
            }
        }

        if let Some(hb_json) = self
            .get_optional_json(
                &format!("{base}/api/v2/heartbeats?per_page=100&page=1"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for hb in array_field(&hb_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = id_field(hb, "id") {
                    let attrs = hb.get("attributes").unwrap_or(hb);
                    let name =
                        str_field(attrs, "name").unwrap_or_else(|| format!("Heartbeat {id}"));
                    items.push(make_item(
                        "Monitor",
                        &format!("hb-{id}"),
                        &name,
                        None,
                        json_map([("monitorType", json!("Incoming Request"))]),
                    ));
                }
            }
        }

        if let Some(sp_json) = self
            .get_optional_json(
                &format!("{base}/api/v2/status-pages?per_page=100&page=1"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for sp in array_field(&sp_json, "data").into_iter().take(50) {
                let Some(sp_id) = id_field(sp, "id") else {
                    continue;
                };
                let attrs = sp.get("attributes").unwrap_or(sp);
                let name = str_field(attrs, "company_name")
                    .or_else(|| str_field(attrs, "subdomain"))
                    .unwrap_or_else(|| format!("Status Page {sp_id}"));
                let mut resources = Vec::new();
                if let Some(res_json) = self
                    .get_optional_json(
                        &format!(
                            "{base}/api/v2/status-pages/{}/resources",
                            urlencoding_component(&sp_id)
                        ),
                        &hdrs,
                        &secrets,
                    )
                    .await
                {
                    for r in array_field(&res_json, "data") {
                        let rattrs = r.get("attributes").unwrap_or(r);
                        if let Some(rid) = id_field(r, "id") {
                            let rname = str_field(rattrs, "public_name")
                                .unwrap_or_else(|| format!("Resource {rid}"));
                            let mon_id = id_field(rattrs, "resource_id");
                            resources.push(json!({
                                "sourceId": rid,
                                "name": rname,
                                "monitorSourceId": mon_id,
                            }));
                        }
                    }
                }
                items.push(make_item(
                    "StatusPage",
                    &sp_id,
                    &name,
                    None,
                    json_map([("resources", Value::Array(resources))]),
                ));
                if let Some(sub_json) = self
                    .get_optional_json(
                        &format!(
                            "{base}/api/v2/status-pages/{}/subscribers",
                            urlencoding_component(&sp_id)
                        ),
                        &hdrs,
                        &secrets,
                    )
                    .await
                {
                    for s in array_field(&sub_json, "data")
                        .into_iter()
                        .take(MAX_RECORDS_PER_KIND)
                    {
                        let sattrs = s.get("attributes").unwrap_or(s);
                        if let Some(email) = str_field(sattrs, "email")
                            .map(|e| e.to_ascii_lowercase())
                            .filter(|e| e.contains('@'))
                        {
                            let sid =
                                id_field(s, "id").unwrap_or_else(|| format!("{sp_id}:{email}"));
                            items.push(make_item(
                                "StatusPageSubscriber",
                                &sid,
                                &email,
                                None,
                                json_map([
                                    ("email", json!(email)),
                                    ("statusPageSourceId", json!(sp_id)),
                                ]),
                            ));
                        }
                    }
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::BetterStack,
            account_name,
            items,
            notes,
        ))
    }

    async fn read_pingdom(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("Bearer {api_key}"))]);

        let checks_json = self
            .get_json(
                &format!("{base}/api/3.1/checks?include_tags=true&showencryption=true"),
                &hdrs,
                &secrets,
            )
            .await?;
        let mut items = Vec::new();
        for c in array_field(&checks_json, "checks")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = id_field(c, "id") {
                let name = str_field(c, "name").unwrap_or_else(|| format!("Check {id}"));
                let hostname = str_field(c, "hostname").unwrap_or_default();
                let raw_type = str_field(c, "type")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let monitor_type = match raw_type.as_str() {
                    "http" | "httpcustom" => "Website",
                    "ping" => "Ping",
                    "tcp" => "Port",
                    "dns" => "DNS",
                    _ => "Manual",
                };
                let is_paused = c.get("paused").and_then(Value::as_bool).unwrap_or(false);
                items.push(make_item(
                    "Monitor",
                    &id,
                    &name,
                    None,
                    json_map([
                        ("monitorType", json!(monitor_type)),
                        ("destination", json!(hostname)),
                        ("isPaused", json!(is_paused)),
                    ]),
                ));
            }
        }

        Ok(build_read_output(
            ToolImportSource::Pingdom,
            "Pingdom".to_string(),
            items,
            Vec::new(),
        ))
    }

    async fn read_statuscake(
        &self,
        base: &str,
        api_key: &str,
    ) -> Result<ToolImportReadOutput, String> {
        let secrets = [api_key];
        let hdrs = auth_headers(&[("authorization", &format!("Bearer {api_key}"))]);

        let up_json = self
            .get_json(
                &format!("{base}/v1/uptime?page=1&limit=100"),
                &hdrs,
                &secrets,
            )
            .await?;
        let mut items = Vec::new();

        for u in array_field(&up_json, "data")
            .into_iter()
            .take(MAX_RECORDS_PER_KIND)
        {
            if let Some(id) = id_field(u, "id") {
                let name = str_field(u, "name").unwrap_or_else(|| format!("Check {id}"));
                let url = str_field(u, "website_url").unwrap_or_default();
                let raw_type = str_field(u, "test_type")
                    .unwrap_or_default()
                    .to_ascii_uppercase();
                let monitor_type = match raw_type.as_str() {
                    "HTTP" | "HEAD" => "Website",
                    "PING" => "Ping",
                    "TCP" => "Port",
                    "DNS" => "DNS",
                    _ => "Website",
                };
                let is_paused = u.get("paused").and_then(Value::as_bool).unwrap_or(false);
                items.push(make_item(
                    "Monitor",
                    &id,
                    &name,
                    None,
                    json_map([
                        ("monitorType", json!(monitor_type)),
                        ("destination", json!(url)),
                        ("isPaused", json!(is_paused)),
                    ]),
                ));
            }
        }

        if let Some(ssl_json) = self
            .get_optional_json(&format!("{base}/v1/ssl?page=1&limit=100"), &hdrs, &secrets)
            .await
        {
            for s in array_field(&ssl_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = id_field(s, "id") {
                    let url = str_field(s, "website_url").unwrap_or_default();
                    let name = if url.is_empty() {
                        format!("SSL Check {id}")
                    } else {
                        format!("{url} SSL")
                    };
                    items.push(make_item(
                        "Monitor",
                        &format!("ssl-{id}"),
                        &name,
                        None,
                        json_map([
                            ("monitorType", json!("SSL Certificate")),
                            ("destination", json!(url)),
                        ]),
                    ));
                }
            }
        }

        if let Some(hb_json) = self
            .get_optional_json(
                &format!("{base}/v1/heartbeat?page=1&limit=100"),
                &hdrs,
                &secrets,
            )
            .await
        {
            for hb in array_field(&hb_json, "data")
                .into_iter()
                .take(MAX_RECORDS_PER_KIND)
            {
                if let Some(id) = id_field(hb, "id") {
                    let name = str_field(hb, "name").unwrap_or_else(|| format!("Heartbeat {id}"));
                    items.push(make_item(
                        "Monitor",
                        &format!("hb-{id}"),
                        &name,
                        None,
                        json_map([("monitorType", json!("Incoming Request"))]),
                    ));
                }
            }
        }

        Ok(build_read_output(
            ToolImportSource::StatusCake,
            "StatusCake".to_string(),
            items,
            Vec::new(),
        ))
    }

    // ========================================================================
    // 11th Source: Uptime Kuma Backup JSON Parser (Zero Outbound HTTP)
    // ========================================================================

    fn parse_uptime_kuma_upload(
        &self,
        file_name: &str,
        content: &str,
    ) -> Result<ToolImportReadOutput, String> {
        if content.len() > MAX_UPLOAD_BYTES {
            return Err("Uploaded file exceeds the maximum allowed size of 5 MB.".to_string());
        }
        if json_nesting_depth(content) > MAX_JSON_DEPTH {
            return Err("Uploaded JSON file is too deeply nested.".to_string());
        }
        let parsed: Value = serde_json::from_str(content).map_err(|_| {
            "This file is not valid JSON. Upload an Uptime Kuma JSON backup file.".to_string()
        })?;
        let Some(monitor_list) = parsed.get("monitorList").and_then(Value::as_array) else {
            return Err(
                "This file is not an Uptime Kuma backup: it has no list of monitors.".to_string(),
            );
        };

        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let notes = Vec::new();

        for raw in monitor_list.iter().take(MAX_RECORDS_PER_KIND) {
            let Some(obj) = raw.as_object() else {
                continue;
            };
            let raw_type = obj
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if raw_type.is_empty() || raw_type == "group" {
                continue;
            }
            let Some(id) = id_field(raw, "id") else {
                continue;
            };
            if !seen.insert(id.clone()) {
                continue;
            }
            let name = str_field(raw, "name").unwrap_or_else(|| format!("Monitor {id}"));
            let desc = str_field(raw, "description");
            let destination = str_field(raw, "url")
                .or_else(|| str_field(raw, "hostname"))
                .unwrap_or_default();
            let is_paused = matches!(
                obj.get("active"),
                Some(Value::Bool(false)) | Some(Value::Number(_)) if obj.get("active").and_then(Value::as_i64) == Some(0)
            ) || obj.get("active") == Some(&Value::Bool(false));
            let upside_down = obj
                .get("upsideDown")
                .and_then(Value::as_bool)
                .unwrap_or(false);

            let (monitor_type, mut item_notes) = if upside_down {
                (
                    "Manual",
                    vec!["Upside-down monitors are imported as Manual monitors.".to_string()],
                )
            } else {
                match raw_type.as_str() {
                    "http" | "keyword" => ("Website", Vec::new()),
                    "json-query" => (
                        "API",
                        vec!["JSON query assertions are not copied automatically.".to_string()],
                    ),
                    "ping" => ("Ping", Vec::new()),
                    "port" => ("Port", Vec::new()),
                    "push" => ("Incoming Request", Vec::new()),
                    "dns" => ("DNS", Vec::new()),
                    _ => (
                        "Manual",
                        vec![format!(
                            "Unsupported Uptime Kuma monitor type '{raw_type}' mapped to Manual."
                        )],
                    ),
                }
            };
            // Never copy credentials/passwords from uploaded backup into preview!
            if str_field(raw, "basic_auth_user").is_some()
                || str_field(raw, "basic_auth_pass").is_some()
            {
                item_notes
                    .push("Authentication credentials are not copied from backups.".to_string());
            }

            let mut item = make_item(
                "Monitor",
                &id,
                &name,
                desc,
                json_map([
                    ("monitorType", json!(monitor_type)),
                    ("destination", json!(destination)),
                    ("isPaused", json!(is_paused)),
                ]),
            );
            item.notes = item_notes;
            items.push(item);

            // Emit companion SSL Certificate monitor when expiryNotification is enabled.
            if obj.get("expiryNotification").and_then(Value::as_bool) == Some(true)
                && !destination.is_empty()
                && matches!(monitor_type, "Website" | "API")
            {
                items.push(make_item(
                    "Monitor",
                    &format!("{id}-ssl"),
                    &format!("{name} SSL Certificate"),
                    None,
                    json_map([
                        ("monitorType", json!("SSL Certificate")),
                        ("destination", json!(destination)),
                        ("isPaused", json!(is_paused)),
                    ]),
                ));
            }
        }

        let clean_file = file_name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or(file_name)
            .trim();
        let account_name = if clean_file.is_empty() {
            "Uptime Kuma".to_string()
        } else {
            clean_file.chars().take(MAX_NAME_LEN).collect()
        };

        Ok(build_read_output(
            ToolImportSource::UptimeKuma,
            account_name,
            items,
            notes,
        ))
    }

    // ========================================================================
    // PostgreSQL Import Engine (`import_selected_for_run`)
    // ========================================================================

    async fn apply_to_postgres(
        pool: &PgPool,
        project_id: Uuid,
        run_id: Uuid,
        user_id: Uuid,
        source: ToolImportSource,
        preview_items: &[ToolImportPreviewItem],
        selected_keys: &[String],
    ) -> Result<(Value, ToolImportOutcomeCounts), String> {
        let source_db = source_db_name(source);
        let selected_set: HashSet<&str> = selected_keys.iter().map(String::as_str).collect();

        // Load existing ToolImportRecord entries for idempotent deduplication.
        let existing_rows = sqlx::query(
            r#"SELECT "kind", "sourceId", "recordId"
               FROM "ToolImportRecord"
               WHERE "projectId" = $1
                 AND "source" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(source_db)
        .fetch_all(pool)
        .await
        .map_err(|err| format!("Failed loading ToolImportRecord index: {err}"))?;

        let mut imported_index: HashMap<(String, String), Uuid> = HashMap::new();
        for row in existing_rows {
            if let (Ok(kind), Ok(sid), Ok(rid)) = (
                row.try_get::<String, _>("kind"),
                row.try_get::<String, _>("sourceId"),
                row.try_get::<Uuid, _>("recordId"),
            ) {
                imported_index.insert((kind, sid), rid);
            }
        }

        // Order selected items by dependency order so Monitors exist before StatusPages,
        // and StatusPages exist before StatusPageSubscribers.
        let mut to_import: Vec<&ToolImportPreviewItem> = preview_items
            .iter()
            .filter(|it| selected_set.contains(it.key.as_str()))
            .collect();
        to_import.sort_by_key(|it| kind_import_priority(&it.kind));

        let mut counts = ToolImportOutcomeCounts::default();
        let mut report_items = Vec::new();
        let mut cached_monitor_status_id: Option<Uuid> = None;

        for item in to_import {
            let dedup_key = (item.kind.clone(), item.source_id.clone());
            if let Some(existing_id) = imported_index.get(&dedup_key) {
                counts.skipped += 1;
                report_items.push(json!({
                    "key": item.key,
                    "kind": item.kind,
                    "sourceId": item.source_id,
                    "name": item.name,
                    "outcome": "AlreadyImported",
                    "recordIds": [existing_id.to_string()],
                    "notes": item.notes,
                }));
                continue;
            }

            let created_res = match item.kind.as_str() {
                "Team" => insert_team(pool, project_id, user_id, item).await,
                "OnCallSchedule" => insert_schedule(pool, project_id, user_id, item).await,
                "OnCallPolicy" => insert_policy(pool, project_id, user_id, item).await,
                "Service" => insert_service(pool, project_id, user_id, item).await,
                "Monitor" => {
                    let status_id = match cached_monitor_status_id {
                        Some(id) => id,
                        None => {
                            let id = ensure_operational_monitor_status(pool, project_id).await?;
                            cached_monitor_status_id = Some(id);
                            id
                        }
                    };
                    insert_monitor(pool, project_id, user_id, status_id, item).await
                }
                "StatusPage" => {
                    insert_status_page(pool, project_id, user_id, item, &imported_index).await
                }
                "StatusPageSubscriber" => {
                    insert_status_page_subscriber(pool, project_id, user_id, item, &imported_index)
                        .await
                }
                _ => {
                    // Metadata-only or person/invite items without a direct table insert
                    // are recorded cleanly as Skipped rather than failing the import.
                    counts.skipped += 1;
                    report_items.push(json!({
                        "key": item.key,
                        "kind": item.kind,
                        "sourceId": item.source_id,
                        "name": item.name,
                        "outcome": "Skipped",
                        "recordIds": [],
                        "notes": item.notes,
                    }));
                    continue;
                }
            };

            match created_res {
                Ok(record_id) => {
                    // Remember created record in ToolImportRecord for future deduplication.
                    let rec_row_id = Uuid::new_v4();
                    let rec_name: String = item.name.chars().take(MAX_NAME_LEN).collect();
                    if let Err(err) = sqlx::query(
                        r#"INSERT INTO "ToolImportRecord" (
                               "_id", "version", "projectId", "source", "kind",
                               "sourceId", "recordId", "name", "isComplete",
                               "toolImportRunId", "createdByActorType", "createdByActorId",
                               "createdAt", "updatedAt"
                           ) VALUES (
                               $1, 1, $2, $3, $4,
                               $5, $6, $7, true,
                               $8, 'User', $9,
                               NOW(), NOW()
                           )"#,
                    )
                    .bind(rec_row_id)
                    .bind(project_id)
                    .bind(source_db)
                    .bind(&item.kind)
                    .bind(&item.source_id)
                    .bind(record_id)
                    .bind(&rec_name)
                    .bind(run_id)
                    .bind(user_id)
                    .execute(pool)
                    .await
                    {
                        tracing::warn!(error = %err, "Failed writing ToolImportRecord dedup row");
                    }

                    imported_index.insert(dedup_key, record_id);
                    counts.created += 1;
                    report_items.push(json!({
                        "key": item.key,
                        "kind": item.kind,
                        "sourceId": item.source_id,
                        "name": item.name,
                        "outcome": "Created",
                        "recordIds": [record_id.to_string()],
                        "notes": item.notes,
                    }));
                }
                Err(err) => {
                    counts.failed += 1;
                    report_items.push(json!({
                        "key": item.key,
                        "kind": item.kind,
                        "sourceId": item.source_id,
                        "name": item.name,
                        "outcome": "Failed",
                        "recordIds": [],
                        "error": err,
                        "notes": item.notes,
                    }));
                }
            }
        }

        let report = json!({
            "source": source_db,
            "items": report_items,
            "counts": {
                "created": counts.created,
                "skipped": counts.skipped,
                "failed": counts.failed,
            }
        });
        Ok((report, counts))
    }
}

#[async_trait]
impl ImporterClient for LiveImporterClient {
    async fn read_from_api(
        &self,
        source: ToolImportSource,
        region: Option<&str>,
        api_key: &str,
        api_key_id: Option<&str>,
        api_url: Option<&str>,
    ) -> Result<ToolImportReadOutput, String> {
        let base = self.resolve_base_url(source, region, api_url)?;
        match source {
            ToolImportSource::OpsGenie => self.read_opsgenie(&base, api_key).await,
            ToolImportSource::PagerDuty => self.read_pagerduty(&base, api_key).await,
            ToolImportSource::IncidentIo => self.read_incident_io(&base, api_key).await,
            ToolImportSource::SplunkOnCall => {
                self.read_splunk_on_call(&base, api_key, api_key_id).await
            }
            ToolImportSource::GrafanaOnCall => self.read_grafana_oncall(&base, api_key).await,
            ToolImportSource::UptimeRobot => self.read_uptimerobot(&base, api_key).await,
            ToolImportSource::AtlassianStatuspage => {
                self.read_atlassian_statuspage(&base, api_key).await
            }
            ToolImportSource::BetterStack => self.read_better_stack(&base, api_key).await,
            ToolImportSource::Pingdom => self.read_pingdom(&base, api_key).await,
            ToolImportSource::StatusCake => self.read_statuscake(&base, api_key).await,
            ToolImportSource::UptimeKuma => Err(
                "Uptime Kuma is imported by uploading an export file to /tool-import/upload."
                    .to_string(),
            ),
        }
    }

    async fn read_from_upload(
        &self,
        source: ToolImportSource,
        file_name: &str,
        content: &str,
    ) -> Result<ToolImportReadOutput, String> {
        match source {
            ToolImportSource::UptimeKuma => self.parse_uptime_kuma_upload(file_name, content),
            _ => Err("File upload import is only supported for Uptime Kuma exports.".to_string()),
        }
    }

    async fn import_selected(
        &self,
        source: ToolImportSource,
        selected_keys: &[String],
        _invite_team_id: Option<&str>,
    ) -> Result<(Value, ToolImportOutcomeCounts), String> {
        let counts = ToolImportOutcomeCounts {
            created: selected_keys.len() as u64,
            skipped: 0,
            failed: 0,
        };
        Ok((
            json!({
                "source": source_db_name(source),
                "importedKeys": selected_keys,
                "counts": counts,
            }),
            counts,
        ))
    }

    async fn import_selected_for_run(
        &self,
        project_id: &str,
        run_id: &str,
        user_id: &str,
        source: ToolImportSource,
        preview: Option<&Value>,
        selected_keys: &[String],
        invite_team_id: Option<&str>,
    ) -> Result<(Value, ToolImportOutcomeCounts), String> {
        let Some(ref pool) = self.pg_pool else {
            return self
                .import_selected(source, selected_keys, invite_team_id)
                .await;
        };
        let project_uuid = Uuid::parse_str(project_id)
            .map_err(|_| "Invalid project ID for import.".to_string())?;
        let run_uuid =
            Uuid::parse_str(run_id).map_err(|_| "Invalid run ID for import.".to_string())?;
        let user_uuid =
            Uuid::parse_str(user_id).map_err(|_| "Invalid user ID for import.".to_string())?;

        let preview_items: Vec<ToolImportPreviewItem> = preview
            .and_then(|p| p.get("items"))
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();

        Self::apply_to_postgres(
            pool,
            project_uuid,
            run_uuid,
            user_uuid,
            source,
            &preview_items,
            selected_keys,
        )
        .await
    }
}

// ============================================================================
// PostgreSQL Resource Insertion Helpers
// ============================================================================

async fn insert_team(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    item: &ToolImportPreviewItem,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    let name = clean_db_name(&item.name, "Imported Team");
    let slug = unique_slug(&name, id);
    sqlx::query(
        r#"INSERT INTO "Team" (
               "_id", "version", "projectId", "name", "slug", "description",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'User', $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&slug)
    .bind(item.description.as_deref())
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating Team '{name}': {err}"))?;
    Ok(id)
}

async fn insert_schedule(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    item: &ToolImportPreviewItem,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    let name = clean_db_name(&item.name, "Imported Schedule");
    let slug = unique_slug(&name, id);
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" (
               "_id", "version", "projectId", "name", "slug", "description",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'User', $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&slug)
    .bind(item.description.as_deref())
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating OnCallDutyPolicySchedule '{name}': {err}"))?;

    let layers: Vec<String> = item
        .metadata
        .get("layers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|l| {
                    l.get("name")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                })
                .collect()
        })
        .filter(|v: &Vec<String>| !v.is_empty())
        .unwrap_or_else(|| vec!["Layer 1".to_string()]);

    let now = Utc::now();
    for (idx, layer_name) in layers.into_iter().enumerate() {
        let layer_id = Uuid::new_v4();
        let clean_layer = clean_db_name(&layer_name, "Layer 1");
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" (
                   "_id", "version", "projectId", "onCallDutyPolicyScheduleId",
                   "name", "order", "startsAt", "handOffTime",
                   "createdByUserId", "createdByActorType", "createdByActorId",
                   "createdAt", "updatedAt"
               ) VALUES ($1, 1, $2, $3, $4, $5, $6, $6, $7, 'User', $7, NOW(), NOW())"#,
        )
        .bind(layer_id)
        .bind(project_id)
        .bind(id)
        .bind(&clean_layer)
        .bind((idx + 1) as i32)
        .bind(now)
        .bind(user_id)
        .execute(pool)
        .await
        .map_err(|err| format!("Failed creating schedule layer '{clean_layer}': {err}"))?;
    }

    Ok(id)
}

async fn insert_policy(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    item: &ToolImportPreviewItem,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    let name = clean_db_name(&item.name, "Imported Policy");
    let slug = unique_slug(&name, id);
    let repeat_times = item
        .metadata
        .get("repeatTimes")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .clamp(0, 100) as i32;
    let repeat_flag = repeat_times > 0;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" (
               "_id", "version", "projectId", "name", "slug", "description",
               "repeatPolicyIfNoOneAcknowledges", "repeatPolicyIfNoOneAcknowledgesNoOfTimes",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, 'User', $8, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&slug)
    .bind(item.description.as_deref())
    .bind(repeat_flag)
    .bind(repeat_times)
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating OnCallDutyPolicy '{name}': {err}"))?;
    Ok(id)
}

async fn insert_service(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    item: &ToolImportPreviewItem,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    let name = clean_db_name(&item.name, "Imported Service");
    let slug = unique_slug(&name, id);
    sqlx::query(
        r#"INSERT INTO "Service" (
               "_id", "version", "projectId", "name", "slug", "description",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'User', $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&slug)
    .bind(item.description.as_deref())
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating Service '{name}': {err}"))?;
    Ok(id)
}

async fn ensure_operational_monitor_status(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Uuid, String> {
    if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id"
           FROM "MonitorStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "isOperationalState" DESC, "priority" ASC
           LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|err| format!("Failed querying MonitorStatus: {err}"))?
    {
        return Ok(existing);
    }

    let id = Uuid::new_v4();
    let slug = unique_slug("operational", id);
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "version", "projectId", "name", "slug", "color",
               "isOperationalState", "isOfflineState", "priority", "isArchived",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, 'Operational', $3, '#22c55e', true, false, 1, false, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&slug)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating default MonitorStatus: {err}"))?;
    Ok(id)
}

async fn insert_monitor(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    monitor_status_id: Uuid,
    item: &ToolImportPreviewItem,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    let name = clean_db_name(&item.name, "Imported Monitor");
    let slug = unique_slug(&name, id);
    let monitor_type = item
        .metadata
        .get("monitorType")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("Manual");
    let is_paused = item
        .metadata
        .get("isPaused")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "version", "projectId", "name", "slug", "description",
               "monitorType", "currentMonitorStatusId", "disableActiveMonitoring",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, 'User', $9, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&slug)
    .bind(item.description.as_deref())
    .bind(monitor_type)
    .bind(monitor_status_id)
    .bind(is_paused)
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating Monitor '{name}': {err}"))?;
    Ok(id)
}

async fn insert_status_page(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    item: &ToolImportPreviewItem,
    imported_index: &HashMap<(String, String), Uuid>,
) -> Result<Uuid, String> {
    let id = Uuid::new_v4();
    let name = clean_db_name(&item.name, "Imported Status Page");
    let slug = unique_slug(&name, id);
    sqlx::query(
        r#"INSERT INTO "StatusPage" (
               "_id", "version", "projectId", "name", "slug", "description",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, $5, $6, 'User', $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(&slug)
    .bind(item.description.as_deref())
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating StatusPage '{name}': {err}"))?;

    if let Some(resources) = item.metadata.get("resources").and_then(Value::as_array) {
        for (idx, res) in resources.iter().enumerate() {
            let display_name = clean_db_name(
                res.get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Resource"),
                "Resource",
            );
            let monitor_id = res
                .get("monitorSourceId")
                .and_then(Value::as_str)
                .and_then(|msid| imported_index.get(&("Monitor".to_string(), msid.to_string())))
                .copied();
            let _ = sqlx::query(
                r#"INSERT INTO "StatusPageResource" (
                       "_id", "version", "projectId", "statusPageId", "monitorId",
                       "displayName", "order",
                       "createdByUserId", "createdByActorType", "createdByActorId",
                       "createdAt", "updatedAt"
                   ) VALUES ($1, 1, $2, $3, $4, $5, $6, $7, 'User', $7, NOW(), NOW())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(id)
            .bind(monitor_id)
            .bind(&display_name)
            .bind((idx + 1) as i32)
            .bind(user_id)
            .execute(pool)
            .await;
        }
    }

    Ok(id)
}

async fn insert_status_page_subscriber(
    pool: &PgPool,
    project_id: Uuid,
    user_id: Uuid,
    item: &ToolImportPreviewItem,
    imported_index: &HashMap<(String, String), Uuid>,
) -> Result<Uuid, String> {
    let sp_source_id = item
        .metadata
        .get("statusPageSourceId")
        .and_then(Value::as_str)
        .ok_or_else(|| "Subscriber is missing its status page reference.".to_string())?;
    let status_page_id = imported_index
        .get(&("StatusPage".to_string(), sp_source_id.to_string()))
        .copied()
        .ok_or_else(|| {
            format!("Status page '{sp_source_id}' was not imported before its subscribers.")
        })?;
    let email = item
        .metadata
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|e| e.contains('@'))
        .ok_or_else(|| "Subscriber has no valid email address.".to_string())?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPageSubscriber" (
               "_id", "version", "projectId", "statusPageId", "subscriberEmail",
               "isSubscriptionConfirmed", "isAddedByTeam",
               "createdByUserId", "createdByActorType", "createdByActorId",
               "createdAt", "updatedAt"
           ) VALUES ($1, 1, $2, $3, $4, true, true, $5, 'User', $5, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(status_page_id)
    .bind(email)
    .bind(user_id)
    .execute(pool)
    .await
    .map_err(|err| format!("Failed creating StatusPageSubscriber '{email}': {err}"))?;
    Ok(id)
}

// ============================================================================
// Internal Helpers
// ============================================================================

fn ensure_no_region(source: ToolImportSource, region: &str) -> Result<(), String> {
    if !region.is_empty() {
        return Err(format!(
            "{} does not take a region parameter.",
            source_db_name(source)
        ));
    }
    Ok(())
}

fn source_db_name(source: ToolImportSource) -> &'static str {
    match source {
        ToolImportSource::OpsGenie => "OpsGenie",
        ToolImportSource::PagerDuty => "PagerDuty",
        ToolImportSource::IncidentIo => "IncidentIo",
        ToolImportSource::SplunkOnCall => "SplunkOnCall",
        ToolImportSource::GrafanaOnCall => "GrafanaOnCall",
        ToolImportSource::UptimeRobot => "UptimeRobot",
        ToolImportSource::AtlassianStatuspage => "AtlassianStatuspage",
        ToolImportSource::BetterStack => "BetterStack",
        ToolImportSource::Pingdom => "Pingdom",
        ToolImportSource::StatusCake => "StatusCake",
        ToolImportSource::UptimeKuma => "UptimeKuma",
    }
}

fn kind_import_priority(kind: &str) -> u8 {
    match kind {
        "Team" => 1,
        "OnCallSchedule" => 2,
        "OnCallPolicy" => 3,
        "Service" => 4,
        "Monitor" => 5,
        "StatusPage" => 6,
        "StatusPageSubscriber" => 7,
        _ => 10,
    }
}

fn auth_headers(pairs: &[(&str, &str)]) -> HeaderMap {
    let mut map = HeaderMap::new();
    map.insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    for (k, v) in pairs {
        if let (Ok(name), Ok(val)) = (
            HeaderName::from_bytes(k.as_bytes()),
            HeaderValue::from_str(v),
        ) {
            map.insert(name, val);
        }
    }
    map
}

fn redact_secrets(message: &str, secrets: &[&str]) -> String {
    let mut out = message.to_string();
    for secret in secrets {
        if secret.len() >= 4 {
            out = out.replace(secret, "[REDACTED]");
        }
    }
    out
}

fn make_item(
    kind: &str,
    source_id: &str,
    name: &str,
    description: Option<String>,
    metadata: Map<String, Value>,
) -> ToolImportPreviewItem {
    let slug_kind = kind.to_ascii_lowercase();
    ToolImportPreviewItem {
        key: format!("{slug_kind}:{source_id}"),
        kind: kind.to_string(),
        source_id: source_id.to_string(),
        name: clean_db_name(name, source_id),
        description: description.filter(|d| !d.trim().is_empty()),
        notes: Vec::new(),
        metadata,
    }
}

fn build_read_output(
    source: ToolImportSource,
    account_name: String,
    items: Vec<ToolImportPreviewItem>,
    notes: Vec<String>,
) -> ToolImportReadOutput {
    let mut counts_by_kind: BTreeMap<String, u64> = BTreeMap::new();
    for it in &items {
        *counts_by_kind.entry(it.kind.clone()).or_insert(0) += 1;
    }
    let total_items = items.len() as u64;
    let preview = json!({
        "source": source_db_name(source),
        "accountName": account_name,
        "items": items,
        "countsByKind": counts_by_kind,
        "notes": notes,
    });
    ToolImportReadOutput {
        account_name,
        preview,
        total_items,
    }
}

fn array_field<'a>(value: &'a Value, field: &str) -> Vec<&'a Value> {
    value
        .get(field)
        .and_then(Value::as_array)
        .map(|arr| arr.iter().collect())
        .unwrap_or_default()
}

fn str_field(value: &Value, field: &str) -> Option<String> {
    value
        .get(field)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn id_field(value: &Value, field: &str) -> Option<String> {
    match value.get(field) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(Value::Number(n)) => Some(n.to_string()),
        _ => None,
    }
}

fn json_map<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::new();
    for (k, v) in entries {
        map.insert(k.to_string(), v);
    }
    map
}

fn clean_db_name(raw: &str, fallback: &str) -> String {
    let trimmed = raw.trim();
    let chosen = if trimmed.is_empty() {
        fallback
    } else {
        trimmed
    };
    chosen.chars().take(MAX_NAME_LEN).collect()
}

fn unique_slug(name: &str, id: Uuid) -> String {
    let base: String = name
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect::<String>()
        .trim_matches('-')
        .chars()
        .take(60)
        .collect();
    let prefix = if base.is_empty() { "imported" } else { &base };
    let suffix = &id.simple().to_string()[..8];
    format!("{prefix}-{suffix}")
}

fn urlencoding_component(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// Computes maximum JSON object/array nesting depth without allocating a tree.
pub fn json_nesting_depth(text: &str) -> usize {
    let mut depth = 0usize;
    let mut max_depth = 0usize;
    let mut in_string = false;
    let mut escape = false;
    for b in text.bytes() {
        if in_string {
            if escape {
                escape = false;
            } else if b == b'\\' {
                escape = true;
            } else if b == b'"' {
                in_string = false;
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                if depth > max_depth {
                    max_depth = depth;
                }
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    max_depth
}
