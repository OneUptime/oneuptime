use super::*;

/// Live `ControllerProber` backed by `reqwest` (Meraki API v1) and `ou_jobs::PgJobQueue`.
#[derive(Debug)]
pub struct LiveControllerProber {
    pub(super) pool: PgPool,
    pub(super) http: Result<reqwest::Client, String>,
    pub(super) meraki_base_url: Option<String>,
    pub(super) encryption_secret: Option<String>,
    pub(super) previous_encryption_secret: Option<String>,
    pub(super) schema_ready: OnceCell<()>,
}

impl LiveControllerProber {
    /// Creates a production `LiveControllerProber` resolving Meraki URLs from `config.region`.
    pub fn new(pool: PgPool) -> Self {
        Self {
            pool,
            http: build_http_client(),
            meraki_base_url: None,
            encryption_secret: None,
            previous_encryption_secret: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Creates a `LiveControllerProber` pointing at a custom Meraki API base URL (for testing).
    pub fn with_meraki_base_url(pool: PgPool, meraki_base_url: impl Into<String>) -> Self {
        Self {
            pool,
            http: build_http_client(),
            meraki_base_url: Some(meraki_base_url.into().trim_end_matches('/').to_string()),
            encryption_secret: None,
            previous_encryption_secret: None,
            schema_ready: OnceCell::new(),
        }
    }

    /// Supplies encryption secrets for decrypting stored `NetworkControllerConnection.secrets`.
    #[must_use]
    pub fn with_encryption_secrets(
        mut self,
        primary: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        self.encryption_secret = Some(primary.into());
        self.previous_encryption_secret = previous;
        self
    }

    pub(super) async fn ensure_jobs_schema(&self) -> Result<(), DomainError> {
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

    pub(super) async fn load_saved_meraki(
        &self,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        primary_secret: Option<&str>,
        previous_secret: Option<&str>,
    ) -> Result<Option<(String, Map<String, Value>, Map<String, Value>)>, DomainError> {
        let row = if let Some(pid) = project_id {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .bind(pid)
            .fetch_optional(&self.pool)
            .await
        } else {
            sqlx::query(
                r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "NetworkControllerConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(connection_id)
            .fetch_optional(&self.pool)
            .await
        }
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read saved network controller connection: {e}"
            ))
        })?;

        let Some(row) = row else {
            return Ok(None);
        };
        let provider: String = row.try_get("provider").unwrap_or_default();
        let cfg_val: Option<Value> = row.try_get("config").unwrap_or(None);
        let secrets_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
        let cfg = parse_optional_object(cfg_val.as_ref());
        let secrets = match secrets_raw.as_deref() {
            Some(raw) => decrypt_secrets_text(raw, primary_secret, previous_secret)?,
            None => Map::new(),
        };
        Ok(Some((provider, cfg, secrets)))
    }

    async fn resolve_meraki_test_inputs(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Result<(Map<String, Value>, Map<String, Value>), Value>, DomainError> {
        let primary_secret = ctx
            .encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.encryption_secret.as_deref());
        let previous_secret = ctx
            .previous_encryption_secret
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or(self.previous_encryption_secret.as_deref());
        let scoped_project_id = ctx
            .project_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .and_then(|s| Uuid::parse_str(s).ok());

        let incoming_config = parse_optional_object(payload.get("config"));
        let incoming_secrets = parse_optional_object(payload.get("secrets"));

        let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) else {
            return Ok(Ok((incoming_config, incoming_secrets)));
        };

        let cid = Uuid::parse_str(cid_raw.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let Some((_provider, stored_cfg, stored_secrets)) = self
            .load_saved_meraki(cid, scoped_project_id, primary_secret, previous_secret)
            .await?
        else {
            return Err(DomainError::NotFound(
                "Network controller connection not found.".to_string(),
            ));
        };
        // Refuse changing organizationId or region on a saved connection.
        let stored_org = str_field(&stored_cfg, "organizationId");
        let incoming_org = str_field(&incoming_config, "organizationId");
        if !incoming_org.is_empty() && !stored_org.is_empty() && incoming_org != stored_org {
            return Ok(Err(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": MERAKI_SAVED_SCOPE_CHANGED_MESSAGE,
                "organizations": [],
                "durationMs": 0,
            })));
        }
        let stored_region = meraki_region_spec(str_field(&stored_cfg, "region"))
            .map(|r| r.key)
            .unwrap_or("global");
        let incoming_region_raw = str_field(&incoming_config, "region");
        if !incoming_region_raw.is_empty() {
            let Some(incoming_region) = meraki_region_spec(incoming_region_raw) else {
                return Ok(Err(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": format!("Unsupported Meraki dashboard region \"{incoming_region_raw}\"."),
                    "organizations": [],
                    "durationMs": 0,
                })));
            };
            if incoming_region.key != stored_region {
                return Ok(Err(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "settings",
                    "message": MERAKI_SAVED_SCOPE_CHANGED_MESSAGE,
                    "organizations": [],
                    "durationMs": 0,
                })));
            }
        }
        Ok(Ok((
            merge_settings_map(&stored_cfg, &incoming_config),
            merge_secrets_map(&stored_secrets, &incoming_secrets),
        )))
    }
}

struct MerakiOrg {
    id: String,
    name: String,
    api_enabled: bool,
}

fn parse_meraki_organizations(body: &Value) -> Vec<MerakiOrg> {
    let raw_orgs = body.as_array().cloned().unwrap_or_default();
    let mut orgs: Vec<MerakiOrg> = Vec::new();
    for item in raw_orgs {
        let id = item
            .get("id")
            .and_then(|v| {
                v.as_str()
                    .map(str::to_string)
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
            })
            .unwrap_or_default();
        let id = id.trim().to_string();
        if id.is_empty() {
            continue;
        }
        let name = item
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&id)
            .to_string();
        let api_enabled = item
            .get("api")
            .and_then(|a| a.get("enabled"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        orgs.push(MerakiOrg {
            id,
            name,
            api_enabled,
        });
    }
    orgs
}

struct MerakiOrgProbe<'a> {
    http: &'a reqwest::Client,
    base_url: &'a str,
    api_key: &'a str,
    allowed_domain: &'a str,
    override_host: Option<&'a str>,
    started: Instant,
}

async fn probe_meraki_organization(
    probe: &MerakiOrgProbe<'_>,
    org: &MerakiOrg,
    listed_orgs: Vec<Value>,
) -> Value {
    let encoded_org = percent_encoding::utf8_percent_encode(&org.id, RFC3986_UNRESERVED_PATH_SEG);
    let networks_url = format!(
        "{}/organizations/{encoded_org}/networks?perPage=1000",
        probe.base_url
    );
    let network_count = match meraki_count_paginated(
        probe.http,
        &networks_url,
        probe.api_key,
        probe.allowed_domain,
        probe.override_host,
    )
    .await
    {
        Ok(n) => n,
        Err((err_code, msg)) => {
            let kind = match err_code {
                401 | 403 => "permission",
                429 => "rate-limited",
                _ => "unavailable",
            };
            return json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": kind,
                "message": format!("Could not read networks for \"{}\": {msg}", org.name),
                "organizationId": org.id,
                "organizations": listed_orgs,
                "durationMs": elapsed_ms(probe.started),
            });
        }
    };

    let appliances_url = format!(
        "{}/organizations/{encoded_org}/devices?perPage=1000&productTypes[]=appliance",
        probe.base_url
    );
    let appliance_count = match meraki_count_paginated(
        probe.http,
        &appliances_url,
        probe.api_key,
        probe.allowed_domain,
        probe.override_host,
    )
    .await
    {
        Ok(n) => n,
        Err((err_code, msg)) => {
            let kind = match err_code {
                401 | 403 => "permission",
                429 => "rate-limited",
                _ => "unavailable",
            };
            return json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": kind,
                "message": format!("Could not read appliances for \"{}\": {msg}", org.name),
                "organizationId": org.id,
                "organizations": listed_orgs,
                "networkCount": network_count,
                "durationMs": elapsed_ms(probe.started),
            });
        }
    };

    let (status, message) = if network_count == 0 {
        (
            "warn",
            format!(
                "Connected to \"{}\" ({} networks, {} appliances). No networks were found yet.",
                org.name, network_count, appliance_count
            ),
        )
    } else if appliance_count == 0 {
        (
            "warn",
            format!(
                "Connected to \"{}\" ({} networks, no MX/Z appliances found for traffic usage).",
                org.name, network_count
            ),
        )
    } else {
        (
            "pass",
            format!(
                "Connected to \"{}\" ({} networks, {} appliances).",
                org.name, network_count, appliance_count
            ),
        )
    };

    json!({
        "provider": "meraki",
        "status": status,
        "message": message,
        "organizations": listed_orgs,
        "organizationId": org.id,
        "networkCount": network_count,
        "applianceCount": appliance_count,
        "durationMs": elapsed_ms(probe.started),
    })
}

#[async_trait]
impl ControllerProber for LiveControllerProber {
    async fn test_connection(
        &self,
        ctx: &ConnectionTestContext,
        payload: &Value,
    ) -> Result<Value, DomainError> {
        let started = Instant::now();
        let (merged_config, merged_secrets) =
            match self.resolve_meraki_test_inputs(ctx, payload).await? {
                Ok(pair) => pair,
                Err(early_response) => return Ok(early_response),
            };

        let raw_provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("meraki");
        if !raw_provider.is_empty() && !raw_provider.eq_ignore_ascii_case("meraki") {
            return Ok(json!({
                "provider": raw_provider.to_ascii_lowercase(),
                "status": "fail",
                "failureKind": "settings",
                "message": "Only Cisco Meraki connections are supported.",
                "organizations": [],
                "durationMs": 0,
            }));
        }

        let region_raw = str_field(&merged_config, "region");
        let Some(region_spec) = meraki_region_spec(region_raw) else {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": format!("Unsupported Meraki dashboard region \"{region_raw}\"."),
                "organizations": [],
                "durationMs": 0,
            }));
        };

        let api_key = str_field(&merged_secrets, "apiKey").to_string();
        let api_key = if api_key.is_empty() {
            payload
                .get("apiKey")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("")
                .to_string()
        } else {
            api_key
        };

        if api_key.is_empty() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "settings",
                "message": "Meraki API key is required.",
                "organizations": [],
                "durationMs": 0,
            }));
        }

        let base_url = self
            .meraki_base_url
            .as_deref()
            .unwrap_or(region_spec.api_base_url);
        let override_host = self
            .meraki_base_url
            .as_deref()
            .and_then(|u| Url::parse(u).ok())
            .and_then(|u| u.host_str().map(str::to_string));

        let http = match self.http.as_ref() {
            Ok(client) => client,
            Err(err) => {
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not initialize Meraki HTTP client: {err}"),
                    "organizations": [],
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let orgs_url = format!("{base_url}/organizations");
        let resp = match meraki_get_following_safe_redirects(
            http,
            &orgs_url,
            &api_key,
            region_spec.allowed_domain,
            override_host.as_deref(),
        )
        .await
        {
            Ok(r) => r,
            Err(msg) => {
                return Ok(json!({
                    "provider": "meraki",
                    "status": "fail",
                    "failureKind": "unavailable",
                    "message": format!("Could not reach Meraki API: {msg}"),
                    "organizations": [],
                    "durationMs": elapsed_ms(started),
                }));
            }
        };

        let code = resp.status().as_u16();
        if code == 401 || code == 403 {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "authentication",
                "message": "Meraki rejected the API key. Check that the key is active, has read access, and matches the chosen dashboard region.",
                "remediation": "Generate or verify the API key in Meraki Dashboard under Organization > API & webhooks, and confirm the dashboard region.",
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }
        if code == 429 {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "rate-limited",
                "message": "Meraki rate-limited the test request. Wait a moment and try again.",
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }
        if !resp.status().is_success() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "unavailable",
                "message": format!("Meraki API returned HTTP {code}."),
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }

        let body: Value = resp.json().await.unwrap_or(Value::Null);
        let orgs = parse_meraki_organizations(&body);
        let listed_orgs: Vec<Value> = orgs
            .iter()
            .take(MAX_MERAKI_ORGS_LISTED)
            .map(|o| json!({ "id": o.id, "name": o.name }))
            .collect();

        if orgs.is_empty() {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "permission",
                "message": "This API key can read no Meraki organization.",
                "organizations": [],
                "durationMs": elapsed_ms(started),
            }));
        }

        let requested_org_id = str_field(&merged_config, "organizationId");
        let picked = if !requested_org_id.is_empty() {
            match orgs.iter().find(|o| o.id == requested_org_id) {
                Some(found) => Some(found),
                None => {
                    return Ok(json!({
                        "provider": "meraki",
                        "status": "fail",
                        "failureKind": "permission",
                        "message": format!("This API key cannot read Meraki organization {requested_org_id}."),
                        "organizations": listed_orgs,
                        "durationMs": elapsed_ms(started),
                    }));
                }
            }
        } else if orgs.len() == 1 {
            Some(&orgs[0])
        } else {
            None
        };

        let Some(org) = picked else {
            return Ok(json!({
                "provider": "meraki",
                "status": "pass",
                "message": format!("The key reads {} organizations. Pick the one to read.", orgs.len()),
                "organizations": listed_orgs,
                "durationMs": elapsed_ms(started),
            }));
        };

        if !org.api_enabled {
            return Ok(json!({
                "provider": "meraki",
                "status": "fail",
                "failureKind": "permission",
                "message": format!("Dashboard API access is turned off for organization \"{}\".", org.name),
                "remediation": "Enable Dashboard API access under Organization > Settings in Meraki Dashboard.",
                "organizationId": org.id,
                "organizations": listed_orgs,
                "durationMs": elapsed_ms(started),
            }));
        }

        let probe = MerakiOrgProbe {
            http,
            base_url,
            api_key: &api_key,
            allowed_domain: region_spec.allowed_domain,
            override_host: override_host.as_deref(),
            started,
        };
        Ok(probe_meraki_organization(&probe, org, listed_orgs).await)
    }

    async fn read_now(&self, project_id: &str, connection_id: &str) -> Result<Value, DomainError> {
        let pid = Uuid::parse_str(project_id.trim())
            .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
        let cid = Uuid::parse_str(connection_id.trim())
            .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
        let enabled: Option<bool> = sqlx::query_scalar(
            r#"SELECT "isEnabled"
               FROM "NetworkControllerConnection"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .bind(pid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| {
            DomainError::ServiceUnavailable(format!(
                "Could not read network controller connection: {e}"
            ))
        })?;

        match enabled {
            None => {
                return Err(DomainError::NotFound(
                    "Network controller connection not found.".to_string(),
                ));
            }
            Some(false) => {
                return Err(DomainError::BadData(
                    CONNECTION_DISABLED_MESSAGE.to_string(),
                ));
            }
            Some(true) => {}
        }

        self.ensure_jobs_schema().await?;
        let queue = PgJobQueue::new(self.pool.clone());
        let job = connection_read_job(
            NETWORK_CONTROLLER_READ_QUEUE,
            "networkControllerConnectionId",
            connection_id,
            project_id,
        );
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::extract::Path as AxumPath;
    use axum::http::StatusCode;
    use axum::routing::get;
    use axum::Router;
    use tokio::net::TcpListener;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn parse_orgs_and_probe_meraki_organization_cover_all_outcomes() -> TestResult {
        let parsed = parse_meraki_organizations(&json!([
            {"id": "101", "name": "Acme Corp", "api": {"enabled": true}},
            {"id": 202, "name": "", "api": {"enabled": false}},
            {"id": "   ", "name": "Ignored"}
        ]));
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].id, "101");
        assert!(parsed[0].api_enabled);
        assert_eq!(parsed[1].id, "202");
        assert_eq!(parsed[1].name, "202");
        assert!(!parsed[1].api_enabled);

        let app = Router::new()
            .route(
                "/organizations/{org}/networks",
                get(|AxumPath(org): AxumPath<String>| async move {
                    match org.as_str() {
                        "org-pass" => (
                            StatusCode::OK,
                            json!([{"id": "N1"}, {"id": "N2"}]).to_string(),
                        ),
                        "org-nonets" => (StatusCode::OK, json!([]).to_string()),
                        "org-noapp" => (StatusCode::OK, json!([{"id": "N1"}]).to_string()),
                        "org-net403" => (StatusCode::FORBIDDEN, "denied".to_string()),
                        "org-net429" => (StatusCode::TOO_MANY_REQUESTS, "slow down".to_string()),
                        "org-net500" => (StatusCode::INTERNAL_SERVER_ERROR, "boom".to_string()),
                        _ => (StatusCode::OK, json!([{"id": "N1"}]).to_string()),
                    }
                }),
            )
            .route(
                "/organizations/{org}/devices",
                get(|AxumPath(org): AxumPath<String>| async move {
                    match org.as_str() {
                        "org-pass" => (StatusCode::OK, json!([{"serial": "Q2XX"}]).to_string()),
                        "org-noapp" | "org-nonets" => (StatusCode::OK, json!([]).to_string()),
                        "org-app403" => (StatusCode::FORBIDDEN, "no dev".to_string()),
                        "org-app429" => (StatusCode::TOO_MANY_REQUESTS, "throttled".to_string()),
                        "org-app500" => (StatusCode::INTERNAL_SERVER_ERROR, "err".to_string()),
                        _ => (StatusCode::OK, json!([]).to_string()),
                    }
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let http = build_http_client()?;
        let base_url = format!("http://{addr}");
        let host = addr.ip().to_string();
        let probe = MerakiOrgProbe {
            http: &http,
            base_url: &base_url,
            api_key: "meraki-key",
            allowed_domain: "meraki.com",
            override_host: Some(&host),
            started: Instant::now(),
        };

        let cases = [
            ("org-pass", "pass", None),
            ("org-nonets", "warn", None),
            ("org-noapp", "warn", None),
            ("org-net403", "fail", Some("permission")),
            ("org-net429", "fail", Some("rate-limited")),
            ("org-net500", "fail", Some("unavailable")),
            ("org-app403", "fail", Some("permission")),
            ("org-app429", "fail", Some("rate-limited")),
            ("org-app500", "fail", Some("unavailable")),
        ];
        for (id, expected_status, expected_kind) in cases {
            let org = MerakiOrg {
                id: id.into(),
                name: format!("Org {id}"),
                api_enabled: true,
            };
            let out = probe_meraki_organization(&probe, &org, vec![json!({"id": id})]).await;
            assert_eq!(out["status"], expected_status, "{id}: {out}");
            if let Some(kind) = expected_kind {
                assert_eq!(out["failureKind"], kind, "{id}: {out}");
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn live_clients_meraki_saved_inputs_and_scope_guard_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let cid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'MerakiSave', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ms-{}", pid.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkControllerConnection" (
                   "_id", "projectId", "name", "provider", "config", "secrets", "isEnabled",
                   "createdAt", "updatedAt", "version"
               ) VALUES (
                   $1, $2, 'Saved Meraki', 'meraki',
                   '{"organizationId":"org-1","region":"global"}'::jsonb,
                   '{"apiKey":"mk-saved"}'::jsonb, TRUE, NOW(), NOW(), 1
               )"#,
        )
        .bind(cid)
        .bind(pid)
        .execute(&pool)
        .await?;

        let client =
            LiveControllerProber::new(pool.clone()).with_encryption_secrets("test-sec", None);
        client.ensure_jobs_schema().await?;

        // 1. load_saved_meraki: with project_id, without project_id, missing
        assert!(client
            .load_saved_meraki(cid, Some(pid), None, None)
            .await?
            .is_some());
        assert!(client
            .load_saved_meraki(cid, None, None, None)
            .await?
            .is_some());
        assert!(client
            .load_saved_meraki(Uuid::new_v4(), Some(pid), None, None)
            .await?
            .is_none());

        let ctx = ConnectionTestContext {
            project_id: Some(pid.to_string()),
            ..ConnectionTestContext::default()
        };

        // 2. Bad UUID & NotFound
        assert!(client
            .resolve_meraki_test_inputs(&ctx, &json!({"connectionId": "bad-uuid"}))
            .await
            .is_err());
        assert!(client
            .resolve_meraki_test_inputs(&ctx, &json!({"connectionId": Uuid::new_v4().to_string()}))
            .await
            .is_err());

        // 3. Changing organizationId, unsupported region, changing region -> Ok(Err(fail json))
        let changed_org = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"organizationId": "org-2"}}),
            )
            .await?;
        assert!(changed_org.is_err());
        let bad_region = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"region": "mars"}}),
            )
            .await?;
        assert!(bad_region.is_err());
        let changed_region = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"region": "china"}}),
            )
            .await?;
        assert!(changed_region.is_err());

        // 4. Same org + same region merges cleanly
        let ok = client
            .resolve_meraki_test_inputs(
                &ctx,
                &json!({"connectionId": cid.to_string(), "config": {"organizationId": "org-1", "region": "global"}}),
            )
            .await?;
        assert!(ok.is_ok());

        // 5. load_saved_meraki without project_id + read_now (bad ids, missing, enabled, disabled)
        assert!(client
            .load_saved_meraki(cid, None, None, None)
            .await?
            .is_some());
        assert!(client.read_now("bad-pid", &cid.to_string()).await.is_err());
        assert!(client.read_now(&pid.to_string(), "bad-cid").await.is_err());
        assert!(client
            .read_now(&pid.to_string(), &Uuid::new_v4().to_string())
            .await
            .is_err());
        let queued = client.read_now(&pid.to_string(), &cid.to_string()).await?;
        assert_eq!(queued["queued"], true);
        sqlx::query(
            r#"UPDATE "NetworkControllerConnection" SET "isEnabled" = FALSE WHERE "_id" = $1"#,
        )
        .bind(cid)
        .execute(&pool)
        .await?;
        assert!(client
            .read_now(&pid.to_string(), &cid.to_string())
            .await
            .is_err());

        // 6. Closed pool returns ServiceUnavailable cleanly
        let closed = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/closed")?;
        closed.close().await;
        let closed_client = LiveControllerProber::new(closed);
        assert!(closed_client
            .load_saved_meraki(cid, None, None, None)
            .await
            .is_err());
        assert!(closed_client
            .read_now(&pid.to_string(), &cid.to_string())
            .await
            .is_err());
        Ok(())
    }
}
