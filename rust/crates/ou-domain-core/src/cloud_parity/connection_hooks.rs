use super::*;
use crate::device_management::check_ins::ReadConnection;
use crate::device_management::connected_already::assert_tenant_not_connected;
use crate::device_management::gone;
use crate::network_controller::inventory::forget_readings;
use ou_db_pg::{find_table, PgService};
use ou_notifications::video_calls;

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

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter(
            ["_id", "projectId"].map(|column| (column.to_string(), Value::Bool(true))),
        );
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let controllers: Vec<DeletedController> = rows
            .iter()
            .filter_map(|row| {
                Some(DeletedController {
                    id: extract_uuid_value(row.get("_id"))?,
                    project_id: extract_uuid_value(row.get("projectId"))?,
                })
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(controllers),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        forget_deleted_controllers(ctx, on_delete, deleted_ids).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        forget_deleted_controllers(ctx, on_delete, deleted_ids).await;
        Ok(())
    }
}

/// A network controller connection a delete removes, read before it does.
struct DeletedController {
    id: Uuid,
    project_id: Uuid,
}

/// Once connections are deleted, nothing brings what they said of the project's network devices
/// up to date, so it goes too. That it could not be taken off does not fail the delete.
async fn forget_deleted_controllers(
    ctx: HookContext<'_>,
    on_delete: &mut OnDelete,
    deleted_ids: &[Uuid],
) {
    let controllers = on_delete
        .carry_forward
        .take::<Vec<DeletedController>>()
        .unwrap_or_default();
    let Some(pool) = ctx.service.primary_pool() else {
        return;
    };
    for DeletedController { id, project_id } in controllers {
        if !deleted_ids.contains(&id) {
            continue;
        }
        if let Err(error) = forget_readings(pool, project_id, id).await {
            tracing::error!(
                "Network controller connection {id} was deleted, but what it said of the project's devices could not be taken off them: {error}"
            );
        }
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
        ctx: HookContext<'_>,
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
        let cfg = Value::Object(cfg);
        assert_tenant_not_connected(ctx, &create_by, effective, &cfg).await?;
        let trimmed_name: String = row_str(&create_by.data, "name").chars().take(50).collect();
        create_by.data.insert(
            "name".to_string(),
            json!(if trimmed_name.is_empty() {
                default_name
            } else {
                trimmed_name
            }),
        );
        create_by.data.insert("config".to_string(), cfg);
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
        let touches_settings = ["config", "secrets", "provider"]
            .iter()
            .any(|column| update_by.data.contains_key(*column));
        if touches_settings {
            check_mdm_settings_of_update(ctx, &mut update_by).await?;
        }
        // Read after the settings' checks, which name the one row they allow by its plain id:
        // reading the rows holds the update to them.
        let turned_off = mdm_connections_turned_off(ctx, &mut update_by).await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(turned_off),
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

    /// What tells that a connection is not read is over once it is turned off
    /// ([`gone::after_turned_off`]): only for those the update wrote, and never failing it.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let turned_off = connections_written(&mut on_update.carry_forward, updated_ids);
        let person = on_update.update_by.props.user_id.as_deref();
        gone::after_turned_off(ctx.service, &turned_off, person).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &gone::columns())
            .await?;
        let connections: Vec<ReadConnection> =
            rows.iter().filter_map(gone::connection_of).collect();
        gone::before_deleted(ctx.service, &connections).await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(connections),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let deleted = connections_written(&mut on_delete.carry_forward, deleted_ids);
        let person = on_delete.delete_by.props.user_id.as_deref();
        gone::after_deleted(ctx.service, &deleted, person).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}

/// The connections carried to the end of a write that it did write.
fn connections_written(carried: &mut CarryForward, written: &[Uuid]) -> Vec<ReadConnection> {
    let mut connections = carried.take::<Vec<ReadConnection>>().unwrap_or_default();
    connections.retain(|connection| written.contains(&connection.owner.connection_id));
    connections
}

/// The connections an update turns off: those it writes `isEnabled` false to that are on now,
/// read as the update writes them. Writing the switch back as it is turns nothing off.
async fn mdm_connections_turned_off(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<Vec<ReadConnection>, DbError> {
    let is_off = |row: &PgRow| row.get("isEnabled") == Some(&Value::Bool(false));
    if !is_off(&update_by.data) {
        return Ok(Vec::new());
    }
    let rows = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &gone::columns())
        .await?;
    Ok(rows
        .iter()
        .filter(|row| !is_off(row))
        .filter_map(gone::connection_of)
        .collect())
}

/// An update of a connection's settings or credentials, checked and made ready to store: one
/// connection at a time, its service and tenant fixed, its secrets kept or replaced.
async fn check_mdm_settings_of_update(
    ctx: HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let touches_cfg = update_by.data.contains_key("config");
    let touches_sec = update_by.data.contains_key("secrets");
    let touches_prov = update_by.data.contains_key("provider");
    let Some((_, current)) =
        find_caller_owned_connection_for_update(ctx, update_by, "device management connection")
            .await?
    else {
        return Ok(());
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
    Ok(())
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

/// Node `VideoCallConnectionService`: only settings a call can be started with are saved.
pub(super) struct VideoCallConnectionHooks;

#[async_trait]
impl ModelHooks for VideoCallConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let provider = data
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let config = video_calls::read_connection_settings(data.get("config"), "Configuration")
            .map_err(DbError::BadData)?;
        let secrets = video_calls::read_connection_settings(data.get("secrets"), "Credentials")
            .map_err(DbError::BadData)?;
        let (config, auth_method) = match data.get("authMethod") {
            Some(Value::String(method)) if method == video_calls::SIGNED_IN => {
                if !create_by.props.is_root {
                    return Err(DbError::BadData(format!(
                        "A connection made by signing in is created by signing in: use Connect on {} in Project Settings > Workspace > Video Calls.",
                        video_calls::provider_title(&provider)
                    )));
                }
                if row_str(&secrets, "refreshToken").is_empty() {
                    return Err(DbError::BadData(
                        "A connection made by signing in needs the sign-in's tokens.".to_string(),
                    ));
                }
                let config = video_calls::check_settings_after_sign_in(&provider, config);
                (config, json!(video_calls::SIGNED_IN))
            }
            Some(method) if !method.is_null() && method != video_calls::OWN_APP => {
                return Err(DbError::BadData(format!(
                    "Auth method must be {}. A connection made by signing in is created by signing in.",
                    video_calls::OWN_APP
                )));
            }
            _ => {
                let config = video_calls::check_connection_settings(&provider, config, &secrets);
                // A standing link signs in to nothing.
                let is_link = provider == video_calls::CUSTOM_LINK_PROVIDER;
                (config, json!((!is_link).then_some(video_calls::OWN_APP)))
            }
        };
        data.insert(
            "config".to_string(),
            Value::Object(config.map_err(DbError::BadData)?),
        );
        data.insert("secrets".to_string(), row_to_json_string(&secrets));
        data.insert("authMethod".to_string(), auth_method);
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
        let provider = row_str(&current, "provider").to_string();
        if touches_prov && row_str(&update_by.data, "provider") != provider {
            return Err(DbError::BadData(
                "The provider of a video call connection cannot be changed. Create a new connection instead."
                    .to_string(),
            ));
        }
        if !touches_cfg && !touches_sec {
            return Ok(OnUpdate::new(update_by));
        }
        let is_signed_in = row_str(&current, "authMethod") == video_calls::SIGNED_IN;
        if touches_sec && is_signed_in {
            return Err(DbError::BadData(format!(
                "The credentials of a connection made by signing in are kept by OneUptime. To sign in again, reconnect {} in Project Settings > Workspace > Video Calls.",
                video_calls::provider_title(&provider)
            )));
        }
        // What is sent replaces the stored settings, and what stays has to go with it.
        let read = |row: &PgRow, column: &str, label: &str| {
            video_calls::read_connection_settings(row.get(column), label).map_err(DbError::BadData)
        };
        let config_from = if touches_cfg {
            &update_by.data
        } else {
            &current
        };
        let config = read(config_from, "config", "Configuration")?;
        let checked = if is_signed_in {
            video_calls::check_settings_after_sign_in(&provider, config)
        } else {
            let stored = read(&current, "secrets", "Credentials")?;
            let sent = read(&update_by.data, "secrets", "Credentials")?;
            let secrets = video_calls::merge_connection_secrets(&provider, &stored, &sent)
                .map_err(DbError::BadData)?;
            let checked = video_calls::check_connection_settings(&provider, config, &secrets);
            if touches_sec {
                update_by
                    .data
                    .insert("secrets".to_string(), row_to_json_string(&secrets));
            }
            checked
        };
        let config = checked.map_err(DbError::BadData)?;
        if touches_cfg {
            update_by
                .data
                .insert("config".to_string(), Value::Object(config));
        }
        Ok(OnUpdate::new(update_by))
    }
}
