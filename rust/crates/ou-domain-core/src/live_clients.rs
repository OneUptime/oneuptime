//! Production external-service clients for `ControllerProber` and `CloudConnectionClient` (`#14036`):
//! - `LiveControllerProber`: live Meraki HTTP organization probe for `test_connection`,
//!   and `PgJobQueue` (`NetworkControllerConnection:Read`) job enqueue for `read_now`.
//! - `LiveCloudConnectionClient`: provider credential/config validation + endpoint connectivity
//!   probe for `test_connection`, and `PgJobQueue` (`CloudConnection:Read`) job enqueue for `read_now`.

use crate::cloud_parity::normalize_cloud_provider;
use crate::state::{CloudConnectionClient, ControllerProber};
use crate::DomainError;
use async_trait::async_trait;
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::{Duration, Instant};
use tokio::sync::OnceCell;
use uuid::Uuid;

/// Default Meraki Dashboard API v1 base URL.
pub const DEFAULT_MERAKI_API_BASE_URL: &str = "https://api.meraki.com/api/v1";

/// Queue name consumed by `ou-workers` for immediate network controller reads.
pub const NETWORK_CONTROLLER_READ_QUEUE: &str = "NetworkControllerConnection:Read";

/// Queue name consumed by `ou-workers` for immediate cloud connection reads.
pub const CLOUD_CONNECTION_READ_QUEUE: &str = "CloudConnection:Read";

const PROBE_TIMEOUT: Duration = Duration::from_secs(15);

fn build_http_client() -> Result<reqwest::Client, String> {
    ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .timeout(PROBE_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|e| format!("HTTP client initialization failed: {e}"))
}

fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        let s = secret.trim();
        if s.len() >= 4 {
            out = out.replace(s, "[REDACTED]");
        }
    }
    out
}

fn elapsed_ms(started: Instant) -> u64 {
    u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// Live `ControllerProber` backed by `reqwest` (Meraki API v1) and `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveControllerProber {
    pool: PgPool,
    http: Result<reqwest::Client, String>,
    meraki_base_url: String,
    schema_ready: OnceCell<()>,
}

impl LiveControllerProber {
    /// Creates a production `LiveControllerProber` targeting `DEFAULT_MERAKI_API_BASE_URL`.
    pub fn new(pool: PgPool) -> Self {
        Self::with_meraki_base_url(pool, DEFAULT_MERAKI_API_BASE_URL)
    }

    /// Creates a `LiveControllerProber` pointing at a custom Meraki API base URL (for testing).
    pub fn with_meraki_base_url(pool: PgPool, meraki_base_url: impl Into<String>) -> Self {
        Self {
            pool,
            http: build_http_client(),
            meraki_base_url: meraki_base_url.into().trim_end_matches('/').to_string(),
            schema_ready: OnceCell::new(),
        }
    }

    async fn ensure_jobs_schema(&self) -> Result<(), DomainError> {
        self.schema_ready
            .get_or_try_init(|| async {
                PgJobQueue::new(self.pool.clone())
                    .ensure_schema()
                    .await
                    .map_err(|e| {
                        DomainError::ServiceUnavailable(format!(
                            "Could not initialize job queue schema: {e}"
                        ))
                    })
            })
            .await
            .copied()
    }

    async fn extract_meraki_api_key(&self, payload: &Value) -> Result<Option<String>, DomainError> {
        let direct = payload
            .get("secrets")
            .and_then(|s| s.get("apiKey"))
            .or_else(|| payload.get("apiKey"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        if direct.is_some() {
            return Ok(direct);
        }
        if let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) {
            if let Ok(cid) = Uuid::parse_str(cid_raw.trim()) {
                let stored: Option<Value> = sqlx::query_scalar(
                    r#"SELECT "secrets" FROM "NetworkControllerConnection"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(cid)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| {
                    DomainError::ServiceUnavailable(format!(
                        "Could not read saved network controller connection: {e}"
                    ))
                })?
                .flatten();
                let key = stored
                    .as_ref()
                    .and_then(|s| s.get("apiKey"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                return Ok(key);
            }
        }
        Ok(None)
    }
}

#[async_trait]
impl ControllerProber for LiveControllerProber {
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError> {
        let started = Instant::now();
        let Some(api_key) = self.extract_meraki_api_key(payload).await? else {
            return Ok(json!({
                "provider": "Meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": "Meraki API key is required.",
                "durationMs": 0,
            }));
        };

        let url = format!("{}/organizations", self.meraki_base_url);
        let http = match self.http.as_ref() {
            Ok(client) => client,
            Err(err) => {
                return Ok(json!({
                    "provider": "Meraki",
                    "status": "fail",
                    "failureKind": "network",
                    "message": format!("Could not initialize Meraki HTTP client: {err}"),
                    "durationMs": elapsed_ms(started),
                }));
            }
        };
        let resp = match http
            .get(&url)
            .header("X-Cisco-Meraki-API-Key", &api_key)
            .header("Accept", "application/json")
            .send()
            .await
        {
            Ok(r) => r,
            Err(err) => {
                let msg = scrub_secrets(&err.to_string(), &[&api_key]);
                return Ok(json!({
                    "provider": "Meraki",
                    "status": "fail",
                    "failureKind": "network",
                    "message": format!("Could not reach Meraki API: {msg}"),
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let status = resp.status();
        let duration_ms = elapsed_ms(started);
        if status.is_success() {
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let org_count = body.as_array().map(Vec::len).unwrap_or(0);
            return Ok(json!({
                "provider": "Meraki",
                "status": "ok",
                "organizationCount": org_count,
                "message": format!("Connected to Meraki ({org_count} organization(s) visible)."),
                "durationMs": duration_ms,
            }));
        }
        if status.as_u16() == 401 || status.as_u16() == 403 {
            return Ok(json!({
                "provider": "Meraki",
                "status": "fail",
                "failureKind": "auth",
                "message": "Meraki rejected the API key. Check that the key is active and has read access.",
                "durationMs": duration_ms,
            }));
        }
        Ok(json!({
            "provider": "Meraki",
            "status": "fail",
            "failureKind": "network",
            "message": format!("Meraki API returned HTTP {}.", status.as_u16()),
            "durationMs": duration_ms,
        }))
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        self.ensure_jobs_schema().await?;
        let queue = PgJobQueue::new(self.pool.clone());
        let mut job = EnqueueJob::new(
            NETWORK_CONTROLLER_READ_QUEUE,
            json!({
                "networkControllerConnectionId": connection_id,
                "projectId": project_id,
            }),
        );
        job.idempotency_key = Some(format!(
            "network-controller-read:{}",
            connection_id.trim().to_ascii_lowercase()
        ));
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue network controller read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }
}

/// Live `CloudConnectionClient` backed by `reqwest` + `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveCloudConnectionClient {
    pool: PgPool,
    http: Result<reqwest::Client, String>,
    probe_override_url: Option<String>,
    schema_ready: OnceCell<()>,
}

impl LiveCloudConnectionClient {
    /// Creates a production `LiveCloudConnectionClient`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            http: build_http_client(),
            probe_override_url: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Overrides the probe HTTP endpoint URL (used in automated tests with a local server).
    #[must_use]
    pub fn with_probe_override_url(mut self, url: impl Into<String>) -> Self {
        self.probe_override_url = Some(url.into());
        self
    }

    async fn ensure_jobs_schema(&self) -> Result<(), DomainError> {
        self.schema_ready
            .get_or_try_init(|| async {
                PgJobQueue::new(self.pool.clone())
                    .ensure_schema()
                    .await
                    .map_err(|e| {
                        DomainError::ServiceUnavailable(format!(
                            "Could not initialize job queue schema: {e}"
                        ))
                    })
            })
            .await
            .copied()
    }
}

fn validate_cloud_test_settings(
    provider: &str,
    config: &Value,
    secrets: &Value,
) -> Result<(String, Vec<String>), String> {
    match provider {
        "aws" => {
            let role_arn = config
                .get("roleArn")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let access_key = secrets
                .get("accessKeyId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let secret_key = secrets
                .get("secretAccessKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !role_arn.is_empty() {
                if !role_arn.starts_with("arn:aws")
                    || !role_arn.contains(":iam::")
                    || !role_arn.contains(":role/")
                {
                    return Err(
                        "Enter a valid AWS IAM role ARN (for example, arn:aws:iam::123456789012:role/OneUptimeReadOnly)."
                            .to_string(),
                    );
                }
                return Ok((
                    "https://sts.amazonaws.com/?Action=GetCallerIdentity&Version=2011-06-15"
                        .to_string(),
                    Vec::new(),
                ));
            }
            if access_key.is_empty() || secret_key.is_empty() {
                return Err(
                    "Provide an AWS IAM role ARN or both an access key ID and secret access key."
                        .to_string(),
                );
            }
            Ok((
                "https://sts.amazonaws.com/?Action=GetCallerIdentity&Version=2011-06-15"
                    .to_string(),
                vec![secret_key.to_string()],
            ))
        }
        "azure" => {
            let tenant_id = config
                .get("tenantId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let client_id = config
                .get("clientId")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let client_secret = secrets
                .get("clientSecret")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if Uuid::parse_str(tenant_id).is_err() {
                return Err("Enter a valid Azure tenant ID (UUID).".to_string());
            }
            if Uuid::parse_str(client_id).is_err() {
                return Err("Enter a valid Azure application (client) ID (UUID).".to_string());
            }
            if client_secret.is_empty() {
                return Err("Enter the Azure client secret.".to_string());
            }
            Ok((
                format!(
                    "https://login.microsoftonline.com/{tenant_id}/v2.0/.well-known/openid-configuration"
                ),
                vec![client_secret.to_string()],
            ))
        }
        "gcp" => {
            let sa_raw = secrets
                .get("serviceAccountKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if sa_raw.is_empty() {
                return Err("Paste the Google Cloud service account JSON key.".to_string());
            }
            let parsed: Value = serde_json::from_str(sa_raw)
                .map_err(|_| "Service account key must be valid JSON.".to_string())?;
            let email = parsed
                .get("client_email")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            let pkey = parsed
                .get("private_key")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if email.is_empty() || pkey.is_empty() {
                return Err(
                    "Service account JSON must include client_email and private_key.".to_string(),
                );
            }
            Ok((
                "https://oauth2.googleapis.com/token".to_string(),
                vec![pkey.to_string()],
            ))
        }
        _ => Err("Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string()),
    }
}

#[async_trait]
impl CloudConnectionClient for LiveCloudConnectionClient {
    async fn test_connection(&self, payload: &Value) -> Result<Value, DomainError> {
        let started = Instant::now();
        let raw_provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("");
        let Some(provider) = normalize_cloud_provider(raw_provider) else {
            return Ok(json!({
                "provider": raw_provider,
                "status": "fail",
                "failureKind": "settings",
                "message": "Choose a supported cloud provider: AWS, Azure, or Google Cloud.",
                "durationMs": 0,
            }));
        };
        let config = payload.get("config").unwrap_or(&Value::Null);
        let secrets = payload.get("secrets").unwrap_or(&Value::Null);
        let (default_url, secret_values) =
            match validate_cloud_test_settings(provider, config, secrets) {
                Ok(v) => v,
                Err(msg) => {
                    return Ok(json!({
                        "provider": provider,
                        "status": "fail",
                        "failureKind": "settings",
                        "message": msg,
                        "durationMs": 0,
                    }));
                }
            };

        let probe_url = self.probe_override_url.as_deref().unwrap_or(&default_url);
        let secret_refs: Vec<&str> = secret_values.iter().map(String::as_str).collect();
        let http = match self.http.as_ref() {
            Ok(client) => client,
            Err(err) => {
                return Ok(json!({
                    "provider": provider,
                    "status": "fail",
                    "failureKind": "network",
                    "message": format!("Could not initialize cloud HTTP client: {err}"),
                    "durationMs": elapsed_ms(started),
                }));
            }
        };
        match http.get(probe_url).send().await {
            Ok(resp) => {
                let code = resp.status().as_u16();
                let duration_ms = elapsed_ms(started);
                if resp.status().is_success() || (provider == "aws" && code == 403) {
                    Ok(json!({
                        "provider": provider,
                        "status": "ok",
                        "message": format!("Validated {provider} settings and reached provider endpoint."),
                        "durationMs": duration_ms,
                    }))
                } else {
                    Ok(json!({
                        "provider": provider,
                        "status": "fail",
                        "failureKind": if code == 401 || code == 403 { "auth" } else { "network" },
                        "message": format!("Cloud provider endpoint returned HTTP {code}."),
                        "durationMs": duration_ms,
                    }))
                }
            }
            Err(err) => {
                let msg = scrub_secrets(&err.to_string(), &secret_refs);
                Ok(json!({
                    "provider": provider,
                    "status": "fail",
                    "failureKind": "network",
                    "message": format!("Could not reach {provider} endpoint: {msg}"),
                    "durationMs": elapsed_ms(started),
                }))
            }
        }
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        self.ensure_jobs_schema().await?;
        let queue = PgJobQueue::new(self.pool.clone());
        let mut job = EnqueueJob::new(
            CLOUD_CONNECTION_READ_QUEUE,
            json!({
                "cloudConnectionId": connection_id,
                "projectId": project_id,
            }),
        );
        job.idempotency_key = Some(format!(
            "cloud-connection-read:{}",
            connection_id.trim().to_ascii_lowercase()
        ));
        let job_id = queue.enqueue(&job).await.map_err(|e| {
            DomainError::ServiceUnavailable(format!("Could not queue cloud connection read: {e}"))
        })?;
        Ok(json!({
            "queued": true,
            "connectionId": connection_id,
            "jobId": job_id,
        }))
    }

    async fn run_ai_access_test(
        &self,
        _project_id: &str,
        _resource_type: &str,
        _resource_id: &str,
    ) -> Result<Vec<Value>, DomainError> {
        Err(DomainError::BadData(
            crate::not_served::AI_ACCESS_TEST_NOT_SERVED_MESSAGE.to_string(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_scrubbing_redacts_api_keys() {
        let scrubbed = scrub_secrets(
            "request failed with key super-secret-key-1234",
            &["super-secret-key-1234"],
        );
        assert!(!scrubbed.contains("super-secret-key-1234"));
        assert!(scrubbed.contains("[REDACTED]"));
    }

    #[test]
    fn cloud_settings_validation_rejects_malformed_aws_azure_gcp() {
        assert!(
            validate_cloud_test_settings("aws", &json!({ "roleArn": "bad" }), &json!({})).is_err()
        );
        assert!(validate_cloud_test_settings(
            "aws",
            &json!({ "roleArn": "arn:aws:iam::123456789012:role/OneUptime" }),
            &json!({})
        )
        .is_ok());
        assert!(validate_cloud_test_settings(
            "azure",
            &json!({ "tenantId": "bad", "clientId": "11111111-1111-4111-8111-111111111111" }),
            &json!({ "clientSecret": "sec" })
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({ "serviceAccountKey": "{}" })
        )
        .is_err());
        assert!(validate_cloud_test_settings(
            "gcp",
            &json!({}),
            &json!({ "serviceAccountKey": r#"{"client_email":"sa@p.iam.gserviceaccount.com","private_key":"-----BEGIN PRIVATE KEY-----\nabc"}"# })
        )
        .is_ok());
    }
}
