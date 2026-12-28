use super::cloud_settings::{changed_connection, new_connection};
use super::*;
use crate::cloud_live_reads::account_of_role_arn;
use crate::device_management::check_ins::ReadConnection;
use crate::device_management::connected_already::assert_tenant_not_connected;
use crate::device_management::device::Provider;
use crate::device_management::gone::{self, GoneConnection, Went};
use crate::device_management::saved_settings;
use crate::network_controller::inventory::forget_readings;
use crate::network_controller::meraki::substring_utf16;
use crate::network_controller::saved_settings::{
    self as controller_settings, assert_organization_not_connected,
};
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::{find_table, PgService};
use ou_model_hooks::audit_log_export::{
    read_record_version, read_start, ExportSettings, NEWEST_RECORD_VERSION,
};
use ou_model_hooks::connections::{find_caller_owned_connection_for_update, name_connection};
use ou_notifications::video_calls;

// ============================================================================
// Connection & Credential Model Hooks (`#14467` Findings 3, 4, 6, 7)
// ============================================================================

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

async fn pick_cloud_telemetry_service_name(
    pool: Option<&PgPool>,
    project_id: Uuid,
    base_name: &str,
) -> Result<String, DbError> {
    let trimmed: String = base_name.trim().chars().take(90).collect();
    let base = if trimmed.is_empty() {
        "Cloud".to_string()
    } else {
        trimmed
    };
    let Some(pool) = pool else {
        return Ok(base);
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
        .map_err(|err| DbError::Database(err.to_string()))?;
        if !taken {
            return Ok(candidate);
        }
    }
    let suffix = &Uuid::new_v4().to_string()[..8];
    Ok(format!("{base} {suffix}"))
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
        .map_err(|err| DbError::Database(err.to_string()))?;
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
    let service_name = pick_cloud_telemetry_service_name(pool, project_id, base_name).await?;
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

/// What a connection's reads found of its resources: found again with other settings. Where its
/// metrics were read up to is kept: reading it again would write each datapoint twice.
const FOUND_WITH_THE_SETTINGS: [&str; 6] = [
    "inventoryAt",
    "fullSweepAt",
    "activePairs",
    "disabledRegions",
    "azureMetricDefinitions",
    "accounts",
];

/// The accounts a connection's reads found in its organization, listed once a day.
const FOUND_IN_THE_ORGANIZATION: [&str; 3] = [
    "organizationAccounts",
    "organizationListedAt",
    "organizationAccountCount",
];

/// Whether a connection may read another organization with its new settings. The role of an AWS
/// connection is in the organization's management account; a Google Cloud key does not say which
/// organization it is for.
fn may_read_another_organization(
    provider: &str,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) -> bool {
    let account = |config| account_of_role_arn(row_str(config, "roleArn"));
    provider == "gcp" || account(before) != account(after)
}

#[async_trait]
impl ModelHooks for CloudConnectionHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let connection = new_connection(
            row_str(&create_by.data, "provider"),
            create_by.data.get("config"),
            create_by.data.get("secrets"),
        )?;
        name_connection(&mut create_by, connection.name);
        create_by.data.extend([
            ("provider".to_string(), json!(connection.provider)),
            ("config".to_string(), Value::Object(connection.config)),
            (
                "secrets".to_string(),
                row_to_json_string(&connection.secrets),
            ),
        ]);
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
        if touches_cfg || touches_sec || update_by.data.get("isEnabled") == Some(&Value::Bool(true))
        {
            // It is read again at once, and its last error was about the old settings.
            let now = ["nextPullAt", "lastError"].map(|column| (column.to_string(), Value::Null));
            update_by.server_set_columns.extend(now);
        }
        if !touches_cfg && !touches_sec && !touches_prov {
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

        if touches_cfg || touches_sec {
            let stored_cfg = parse_json_object(current.get("config"), "stored config")?;
            let stored_sec = parse_json_object(current.get("secrets"), "stored secrets")?;
            let changed = changed_connection(
                norm_stored,
                (&stored_cfg, &stored_sec),
                (update_by.data.get("config"), update_by.data.get("secrets")),
            )?;
            // A connection that enforces the blocklist in a WAF keeps the setting that lets it
            // (`CloudConnectionService.onBeforeUpdate`): turned off, or on AWS no longer adding the
            // rule itself, OneUptime's rules would stay in its WAFs, kept by nobody.
            let waf_before = stored_cfg.get(WAF_BLOCKLIST_FIELD_KEY);
            let waf_after = changed.config.get(WAF_BLOCKLIST_FIELD_KEY);
            let project_id = current
                .get("projectId")
                .and_then(ou_db_pg::relation_id::read)
                .unwrap_or_default();
            if is_waf_blocklist_on(waf_before) && !is_waf_blocklist_on(waf_after) {
                crate::hooks::refuse_while_enforcing_blocklist(
                    ctx.service,
                    &project_id,
                    &id.to_string(),
                    Some(norm_stored),
                    &format!("turn off {}", waf_blocklist_setting_title(norm_stored)),
                )
                .await?;
            } else if norm_stored == "aws"
                && does_waf_blocklist_add_rule(waf_before)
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
            let is_another =
                may_read_another_organization(norm_stored, &stored_cfg, &changed.config);
            update_by.data.extend([
                ("config".to_string(), Value::Object(changed.config)),
                ("secrets".to_string(), row_to_json_string(&changed.secrets)),
            ]);
            let found = current.get("pullState").and_then(Value::as_object);
            let mut found = found.cloned().unwrap_or_default();
            found.retain(|key, _| {
                let key = key.as_str();
                !(FOUND_WITH_THE_SETTINGS.contains(&key)
                    || is_another && FOUND_IN_THE_ORGANIZATION.contains(&key))
            });
            update_by
                .server_set_columns
                .insert("pullState".to_string(), Value::Object(found));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ---------- 2. NetworkControllerConnectionHooks ----------

pub(super) struct NetworkControllerConnectionHooks;

#[async_trait]
impl ModelHooks for NetworkControllerConnectionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider = row_str(&create_by.data, "provider");
        if !provider.is_empty() && !provider.eq_ignore_ascii_case("meraki") {
            return Err(DbError::BadData(
                "Controller must be 'meraki': the network controllers OneUptime can read."
                    .to_string(),
            ));
        }
        let given = parse_json_object(create_by.data.get("config"), "Settings")?;
        let config = controller_settings::new_config(&given).map_err(DbError::BadData)?;
        let given = parse_json_object(create_by.data.get("secrets"), "Credentials")?;
        let secrets =
            controller_settings::credentials(&given, &Map::new()).map_err(DbError::BadData)?;
        assert_organization_not_connected(ctx, &create_by, &config).await?;
        let organization = config["organizationName"].as_str().unwrap_or("");
        let default_name = match substring_utf16(organization, 50) {
            "" => "Cisco Meraki".to_string(),
            name => name.to_string(),
        };
        name_connection(&mut create_by, default_name);
        create_by
            .data
            .insert("provider".to_string(), json!("meraki"));
        create_by.data.insert("config".to_string(), config);
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&secrets));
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

        let provider = |row: &PgRow| row_str(row, "provider").to_ascii_lowercase();
        if touches_prov && provider(&update_by.data) != provider(&current) {
            return Err(DbError::BadData(
                "The controller of a connection cannot be changed. Connect it anew instead."
                    .to_string(),
            ));
        }
        if touches_cfg {
            let stored = parse_json_object(current.get("config"), "stored config")?;
            let given = parse_json_object(update_by.data.get("config"), "Settings")?;
            let config =
                controller_settings::changed_config(&stored, &given).map_err(DbError::BadData)?;
            update_by.data.insert("config".to_string(), config);
        }
        if touches_sec {
            let kept = parse_json_object(current.get("secrets"), "stored secrets")?;
            let given = parse_json_object(update_by.data.get("secrets"), "Credentials")?;
            let secrets =
                controller_settings::credentials(&given, &kept).map_err(DbError::BadData)?;
            update_by
                .data
                .insert("secrets".to_string(), row_to_json_string(&secrets));
        }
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

const UNKNOWN_DEVICE_SERVICE: &str = "Service must be 'esper', 'intune', 'workspaceone' or 'soti': the device management services OneUptime can read.";

#[async_trait]
impl ModelHooks for DeviceManagementConnectionHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider = match row_str(&create_by.data, "provider") {
            "" => Provider::Esper,
            named => normalize_device_management_provider(named)
                .map(Provider::read)
                .ok_or_else(|| DbError::BadData(UNKNOWN_DEVICE_SERVICE.to_string()))?,
        };
        let given = parse_json_object(create_by.data.get("config"), "Settings")?;
        let config = saved_settings::new_config(provider, &given).map_err(DbError::BadData)?;
        let given = parse_json_object(create_by.data.get("secrets"), "Credentials")?;
        let secrets = saved_settings::credentials(provider, &config, &given, &Map::new())
            .map_err(DbError::BadData)?;
        assert_tenant_not_connected(ctx, &create_by, provider, &config).await?;
        let typed: String = row_str(&create_by.data, "name").chars().take(50).collect();
        create_by.data.insert("name".to_string(), json!(typed));
        name_connection(
            &mut create_by,
            saved_settings::default_name(provider, &config),
        );
        let provider = json!(provider.as_str());
        create_by.data.insert("provider".to_string(), provider);
        create_by.data.insert("config".to_string(), config);
        create_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&secrets));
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
        let person = update_by.props.user_id.clone();
        let mut gone = Vec::with_capacity(turned_off.len());
        for connection in turned_off {
            let connection = GoneConnection::new(connection, Went::TurnedOff, person.as_deref());
            let job = connection.job();
            update_by.jobs.insert(connection.id(), job.clone());
            gone.push((connection, job));
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(gone),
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
    /// ([`GoneConnection::close_now`]): only for those the update wrote, and never failing it.
    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        close_what_is_left(ctx, &mut on_update.carry_forward, updated_ids).await;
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
        gone::before_deleted(ctx.service, &connections).await?;
        let person = delete_by.props.user_id.clone();
        let mut gone = Vec::with_capacity(connections.len());
        for connection in connections {
            let connection = GoneConnection::new(connection, Went::Deleted, person.as_deref());
            let job = connection.job();
            delete_by.jobs.push(job.clone());
            gone.push((connection, job));
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(gone),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        close_what_is_left(ctx, &mut on_delete.carry_forward, deleted_ids).await;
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

/// Closes what the connections leave open that were carried to the end of a write, and that it did
/// write.
async fn close_what_is_left(ctx: HookContext<'_>, carried: &mut CarryForward, written: &[Uuid]) {
    let gone = carried.take::<Vec<(GoneConnection, JobWithRecord)>>();
    for (connection, job) in gone.unwrap_or_default() {
        if written.contains(&connection.id()) {
            connection.close_now(ctx.service, &job).await;
        }
    }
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
    let Some((_, current)) =
        find_caller_owned_connection_for_update(ctx, update_by, "device management connection")
            .await?
    else {
        return Ok(());
    };
    let service = |row: &Map<String, Value>| {
        normalize_device_management_provider(row_str(row, "provider")).map(Provider::read)
    };
    let provider = service(&current).unwrap_or(Provider::Esper);
    if update_by.data.contains_key("provider") && service(&update_by.data) != Some(provider) {
        return Err(DbError::BadData(
            "The service of a connection cannot be changed. Connect it anew instead.".to_string(),
        ));
    }

    let stored = parse_json_object(current.get("config"), "stored config")?;
    let mut config = Value::Object(stored.clone());
    if update_by.data.contains_key("config") {
        let given = parse_json_object(update_by.data.get("config"), "Settings")?;
        config =
            saved_settings::changed_config(provider, &stored, &given).map_err(DbError::BadData)?;
        update_by.data.insert("config".to_string(), config.clone());
    }
    let signs_in_as_before = saved_settings::signs_in_as_before(provider, &stored, &config);
    let given = parse_json_object(update_by.data.get("secrets"), "Credentials")?;
    let kept = match signs_in_as_before {
        true => parse_json_object(current.get("secrets"), "stored secrets")?,
        false => Map::new(),
    };
    saved_settings::check_sign_in(&stored, &config, (&kept, &given)).map_err(DbError::BadData)?;
    if update_by.data.contains_key("secrets") || !signs_in_as_before {
        let secrets = saved_settings::credentials(provider, &config, &given, &kept)
            .map_err(DbError::BadData)?;
        update_by
            .data
            .insert("secrets".to_string(), row_to_json_string(&secrets));
    }
    Ok(())
}

// ---------- 7. AuditLogExportHooks ----------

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
    let bare = raw_host.trim_start_matches('[').trim_end_matches(']');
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
    if dest_type == "syslog" {
        validate_syslog_host_egress(row_str(cfg, "host"), allow_private)?;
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
        let settings = ExportSettings::of_new(&create_by.data)?;
        let version = match create_by.data.get("schemaVersion") {
            None | Some(Value::Null) => NEWEST_RECORD_VERSION,
            Some(picked) => read_record_version(picked)?,
        };
        create_by
            .data
            .insert("schemaVersion".to_string(), json!(version));
        let starts_at = read_start(create_by.data.get("startsAt"))?.unwrap_or_else(Utc::now);
        create_by
            .data
            .insert("startsAt".to_string(), json!(starts_at));
        let is_instance_export = !has_project;
        let allow_private = audit_log_export_allow_private(
            is_instance_export,
            ctx.service.rbac().is_billing_enabled,
        );
        let dest_type = row_str(&create_by.data, "destinationType");
        validate_audit_log_export_egress(dest_type, &settings.config, allow_private)?;
        settings.write_to(&mut create_by.data);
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
        if let Some(picked) = update_by.data.get("schemaVersion") {
            let version = read_record_version(picked)?;
            update_by
                .data
                .insert("schemaVersion".to_string(), json!(version));
        }
        if update_by.data.contains_key("startsAt") {
            let starts_at = read_start(update_by.data.get("startsAt"))?.ok_or_else(|| {
                DbError::BadData(
                    "Export From needs a date. To export from now on, set it to now.".to_string(),
                )
            })?;
            update_by
                .data
                .insert("startsAt".to_string(), json!(starts_at));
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
        if touches_dest && row_str(&update_by.data, "destinationType") != stored_dest {
            return Err(DbError::BadData(
                "The destination of an export cannot be changed. Create a new export instead."
                    .to_string(),
            ));
        }
        if touches_cfg || touches_sec {
            let is_instance_export = extract_uuid_value(current.get("projectId")).is_none();
            let allow_private = audit_log_export_allow_private(
                is_instance_export,
                ctx.service.rbac().is_billing_enabled,
            );
            let settings = ExportSettings::of_changed(&current, &update_by.data)?;
            validate_audit_log_export_egress(&stored_dest, &settings.config, allow_private)?;
            settings.write_to(&mut update_by.data);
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
            let stored_config = read(&current, "config", "Configuration")?;
            let stored = read(&current, "secrets", "Credentials")?;
            let sent = read(&update_by.data, "secrets", "Credentials")?;
            let changed = video_calls::changed_connection_settings(
                &provider,
                (&stored_config, &stored),
                (config, &sent),
            );
            changed.map(|(config, secrets)| {
                if touches_sec {
                    update_by
                        .data
                        .insert("secrets".to_string(), row_to_json_string(&secrets));
                }
                config
            })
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[tokio::test]
    async fn ensure_cloud_connection_telemetry_service_reuses_existing_and_replaces_deleted_pg(
    ) -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let conn_id = Uuid::new_v4();
        let live_svc_id = Uuid::new_v4();
        let deleted_svc_id = Uuid::new_v4();
        let sfx = pid.simple().to_string();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'CloudSvc', $2, 1)"#,
        )
        .bind(pid)
        .bind(format!("cs-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, 'Live AWS', $3, 1)"#,
        )
        .bind(live_svc_id)
        .bind(pid)
        .bind(format!("live-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "projectId", "name", "slug", "deletedAt", "version")
               VALUES ($1, $2, 'Old AWS', $3, NOW(), 1)"#,
        )
        .bind(deleted_svc_id)
        .bind(pid)
        .bind(format!("old-{sfx}"))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "CloudConnection"
               ("_id", "projectId", "name", "provider", "isEnabled", "serviceId", "config", "secrets", "version")
               VALUES ($1, $2, 'Prod AWS', 'aws', TRUE, $3, '{}'::jsonb, '{}', 1)"#,
        )
        .bind(conn_id)
        .bind(pid)
        .bind(live_svc_id)
        .execute(&pool)
        .await?;

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        );

        // 1. Existing live serviceId is reused without creating a duplicate Service row
        let mut row_live = Map::from_iter([
            ("_id".to_string(), json!(conn_id.to_string())),
            ("projectId".to_string(), json!(pid.to_string())),
            ("name".to_string(), json!("Prod AWS")),
            ("provider".to_string(), json!("aws")),
            ("serviceId".to_string(), json!(live_svc_id.to_string())),
        ]);
        ensure_cloud_connection_telemetry_service(&service, &mut row_live).await?;
        assert_eq!(
            row_live.get("serviceId"),
            Some(&json!(live_svc_id.to_string()))
        );

        // 2. Soft-deleted serviceId causes a fresh Service to be created and linked
        let mut row_deleted = Map::from_iter([
            ("_id".to_string(), json!(conn_id.to_string())),
            ("projectId".to_string(), json!(pid.to_string())),
            ("name".to_string(), json!("Prod AWS")),
            ("provider".to_string(), json!("aws")),
            ("serviceId".to_string(), json!(deleted_svc_id.to_string())),
        ]);
        ensure_cloud_connection_telemetry_service(&service, &mut row_deleted).await?;
        let new_svc = row_deleted
            .get("serviceId")
            .and_then(Value::as_str)
            .ok_or("expected new serviceId")?;
        assert_ne!(new_svc, deleted_svc_id.to_string());
        assert_ne!(new_svc, live_svc_id.to_string());
        Ok(())
    }

    /// Regression for #21808 (Site 1): `pick_cloud_telemetry_service_name` returns `Err` when the
    /// database read fails instead of assuming the name is unused.
    #[tokio::test]
    async fn pick_cloud_telemetry_service_name_returns_err_on_db_failure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dead_pool = sqlx::postgres::PgPoolOptions::new()
            .acquire_timeout(std::time::Duration::from_millis(25))
            .connect_lazy("postgres://127.0.0.1:1/unused")?;
        let res = pick_cloud_telemetry_service_name(Some(&dead_pool), Uuid::new_v4(), "Prod").await;
        assert!(matches!(res, Err(DbError::Database(_))), "{res:?}");
        Ok(())
    }
}
