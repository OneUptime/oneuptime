//! Reference in-memory `DataSourceExecutor`, `OAuthProvider`, and `HealthProbe`.

use super::*;

/// Reference in-memory `DataSourceExecutor`.
#[derive(Debug, Default)]
pub struct InMemoryDataSourceExecutor {
    /// Optional error message to simulate failed connectivity test.
    pub fail_test_message: RwLock<Option<String>>,
}

#[async_trait]
impl DataSourceExecutor for InMemoryDataSourceExecutor {
    async fn test_connection(&self, source: &DataSourceRecord) -> Result<(), String> {
        if let Some(msg) = self.fail_test_message.read().clone() {
            return Err(msg);
        }
        if source.endpoint.trim().is_empty() {
            return Err("Data source endpoint URL is empty.".to_string());
        }
        Ok(())
    }

    async fn execute_query(
        &self,
        req: DataSourceQueryRequest<'_>,
    ) -> Result<DataSourceQueryResult, String> {
        let source_name = req.source.map_or("project-metrics", |s| s.name.as_str());
        let result = if req.result_kind == "Table" {
            json!({
                "columns": [
                    { "key": "timestamp", "title": "timestamp", "type": "Date" },
                    { "key": "source", "title": "source", "type": "Text" },
                    { "key": "query", "title": "query", "type": "Text" },
                    { "key": "value", "title": "value", "type": "Number" }
                ],
                "rows": [{
                    "timestamp": req.start_date.to_rfc3339(),
                    "source": source_name,
                    "query": req.query,
                    "value": 1.0
                }],
                "truncated": false
            })
        } else {
            json!({
                "data": [
                    {
                        "timestamp": req.start_date.to_rfc3339(),
                        "value": 1.0,
                        "attributes": { "source": source_name }
                    },
                    {
                        "timestamp": req.end_date.to_rfc3339(),
                        "value": 1.0,
                        "attributes": { "source": source_name }
                    }
                ],
                "truncated": false
            })
        };
        Ok(DataSourceQueryResult {
            result_kind: req.result_kind.to_string(),
            result: result.into(),
            narrowed_service_ids: req.service_ids.map(<[String]>::to_vec),
            narrowed_series_labels: req.series_labels.cloned(),
        })
    }
}

/// Reference in-memory `OAuthProvider` for Zoom, Google Meet, and Microsoft Teams.
#[derive(Debug, Default)]
pub struct InMemoryOAuthProvider;

#[async_trait]
impl OAuthProvider for InMemoryOAuthProvider {
    async fn authorize_url(&self, provider: &str, state_token: &str) -> Result<String, String> {
        let base = match provider {
            "zoom" => "https://zoom.us/oauth/authorize",
            "google-meet" => "https://accounts.google.com/o/oauth2/v2/auth",
            "microsoft-teams" => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
            other => return Err(format!("Unsupported video call provider: {other}")),
        };
        Ok(format!("{base}?response_type=code&state={state_token}"))
    }

    async fn handle_callback(
        &self,
        provider: &str,
        code: &str,
        state_token: Option<&str>,
    ) -> Result<Value, String> {
        if code.trim().is_empty() {
            return Err("Authorization code is required.".to_string());
        }
        Ok(json!({
            "connected": true,
            "provider": provider,
            "state": state_token,
            "connectionId": Uuid::new_v4().to_string()
        }))
    }

    async fn handle_webhook_event(&self, provider: &str, payload: &Value) -> Result<Value, String> {
        let event_type = payload
            .get("event")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        if provider == "zoom" && event_type == "endpoint.url_validation" {
            let plain_token = payload
                .pointer("/payload/plainToken")
                .and_then(Value::as_str)
                .unwrap_or("");
            return Ok(json!({
                "plainToken": plain_token,
                "encryptedToken": hex::encode(ou_crypto::derive_purpose_key("zoom-webhook-secret", plain_token))
            }));
        }
        Ok(json!({
            "received": true,
            "provider": provider,
            "event": event_type
        }))
    }
}

/// Reference in-memory `HealthProbe` with controllable latency, failures, and call counters.
#[derive(Debug, Default)]
pub struct InMemoryHealthProbe {
    /// Simulated Postgres error (`None` = healthy).
    pub postgres_error: RwLock<Option<String>>,
    /// Simulated Valkey error (`None` = healthy).
    pub valkey_error: RwLock<Option<String>>,
    /// Simulated ClickHouse error (`None` = healthy). Intentionally NOT checked by `check_ready`!
    pub clickhouse_error: RwLock<Option<String>>,
    /// Simulated live check error.
    pub live_error: RwLock<Option<String>>,
    /// Optional delay on `check_ready` (ms) to exercise single-flight and 3500ms timeout.
    pub ready_delay_ms: RwLock<u64>,
    /// Invocation counters keyed by probe name.
    pub call_counts: RwLock<HashMap<String, u64>>,
}

impl InMemoryHealthProbe {
    /// Returns how many times `probe` was executed.
    pub fn calls(&self, probe: &str) -> u64 {
        self.call_counts.read().get(probe).copied().unwrap_or(0)
    }

    pub(in super::super) fn bump(&self, probe: &str) {
        let mut guard = self.call_counts.write();
        let entry = guard.entry(probe.to_string()).or_insert(0);
        *entry = entry.saturating_add(1);
    }
}

#[async_trait]
impl HealthProbe for InMemoryHealthProbe {
    async fn check_ready(&self) -> Result<(), String> {
        self.bump("ready");
        let delay = *self.ready_delay_ms.read();
        if delay > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(delay)).await;
        }
        // Readiness checks Postgres + Valkey, intentionally omitting ClickHouse!
        if let Some(err) = self.postgres_error.read().clone() {
            return Err(err);
        }
        if let Some(err) = self.valkey_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_live(&self) -> Result<(), String> {
        self.bump("live");
        if let Some(err) = self.live_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_database(&self) -> Result<(), String> {
        self.bump("database");
        if let Some(err) = self.postgres_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_global_cache(&self) -> Result<(), String> {
        self.bump("global-cache");
        if let Some(err) = self.valkey_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }

    async fn check_analytics_database(&self) -> Result<(), String> {
        self.bump("analytics-database");
        if let Some(err) = self.clickhouse_error.read().clone() {
            return Err(err);
        }
        Ok(())
    }
}
