use super::*;
use crate::cloud_savings::target::is_aws_region;
use ou_db_pg::unwrap_typed_wire_scalar;
use ou_model_hooks::js;
use ou_notifications::node_url::hostname_from_text;

// ---------- 9. ProjectCallSMSConfigHooks ----------

pub(super) struct ProjectCallSMSConfigHooks;

pub(super) struct CallSmsCreateCarry {
    pub(super) project_id: Option<Uuid>,
    pub(super) wants_default: bool,
}

pub(super) struct CallSmsUpdateCarry {
    pub(super) project_ids: Vec<Uuid>,
    pub(super) made_default_ids: Vec<Uuid>,
    pub(super) reset_health: bool,
}

pub(super) struct CallSmsDeleteCarry {
    pub(super) project_ids: Vec<Uuid>,
}

pub(super) fn used_for_covers_sms(used_for: &str) -> bool {
    matches!(used_for, "" | "SMS" | "SMS only" | "Calls and SMS")
}

pub(super) fn used_for_covers_calls(used_for: &str) -> bool {
    matches!(used_for, "" | "Calls" | "Calls only" | "Calls and SMS")
}

/// Atomically reconciles `isProjectDefault`, `isProjectDefaultForSms`, and
/// `isProjectDefaultForCalls` for every non-deleted `ProjectCallSMSConfig` row
/// in `project_id`, matching Node's `TwilioConfigDefaults.getProjectDefaultChanges`.
pub async fn settle_project_call_sms_defaults(
    pool: &PgPool,
    project_id: Uuid,
    preferred_default_ids: &[Uuid],
) -> Result<(), DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id", "usedFor", "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls"
           FROM "ProjectCallSMSConfig"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "createdAt" ASC, "_id" ASC"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(format!("Could not read ProjectCallSMSConfig defaults: {e}")))?;

    if rows.is_empty() {
        return Ok(());
    }

    struct RowState {
        id: Uuid,
        used_for: String,
        is_default: bool,
        cur_sms: bool,
        cur_calls: bool,
    }
    let states: Vec<RowState> = rows
        .into_iter()
        .filter_map(|r| {
            Some(RowState {
                id: r.try_get("_id").ok()?,
                used_for: r
                    .try_get::<String, _>("usedFor")
                    .unwrap_or_else(|_| "Calls and SMS".to_string()),
                is_default: r.try_get("isProjectDefault").unwrap_or(false),
                cur_sms: r.try_get("isProjectDefaultForSms").unwrap_or(false),
                cur_calls: r.try_get("isProjectDefaultForCalls").unwrap_or(false),
            })
        })
        .collect();

    let pref_set: HashSet<Uuid> = preferred_default_ids.iter().copied().collect();

    let pick_winner =
        |predicate: fn(&str) -> bool, cur_flag: fn(&RowState) -> bool| -> Option<Uuid> {
            // 1. Newly requested default that supports this capability.
            if let Some(r) = states
                .iter()
                .find(|r| pref_set.contains(&r.id) && r.is_default && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            // 2. Existing capability default still marked isProjectDefault.
            if let Some(r) = states
                .iter()
                .find(|r| cur_flag(r) && r.is_default && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            // 3. Any row marked isProjectDefault supporting this capability.
            if let Some(r) = states
                .iter()
                .find(|r| r.is_default && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            // 4. Existing capability default even if isProjectDefault wasn't set.
            if let Some(r) = states
                .iter()
                .find(|r| cur_flag(r) && predicate(&r.used_for))
            {
                return Some(r.id);
            }
            None
        };

    let sms_winner = pick_winner(used_for_covers_sms, |r| r.cur_sms);
    let calls_winner = pick_winner(used_for_covers_calls, |r| r.cur_calls);

    // Giving-up updates first so unique partial indexes (if any) never collide, then taking updates.
    let mut give_up: Vec<(Uuid, bool, bool, bool)> = Vec::new();
    let mut take: Vec<(Uuid, bool, bool, bool)> = Vec::new();
    for r in &states {
        let next_sms = sms_winner == Some(r.id);
        let next_calls = calls_winner == Some(r.id);
        let next_default = next_sms || next_calls;
        if next_sms == r.cur_sms && next_calls == r.cur_calls && next_default == r.is_default {
            continue;
        }
        if (r.cur_sms && !next_sms) || (r.cur_calls && !next_calls) {
            give_up.push((r.id, next_default, next_sms, next_calls));
        } else {
            take.push((r.id, next_default, next_sms, next_calls));
        }
    }

    for (id, def, sms, calls) in give_up.into_iter().chain(take) {
        sqlx::query(
            r#"UPDATE "ProjectCallSMSConfig"
               SET "isProjectDefault" = $2,
                   "isProjectDefaultForSms" = $3,
                   "isProjectDefaultForCalls" = $4
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(def)
        .bind(sms)
        .bind(calls)
        .execute(pool)
        .await
        .map_err(|e| {
            DbError::Database(format!(
                "Could not settle ProjectCallSMSConfig defaults: {e}"
            ))
        })?;
    }
    Ok(())
}

/// One-off repair backfilling `isProjectDefaultForSms` / `isProjectDefaultForCalls`
/// on existing `ProjectCallSMSConfig` rows saved before hooks were restored (`#14467` Finding 4).
pub async fn repair_project_call_sms_defaults(pool: &PgPool) -> Result<u64, DbError> {
    let project_ids: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT DISTINCT "projectId"
           FROM "ProjectCallSMSConfig"
           WHERE "deletedAt" IS NULL
             AND (
               ("isProjectDefault" = TRUE AND "isProjectDefaultForSms" = FALSE AND "isProjectDefaultForCalls" = FALSE)
               OR "projectId" IN (
                 SELECT "projectId" FROM "ProjectCallSMSConfig"
                 WHERE "deletedAt" IS NULL AND "isProjectDefaultForSms" = TRUE
                 GROUP BY "projectId" HAVING COUNT(*) > 1
               )
               OR "projectId" IN (
                 SELECT "projectId" FROM "ProjectCallSMSConfig"
                 WHERE "deletedAt" IS NULL AND "isProjectDefaultForCalls" = TRUE
                 GROUP BY "projectId" HAVING COUNT(*) > 1
               )
             )"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| DbError::Database(format!("Could not scan ProjectCallSMSConfig rows: {e}")))?;

    let mut repaired = 0u64;
    for pid in project_ids {
        settle_project_call_sms_defaults(pool, pid, &[]).await?;
        repaired += 1;
    }
    Ok(repaired)
}

pub(super) fn validate_call_sms_provider(
    provider_type: &str,
    used_for: &str,
    cfg: &mut Map<String, Value>,
    sec: &mut Map<String, Value>,
) -> Result<(), DbError> {
    if !matches!(
        used_for,
        "" | "Calls" | "Calls only" | "SMS" | "SMS only" | "Calls and SMS"
    ) {
        return Err(DbError::BadData(
            "usedFor must be \"Calls\", \"SMS\", or \"Calls and SMS\".".to_string(),
        ));
    }
    if provider_type != "Twilio" {
        validate_config_urls(cfg, true)?;
        if row_str(cfg, "authenticationType").eq_ignore_ascii_case("IAM Role") {
            sec.remove("accessKeyId");
            sec.remove("secretAccessKey");
            cfg.remove("accessKeyId");
        }
        if provider_type.eq_ignore_ascii_case("Gateway")
            && !row_str(cfg, "url").is_empty()
            && row_str(sec, "secret").is_empty()
        {
            sec.insert("secret".to_string(), json!(random_hex_secret_32()));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ProjectCallSMSConfigHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let provider_type = {
            let p = row_str(&create_by.data, "providerType");
            if p.is_empty() {
                "Twilio".to_string()
            } else {
                p.to_string()
            }
        };
        create_by
            .data
            .insert("providerType".to_string(), json!(provider_type));

        let used_for = {
            let u = row_str(&create_by.data, "usedFor");
            if u.is_empty() {
                "Calls and SMS".to_string()
            } else {
                u.to_string()
            }
        };
        create_by
            .data
            .insert("usedFor".to_string(), json!(used_for));

        let mut cfg = parse_json_object(create_by.data.get("providerConfig"), "providerConfig")?;
        let mut sec = parse_json_object(create_by.data.get("providerSecrets"), "providerSecrets")?;
        validate_call_sms_provider(&provider_type, &used_for, &mut cfg, &mut sec)?;
        if create_by.data.contains_key("providerConfig") || !cfg.is_empty() {
            create_by
                .data
                .insert("providerConfig".to_string(), Value::Object(cfg));
        }
        if create_by.data.contains_key("providerSecrets") || !sec.is_empty() {
            create_by
                .data
                .insert("providerSecrets".to_string(), row_to_json_string(&sec));
        }

        let project_id = extract_uuid_value(create_by.data.get("projectId"));
        let mut wants_default = create_by
            .data
            .get("isProjectDefault")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !create_by.data.contains_key("isProjectDefault") {
            if let (Some(pool), Some(pid)) = (ctx.service.primary_pool(), project_id) {
                let existing: i64 = sqlx::query_scalar(
                    r#"SELECT COUNT(*)::bigint FROM "ProjectCallSMSConfig"
                       WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .fetch_one(pool)
                .await
                .unwrap_or(1);
                if existing == 0 {
                    wants_default = true;
                }
            }
        }
        create_by
            .data
            .insert("isProjectDefault".to_string(), json!(wants_default));
        create_by
            .data
            .insert("isProjectDefaultForSms".to_string(), json!(false));
        create_by
            .data
            .insert("isProjectDefaultForCalls".to_string(), json!(false));

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(CallSmsCreateCarry {
                project_id,
                wants_default,
            }),
        ))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        let carry = on_create.carry_forward.take::<CallSmsCreateCarry>();
        if let (Some(pool), Some(c)) = (ctx.service.primary_pool(), carry) {
            if let Some(pid) = c.project_id {
                let created_id = extract_uuid_value(created.get("_id"));
                let pref: Vec<Uuid> = if c.wants_default {
                    created_id.into_iter().collect()
                } else {
                    Vec::new()
                };
                settle_project_call_sms_defaults(pool, pid, &pref).await?;
                if let Some(id) = created_id {
                    if let Ok(Some((def, sms, calls))) = sqlx::query_as::<_, (bool, bool, bool)>(
                        r#"SELECT "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls"
                           FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .fetch_optional(pool)
                    .await
                    {
                        created.insert("isProjectDefault".to_string(), json!(def));
                        created.insert("isProjectDefaultForSms".to_string(), json!(sms));
                        created.insert("isProjectDefaultForCalls".to_string(), json!(calls));
                    }
                }
            }
        }
        created.remove("providerSecrets");
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let touches_cfg = update_by.data.contains_key("providerConfig");
        let touches_sec = update_by.data.contains_key("providerSecrets");
        let touches_default = update_by.data.contains_key("isProjectDefault")
            || update_by.data.contains_key("usedFor");
        let reset_health = PROJECT_CALL_SMS_SENDING_COLUMNS
            .iter()
            .any(|c| update_by.data.contains_key(*c));

        let mut project_ids: Vec<Uuid> = Vec::new();
        let mut made_default_ids: Vec<Uuid> = Vec::new();

        if touches_cfg || touches_sec || touches_default || reset_health {
            let select: Map<String, Value> = ["_id", "projectId", "providerType", "usedFor"]
                .iter()
                .map(|c| ((*c).to_string(), Value::Bool(true)))
                .collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if (touches_cfg || touches_sec) && rows.len() > 1 {
                return Err(DbError::BadData(
                    "Settings and credentials can only be updated one provider config at a time."
                        .to_string(),
                ));
            }
            for row in &rows {
                if let Some(pid) = extract_uuid_value(row.get("projectId")) {
                    if !project_ids.contains(&pid) {
                        project_ids.push(pid);
                    }
                }
                if update_by.data.get("isProjectDefault") == Some(&Value::Bool(true)) {
                    if let Some(id) = extract_uuid_value(row.get("_id")) {
                        made_default_ids.push(id);
                    }
                }
            }

            if let Some(current_id) = rows.first().and_then(|r| extract_uuid_value(r.get("_id"))) {
                let full_current = ctx
                    .service
                    .find_one_by_id(ctx.table, current_id, None, &InteractionProps::root())
                    .await?;
                let current = full_current.as_ref().unwrap_or(&rows[0]);
                let provider_type = {
                    let inc = row_str(&update_by.data, "providerType");
                    if !inc.is_empty() {
                        inc.to_string()
                    } else {
                        let stored = row_str(current, "providerType");
                        if stored.is_empty() {
                            "Twilio".to_string()
                        } else {
                            stored.to_string()
                        }
                    }
                };
                let used_for = {
                    let inc = row_str(&update_by.data, "usedFor");
                    if !inc.is_empty() {
                        inc.to_string()
                    } else {
                        let stored = row_str(current, "usedFor");
                        if stored.is_empty() {
                            "Calls and SMS".to_string()
                        } else {
                            stored.to_string()
                        }
                    }
                };
                let stored_cfg =
                    parse_json_object(current.get("providerConfig"), "providerConfig")?;
                let stored_sec =
                    parse_json_object(current.get("providerSecrets"), "providerSecrets")?;

                let mut merged_cfg = if touches_cfg {
                    let inc =
                        parse_json_object(update_by.data.get("providerConfig"), "providerConfig")?;
                    merge_settings_json(&stored_cfg, &inc)
                } else {
                    stored_cfg
                };
                let mut merged_sec = if touches_sec {
                    let inc = parse_json_object(
                        update_by.data.get("providerSecrets"),
                        "providerSecrets",
                    )?;
                    merge_flat_provider_secrets(&stored_sec, &inc)?
                } else {
                    stored_sec
                };

                validate_call_sms_provider(
                    &provider_type,
                    &used_for,
                    &mut merged_cfg,
                    &mut merged_sec,
                )?;
                if touches_cfg {
                    update_by
                        .data
                        .insert("providerConfig".to_string(), Value::Object(merged_cfg));
                }
                if touches_sec {
                    update_by.data.insert(
                        "providerSecrets".to_string(),
                        row_to_json_string(&merged_sec),
                    );
                }
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CallSmsUpdateCarry {
                project_ids,
                made_default_ids,
                reset_health,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CallSmsUpdateCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            for pid in carry.project_ids {
                settle_project_call_sms_defaults(pool, pid, &carry.made_default_ids).await?;
            }
            if carry.reset_health {
                for &id in updated_ids {
                    let _ = sqlx::query(
                        r#"UPDATE "ProjectCallSMSConfig"
                           SET "sendingHealth" = NULL, "failingNoticeSentToOwners" = FALSE
                           WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select: Map<String, Value> = ["_id", "projectId"]
            .iter()
            .map(|c| ((*c).to_string(), Value::Bool(true)))
            .collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let mut project_ids: Vec<Uuid> = Vec::new();
        if let Some(pool) = ctx.service.primary_pool() {
            for row in &rows {
                if let Some(pid) = extract_uuid_value(row.get("projectId")) {
                    if !project_ids.contains(&pid) {
                        project_ids.push(pid);
                    }
                }
                if let Some(id) = extract_uuid_value(row.get("_id")) {
                    // Release rented Twilio numbers attached to this config (`#14454` Finding 6)
                    // and detach incoming call policy references before deletion.
                    if let Err(err) =
                        release_twilio_numbers_for_call_sms_config(pool, ctx.service, id).await
                    {
                        tracing::warn!(
                            config_id = %id,
                            error = %err,
                            "Best-effort Twilio phone number release failed on ProjectCallSMSConfig delete"
                        );
                    }
                    let _ = sqlx::query(
                        r#"UPDATE "IncomingCallPolicy"
                           SET "projectCallSMSConfigId" = NULL
                           WHERE "projectCallSMSConfigId" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(CallSmsDeleteCarry { project_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_delete.carry_forward.take::<CallSmsDeleteCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            for pid in carry.project_ids {
                settle_project_call_sms_defaults(pool, pid, &[]).await?;
            }
        }
        Ok(())
    }
}

// ---------- 10. HostCredentialProfile flags ----------

/// One-off repair backfilling all six `is*Set` columns on existing `HostCredentialProfile` rows (`#14467` Finding 4).
pub async fn repair_host_credential_profile_flags(pool: &PgPool) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"UPDATE "HostCredentialProfile"
           SET "isPasswordSet" = (COALESCE("password", '') <> ''),
               "isSshPrivateKeySet" = (COALESCE("sshPrivateKey", '') <> ''),
               "isSshPassphraseSet" = (COALESCE("sshPassphrase", '') <> ''),
               "isSnmpCommunitySet" = (COALESCE("snmpCommunity", '') <> ''),
               "isSnmpV3AuthKeySet" = (COALESCE("snmpV3AuthKey", '') <> ''),
               "isSnmpV3PrivKeySet" = (COALESCE("snmpV3PrivKey", '') <> ''),
               "credentialsUpdatedAt" = COALESCE("credentialsUpdatedAt", "updatedAt", NOW())
           WHERE "deletedAt" IS NULL
             AND (
               "isPasswordSet" IS DISTINCT FROM (COALESCE("password", '') <> '')
               OR "isSshPrivateKeySet" IS DISTINCT FROM (COALESCE("sshPrivateKey", '') <> '')
               OR "isSshPassphraseSet" IS DISTINCT FROM (COALESCE("sshPassphrase", '') <> '')
               OR "isSnmpCommunitySet" IS DISTINCT FROM (COALESCE("snmpCommunity", '') <> '')
               OR "isSnmpV3AuthKeySet" IS DISTINCT FROM (COALESCE("snmpV3AuthKey", '') <> '')
               OR "isSnmpV3PrivKeySet" IS DISTINCT FROM (COALESCE("snmpV3PrivKey", '') <> '')
             )"#,
    )
    .execute(pool)
    .await
    .map_err(|e| DbError::Database(format!("Could not repair HostCredentialProfile flags: {e}")))?;
    Ok(res.rows_affected())
}

// ---------- 12. ProjectSMTPConfigHooks ----------

pub(super) struct ProjectSMTPConfigHooks;

pub(super) struct SmtpUpdateCarry {
    pub(super) reset_health: bool,
}

/// The columns of how a config signs in to Amazon SES (`AMAZON_SES_SIGN_IN_COLUMNS`).
const AMAZON_SES_SIGN_IN_COLUMNS: [&str; 6] = [
    "transportType",
    "amazonSesAuthenticationType",
    "amazonSesRoleArn",
    "amazonSesRegion",
    "amazonSesAccessKeyId",
    "amazonSesSecretAccessKey",
];

/// How a config signs in to Amazon SES, held to what can work and put into the form it is
/// stored in (`applyAmazonSesAuthenticationRules`): an IAM role needs its ARN and its region,
/// and keeps no access key.
pub(super) fn apply_amazon_ses_rules(
    data: &mut Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    const ROLE_ARN_INVALID: &str = "Enter the ARN of an IAM role in your AWS account, such as arn:aws:iam::123456789012:role/OneUptimeSes.";
    let bad = |refusal: &str| Err(DbError::BadData(refusal.to_string()));
    match data.get("amazonSesAuthenticationType") {
        None | Some(Value::Null) => {}
        Some(Value::String(way)) if way.is_empty() => {
            let way = "amazonSesAuthenticationType".to_string();
            data.insert(way, json!("Access Key"));
        }
        Some(Value::String(way)) if matches!(way.as_str(), "Access Key" | "IAM Role") => {}
        Some(_) => {
            return bad("Amazon SES's Authentication Type must be \"Access Key\" or \"IAM Role\".")
        }
    }
    match data.get("amazonSesRoleArn") {
        None | Some(Value::Null) => {}
        Some(Value::String(arn)) => {
            let arn = arn.trim();
            if !arn.is_empty() && !is_valid_role_arn_str(arn) {
                return bad(ROLE_ARN_INVALID);
            }
            let arn = Some(arn).filter(|arn| !arn.is_empty()).map(str::to_string);
            data.insert("amazonSesRoleArn".to_string(), json!(arn));
        }
        Some(_) => return bad(ROLE_ARN_INVALID),
    }

    let after = |column: &str| {
        let value = data.get(column).or_else(|| existing?.get(column));
        value.and_then(Value::as_str).map(str::trim).unwrap_or("")
    };
    if after("amazonSesAuthenticationType") != "IAM Role" {
        return Ok(());
    }
    if after("transportType") == "Amazon SES" {
        if !is_valid_role_arn_str(after("amazonSesRoleArn")) {
            return bad(ROLE_ARN_INVALID);
        }
        if !is_aws_region(&after("amazonSesRegion").to_lowercase()) {
            return bad(
                "Enter the AWS Region your sender's identity is verified in, such as us-east-1.",
            );
        }
    }
    data.insert("amazonSesAccessKeyId".to_string(), Value::Null);
    data.insert("amazonSesSecretAccessKey".to_string(), Value::Null);
    Ok(())
}

/// Refuses a server no email can be sent through: a host name that is none, and a port there is
/// not. A config may be saved without either; the first email says what is missing.
fn check_mail_server(data: &mut Map<String, Value>) -> Result<(), DbError> {
    if let Some(host) = data.get("hostname").filter(|host| !host.is_null()) {
        let host = unwrap_typed_wire_scalar(host)?;
        let host = hostname_from_text(&js::to_string(&host)).map_err(DbError::BadData)?;
        data.insert("hostname".to_string(), json!(host));
    }
    if let Some(port) = data.get("port").filter(|port| !port.is_null()) {
        let port = js::to_number(&unwrap_typed_wire_scalar(port)?);
        if port < 0.0 {
            return Err(DbError::BadData(
                "positiveNumber cannot be less than 0".to_string(),
            ));
        }
        if !(0.0..=65_535.0).contains(&port) {
            return Err(DbError::BadData("Port is not in valid format.".to_string()));
        }
    }
    Ok(())
}

#[async_trait]
impl ModelHooks for ProjectSMTPConfigHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_mail_server(&mut create_by.data)?;
        apply_amazon_ses_rules(&mut create_by.data, None)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_mail_server(&mut update_by.data)?;
        let reset_health = PROJECT_SMTP_SENDING_COLUMNS
            .iter()
            .any(|c| update_by.data.contains_key(*c));
        if AMAZON_SES_SIGN_IN_COLUMNS
            .iter()
            .any(|column| update_by.data.contains_key(*column))
        {
            let select: Map<String, Value> = AMAZON_SES_SIGN_IN_COLUMNS
                .iter()
                .map(|column| ((*column).to_string(), Value::Bool(true)))
                .collect();
            let configs = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let sent = update_by.data.clone();
            for (at, config) in configs.iter().enumerate() {
                let mut written = sent.clone();
                apply_amazon_ses_rules(&mut written, Some(config))?;
                if at > 0 && written != update_by.data {
                    return Err(DbError::BadData(
                        "Change how one SMTP config signs in to Amazon SES at a time: these configs sign in in different ways.".to_string(),
                    ));
                }
                update_by.data = written;
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(SmtpUpdateCarry { reset_health }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<SmtpUpdateCarry>() else {
            return Ok(());
        };
        if !carry.reset_health {
            return Ok(());
        }
        if let Some(pool) = ctx.service.primary_pool() {
            for &id in updated_ids {
                let _ = sqlx::query(
                    r#"UPDATE "ProjectSMTPConfig"
                       SET "sendingHealth" = NULL, "failingNoticeSentToOwners" = FALSE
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

// ---------- 14. OpenStackProjectNoticeHooks ----------

pub(super) struct OpenStackProjectNoticeHooks;

pub(super) struct NoticeUpdateCarry {
    pub(super) disarm_ids: Vec<Uuid>,
}

#[async_trait]
impl ModelHooks for OpenStackProjectNoticeHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let os_proj = row_str(&create_by.data, "openStackProjectId").to_string();
        if os_proj.is_empty() {
            return Err(DbError::BadData(
                "openStackProjectId is required.".to_string(),
            ));
        }
        create_by
            .data
            .insert("openStackProjectId".to_string(), json!(os_proj));

        if create_by.data.get("isEnabled") == Some(&Value::Bool(true)) && !create_by.props.is_root {
            return Err(DbError::BadData(
                "A notice starts off. Turn it on after its preview.".to_string(),
            ));
        }

        if NoticeAddress::of_record(&create_by.data)
            .channel()
            .is_none()
        {
            return Err(DbError::BadData(
                "Choose exactly one recipient: email, webhookUrl, or statusPageId.".to_string(),
            ));
        }
        let webhook = row_str(&create_by.data, "webhookUrl").to_string();
        if !webhook.is_empty() {
            let valid = validate_outbound_http_url(&webhook, "webhookUrl", true)?;
            create_by
                .data
                .insert("webhookUrl".to_string(), json!(valid));
        }

        // The project's other notices, read through the service: a webhook's address is kept
        // encrypted at rest, so no query can look for it.
        let told: Map<String, Value> = ["projectId", "openStackCloudId", "openStackProjectId"]
            .into_iter()
            .filter_map(|column| Some((column.to_string(), create_by.data.get(column)?.clone())))
            .collect();
        if told.len() == 3 {
            let select = ["email", "webhookUrl", "statusPageId"]
                .map(|column| (column.to_string(), Value::Bool(true)))
                .into_iter()
                .collect();
            let notices = ctx
                .service
                .find_by(
                    ctx.table,
                    told,
                    Some(&select),
                    None,
                    0,
                    1000,
                    &InteractionProps::root(),
                    false,
                )
                .await?;
            let recipient = NoticeAddress::of_record(&create_by.data).recipient();
            if notices
                .rows
                .iter()
                .any(|notice| NoticeAddress::of_record(notice).recipient() == recipient)
            {
                return Err(DbError::BadData(
                    "This project already tells that recipient.".to_string(),
                ));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(w) = update_by.data.get("webhookUrl").and_then(Value::as_str) {
            if !w.trim().is_empty() {
                let valid = validate_outbound_http_url(w, "webhookUrl", true)?;
                update_by
                    .data
                    .insert("webhookUrl".to_string(), json!(valid));
            }
        }
        let recipient_touched = update_by.data.contains_key("email")
            || update_by.data.contains_key("webhookUrl")
            || update_by.data.contains_key("statusPageId");
        if !recipient_touched {
            return Ok(OnUpdate::new(update_by));
        }
        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let disarm_ids: Vec<Uuid> = rows
            .iter()
            .filter_map(|r| extract_uuid_value(r.get("_id")))
            .collect();
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(NoticeUpdateCarry { disarm_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<NoticeUpdateCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            for id in carry.disarm_ids {
                let _ = sqlx::query(
                    r#"UPDATE "OpenStackProjectNotice"
                       SET "isEnabled" = FALSE,
                           "previewSeenAt" = NULL,
                           "previewSeenByUserId" = NULL,
                           "previewedRecipient" = NULL,
                           "previewToken" = NULL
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

/// Registers the connection, secret-merging, credential, and notice model hooks
/// (`#14467` Findings 3, 4, 6, 7) into `registry`. An XCP-ng connection's and a host credential
/// profile's are with the other connections a probe collects (`crate::infra_hooks`); a security
/// event connection's and destination's are with the security tables' own
/// (`ou_domain_platform::security_data_hooks`), which reach the products' catalogs and rules.
///
/// Wire into `ou-domain-core/src/hooks.rs::register_model_hooks_with_billing`:
/// `crate::cloud_parity::register_connection_and_credential_hooks(registry)?;`
pub fn register_connection_and_credential_hooks(
    registry: &mut PgHookRegistry,
) -> Result<(), HookRegistryError> {
    registry.register_additional("CloudConnection", Arc::new(CloudConnectionHooks))?;
    registry.register_additional(
        "NetworkControllerConnection",
        Arc::new(NetworkControllerConnectionHooks),
    )?;
    registry.register_additional(
        "DeviceManagementConnection",
        Arc::new(DeviceManagementConnectionHooks),
    )?;
    registry.register_additional(
        "LlmObservabilityConnection",
        Arc::new(LlmObservabilityConnectionHooks),
    )?;
    registry.register_additional("AuditLogExport", Arc::new(AuditLogExportHooks))?;
    registry.register_additional("VideoCallConnection", Arc::new(VideoCallConnectionHooks))?;
    registry.register_additional("ProjectCallSMSConfig", Arc::new(ProjectCallSMSConfigHooks))?;
    registry.register_additional("ProjectSMTPConfig", Arc::new(ProjectSMTPConfigHooks))?;
    registry.register_additional(
        "CustomNotificationChannel",
        Arc::new(CustomNotificationChannelHooks),
    )?;
    registry.register_additional(
        "OpenStackProjectNotice",
        Arc::new(OpenStackProjectNoticeHooks),
    )?;
    Ok(())
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;

    #[test]
    fn a_config_names_a_server_that_can_be_one() {
        let refusal = |written: Value| {
            let mut data = written.as_object().cloned().unwrap_or_default();
            check_mail_server(&mut data)
                .err()
                .map(|error| error.to_string())
        };
        for (written, said) in [
            (
                json!({ "hostname": "   " }),
                "Hostname  is not in valid format.",
            ),
            (
                json!({ "hostname": "https://smtp.example.com" }),
                "Hostname https://smtp.example.com is not in valid format.",
            ),
            (
                json!({ "port": -1 }),
                "positiveNumber cannot be less than 0",
            ),
            (json!({ "port": "70000" }), "Port is not in valid format."),
        ] {
            assert_eq!(refusal(written).as_deref(), Some(said));
        }
        for written in [
            json!({}),
            json!({ "hostname": null, "port": null }),
            json!({ "hostname": "", "port": 0 }),
            json!({ "hostname": " smtp.example.com ", "port": "587" }),
            json!({ "hostname": { "_type": "Hostname", "value": "mail_1.example.com." } }),
        ] {
            assert_eq!(refusal(written.clone()), None, "{written}");
        }
    }

    #[test]
    fn a_config_signs_in_to_amazon_ses_in_a_way_that_can_work() {
        let map = |value: Value| value.as_object().cloned().unwrap_or_default();
        let refusal = |written: Value, stored: Value| {
            apply_amazon_ses_rules(&mut map(written), Some(&map(stored)))
                .err()
                .map(|refusal| refusal.to_string())
        };
        let role = "arn:aws:iam::123456789012:role/OneUptimeSes";
        let ses = json!({
            "transportType": "Amazon SES",
            "amazonSesAuthenticationType": "IAM Role",
            "amazonSesRoleArn": role,
            "amazonSesRegion": "us-east-1",
        });
        let smtp = json!({ "transportType": "SMTP" });
        let kind = "Amazon SES's Authentication Type must be \"Access Key\" or \"IAM Role\".";
        let arn = "Enter the ARN of an IAM role in your AWS account, such as arn:aws:iam::123456789012:role/OneUptimeSes.";
        let region =
            "Enter the AWS Region your sender's identity is verified in, such as us-east-1.";
        for (written, stored, answer) in [
            (
                json!({ "amazonSesAuthenticationType": "   " }),
                &smtp,
                Some(kind),
            ),
            (
                json!({ "amazonSesAuthenticationType": 5 }),
                &ses,
                Some(kind),
            ),
            (json!({ "amazonSesRoleArn": 12345 }), &smtp, Some(arn)),
            (json!({ "amazonSesRoleArn": "my-role" }), &smtp, Some(arn)),
            (json!({ "amazonSesRoleArn": " " }), &ses, Some(arn)),
            (json!({ "amazonSesRegion": "Europe" }), &ses, Some(region)),
            (json!({ "amazonSesRegion": "eu-west-1" }), &ses, None),
            (json!({ "amazonSesRoleArn": null }), &smtp, None),
            (
                json!({ "amazonSesAuthenticationType": "Access Key" }),
                &ses,
                None,
            ),
        ] {
            let refused = refusal(written.clone(), stored.clone());
            assert_eq!(refused.as_deref(), answer, "{written}");
        }
    }

    #[tokio::test]
    async fn cloud_parity_notification_hooks_and_mod_helpers_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. cloud_parity/mod.rs pure helpers
        assert_eq!(normalize_cloud_provider("Amazon"), Some("aws"));
        assert_eq!(normalize_cloud_provider("AZURE"), Some("azure"));
        assert_eq!(normalize_cloud_provider("google_cloud"), Some("gcp"));
        assert_eq!(normalize_cloud_provider("other"), None);
        assert!(iso_millis(1_700_000_000_000).ends_with('Z'));
        let (key, hash) = generate_cloud_stream_key("ABCDEF01-2345");
        assert!(key.starts_with("oucs_abcdef01-2345_"));
        assert!(is_lower_sha256_hex(&hash));
        assert!(!is_lower_sha256_hex("SHORT"));
        assert!(is_gcp_project_id("my-proj-123"));
        assert!(is_gcp_project_id("example.com:my-proj-123"));
        assert!(!is_gcp_project_id(":my-proj-123"));
        assert!(!is_gcp_project_id("bad_domain:my-proj-123"));
        assert!(!is_gcp_project_id("short"));
        assert!(!is_gcp_project_id("1starts-with-digit"));
        assert!(!is_gcp_project_id("ends-with-dash-"));
        assert_eq!(get_cloud_stream_suffix("AB-cd-1234-5678"), "abcd1234");

        // 2. validate_call_sms_provider edge cases
        let mut cfg = Map::from_iter([
            ("authenticationType".into(), json!("IAM Role")),
            ("accessKeyId".into(), json!("AKIA")),
        ]);
        let mut sec = Map::from_iter([
            ("accessKeyId".into(), json!("AKIA")),
            ("secretAccessKey".into(), json!("sec")),
        ]);
        assert!(validate_call_sms_provider("Amazon SNS", "Invalid", &mut cfg, &mut sec).is_err());
        validate_call_sms_provider("Amazon SNS", "SMS", &mut cfg, &mut sec)?;
        assert!(!sec.contains_key("secretAccessKey"));
        assert!(!cfg.contains_key("accessKeyId"));

        let mut gw_cfg = Map::from_iter([("url".into(), json!("https://sms.example.com/send"))]);
        let mut gw_sec = Map::new();
        validate_call_sms_provider("Gateway", "Calls and SMS", &mut gw_cfg, &mut gw_sec)?;
        assert_eq!(
            gw_sec.get("secret").and_then(Value::as_str).map(str::len),
            Some(64)
        );

        // 3. settle_project_call_sms_defaults & repair_project_call_sms_defaults via real PG
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        let c1 = Uuid::new_v4();
        let c2 = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
               VALUES ($1, 'NotifHooks', $2, 1, NOW(), NOW())"#,
        )
        .bind(pid)
        .bind(format!("nh-{pid}"))
        .execute(&pool)
        .await?;
        for (cid, name, used_for, is_def, sms, calls) in [
            (c1, "cfg-1", "Calls and SMS", true, false, false),
            (c2, "cfg-2", "SMS", true, false, false),
        ] {
            sqlx::query(
                r#"INSERT INTO "ProjectCallSMSConfig" ("_id", "projectId", "name", "slug", "usedFor", "isProjectDefault", "isProjectDefaultForSms", "isProjectDefaultForCalls", "version", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, NOW(), NOW())"#,
            )
            .bind(cid)
            .bind(pid)
            .bind(name)
            .bind(format!("slug-{cid}"))
            .bind(used_for)
            .bind(is_def)
            .bind(sms)
            .bind(calls)
            .execute(&pool)
            .await?;
        }
        let repaired = repair_project_call_sms_defaults(&pool).await?;
        assert!(repaired >= 1);
        sqlx::query(
            r#"UPDATE "ProjectCallSMSConfig" SET "isProjectDefault" = TRUE WHERE "_id" = $1"#,
        )
        .bind(c2)
        .execute(&pool)
        .await?;
        settle_project_call_sms_defaults(&pool, pid, &[c2]).await?;
        let sms_c2: bool = sqlx::query_scalar(
            r#"SELECT "isProjectDefaultForSms" FROM "ProjectCallSMSConfig" WHERE "_id" = $1"#,
        )
        .bind(c2)
        .fetch_one(&pool)
        .await?;
        assert!(sms_c2);

        // 4. apply_amazon_ses_rules (SMTP skip, invalid auth, IAM role bad ARN/missing region/valid)
        let mut smtp_only = Map::from_iter([("transportType".into(), json!("SMTP"))]);
        apply_amazon_ses_rules(&mut smtp_only, None)?;
        let mut bad_auth = Map::from_iter([
            ("transportType".into(), json!("Amazon SES")),
            ("amazonSesAuthenticationType".into(), json!("Magic")),
        ]);
        assert!(apply_amazon_ses_rules(&mut bad_auth, None).is_err());
        let mut bad_arn = Map::from_iter([
            ("transportType".into(), json!("Amazon SES")),
            ("amazonSesAuthenticationType".into(), json!("IAM Role")),
            ("amazonSesRoleArn".into(), json!("not-an-arn")),
        ]);
        assert!(apply_amazon_ses_rules(&mut bad_arn, None).is_err());
        let mut no_reg = Map::from_iter([
            ("transportType".into(), json!("Amazon SES")),
            ("amazonSesAuthenticationType".into(), json!("IAM Role")),
            (
                "amazonSesRoleArn".into(),
                json!("arn:aws:iam::123456789012:role/SesSend"),
            ),
        ]);
        assert!(apply_amazon_ses_rules(&mut no_reg, None).is_err());
        let mut ok_ses = Map::from_iter([
            ("transportType".into(), json!("Amazon SES")),
            ("amazonSesAuthenticationType".into(), json!("IAM Role")),
            (
                "amazonSesRoleArn".into(),
                json!("arn:aws:iam::123456789012:role/SesSend"),
            ),
            ("amazonSesRegion".into(), json!("us-east-1")),
            ("amazonSesAccessKeyId".into(), json!("AKIA")),
        ]);
        apply_amazon_ses_rules(&mut ok_ses, None)?;
        assert_eq!(ok_ses.get("amazonSesAccessKeyId"), Some(&Value::Null));

        // 5. repair_host_credential_profile_flags via PG
        let _ = repair_host_credential_profile_flags(&pool).await?;
        Ok(())
    }
}
