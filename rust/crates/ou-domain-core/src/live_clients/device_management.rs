use super::*;

struct DeviceManagementInputs {
    raw_provider: String,
    cfg: Map<String, Value>,
    sec: Map<String, Value>,
}

async fn resolve_device_management_inputs(
    pool: Option<&PgPool>,
    project_id: &str,
    payload: &Value,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
) -> Result<Result<DeviceManagementInputs, Value>, DomainError> {
    let incoming_cfg = parse_optional_object(payload.get("config"));
    let incoming_sec = parse_optional_object(payload.get("secrets"));

    let Some(cid_raw) = payload.get("connectionId").and_then(Value::as_str) else {
        let raw_provider = payload
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        return Ok(Ok(DeviceManagementInputs {
            raw_provider,
            cfg: incoming_cfg,
            sec: incoming_sec,
        }));
    };

    let cid = Uuid::parse_str(cid_raw.trim())
        .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;
    let pid = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let Some(pg) = pool else {
        return Err(DomainError::NotFound(
            "Device management connection not found.".to_string(),
        ));
    };
    let row = sqlx::query(
        r#"SELECT "provider", "config", "secrets"::text AS "secrets_text"
                   FROM "DeviceManagementConnection"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pg)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!(
            "Could not read saved device management connection: {e}"
        ))
    })?;
    let Some(row) = row else {
        return Err(DomainError::NotFound(
            "Device management connection not found.".to_string(),
        ));
    };
    let stored_provider: String = row.try_get("provider").unwrap_or_default();
    let stored_cfg = parse_optional_object(
        row.try_get::<Option<Value>, _>("config")
            .unwrap_or(None)
            .as_ref(),
    );
    let stored_sec_raw: Option<String> = row.try_get("secrets_text").unwrap_or(None);
    let stored_sec = match stored_sec_raw.as_deref() {
        Some(raw) => decrypt_secrets_text(raw, encryption_secret, previous_encryption_secret)?,
        None => Map::new(),
    };
    let stored_tenant = str_field(&stored_cfg, "tenant");
    let incoming_tenant = str_field(&incoming_cfg, "tenant");
    if !incoming_tenant.is_empty()
        && !stored_tenant.is_empty()
        && !incoming_tenant.eq_ignore_ascii_case(stored_tenant)
    {
        return Ok(Err(json!({
            "provider": stored_provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "A saved connection is tested with its own tenant. Create a new connection for another tenant.",
            "tenant": stored_tenant,
            "durationMs": 0,
        })));
    }
    let raw_provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or(stored_provider);
    Ok(Ok(DeviceManagementInputs {
        raw_provider,
        cfg: merge_settings_map(&stored_cfg, &incoming_cfg),
        sec: merge_secrets_map(&stored_sec, &incoming_sec),
    }))
}

struct DeviceManagementProbe<'a> {
    http: &'a reqwest::Client,
    cfg: &'a Map<String, Value>,
    sec: &'a Map<String, Value>,
    tenant: &'a str,
    base_url_override: Option<&'a str>,
    started: Instant,
}

async fn test_esper_connection(probe: &DeviceManagementProbe<'_>) -> Value {
    let api_key = str_field(probe.sec, "apiKey");
    if api_key.is_empty() {
        return json!({
            "provider": "esper",
            "status": "fail",
            "failureKind": "settings",
            "message": "Esper API key is required.",
            "tenant": probe.tenant,
            "durationMs": 0,
        });
    }
    let base = probe
        .base_url_override
        .map(|b| b.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://{}-api.esper.cloud/api", probe.tenant));
    let url = format!("{base}/enterprise/");
    match probe
        .http
        .get(&url)
        .header("Authorization", format!("Bearer {api_key}"))
        .send()
        .await
    {
        Ok(resp) if resp.status().is_success() => {
            let body: Value = resp.json().await.unwrap_or(Value::Null);
            let count = body
                .get("count")
                .and_then(Value::as_u64)
                .or_else(|| {
                    body.get("results")
                        .and_then(Value::as_array)
                        .map(|a| a.len() as u64)
                })
                .unwrap_or(0);
            json!({
                "provider": "esper",
                "status": "pass",
                "message": format!("Connected to Esper tenant \"{}\".", probe.tenant),
                "tenant": probe.tenant,
                "deviceCount": count,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Ok(resp) => {
            let code = resp.status().as_u16();
            let kind = match code {
                401 | 403 => "authentication",
                429 => "rate-limited",
                _ => "unavailable",
            };
            json!({
                "provider": "esper",
                "status": "fail",
                "failureKind": kind,
                "message": format!("Esper API returned HTTP {code}."),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Err(e) => json!({
            "provider": "esper",
            "status": "fail",
            "failureKind": "unavailable",
            "message": format!("Could not reach Esper API: {}", scrub_secrets(&e.to_string(), &[api_key])),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        }),
    }
}

async fn test_intune_connection(probe: &DeviceManagementProbe<'_>) -> Value {
    let client_id = str_field(probe.cfg, "clientId");
    let client_secret = str_field(probe.sec, "clientSecret");
    if client_id.is_empty() || client_secret.is_empty() {
        return json!({
            "provider": "intune",
            "status": "fail",
            "failureKind": "settings",
            "message": "Microsoft Intune client ID and client secret are required.",
            "tenant": probe.tenant,
            "durationMs": 0,
        });
    }
    let is_usgov = str_field(probe.cfg, "cloud") == "usgov";
    let (login, graph) = if is_usgov {
        (
            "https://login.microsoftonline.us",
            "https://graph.microsoft.us",
        )
    } else {
        (
            "https://login.microsoftonline.com",
            "https://graph.microsoft.com",
        )
    };
    let token_url = match probe.base_url_override {
        Some(base) => format!(
            "{}/{}/oauth2/v2.0/token",
            base.trim_end_matches('/'),
            probe.tenant
        ),
        None => format!("{login}/{}/oauth2/v2.0/token", probe.tenant),
    };
    let graph_base = probe
        .base_url_override
        .map(|b| b.trim_end_matches('/'))
        .unwrap_or(graph);
    let body = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}&scope={}",
        percent_encoding::utf8_percent_encode(client_id, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(client_secret, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(
            &format!("{graph}/.default"),
            percent_encoding::NON_ALPHANUMERIC
        ),
    );
    let resp = match probe
        .http
        .post(&token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return json!({
                "provider": "intune",
                "status": "fail",
                "failureKind": "unavailable",
                "message": format!("Could not reach Microsoft Entra ID: {}", scrub_secrets(&e.to_string(), &[client_secret])),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            });
        }
    };
    let code = resp.status().as_u16();
    let tok: Value = resp.json().await.unwrap_or(Value::Null);
    if !(200..300).contains(&code) {
        return json!({
            "provider": "intune",
            "status": "fail",
            "failureKind": if code == 429 { "rate-limited" } else { "authentication" },
            "message": format!("Microsoft Entra ID rejected credentials (HTTP {code})."),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        });
    }
    let Some(access_token) = tok.get("access_token").and_then(Value::as_str) else {
        return json!({
            "provider": "intune",
            "status": "fail",
            "failureKind": "authentication",
            "message": "Microsoft Entra ID did not return an access token.",
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        });
    };
    let devices_url =
        format!("{graph_base}/v1.0/deviceManagement/managedDevices?$top=1&$count=true");
    match probe
        .http
        .get(&devices_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("ConsistencyLevel", "eventual")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            let body: Value = r.json().await.unwrap_or(Value::Null);
            let count = body
                .get("@odata.count")
                .and_then(Value::as_u64)
                .or_else(|| {
                    body.get("value")
                        .and_then(Value::as_array)
                        .map(|a| a.len() as u64)
                })
                .unwrap_or(0);
            json!({
                "provider": "intune",
                "status": "pass",
                "message": format!("Connected to Microsoft Intune tenant \"{}\".", probe.tenant),
                "tenant": probe.tenant,
                "deviceCount": count,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Ok(r) => {
            let gcode = r.status().as_u16();
            json!({
                "provider": "intune",
                "status": "fail",
                "failureKind": if gcode == 403 { "permission" } else if gcode == 401 { "authentication" } else { "unavailable" },
                "message": format!("Microsoft Graph returned HTTP {gcode} reading managed devices."),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Err(e) => json!({
            "provider": "intune",
            "status": "fail",
            "failureKind": "unavailable",
            "message": format!("Could not reach Microsoft Graph: {}", scrub_secrets(&e.to_string(), &[client_secret, access_token])),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        }),
    }
}

async fn test_workspace_one_connection(probe: &DeviceManagementProbe<'_>) -> Value {
    let auth_method = str_field(probe.cfg, "authMethod");
    let base = probe
        .base_url_override
        .map(|b| b.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://{}/API", probe.tenant));
    if auth_method == "basic" {
        let username = str_field(probe.cfg, "username");
        let password = str_field(probe.sec, "password");
        let api_key = str_field(probe.sec, "apiKey");
        if username.is_empty() || password.is_empty() || api_key.is_empty() {
            return json!({
                "provider": "workspace-one",
                "status": "fail",
                "failureKind": "settings",
                "message": "Workspace ONE basic sign-in requires username, password, and API key.",
                "tenant": probe.tenant,
                "durationMs": 0,
            });
        }
        let url = format!("{base}/mdm/devices/search?pagesize=1");
        return match probe
            .http
            .get(&url)
            .basic_auth(username, Some(password))
            .header("aw-tenant-code", api_key)
            .header("Accept", "application/json")
            .send()
            .await
        {
            Ok(r) if r.status().is_success() => {
                let body: Value = r.json().await.unwrap_or(Value::Null);
                let count = body.get("Total").and_then(Value::as_u64).unwrap_or(0);
                json!({
                    "provider": "workspace-one",
                    "status": "pass",
                    "message": format!("Connected to Workspace ONE tenant \"{}\".", probe.tenant),
                    "tenant": probe.tenant,
                    "deviceCount": count,
                    "durationMs": elapsed_ms(probe.started),
                })
            }
            Ok(r) => {
                let code = r.status().as_u16();
                json!({
                    "provider": "workspace-one",
                    "status": "fail",
                    "failureKind": if code == 401 || code == 403 { "authentication" } else { "unavailable" },
                    "message": format!("Workspace ONE returned HTTP {code}."),
                    "tenant": probe.tenant,
                    "durationMs": elapsed_ms(probe.started),
                })
            }
            Err(e) => json!({
                "provider": "workspace-one",
                "status": "fail",
                "failureKind": "unavailable",
                "message": format!("Could not reach Workspace ONE: {}", scrub_secrets(&e.to_string(), &[password, api_key])),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            }),
        };
    }

    let client_id = str_field(probe.cfg, "clientId");
    let client_secret = str_field(probe.sec, "clientSecret");
    if client_id.is_empty() || client_secret.is_empty() {
        return json!({
            "provider": "workspace-one",
            "status": "fail",
            "failureKind": "settings",
            "message": "Workspace ONE OAuth requires client ID and client secret.",
            "tenant": probe.tenant,
            "durationMs": 0,
        });
    }
    let token_url = match probe.base_url_override {
        Some(b) => format!("{}/connect/token", b.trim_end_matches('/')),
        None => {
            let region = str_field(probe.cfg, "region");
            let host = match region {
                "emea" => "emea.uemauth.vmwservices.com",
                "apac" => "apac.uemauth.vmwservices.com",
                _ => "na.uemauth.vmwservices.com",
            };
            format!("https://{host}/connect/token")
        }
    };
    let body = format!(
        "grant_type=client_credentials&client_id={}&client_secret={}",
        percent_encoding::utf8_percent_encode(client_id, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(client_secret, percent_encoding::NON_ALPHANUMERIC),
    );
    let resp = match probe
        .http
        .post(&token_url)
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return json!({
                "provider": "workspace-one",
                "status": "fail",
                "failureKind": "unavailable",
                "message": format!("Could not reach Workspace ONE OAuth: {}", scrub_secrets(&e.to_string(), &[client_secret])),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            });
        }
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        return json!({
            "provider": "workspace-one",
            "status": "fail",
            "failureKind": if code == 401 || code == 403 || code == 400 { "authentication" } else { "unavailable" },
            "message": format!("Workspace ONE OAuth returned HTTP {code}."),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        });
    }
    let tok: Value = resp.json().await.unwrap_or(Value::Null);
    let Some(access_token) = tok.get("access_token").and_then(Value::as_str) else {
        return json!({
            "provider": "workspace-one",
            "status": "fail",
            "failureKind": "authentication",
            "message": "Workspace ONE OAuth did not return an access token.",
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        });
    };
    let url = format!("{base}/mdm/devices/search?pagesize=1");
    match probe
        .http
        .get(&url)
        .header("Authorization", format!("Bearer {access_token}"))
        .header("Accept", "application/json")
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            let body: Value = r.json().await.unwrap_or(Value::Null);
            let count = body.get("Total").and_then(Value::as_u64).unwrap_or(0);
            json!({
                "provider": "workspace-one",
                "status": "pass",
                "message": format!("Connected to Workspace ONE tenant \"{}\".", probe.tenant),
                "tenant": probe.tenant,
                "deviceCount": count,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Ok(r) => {
            let code = r.status().as_u16();
            json!({
                "provider": "workspace-one",
                "status": "fail",
                "failureKind": if code == 401 || code == 403 { "permission" } else { "unavailable" },
                "message": format!("Workspace ONE returned HTTP {code}."),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Err(e) => json!({
            "provider": "workspace-one",
            "status": "fail",
            "failureKind": "unavailable",
            "message": format!("Could not reach Workspace ONE: {}", scrub_secrets(&e.to_string(), &[client_secret, access_token])),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        }),
    }
}

async fn test_soti_connection(probe: &DeviceManagementProbe<'_>) -> Value {
    let client_id = str_field(probe.cfg, "clientId");
    let username = str_field(probe.cfg, "username");
    let client_secret = str_field(probe.sec, "clientSecret");
    let password = str_field(probe.sec, "password");
    if client_id.is_empty()
        || username.is_empty()
        || client_secret.is_empty()
        || password.is_empty()
    {
        return json!({
            "provider": "soti",
            "status": "fail",
            "failureKind": "settings",
            "message": "SOTI MobiControl requires client ID, client secret, username, and password.",
            "tenant": probe.tenant,
            "durationMs": 0,
        });
    }
    let base = probe
        .base_url_override
        .map(|b| b.trim_end_matches('/').to_string())
        .unwrap_or_else(|| format!("https://{}/MobiControl/api", probe.tenant));
    let token_url = format!("{base}/token");
    let form_body = format!(
        "grant_type=password&username={}&password={}",
        percent_encoding::utf8_percent_encode(username, percent_encoding::NON_ALPHANUMERIC),
        percent_encoding::utf8_percent_encode(password, percent_encoding::NON_ALPHANUMERIC),
    );
    let resp = match probe
        .http
        .post(&token_url)
        .basic_auth(client_id, Some(client_secret))
        .header("Content-Type", "application/x-www-form-urlencoded")
        .body(form_body)
        .send()
        .await
    {
        Ok(r) => r,
        Err(e) => {
            return json!({
                "provider": "soti",
                "status": "fail",
                "failureKind": "unavailable",
                "message": format!("Could not reach SOTI MobiControl: {}", scrub_secrets(&e.to_string(), &[client_secret, password])),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            });
        }
    };
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        return json!({
            "provider": "soti",
            "status": "fail",
            "failureKind": if code == 400 || code == 401 || code == 403 { "authentication" } else { "unavailable" },
            "message": format!("SOTI MobiControl rejected credentials (HTTP {code})."),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        });
    }
    let tok: Value = resp.json().await.unwrap_or(Value::Null);
    let Some(access_token) = tok.get("access_token").and_then(Value::as_str) else {
        return json!({
            "provider": "soti",
            "status": "fail",
            "failureKind": "authentication",
            "message": "SOTI MobiControl did not return an access token.",
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        });
    };
    let devices_url = format!("{base}/devices?take=1");
    match probe
        .http
        .get(&devices_url)
        .header("Authorization", format!("Bearer {access_token}"))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            let body: Value = r.json().await.unwrap_or(Value::Null);
            let count = body.as_array().map(|a| a.len() as u64).unwrap_or(0);
            json!({
                "provider": "soti",
                "status": "pass",
                "message": format!("Connected to SOTI MobiControl tenant \"{}\".", probe.tenant),
                "tenant": probe.tenant,
                "deviceCount": count,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Ok(r) => {
            let code = r.status().as_u16();
            json!({
                "provider": "soti",
                "status": "fail",
                "failureKind": if code == 401 || code == 403 { "permission" } else { "unavailable" },
                "message": format!("SOTI MobiControl returned HTTP {code} reading devices."),
                "tenant": probe.tenant,
                "durationMs": elapsed_ms(probe.started),
            })
        }
        Err(e) => json!({
            "provider": "soti",
            "status": "fail",
            "failureKind": "unavailable",
            "message": format!("Could not reach SOTI MobiControl: {}", scrub_secrets(&e.to_string(), &[client_secret, password, access_token])),
            "tenant": probe.tenant,
            "durationMs": elapsed_ms(probe.started),
        }),
    }
}

/// Tests a device management connection (`esper`, `intune`, `workspace-one`, `soti`).
pub async fn test_device_management_connection(
    pool: Option<&PgPool>,
    project_id: &str,
    payload: &Value,
    encryption_secret: Option<&str>,
    previous_encryption_secret: Option<&str>,
    base_url_override: Option<&str>,
) -> Result<Value, DomainError> {
    let started = Instant::now();
    let inputs = match resolve_device_management_inputs(
        pool,
        project_id,
        payload,
        encryption_secret,
        previous_encryption_secret,
    )
    .await?
    {
        Ok(inputs) => inputs,
        Err(early_response) => return Ok(early_response),
    };

    let Some(provider) = normalize_device_management_provider(&inputs.raw_provider) else {
        return Ok(json!({
            "provider": inputs.raw_provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Choose a supported device management provider: Esper, Microsoft Intune, Workspace ONE, or SOTI MobiControl.",
            "tenant": "",
            "durationMs": 0,
        }));
    };

    let tenant = str_field(&inputs.cfg, "tenant").to_string();
    if tenant.is_empty() {
        return Ok(json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Tenant is required.",
            "tenant": "",
            "durationMs": 0,
        }));
    }

    let http = match build_http_client() {
        Ok(c) => c,
        Err(e) => {
            return Ok(json!({
                "provider": provider,
                "status": "fail",
                "failureKind": "unavailable",
                "message": e,
                "tenant": tenant,
                "durationMs": elapsed_ms(started),
            }));
        }
    };

    let probe = DeviceManagementProbe {
        http: &http,
        cfg: &inputs.cfg,
        sec: &inputs.sec,
        tenant: &tenant,
        base_url_override,
        started,
    };

    let result = match provider {
        "esper" => test_esper_connection(&probe).await,
        "intune" => test_intune_connection(&probe).await,
        "workspace-one" => test_workspace_one_connection(&probe).await,
        "soti" => test_soti_connection(&probe).await,
        _ => json!({
            "provider": provider,
            "status": "fail",
            "failureKind": "settings",
            "message": "Unsupported device management provider.",
            "tenant": tenant,
            "durationMs": 0,
        }),
    };
    Ok(result)
}

/// Verifies a `DeviceManagementConnection` exists & is enabled, then queues a named
/// `"DeviceManagementConnection:Read"` job onto the `"Worker"` queue.
pub async fn enqueue_device_management_read_now(
    pool: &PgPool,
    project_id: &str,
    connection_id: &str,
) -> Result<Value, DomainError> {
    let pid = Uuid::parse_str(project_id.trim())
        .map_err(|_| DomainError::BadData("Invalid projectId.".to_string()))?;
    let cid = Uuid::parse_str(connection_id.trim())
        .map_err(|_| DomainError::BadData("Invalid connectionId.".to_string()))?;

    let enabled: Option<bool> = sqlx::query_scalar(
        r#"SELECT "isEnabled"
           FROM "DeviceManagementConnection"
           WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(cid)
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not read device management connection: {e}"))
    })?;

    match enabled {
        None => {
            return Err(DomainError::NotFound(
                "Device management connection not found.".to_string(),
            ));
        }
        Some(false) => {
            return Err(DomainError::BadData(
                CONNECTION_DISABLED_MESSAGE.to_string(),
            ));
        }
        Some(true) => {}
    }

    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await.map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not initialize job queue schema: {e}"))
    })?;
    let job = connection_read_job(
        DEVICE_MANAGEMENT_READ_QUEUE,
        "deviceManagementConnectionId",
        connection_id,
        project_id,
    );
    let job_id = queue.enqueue(&job).await.map_err(|e| {
        DomainError::ServiceUnavailable(format!("Could not queue device management read: {e}"))
    })?;
    Ok(json!({
        "queued": true,
        "connectionId": connection_id,
        "jobId": job_id,
    }))
}
