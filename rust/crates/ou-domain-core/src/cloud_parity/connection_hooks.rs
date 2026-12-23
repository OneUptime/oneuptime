use super::*;
use ou_db_pg::{find_table, PgService};

// ============================================================================
// Connection & Credential Model Hooks (`#14467` Findings 3, 4, 6, 7)
// ============================================================================

pub(super) const MERAKI_VALID_INTERVALS: &[i64] = &[5, 10, 15, 30, 60];
pub(super) const PROJECT_SMTP_SENDING_COLUMNS: &[&str] = &[
    "username",
    "password",
    "hostname",
    "port",
    "fromEmail",
    "secure",
    "transportType",
    "authType",
    "clientId",
    "clientSecret",
    "tokenUrl",
    "scope",
    "oauthProviderType",
    "amazonSesAuthenticationType",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
    "amazonSesRoleArn",
    "amazonSesRegion",
    "sendgridApiKey",
    "mailgunApiKey",
    "mailgunDomain",
    "mailgunRegion",
    "postmarkServerToken",
    "resendApiKey",
];
pub(super) const PROJECT_CALL_SMS_SENDING_COLUMNS: &[&str] = &[
    "providerType",
    "usedFor",
    "twilioAccountSID",
    "twilioAuthToken",
    "twilioPrimaryPhoneNumber",
    "twilioSecondaryPhoneNumbers",
    "twilioSmsPhoneNumbers",
    "twilioCallVoice",
    "providerConfig",
    "providerSecrets",
];

/// Parses an optional JSON object (or JSON-encoded string) into a `Map`, rejecting
/// non-object primitives or malformed JSON with `DbError::BadData`.
pub fn parse_json_object(val: Option<&Value>, label: &str) -> Result<Map<String, Value>, DbError> {
    match val {
        None | Some(Value::Null) => Ok(Map::new()),
        Some(Value::Object(map)) => Ok(map.clone()),
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return Ok(Map::new());
            }
            let parsed: Value = serde_json::from_str(trimmed)
                .map_err(|_| DbError::BadData(format!("{label} must be valid JSON.")))?;
            match parsed {
                Value::Object(map) => Ok(map),
                Value::Null => Ok(Map::new()),
                _ => Err(DbError::BadData(format!("{label} must be a JSON object."))),
            }
        }
        _ => Err(DbError::BadData(format!("{label} must be a JSON object."))),
    }
}

/// Shared secret-merging rule (`SecurityEventConnectionService.mergeSecrets`):
/// - Omitted keys or blank strings (`""` / whitespace) preserve stored values.
/// - `null` explicitly removes a key (rejecting unknown keys when `known_keys` is provided).
/// - Non-empty values overwrite stored values.
/// - Prototype-pollution keys (`__proto__`, `constructor`, `prototype`) are ignored.
pub fn merge_secrets_json(
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
    known_keys: Option<&[&str]>,
    provider_title: &str,
) -> Result<Map<String, Value>, DbError> {
    let mut merged = stored.clone();
    for (k, v) in provided {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        match v {
            Value::Null => {
                if let Some(keys) = known_keys {
                    if !keys.contains(&k.as_str()) && !stored.contains_key(k) {
                        return Err(DbError::BadData(format!(
                            "Credentials contains an unknown setting \"{k}\" for {provider_title}."
                        )));
                    }
                }
                merged.remove(k);
            }
            Value::String(s) if s.trim().is_empty() => {}
            other => {
                merged.insert(k.clone(), other.clone());
            }
        }
    }
    Ok(merged)
}

/// Merges flat provider secret maps for `ProjectCallSMSConfig.providerSecrets`.
pub fn merge_flat_provider_secrets(
    stored: &Map<String, Value>,
    provided: &Map<String, Value>,
) -> Result<Map<String, Value>, DbError> {
    merge_secrets_json(stored, provided, None, "provider")
}

/// Merges incoming configuration keys over stored configuration (`{...stored, ...incoming}`).
pub fn merge_settings_json(
    stored: &Map<String, Value>,
    incoming: &Map<String, Value>,
) -> Map<String, Value> {
    let mut merged = stored.clone();
    for (k, v) in incoming {
        if matches!(k.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        merged.insert(k.clone(), v.clone());
    }
    merged
}

/// Validates an outbound HTTP/HTTPS URL against SSRF rules.
pub fn validate_outbound_http_url(
    raw: &str,
    label: &str,
    allow_private: bool,
) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DbError::BadData(format!("{label} is required.")));
    }
    let parsed = Url::parse(trimmed)
        .map_err(|_| DbError::BadData(format!("{label} must be a valid HTTP or HTTPS URL.")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(DbError::BadData(format!(
            "{label} must use http:// or https://."
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| DbError::BadData(format!("{label} must include a hostname.")))?;
    if is_forbidden_hostname(host) {
        return Err(DbError::BadData(format!(
            "{label} cannot target an internal or loopback address."
        )));
    }
    if !allow_private && is_private_hostname(host) {
        return Err(DbError::BadData(format!(
            "{label} cannot target an internal or private network host."
        )));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        match classify_ip(ip) {
            AddressTier::Forbidden => {
                return Err(DbError::BadData(format!(
                    "{label} cannot target a loopback, link-local, or metadata address."
                )));
            }
            AddressTier::Private if !allow_private => {
                return Err(DbError::BadData(format!(
                    "{label} cannot target a private network address."
                )));
            }
            _ => {}
        }
    }
    Ok(trimmed.to_string())
}

pub(super) fn validate_config_urls(
    cfg: &Map<String, Value>,
    allow_private: bool,
) -> Result<(), DbError> {
    for (key, val) in cfg {
        let lower = key.to_ascii_lowercase();
        let looks_like_url = lower == "url"
            || lower.ends_with("url")
            || lower == "endpoint"
            || lower.ends_with("endpoint");
        if looks_like_url {
            if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                validate_outbound_http_url(s, key, allow_private)?;
            }
        }
    }
    Ok(())
}

/// Loads the single connection row that the caller is permitted to update, holding the
/// update to that verified `_id` so no cross-tenant or cross-label metadata oracle can
/// fire before authorization, then loads the full row (including encrypted write-only
/// `secrets`) with root props ONLY for that caller-verified `_id`.
async fn find_caller_owned_connection_for_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
    kind_label: &str,
) -> Result<Option<(Uuid, PgRow)>, DbError> {
    let _ = single_query_uuid(&update_by.query, kind_label)?;
    let select: Map<String, Value> =
        std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    if rows.is_empty() {
        return Ok(None);
    }
    if rows.len() > 1 {
        return Err(DbError::BadData(format!(
            "Settings and credentials can only be updated one {kind_label} at a time."
        )));
    }
    let Some(id) = extract_uuid_value(rows[0].get("_id")) else {
        return Ok(None);
    };
    let Some(current) = ctx
        .service
        .find_one_by_id(ctx.table, id, None, &InteractionProps::root())
        .await?
    else {
        return Ok(None);
    };
    Ok(Some((id, current)))
}

async fn pick_cloud_telemetry_service_name(
    pool: Option<&PgPool>,
    project_id: Uuid,
    base_name: &str,
) -> String {
    let trimmed: String = base_name.trim().chars().take(90).collect();
    let base = if trimmed.is_empty() {
        "Cloud".to_string()
    } else {
        trimmed
    };
    let Some(pool) = pool else {
        return base;
    };
    for index in 1..=25u32 {
        let candidate = if index == 1 {
            base.clone()
        } else {
            format!("{base} {index}")
        };
        let taken: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "Service"
                   WHERE "projectId" = $1
                     AND LOWER("name") = LOWER($2)
                     AND "deletedAt" IS NULL
               )"#,
        )
        .bind(project_id)
        .bind(&candidate)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if !taken {
            return candidate;
        }
    }
    let suffix = &Uuid::new_v4().to_string()[..8];
    format!("{base} {suffix}")
}

/// Creates a cloud connection's companion telemetry `Service` once the connection exists
/// (`CloudConnectionService.ensureTelemetryService`), linking `CloudConnection.serviceId`
/// without re-running hooks.
async fn ensure_cloud_connection_telemetry_service(
    service: &PgService,
    created: &mut PgRow,
) -> Result<(), DbError> {
    let Some(conn_id) = extract_uuid_value(created.get("_id")) else {
        return Ok(());
    };
    let Some(project_id) = extract_uuid_value(created.get("projectId")) else {
        return Ok(());
    };
    let pool = service.primary_pool();
    if let (Some(existing_service_id), Some(pool)) =
        (extract_uuid_value(created.get("serviceId")), pool)
    {
        let exists: bool = sqlx::query_scalar(
            r#"SELECT EXISTS(
                   SELECT 1 FROM "Service"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
               )"#,
        )
        .bind(existing_service_id)
        .fetch_one(pool)
        .await
        .unwrap_or(false);
        if exists {
            return Ok(());
        }
    }
    let Some(service_table) = find_table("Service") else {
        return Ok(());
    };
    let conn_name = row_str(created, "name").to_string();
    let default_base = match normalize_cloud_provider(row_str(created, "provider")) {
        Some("aws") => "AWS",
        Some("azure") => "Azure",
        Some("gcp") => "Google Cloud",
        _ => "Cloud",
    };
    let base_name = if conn_name.is_empty() {
        default_base
    } else {
        conn_name.as_str()
    };
    let service_name = pick_cloud_telemetry_service_name(pool, project_id, base_name).await;
    let display_name = if conn_name.is_empty() {
        service_name.as_str()
    } else {
        conn_name.as_str()
    };
    let mut service_data = Map::new();
    service_data.insert("projectId".to_string(), json!(project_id.to_string()));
    service_data.insert("name".to_string(), json!(service_name));
    service_data.insert(
        "description".to_string(),
        json!(format!(
            "The metrics the cloud connection \"{display_name}\" reads."
        )),
    );
    let created_service = service
        .create(
            service_table,
            service_data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let Some(service_id) = extract_uuid_value(created_service.record.get("_id")) else {
        return Ok(());
    };
    if let Some(pool) = pool {
        sqlx::query(
            r#"UPDATE "CloudConnection"
               SET "serviceId" = $2
               WHERE "_id" = $1"#,
        )
        .bind(conn_id)
        .bind(service_id)
        .execute(pool)
        .await
        .map_err(|err| DbError::Database(err.to_string()))?;
    }
    created.insert("serviceId".to_string(), json!(service_id.to_string()));
    Ok(())
}

pub(super) fn single_query_uuid(
    query: &Map<String, Value>,
    kind_label: &str,
) -> Result<Uuid, DbError> {
    let raw = query
        .get("_id")
        .and_then(|v| match v {
            Value::String(s) => Some(s.as_str()),
            Value::Object(obj) => obj.get("value").and_then(Value::as_str),
            _ => None,
        })
        .ok_or_else(|| {
            DbError::BadData(format!(
                "Settings and credentials can only be updated one {kind_label} at a time."
            ))
        })?;
    Uuid::parse_str(raw.trim()).map_err(|_| DbError::BadData("Invalid _id.".to_string()))
}

pub(super) fn random_hex_secret_32() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

pub(super) fn row_str<'a>(row: &'a Map<String, Value>, key: &str) -> &'a str {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
}

pub(super) fn is_valid_role_arn_str(role_arn: &str) -> bool {
    let parts: Vec<&str> = role_arn.split(':').collect();
    parts.len() >= 6
        && parts[0] == "arn"
        && matches!(parts[1], "aws" | "aws-us-gov" | "aws-cn")
        && parts[2] == "iam"
        && parts[3].is_empty()
        && parts[4].len() == 12
        && parts[4].bytes().all(|b| b.is_ascii_digit())
        && parts[5].starts_with("role/")
        && parts[5].len() > "role/".len()
}

pub(super) fn extract_uuid_value(val: Option<&Value>) -> Option<Uuid> {
    match val {
        Some(Value::String(s)) => Uuid::parse_str(s.trim()).ok(),
        Some(Value::Object(obj)) => obj
            .get("value")
            .or_else(|| obj.get("_id"))
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s.trim()).ok()),
        _ => None,
    }
}

pub(super) fn row_to_json_string(map: &Map<String, Value>) -> Value {
    Value::String(Value::Object(map.clone()).to_string())
}

// ---------- 1. CloudConnectionHooks ----------

/// The connection's setting that lets it block addresses in its cloud's WAFs
/// (`WAF_BLOCKLIST_FIELD_KEY`): "off", "rule" or "code".
pub(super) const WAF_BLOCKLIST_FIELD_KEY: &str = "wafBlocklist";

/// `isCloudConnectionWafBlocklistOn`: either way of turning it on.
pub(super) fn is_waf_blocklist_on(value: Option<&Value>) -> bool {
    matches!(value.and_then(Value::as_str), Some("rule" | "code"))
}

/// `doesCloudConnectionWafBlocklistAddRule`: only "rule", the one choice whose setup command lets
/// OneUptime add its rule to each web ACL.
pub(super) fn does_waf_blocklist_add_rule(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str) == Some("rule")
}

/// The setting as its cloud's form names it (`getWafBlocklistSettingTitle`).
pub(super) fn waf_blocklist_setting_title(provider: &str) -> &'static str {
    match provider {
        "azure" => "Block addresses in Azure WAF",
        "gcp" => "Block addresses in Cloud Armor",
        _ => "Block addresses in AWS WAF",
    }
}

pub(super) struct CloudConnectionHooks;

pub(super) fn validate_and_derive_cloud(
    provider: &str,
    cfg: &mut Map<String, Value>,
    sec: &Map<String, Value>,
) -> Result<String, DbError> {
    match provider {
        "aws" => {
            let role_arn = row_str(cfg, "roleArn").to_string();
            let ak = {
                let c = row_str(cfg, "accessKeyId");
                if !c.is_empty() {
                    c.to_string()
                } else {
                    row_str(sec, "accessKeyId").to_string()
                }
            };
            let sk = row_str(sec, "secretAccessKey").to_string();
            if !role_arn.is_empty() {
                if !is_valid_role_arn_str(&role_arn) {
                    return Err(DbError::BadData(
                        "Enter a valid AWS IAM role ARN.".to_string(),
                    ));
                }
                cfg.insert("authMethod".to_string(), json!("aws-role"));
                let acct = role_arn.split(':').nth(4).unwrap_or("");
                Ok(if acct.is_empty() {
                    "AWS".to_string()
                } else {
                    format!("AWS {acct}")
                })
            } else if !ak.is_empty() && !sk.is_empty() {
                cfg.insert("authMethod".to_string(), json!("aws-access-key"));
                cfg.insert("accessKeyId".to_string(), json!(ak));
                Ok("AWS".to_string())
            } else {
                Err(DbError::BadData(
                    "Provide an AWS IAM role ARN or both an access key ID and secret access key."
                        .to_string(),
                ))
            }
        }
        "azure" => {
            let tenant_id = row_str(cfg, "tenantId").to_string();
            let client_id = row_str(cfg, "clientId").to_string();
            let client_secret = row_str(sec, "clientSecret").to_string();
            if tenant_id.is_empty() {
                return Err(DbError::BadData("Azure tenantId is required.".to_string()));
            }
            if Uuid::parse_str(&client_id).is_err() {
                return Err(DbError::BadData(
                    "Azure clientId must be a valid UUID.".to_string(),
                ));
            }
            if client_secret.is_empty() {
                return Err(DbError::BadData(
                    "Azure clientSecret is required.".to_string(),
                ));
            }
            Ok("Azure".to_string())
        }
        "gcp" => {
            let sa_raw = {
                let p = row_str(sec, "serviceAccountJson");
                if !p.is_empty() {
                    p.to_string()
                } else {
                    row_str(sec, "serviceAccountKey").to_string()
                }
            };
            if sa_raw.is_empty() {
                return Err(DbError::BadData(
                    "Paste the Google Cloud service account JSON key.".to_string(),
                ));
            }
            let parsed: Value = serde_json::from_str(&sa_raw).map_err(|_| {
                DbError::BadData("Google Cloud service account key must be valid JSON.".to_string())
            })?;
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
                return Err(DbError::BadData(
                    "Google Cloud service account JSON must include client_email and private_key."
                        .to_string(),
                ));
            }
            cfg.insert("clientEmail".to_string(), json!(email));
            let key_proj = parsed
                .get("project_id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            if let Some(ref kp) = key_proj {
                cfg.insert("keyProjectId".to_string(), json!(kp));
            }
            Ok(match key_proj {
                Some(kp) => format!("Google Cloud {kp}"),
                None => "Google Cloud".to_string(),
            })
        }
        _ => Err(DbError::BadData(
            "Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string(),
        )),
    }
}

pub(super) struct CloudUpdateCarry {
    pub(super) reset_pull: bool,
    pub(super) strip_pull_state: bool,
    pub(super) stored_pull_state: Option<Map<String, Value>>,
}

#[async_trait]
impl ModelHooks for CloudConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let raw_prov = row_str(&create_by.data, "provider").to_string();
        let Some(provider) = normalize_cloud_provider(&raw_prov) else {
            return Err(DbError::BadData(
                "Choose a supported cloud provider: AWS, Azure, or Google Cloud.".to_string(),
            ));
        };
        create_by
            .data
            .insert("provider".to_string(), json!(provider));
        let mut cfg = parse_json_object(create_by.data.get("config"), "config")?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        let default_name = validate_and_derive_cloud(provider, &mut cfg, &sec)?;
        if row_str(&create_by.data, "name").is_empty() {
            create_by
                .data
                .insert("name".to_string(), json!(default_name));
        }
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Err(err) = ensure_cloud_connection_telemetry_service(ctx.service, &mut created).await
        {
            tracing::error!(
                "Cloud connection {}: its telemetry service could not be created yet; the next read will try again. {err}",
                row_str(&created, "_id")
            );
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        let enabling = update_by.data.get("isEnabled") == Some(&Value::Bool(true));

        if !touches_cfg && !touches_sec && !touches_prov && !enabling {
            return Ok(OnUpdate::new(update_by));
        }

        let Some((id, current)) =
            find_caller_owned_connection_for_update(ctx, &mut update_by, "cloud connection")
                .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let stored_prov = row_str(&current, "provider").to_string();
        let norm_stored = normalize_cloud_provider(&stored_prov).unwrap_or(&stored_prov);
        if touches_prov {
            let incoming_prov = row_str(&update_by.data, "provider");
            if normalize_cloud_provider(incoming_prov) != Some(norm_stored) {
                return Err(DbError::BadData(
                    "The cloud of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
            update_by
                .data
                .insert("provider".to_string(), json!(norm_stored));
        }

        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
        let waf_before = stored_cfg.get(WAF_BLOCKLIST_FIELD_KEY).cloned();
        let mut merged_cfg = if touches_cfg {
            let inc = parse_json_object(update_by.data.get("config"), "config")?;
            merge_settings_json(&stored_cfg, &inc)
        } else {
            stored_cfg
        };
        let merged_sec = if touches_sec {
            let inc = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            merge_secrets_json(&stored_sec, &inc, None, norm_stored)?
        } else {
            stored_sec
        };

        if touches_cfg || touches_sec {
            validate_and_derive_cloud(norm_stored, &mut merged_cfg, &merged_sec)?;
            // A connection that enforces the blocklist in a WAF keeps the setting that lets it
            // (`CloudConnectionService.onBeforeUpdate`): turned off, or on AWS no longer adding the
            // rule itself, OneUptime's rules would stay in its WAFs, kept by nobody.
            let waf_after = merged_cfg.get(WAF_BLOCKLIST_FIELD_KEY);
            let project_id = current
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
                .unwrap_or_default();
            if is_waf_blocklist_on(waf_before.as_ref()) && !is_waf_blocklist_on(waf_after) {
                crate::hooks::refuse_while_enforcing_blocklist(
                    ctx.service,
                    &project_id,
                    &id.to_string(),
                    Some(norm_stored),
                    &format!("turn off {}", waf_blocklist_setting_title(norm_stored)),
                )
                .await?;
            } else if norm_stored == "aws"
                && does_waf_blocklist_add_rule(waf_before.as_ref())
                && !does_waf_blocklist_add_rule(waf_after)
            {
                crate::hooks::refuse_while_enforcing_blocklist(
                    ctx.service,
                    &project_id,
                    &id.to_string(),
                    None,
                    "pick \"On, and I add the rule in code\"",
                )
                .await?;
            }
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        }

        let stored_pull_state = current.get("pullState").and_then(Value::as_object).cloned();
        let carry = CloudUpdateCarry {
            reset_pull: touches_cfg || touches_sec || enabling,
            strip_pull_state: touches_cfg || touches_sec,
            stored_pull_state,
        };
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CloudUpdateCarry>() else {
            return Ok(());
        };
        if !carry.reset_pull {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for &id in updated_ids {
                if carry.strip_pull_state {
                    if let Some(mut ps) = carry.stored_pull_state.clone() {
                        for k in [
                            "inventoryAt",
                            "fullSweepAt",
                            "activePairs",
                            "disabledRegions",
                            "azureMetricDefinitions",
                            "accounts",
                        ] {
                            ps.remove(k);
                        }
                        let _ = sqlx::query(
                            r#"UPDATE "CloudConnection"
                               SET "pullState" = $2
                               WHERE "_id" = $1"#,
                        )
                        .bind(id)
                        .bind(Value::Object(ps))
                        .execute(pool)
                        .await;
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------- 2. NetworkControllerConnectionHooks ----------

pub(super) struct NetworkControllerConnectionHooks;

pub(super) fn validate_meraki_config_and_secrets(
    cfg: &mut Map<String, Value>,
    sec: &Map<String, Value>,
) -> Result<String, DbError> {
    let region_raw = row_str(cfg, "region").to_string();
    let Some(region) = meraki_region_spec(&region_raw) else {
        return Err(DbError::BadData(format!(
            "Unsupported Meraki dashboard region \"{region_raw}\"."
        )));
    };
    cfg.insert("region".to_string(), json!(region.key));

    let org_id = row_str(cfg, "organizationId").to_string();
    if org_id.is_empty() {
        return Err(DbError::BadData(
            "Meraki organizationId is required.".to_string(),
        ));
    }

    if let Some(iv) = cfg.get("readIntervalInMinutes").and_then(Value::as_i64) {
        if !MERAKI_VALID_INTERVALS.contains(&iv) {
            return Err(DbError::BadData(
                "readIntervalInMinutes must be one of 5, 10, 15, 30, or 60.".to_string(),
            ));
        }
    } else {
        cfg.insert("readIntervalInMinutes".to_string(), json!(15));
    }

    let api_key = row_str(sec, "apiKey");
    if api_key.len() < 10
        || api_key.len() > 512
        || !api_key.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err(DbError::BadData(
            "Meraki API key must be between 10 and 512 visible ASCII characters.".to_string(),
        ));
    }

    let org_name = row_str(cfg, "organizationName");
    let default_name = if org_name.is_empty() {
        "Cisco Meraki".to_string()
    } else {
        org_name.chars().take(50).collect()
    };
    Ok(default_name)
}

#[async_trait]
impl ModelHooks for NetworkControllerConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let raw_prov = row_str(&create_by.data, "provider").to_string();
        if !raw_prov.is_empty() && !raw_prov.eq_ignore_ascii_case("meraki") {
            return Err(DbError::BadData(
                "Only Cisco Meraki network controller connections are supported.".to_string(),
            ));
        }
        create_by
            .data
            .insert("provider".to_string(), json!("meraki"));

        let mut cfg = parse_json_object(create_by.data.get("config"), "config")?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        let default_name = validate_meraki_config_and_secrets(&mut cfg, &sec)?;
        if row_str(&create_by.data, "name").is_empty() {
            create_by
                .data
                .insert("name".to_string(), json!(default_name));
        }
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }

        let Some((_, current)) = find_caller_owned_connection_for_update(
            ctx,
            &mut update_by,
            "network controller connection",
        )
        .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let stored_prov = row_str(&current, "provider").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }

        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;

        let mut merged_cfg = if touches_cfg {
            let inc = parse_json_object(update_by.data.get("config"), "config")?;
            let stored_org = row_str(&stored_cfg, "organizationId");
            let inc_org = row_str(&inc, "organizationId");
            if !inc_org.is_empty() && !stored_org.is_empty() && inc_org != stored_org {
                return Err(DbError::BadData(
                    "A connection reads one Meraki organization. Create a new connection for another organization."
                        .to_string(),
                ));
            }
            let stored_reg = meraki_region_spec(row_str(&stored_cfg, "region"))
                .map(|r| r.key)
                .unwrap_or("global");
            let inc_reg_raw = row_str(&inc, "region");
            if !inc_reg_raw.is_empty() {
                let inc_reg = meraki_region_spec(inc_reg_raw)
                    .map(|r| r.key)
                    .ok_or_else(|| {
                        DbError::BadData(format!(
                            "Unsupported Meraki dashboard region \"{inc_reg_raw}\"."
                        ))
                    })?;
                if inc_reg != stored_reg {
                    return Err(DbError::BadData(
                        "A connection's dashboard region cannot be changed. Create a new connection instead."
                            .to_string(),
                    ));
                }
            }
            merge_settings_json(&stored_cfg, &inc)
        } else {
            stored_cfg
        };

        let merged_sec = if touches_sec {
            let inc = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            merge_secrets_json(&stored_sec, &inc, Some(&["apiKey"]), "Cisco Meraki")?
        } else {
            stored_sec
        };

        validate_meraki_config_and_secrets(&mut merged_cfg, &merged_sec)?;
        update_by
            .data
            .insert("config".to_string(), Value::Object(merged_cfg));
        update_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }
}

// ---------- 3. DeviceManagementConnectionHooks ----------

pub(super) struct DeviceManagementConnectionHooks;

pub(super) fn validate_mdm_config_and_secrets(
    provider: &str,
    cfg: &mut Map<String, Value>,
    sec: &Map<String, Value>,
) -> Result<String, DbError> {
    let tenant = row_str(cfg, "tenant").to_string();
    if tenant.is_empty() {
        return Err(DbError::BadData("Tenant is required.".to_string()));
    }
    if let Some(iv) = cfg.get("readIntervalInMinutes").and_then(Value::as_i64) {
        if !MERAKI_VALID_INTERVALS.contains(&iv) {
            return Err(DbError::BadData(
                "readIntervalInMinutes must be one of 5, 10, 15, 30, or 60.".to_string(),
            ));
        }
    } else {
        cfg.insert("readIntervalInMinutes".to_string(), json!(15));
    }

    match provider {
        "esper" => {
            if row_str(sec, "apiKey").is_empty() {
                return Err(DbError::BadData("Esper apiKey is required.".to_string()));
            }
        }
        "intune" => {
            if row_str(cfg, "clientId").is_empty() || row_str(sec, "clientSecret").is_empty() {
                return Err(DbError::BadData(
                    "Microsoft Intune requires clientId and clientSecret.".to_string(),
                ));
            }
        }
        "workspaceone" | "workspace-one" => {
            let method = row_str(cfg, "authMethod");
            if method == "basic" {
                if row_str(cfg, "username").is_empty()
                    || row_str(sec, "apiKey").is_empty()
                    || row_str(sec, "password").is_empty()
                {
                    return Err(DbError::BadData(
                        "Workspace ONE basic sign-in requires username, apiKey, and password."
                            .to_string(),
                    ));
                }
            } else if row_str(cfg, "clientId").is_empty() || row_str(sec, "clientSecret").is_empty()
            {
                return Err(DbError::BadData(
                    "Workspace ONE OAuth requires clientId and clientSecret.".to_string(),
                ));
            }
        }
        "soti" => {
            if row_str(cfg, "clientId").is_empty()
                || row_str(cfg, "username").is_empty()
                || row_str(sec, "clientSecret").is_empty()
                || row_str(sec, "password").is_empty()
            {
                return Err(DbError::BadData(
                    "SOTI MobiControl requires clientId, username, clientSecret, and password."
                        .to_string(),
                ));
            }
        }
        _ => {
            return Err(DbError::BadData(
                "Choose a supported device management provider.".to_string(),
            ));
        }
    }

    Ok(tenant.chars().take(50).collect())
}

#[async_trait]
impl ModelHooks for DeviceManagementConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let raw_prov = row_str(&create_by.data, "provider").to_string();
        let effective = if raw_prov.is_empty() {
            "esper"
        } else {
            normalize_device_management_provider(&raw_prov).ok_or_else(|| {
                DbError::BadData("Choose a supported device management provider.".to_string())
            })?
        };
        create_by
            .data
            .insert("provider".to_string(), json!(effective));
        let mut cfg = parse_json_object(create_by.data.get("config"), "config")?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        let default_name = validate_mdm_config_and_secrets(effective, &mut cfg, &sec)?;
        let trimmed_name: String = row_str(&create_by.data, "name").chars().take(50).collect();
        create_by.data.insert(
            "name".to_string(),
            json!(if trimmed_name.is_empty() {
                default_name
            } else {
                trimmed_name
            }),
        );
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(n) = update_by.data.get("name").and_then(Value::as_str) {
            let trimmed: String = n.trim().chars().take(50).collect();
            if trimmed.is_empty() {
                return Err(DbError::BadData("Connection name is required.".to_string()));
            }
            update_by.data.insert("name".to_string(), json!(trimmed));
        }
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }

        let Some((_, current)) = find_caller_owned_connection_for_update(
            ctx,
            &mut update_by,
            "device management connection",
        )
        .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };

        let stored_prov_raw = row_str(&current, "provider").to_string();
        let stored_prov =
            normalize_device_management_provider(&stored_prov_raw).unwrap_or(&stored_prov_raw);
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if normalize_device_management_provider(inc_prov) != Some(stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }

        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
        let inc_cfg = if touches_cfg {
            parse_json_object(update_by.data.get("config"), "config")?
        } else {
            Map::new()
        };

        let stored_tenant = row_str(&stored_cfg, "tenant");
        let inc_tenant = row_str(&inc_cfg, "tenant");
        if !inc_tenant.is_empty()
            && !stored_tenant.is_empty()
            && !inc_tenant.eq_ignore_ascii_case(stored_tenant)
        {
            return Err(DbError::BadData(
                "The tenant of a connection cannot be changed. Create a new connection instead."
                    .to_string(),
            ));
        }
        let stored_cloud = row_str(&stored_cfg, "cloud");
        let inc_cloud = row_str(&inc_cfg, "cloud");
        if !inc_cloud.is_empty()
            && !stored_cloud.is_empty()
            && !inc_cloud.eq_ignore_ascii_case(stored_cloud)
        {
            return Err(DbError::BadData(
                "The cloud of a connection cannot be changed. Create a new connection instead."
                    .to_string(),
            ));
        }

        let mut merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
        let auth_method_changed = !row_str(&inc_cfg, "authMethod").is_empty()
            && row_str(&inc_cfg, "authMethod") != row_str(&stored_cfg, "authMethod");

        let merged_sec = if touches_sec {
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            if auth_method_changed {
                inc_sec
            } else {
                merge_secrets_json(&stored_sec, &inc_sec, None, stored_prov)?
            }
        } else if auth_method_changed {
            Map::new()
        } else {
            stored_sec
        };

        validate_mdm_config_and_secrets(stored_prov, &mut merged_cfg, &merged_sec)?;
        update_by
            .data
            .insert("config".to_string(), Value::Object(merged_cfg));
        update_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }
}

// ---------- 5. LlmObservabilityConnectionHooks ----------

pub(super) struct LlmObservabilityConnectionHooks;

pub(super) struct LlmUpdateCarry {
    pub(super) credentials_changed: bool,
}

#[async_trait]
impl ModelHooks for LlmObservabilityConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider = row_str(&create_by.data, "provider").to_string();
        if provider.is_empty() {
            return Err(DbError::BadData("provider is required.".to_string()));
        }
        let readers = row_str(&create_by.data, "conversationReaders");
        if !readers.is_empty() && !matches!(readers, "admins" | "everyone") {
            return Err(DbError::BadData(
                "conversationReaders must be \"admins\" or \"everyone\".".to_string(),
            ));
        }
        if row_str(&create_by.data, "name").is_empty() {
            create_by.data.insert("name".to_string(), json!(provider));
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, true)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&sec));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let readers = row_str(&update_by.data, "conversationReaders");
        if !readers.is_empty() && !matches!(readers, "admins" | "everyone") {
            return Err(DbError::BadData(
                "conversationReaders must be \"admins\" or \"everyone\".".to_string(),
            ));
        }
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }
        let Some((_, current)) = find_caller_owned_connection_for_update(
            ctx,
            &mut update_by,
            "LLM observability connection",
        )
        .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_prov = row_str(&current, "provider").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }
        let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
        let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
        let merged_cfg = if touches_cfg {
            let inc = parse_json_object(update_by.data.get("config"), "config")?;
            let merged = merge_settings_json(&stored_cfg, &inc);
            validate_config_urls(&merged, true)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged.clone()));
            merged
        } else {
            stored_cfg.clone()
        };
        let merged_sec = if touches_sec {
            let inc = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged = merge_secrets_json(&stored_sec, &inc, None, &stored_prov)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged));
            merged
        } else {
            stored_sec.clone()
        };

        let credentials_changed = merged_cfg != stored_cfg || merged_sec != stored_sec;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(LlmUpdateCarry {
                credentials_changed,
            }),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by.data.insert("nextPullAt".to_string(), Value::Null);
            update_by.data.insert("lastError".to_string(), Value::Null);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<LlmUpdateCarry>() else {
            return Ok(());
        };
        if !carry.credentials_changed {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for &id in updated_ids {
                let _ = sqlx::query(
                    r#"UPDATE "LlmObservabilityConnection"
                       SET "pullState" = NULL,
                           "lastPullResult" = NULL,
                           "lastPulledAt" = NULL,
                           "lastSuccessfulPullAt" = NULL
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .execute(pool)
                .await;
            }
        }
        Ok(())
    }
}

// ---------- 7. AuditLogExportHooks ----------

const AUDIT_LOG_EXPORT_DEFAULT_SCHEMA_VERSION: i64 = 3;
const AUDIT_LOG_EXPORT_MIN_SCHEMA_VERSION: i64 = 1;
const AUDIT_LOG_EXPORT_MAX_SCHEMA_VERSION: i64 = 3;

fn parse_audit_log_export_schema_version(
    val: Option<&Value>,
    allow_default: bool,
) -> Result<i64, DbError> {
    match val {
        None | Some(Value::Null) if allow_default => Ok(AUDIT_LOG_EXPORT_DEFAULT_SCHEMA_VERSION),
        Some(Value::Number(n)) => {
            if let Some(v) = n.as_i64() {
                if (AUDIT_LOG_EXPORT_MIN_SCHEMA_VERSION..=AUDIT_LOG_EXPORT_MAX_SCHEMA_VERSION)
                    .contains(&v)
                {
                    return Ok(v);
                }
            } else if let Some(f) = n.as_f64() {
                if f.is_finite()
                    && f.fract() == 0.0
                    && f >= AUDIT_LOG_EXPORT_MIN_SCHEMA_VERSION as f64
                    && f <= AUDIT_LOG_EXPORT_MAX_SCHEMA_VERSION as f64
                {
                    return Ok(f as i64);
                }
            }
            Err(DbError::BadData(
                "Schema version must be 1, 2 or 3.".to_string(),
            ))
        }
        _ => Err(DbError::BadData(
            "Schema version must be 1, 2 or 3.".to_string(),
        )),
    }
}

fn should_block_private_addresses_for_project_export(is_billing_enabled: bool) -> bool {
    let env = ou_config::EnvSource::from_process_env().unwrap_or_default();
    let mut warnings = Vec::new();
    ou_config::should_block_private_addresses(&env, is_billing_enabled, &mut warnings)
}

fn audit_log_export_allow_private(is_instance_export: bool, is_billing_enabled: bool) -> bool {
    if is_instance_export {
        true
    } else {
        !should_block_private_addresses_for_project_export(is_billing_enabled)
    }
}

fn validate_syslog_host_egress(raw_host: &str, allow_private: bool) -> Result<(), DbError> {
    let trimmed = raw_host.trim();
    if trimmed.is_empty()
        || trimmed.len() > 253
        || trimmed.bytes().any(|b| b <= 32 || b == 127)
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains('@')
    {
        return Err(DbError::BadData(
            "Host must be a host name or an IP address, without a scheme or a port, such as syslog.example.com."
                .to_string(),
        ));
    }
    let bare = trimmed.trim_start_matches('[').trim_end_matches(']');
    let colon_count = bare.matches(':').count();
    if colon_count == 1 {
        return Err(DbError::BadData(
            "Host must be a host name or an IP address, without a scheme or a port, such as syslog.example.com."
                .to_string(),
        ));
    }
    if is_forbidden_hostname(bare) {
        return Err(DbError::BadData(
            "Syslog host cannot target an internal or loopback address.".to_string(),
        ));
    }
    if !allow_private && is_private_hostname(bare) {
        return Err(DbError::BadData(
            "Syslog host cannot target an internal or private network host.".to_string(),
        ));
    }
    if let Ok(ip) = bare.parse::<IpAddr>() {
        match classify_ip(ip) {
            AddressTier::Forbidden => {
                return Err(DbError::BadData(
                    "Syslog host cannot target a loopback, link-local, or metadata address."
                        .to_string(),
                ));
            }
            AddressTier::Private if !allow_private => {
                return Err(DbError::BadData(
                    "Syslog host cannot target a private network address.".to_string(),
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn validate_audit_log_export_egress(
    dest_type: &str,
    cfg: &Map<String, Value>,
    allow_private: bool,
) -> Result<(), DbError> {
    validate_config_urls(cfg, allow_private)?;
    if dest_type.eq_ignore_ascii_case("syslog") {
        let host = cfg
            .get("host")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if !host.is_empty() {
            validate_syslog_host_egress(host, allow_private)?;
        }
    }
    Ok(())
}

pub(super) struct AuditLogExportHooks;

#[async_trait]
impl ModelHooks for AuditLogExportHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let has_project = extract_uuid_value(create_by.data.get("projectId")).is_some()
            || create_by.props.normalized_tenant_id().is_some();
        if !has_project && !create_by.props.is_root && !create_by.props.is_master_admin {
            return Err(DbError::NotAuthorized(
                "Only a master admin can export the audit log of the whole instance.".to_string(),
            ));
        }
        let dest_type = row_str(&create_by.data, "destinationType").to_string();
        if dest_type.is_empty() {
            return Err(DbError::BadData("destinationType is required.".to_string()));
        }
        let schema_version =
            parse_audit_log_export_schema_version(create_by.data.get("schemaVersion"), true)?;
        create_by
            .data
            .insert("schemaVersion".to_string(), Value::from(schema_version));

        if let Some(raw_starts) = create_by.data.get("startsAt").and_then(Value::as_str) {
            let parsed = DateTime::parse_from_rfc3339(raw_starts)
                .map_err(|_| DbError::BadData("startsAt must be a valid timestamp.".to_string()))?
                .with_timezone(&Utc);
            if parsed > Utc::now() + ChronoDuration::minutes(5) {
                return Err(DbError::BadData(
                    "startsAt cannot be more than 5 minutes in the future.".to_string(),
                ));
            }
        }
        let is_instance_export = !has_project;
        let allow_private = audit_log_export_allow_private(
            is_instance_export,
            ctx.service.rbac().is_billing_enabled,
        );
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_audit_log_export_egress(&dest_type, &cfg, allow_private)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        if sec.is_empty() {
            create_by.data.insert("secrets".to_string(), Value::Null);
        } else {
            create_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&sec));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_dest = update_by.data.contains_key("destinationType");
        if update_by.data.contains_key("schemaVersion") {
            let schema_version =
                parse_audit_log_export_schema_version(update_by.data.get("schemaVersion"), false)?;
            update_by
                .data
                .insert("schemaVersion".to_string(), Value::from(schema_version));
        }
        if let Some(v) = update_by.data.get("startsAt") {
            if v.is_null() {
                return Err(DbError::BadData("startsAt cannot be cleared.".to_string()));
            }
            if let Some(raw) = v.as_str() {
                let parsed = DateTime::parse_from_rfc3339(raw).map_err(|_| {
                    DbError::BadData("startsAt must be a valid timestamp.".to_string())
                })?;
                if parsed.with_timezone(&Utc) > Utc::now() + ChronoDuration::minutes(5) {
                    return Err(DbError::BadData(
                        "startsAt cannot be more than 5 minutes in the future.".to_string(),
                    ));
                }
            }
        }
        if !touches_cfg && !touches_sec && !touches_dest {
            return Ok(OnUpdate::new(update_by));
        }
        let Some((_, current)) =
            find_caller_owned_connection_for_update(ctx, &mut update_by, "audit log export")
                .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_dest = row_str(&current, "destinationType").to_string();
        if touches_dest {
            let inc_dest = row_str(&update_by.data, "destinationType");
            if !inc_dest.eq_ignore_ascii_case(&stored_dest) {
                return Err(DbError::BadData(
                    "The destinationType of an audit log export cannot be changed. Create a new export instead."
                        .to_string(),
                ));
            }
        }
        if touches_cfg {
            let is_instance_export = extract_uuid_value(current.get("projectId")).is_none();
            let allow_private = audit_log_export_allow_private(
                is_instance_export,
                ctx.service.rbac().is_billing_enabled,
            );
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let inc_cfg = parse_json_object(update_by.data.get("config"), "config")?;
            let merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
            validate_audit_log_export_egress(&stored_dest, &merged_cfg, allow_private)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
        }
        if touches_sec {
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged_sec = merge_secrets_json(&stored_sec, &inc_sec, None, &stored_dest)?;
            if merged_sec.is_empty() {
                update_by.data.insert("secrets".to_string(), Value::Null);
            } else {
                update_by
                    .data
                    .insert("secrets".to_string(), row_to_json_string(&merged_sec));
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by.data.contains_key("startsAt") {
            update_by
                .data
                .insert("cursorCreatedAt".to_string(), Value::Null);
            update_by
                .data
                .insert("cursorEntryId".to_string(), Value::Null);
        }
        if update_by.data.contains_key("startsAt")
            || update_by.data.contains_key("config")
            || update_by.data.contains_key("secrets")
            || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            update_by
                .data
                .insert("nextAttemptAt".to_string(), Value::Null);
            update_by
                .data
                .insert("consecutiveFailureCount".to_string(), json!(0));
        }
        Ok(())
    }
}

// ---------- 8. VideoCallConnectionHooks ----------

pub(super) struct VideoCallConnectionHooks;

#[async_trait]
impl ModelHooks for VideoCallConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let auth_method = row_str(&create_by.data, "authMethod").to_string();
        if auth_method.eq_ignore_ascii_case("oauth") && !create_by.props.is_root {
            return Err(DbError::BadData(
                "OAuth video call connections are created by signing in with the provider."
                    .to_string(),
            ));
        }
        if row_str(&create_by.data, "provider").is_empty() {
            return Err(DbError::BadData("provider is required.".to_string()));
        }
        let cfg = parse_json_object(create_by.data.get("config"), "config")?;
        validate_config_urls(&cfg, false)?;
        let sec = parse_json_object(create_by.data.get("secrets"), "secrets")?;
        create_by
            .data
            .insert("config".to_string(), Value::Object(cfg));
        if !sec.is_empty() {
            create_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&sec));
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("config");
        let touches_sec = update_by.data.contains_key("secrets");
        let touches_prov = update_by.data.contains_key("provider");
        if !touches_cfg && !touches_sec && !touches_prov {
            return Ok(OnUpdate::new(update_by));
        }
        let Some((_, current)) =
            find_caller_owned_connection_for_update(ctx, &mut update_by, "video call connection")
                .await?
        else {
            return Ok(OnUpdate::new(update_by));
        };
        let stored_prov = row_str(&current, "provider").to_string();
        let stored_auth = row_str(&current, "authMethod").to_string();
        if touches_prov {
            let inc_prov = row_str(&update_by.data, "provider");
            if !inc_prov.eq_ignore_ascii_case(&stored_prov) {
                return Err(DbError::BadData(
                    "The provider of a connection cannot be changed. Create a new connection instead."
                        .to_string(),
                ));
            }
        }
        if touches_sec && stored_auth.eq_ignore_ascii_case("oauth") && !update_by.props.is_root {
            return Err(DbError::BadData(
                "The credentials of a connection made by signing in are kept by OneUptime."
                    .to_string(),
            ));
        }
        if touches_cfg {
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let inc_cfg = parse_json_object(update_by.data.get("config"), "config")?;
            let merged_cfg = merge_settings_json(&stored_cfg, &inc_cfg);
            validate_config_urls(&merged_cfg, false)?;
            update_by
                .data
                .insert("config".to_string(), Value::Object(merged_cfg));
        }
        if touches_sec {
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let inc_sec = parse_json_object(update_by.data.get("secrets"), "secrets")?;
            let merged_sec = merge_secrets_json(&stored_sec, &inc_sec, None, &stored_prov)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&merged_sec));
        }
        Ok(OnUpdate::new(update_by))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn json_secret_merging_ssrf_and_cloud_validation_cover_all_branches() {
        // parse_json_object
        assert!(parse_json_object(None, "cfg").is_ok());
        assert!(parse_json_object(Some(&json!(null)), "cfg").is_ok());
        assert!(parse_json_object(Some(&json!("")), "cfg").is_ok());
        assert_eq!(
            parse_json_object(Some(&json!("{\"a\":1}")), "cfg")
                .ok()
                .and_then(|m| m.get("a").cloned()),
            Some(json!(1))
        );
        assert!(parse_json_object(Some(&json!("null")), "cfg").is_ok());
        assert!(parse_json_object(Some(&json!("not-json")), "cfg").is_err());
        assert!(parse_json_object(Some(&json!("[1,2]")), "cfg").is_err());
        assert!(parse_json_object(Some(&json!(42)), "cfg").is_err());

        // merge_secrets_json & merge_flat_provider_secrets & merge_settings_json
        let stored: Map<String, Value> = json!({"token": "old-tok", "apiKey": "old-key"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let provided: Map<String, Value> = json!({
            "token": "   ",
            "apiKey": null,
            "newKey": "fresh",
            "__proto__": "evil",
            "constructor": "evil"
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        let merged = merge_secrets_json(&stored, &provided, Some(&["apiKey", "token"]), "Test")
            .ok()
            .unwrap_or_default();
        assert_eq!(merged.get("token"), Some(&json!("old-tok")));
        assert!(!merged.contains_key("apiKey"));
        assert_eq!(merged.get("newKey"), Some(&json!("fresh")));
        assert!(!merged.contains_key("__proto__"));
        // Removing unknown key with known_keys refused
        let bad_remove: Map<String, Value> = json!({"unknownKey": null})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(merge_secrets_json(&stored, &bad_remove, Some(&["token"]), "Test").is_err());
        assert!(merge_flat_provider_secrets(&stored, &provided).is_ok());
        let merged_cfg = merge_settings_json(&stored, &provided);
        assert!(!merged_cfg.contains_key("__proto__"));
        assert_eq!(merged_cfg.get("newKey"), Some(&json!("fresh")));

        // validate_outbound_http_url & validate_config_urls
        assert!(validate_outbound_http_url("https://api.example.com/v1", "url", false).is_ok());
        assert!(validate_outbound_http_url("", "url", false).is_err());
        assert!(validate_outbound_http_url("not a url", "url", false).is_err());
        assert!(validate_outbound_http_url("ftp://api.example.com", "url", false).is_err());
        assert!(validate_outbound_http_url("http://127.0.0.1/admin", "url", false).is_err());
        assert!(validate_outbound_http_url("http://169.254.169.254/latest", "url", true).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.5/api", "url", false).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.5/api", "url", true).is_ok());
        assert!(validate_outbound_http_url("http://localhost/x", "url", false).is_err());
        let ok_cfg: Map<String, Value> =
            json!({"endpointUrl": "https://api.example.com", "other": "val"})
                .as_object()
                .cloned()
                .unwrap_or_default();
        assert!(validate_config_urls(&ok_cfg, false).is_ok());
        let bad_cfg: Map<String, Value> = json!({"apiEndpoint": "http://127.0.0.1:8080"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert!(validate_config_urls(&bad_cfg, false).is_err());

        // single_query_uuid, extract_uuid_value, is_valid_role_arn_str, waf helpers
        let id = Uuid::new_v4();
        let q1: Map<String, Value> = json!({"_id": id.to_string()})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let q2: Map<String, Value> = json!({"_id": {"value": id.to_string()}})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(single_query_uuid(&q1, "conn").ok(), Some(id));
        assert_eq!(single_query_uuid(&q2, "conn").ok(), Some(id));
        assert!(single_query_uuid(&Map::new(), "conn").is_err());
        assert_eq!(
            extract_uuid_value(Some(&json!({"_id": id.to_string()}))),
            Some(id)
        );
        assert!(is_valid_role_arn_str(
            "arn:aws:iam::123456789012:role/ReadOnly"
        ));
        assert!(is_valid_role_arn_str(
            "arn:aws-us-gov:iam::123456789012:role/ReadOnly"
        ));
        assert!(!is_valid_role_arn_str("arn:aws:iam::123:role/Bad"));
        assert!(is_waf_blocklist_on(Some(&json!("rule"))));
        assert!(is_waf_blocklist_on(Some(&json!("code"))));
        assert!(!is_waf_blocklist_on(Some(&json!("off"))));
        assert!(does_waf_blocklist_add_rule(Some(&json!("rule"))));
        assert_eq!(
            waf_blocklist_setting_title("azure"),
            "Block addresses in Azure WAF"
        );
        assert_eq!(
            waf_blocklist_setting_title("gcp"),
            "Block addresses in Cloud Armor"
        );
        assert_eq!(
            waf_blocklist_setting_title("aws"),
            "Block addresses in AWS WAF"
        );
        assert_eq!(random_hex_secret_32().len(), 64);

        // validate_and_derive_cloud: aws role + access key, azure, gcp, errors
        let mut aws_role_cfg = json!({"roleArn": "arn:aws:iam::123456789012:role/OneUptime"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_role_cfg, &Map::new())
                .ok()
                .as_deref(),
            Some("AWS 123456789012")
        );
        assert_eq!(aws_role_cfg.get("authMethod"), Some(&json!("aws-role")));
        let mut aws_key_cfg = Map::new();
        let aws_key_sec = json!({"accessKeyId": "AKIA123", "secretAccessKey": "sec123"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_key_cfg, &aws_key_sec)
                .ok()
                .as_deref(),
            Some("AWS")
        );
        assert!(validate_and_derive_cloud("aws", &mut Map::new(), &Map::new()).is_err());

        let mut az_cfg = json!({"tenantId": "contoso.onmicrosoft.com", "clientId": id.to_string()})
            .as_object()
            .cloned()
            .unwrap_or_default();
        let az_sec = json!({"clientSecret": "s3cr3t"})
            .as_object()
            .cloned()
            .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("azure", &mut az_cfg, &az_sec)
                .ok()
                .as_deref(),
            Some("Azure")
        );
        assert!(validate_and_derive_cloud("azure", &mut Map::new(), &az_sec).is_err());

        let mut gcp_cfg = Map::new();
        let gcp_sec = json!({
            "serviceAccountJson": json!({
                "client_email": "sa@demo.iam.gserviceaccount.com",
                "private_key": "-----BEGIN PRIVATE KEY-----\nabc\n-----END PRIVATE KEY-----",
                "project_id": "demo-proj"
            })
            .to_string()
        })
        .as_object()
        .cloned()
        .unwrap_or_default();
        assert_eq!(
            validate_and_derive_cloud("gcp", &mut gcp_cfg, &gcp_sec)
                .ok()
                .as_deref(),
            Some("Google Cloud demo-proj")
        );
        assert!(validate_and_derive_cloud("gcp", &mut Map::new(), &Map::new()).is_err());
        assert!(validate_and_derive_cloud("unknown", &mut Map::new(), &Map::new()).is_err());
    }

    #[test]
    fn connection_hooks_coverage_push_mdm_meraki_and_secret_merging() {
        // 1. validate_mdm_config_and_secrets: all 4 providers + errors
        assert!(validate_mdm_config_and_secrets("esper", &mut Map::new(), &Map::new()).is_err());
        let mut bad_iv = Map::from_iter([
            ("tenant".into(), json!("acme")),
            ("readIntervalInMinutes".into(), json!(7)),
        ]);
        assert!(validate_mdm_config_and_secrets("esper", &mut bad_iv, &Map::new()).is_err());

        let mut esper_cfg = Map::from_iter([("tenant".into(), json!("acme-esper"))]);
        assert!(validate_mdm_config_and_secrets("esper", &mut esper_cfg, &Map::new()).is_err());
        let esper_sec = Map::from_iter([("apiKey".into(), json!("k1"))]);
        assert_eq!(
            validate_mdm_config_and_secrets("esper", &mut esper_cfg, &esper_sec)
                .ok()
                .as_deref(),
            Some("acme-esper")
        );

        let mut intune_cfg = Map::from_iter([("tenant".into(), json!("acme.onmicrosoft.com"))]);
        assert!(validate_mdm_config_and_secrets("intune", &mut intune_cfg, &Map::new()).is_err());
        intune_cfg.insert("clientId".into(), json!("cid"));
        let intune_sec = Map::from_iter([("clientSecret".into(), json!("csec"))]);
        assert!(validate_mdm_config_and_secrets("intune", &mut intune_cfg, &intune_sec).is_ok());

        let mut ws1_basic = Map::from_iter([
            ("tenant".into(), json!("ws1.example.com")),
            ("authMethod".into(), json!("basic")),
        ]);
        assert!(
            validate_mdm_config_and_secrets("workspaceone", &mut ws1_basic, &Map::new()).is_err()
        );
        ws1_basic.insert("username".into(), json!("admin"));
        let ws1_bsec = Map::from_iter([
            ("apiKey".into(), json!("k")),
            ("password".into(), json!("p")),
        ]);
        assert!(validate_mdm_config_and_secrets("workspaceone", &mut ws1_basic, &ws1_bsec).is_ok());

        let mut ws1_oauth = Map::from_iter([("tenant".into(), json!("ws1.example.com"))]);
        assert!(
            validate_mdm_config_and_secrets("workspace-one", &mut ws1_oauth, &Map::new()).is_err()
        );
        ws1_oauth.insert("clientId".into(), json!("c"));
        assert!(
            validate_mdm_config_and_secrets("workspace-one", &mut ws1_oauth, &intune_sec).is_ok()
        );

        let mut soti_cfg = Map::from_iter([("tenant".into(), json!("soti.example.com"))]);
        assert!(validate_mdm_config_and_secrets("soti", &mut soti_cfg, &Map::new()).is_err());
        soti_cfg.insert("clientId".into(), json!("c"));
        soti_cfg.insert("username".into(), json!("u"));
        let soti_sec = Map::from_iter([
            ("clientSecret".into(), json!("cs")),
            ("password".into(), json!("pw")),
        ]);
        assert!(validate_mdm_config_and_secrets("soti", &mut soti_cfg, &soti_sec).is_ok());
        assert!(validate_mdm_config_and_secrets("bogus", &mut soti_cfg, &soti_sec).is_err());

        // 2. validate_meraki_config_and_secrets edge cases
        let mut m_cfg = Map::from_iter([("region".into(), json!("mars"))]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg, &Map::new()).is_err());
        let mut m_cfg2 = Map::from_iter([
            ("region".into(), json!("global")),
            ("organizationId".into(), json!("org-1")),
            ("readIntervalInMinutes".into(), json!(99)),
        ]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg2, &Map::new()).is_err());
        let mut m_cfg3 = Map::from_iter([
            ("region".into(), json!("global")),
            ("organizationId".into(), json!("org-1")),
            ("readIntervalInMinutes".into(), json!(15)),
        ]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg3, &Map::new()).is_err());
        let m_sec = Map::from_iter([("apiKey".into(), json!("meraki-key"))]);
        assert!(validate_meraki_config_and_secrets(&mut m_cfg3, &m_sec).is_ok());

        // 3. parse_json_object, merge_secrets_json, merge_settings_json
        assert!(parse_json_object(Some(&json!("not-json")), "cfg").is_err());
        assert!(parse_json_object(Some(&json!(42)), "cfg").is_err());
        assert_eq!(
            parse_json_object(Some(&json!(r#"{"a":1}"#)), "cfg")
                .ok()
                .map(|m| m.len()),
            Some(1)
        );
        let stored_s = Map::from_iter([("apiKey".into(), json!("old-key"))]);
        let inc_s = Map::from_iter([("apiKey".into(), json!(""))]);
        assert_eq!(
            merge_secrets_json(&stored_s, &inc_s, Some(&["apiKey"]), "Meraki")
                .ok()
                .and_then(|m| m.get("apiKey").and_then(Value::as_str).map(str::to_string))
                .as_deref(),
            Some("old-key")
        );
        assert!(merge_secrets_json(
            &stored_s,
            &Map::from_iter([("evil".into(), Value::Null)]),
            Some(&["apiKey"]),
            "Meraki"
        )
        .is_err());
        let merged_cfg = merge_settings_json(
            &Map::from_iter([("a".into(), json!(1)), ("b".into(), json!(2))]),
            &Map::from_iter([("b".into(), Value::Null), ("c".into(), json!(3))]),
        );
        assert_eq!(merged_cfg.get("b"), Some(&Value::Null));
        assert_eq!(merged_cfg.get("c"), Some(&json!(3)));

        // 4. validate_outbound_http_url & validate_config_urls
        assert!(validate_outbound_http_url("not-a-url", "u", false).is_err());
        assert!(validate_outbound_http_url("ftp://example.com", "u", false).is_err());
        assert!(validate_outbound_http_url("http://localhost/x", "u", true).is_err());
        assert!(validate_outbound_http_url("http://127.0.0.1/x", "u", true).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.1/x", "u", false).is_err());
        assert!(validate_outbound_http_url("http://10.0.0.1/x", "u", true).is_ok());
        assert!(validate_outbound_http_url("http://svc.cluster.local/x", "u", false).is_err());
        assert!(validate_outbound_http_url("https://api.example.com/v1", "u", false).is_ok());
        let cfg_urls = Map::from_iter([
            ("apiUrl".into(), json!("https://api.example.com")),
            ("customEndpoint".into(), json!("http://127.0.0.1/bad")),
        ]);
        assert!(validate_config_urls(&cfg_urls, false).is_err());
        assert!(validate_config_urls(
            &Map::from_iter([("apiUrl".into(), json!("https://api.example.com"))]),
            false
        )
        .is_ok());

        // 5. single_query_uuid, extract_uuid_value, is_valid_role_arn_str, random_hex_secret_32, WAF helpers
        let u = Uuid::new_v4();
        assert_eq!(
            single_query_uuid(
                &Map::from_iter([("_id".into(), json!(u.to_string()))]),
                "conn"
            )
            .ok(),
            Some(u)
        );
        assert_eq!(
            single_query_uuid(
                &Map::from_iter([("_id".into(), json!({"value": u.to_string()}))]),
                "conn"
            )
            .ok(),
            Some(u)
        );
        assert!(single_query_uuid(&Map::new(), "conn").is_err());
        assert!(
            single_query_uuid(&Map::from_iter([("_id".into(), json!("bad"))]), "conn").is_err()
        );
        assert_eq!(
            extract_uuid_value(Some(&json!({"_id": u.to_string()}))),
            Some(u)
        );
        assert_eq!(extract_uuid_value(Some(&json!(42))), None);
        assert_eq!(random_hex_secret_32().len(), 64);
        assert!(is_valid_role_arn_str(
            "arn:aws:iam::123456789012:role/ReadOnly"
        ));
        assert!(!is_valid_role_arn_str("arn:aws:iam::short:role/ReadOnly"));
        assert!(is_waf_blocklist_on(Some(&json!("rule"))));
        assert!(is_waf_blocklist_on(Some(&json!("code"))));
        assert!(!is_waf_blocklist_on(Some(&json!("off"))));
        assert!(does_waf_blocklist_add_rule(Some(&json!("rule"))));
        assert!(!does_waf_blocklist_add_rule(Some(&json!("code"))));
        assert_eq!(
            waf_blocklist_setting_title("azure"),
            "Block addresses in Azure WAF"
        );
        assert_eq!(
            waf_blocklist_setting_title("gcp"),
            "Block addresses in Cloud Armor"
        );
        assert_eq!(
            waf_blocklist_setting_title("aws"),
            "Block addresses in AWS WAF"
        );

        // 6. validate_and_derive_cloud (AWS role/keys/missing, Azure, GCP, unknown)
        let mut aws_role = Map::from_iter([(
            "roleArn".into(),
            json!("arn:aws:iam::123456789012:role/ReadOnly"),
        )]);
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_role, &Map::new())
                .ok()
                .as_deref(),
            Some("AWS 123456789012")
        );
        let mut aws_bad_role = Map::from_iter([("roleArn".into(), json!("bad-arn"))]);
        assert!(validate_and_derive_cloud("aws", &mut aws_bad_role, &Map::new()).is_err());
        let mut aws_ak = Map::new();
        let aws_sec = Map::from_iter([
            ("accessKeyId".into(), json!("AKIA123")),
            ("secretAccessKey".into(), json!("sec")),
        ]);
        assert_eq!(
            validate_and_derive_cloud("aws", &mut aws_ak, &aws_sec)
                .ok()
                .as_deref(),
            Some("AWS")
        );
        assert!(validate_and_derive_cloud("aws", &mut Map::new(), &Map::new()).is_err());

        let mut az_cfg = Map::new();
        assert!(validate_and_derive_cloud("azure", &mut az_cfg, &Map::new()).is_err());
        az_cfg.insert("tenantId".into(), json!("t1"));
        az_cfg.insert("clientId".into(), json!("not-a-uuid"));
        assert!(validate_and_derive_cloud("azure", &mut az_cfg, &Map::new()).is_err());
        az_cfg.insert("clientId".into(), json!(u.to_string()));
        assert!(validate_and_derive_cloud("azure", &mut az_cfg, &Map::new()).is_err());
        assert_eq!(
            validate_and_derive_cloud(
                "azure",
                &mut az_cfg,
                &Map::from_iter([("clientSecret".into(), json!("s"))])
            )
            .ok()
            .as_deref(),
            Some("Azure")
        );

        let mut gcp_cfg = Map::new();
        assert!(validate_and_derive_cloud("gcp", &mut gcp_cfg, &Map::new()).is_err());
        assert!(validate_and_derive_cloud(
            "gcp",
            &mut gcp_cfg,
            &Map::from_iter([("serviceAccountKey".into(), json!("{bad"))])
        )
        .is_err());
        assert!(validate_and_derive_cloud(
            "gcp",
            &mut gcp_cfg,
            &Map::from_iter([(
                "serviceAccountJson".into(),
                json!(r#"{"client_email":"a"}"#)
            )])
        )
        .is_err());
        let gcp_sa_with_proj = json!({
            "client_email": "sa@p.iam.gserviceaccount.com",
            "private_key": "KEY",
            "project_id": "proj-1"
        })
        .to_string();
        assert_eq!(
            validate_and_derive_cloud(
                "gcp",
                &mut gcp_cfg,
                &Map::from_iter([("serviceAccountJson".into(), json!(gcp_sa_with_proj))])
            )
            .ok()
            .as_deref(),
            Some("Google Cloud proj-1")
        );
        let gcp_sa_no_proj = json!({
            "client_email": "sa@p.iam.gserviceaccount.com",
            "private_key": "KEY"
        })
        .to_string();
        assert_eq!(
            validate_and_derive_cloud(
                "gcp",
                &mut Map::new(),
                &Map::from_iter([("serviceAccountJson".into(), json!(gcp_sa_no_proj))])
            )
            .ok()
            .as_deref(),
            Some("Google Cloud")
        );
        assert!(validate_and_derive_cloud("other", &mut Map::new(), &Map::new()).is_err());
    }
}
