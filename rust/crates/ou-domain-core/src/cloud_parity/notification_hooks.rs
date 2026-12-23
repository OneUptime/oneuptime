use super::*;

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

pub(super) fn apply_amazon_ses_rules(
    data: &mut Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    let transport = data
        .get("transportType")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|e| e.get("transportType").and_then(Value::as_str)))
        .map(str::trim)
        .unwrap_or("SMTP");
    if !transport.eq_ignore_ascii_case("Amazon SES") {
        return Ok(());
    }
    let auth_type = data
        .get("amazonSesAuthenticationType")
        .and_then(Value::as_str)
        .or_else(|| {
            existing.and_then(|e| e.get("amazonSesAuthenticationType").and_then(Value::as_str))
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Access Key")
        .to_string();

    if !matches!(auth_type.as_str(), "Access Key" | "IAM Role") {
        return Err(DbError::BadData(
            "amazonSesAuthenticationType must be \"Access Key\" or \"IAM Role\".".to_string(),
        ));
    }
    data.insert("amazonSesAuthenticationType".to_string(), json!(auth_type));

    if auth_type == "IAM Role" {
        let role_arn = data
            .get("amazonSesRoleArn")
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|e| e.get("amazonSesRoleArn").and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("");
        if !is_valid_role_arn_str(role_arn) {
            return Err(DbError::BadData(
                "Enter a valid Amazon SES IAM role ARN.".to_string(),
            ));
        }
        let region = data
            .get("amazonSesRegion")
            .and_then(Value::as_str)
            .or_else(|| existing.and_then(|e| e.get("amazonSesRegion").and_then(Value::as_str)))
            .map(str::trim)
            .unwrap_or("");
        if region.is_empty() {
            return Err(DbError::BadData(
                "amazonSesRegion is required for Amazon SES IAM Role.".to_string(),
            ));
        }
        data.insert("amazonSesAccessKeyId".to_string(), Value::Null);
        data.insert("amazonSesSecretAccessKey".to_string(), Value::Null);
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
        apply_amazon_ses_rules(&mut create_by.data, None)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let reset_health = PROJECT_SMTP_SENDING_COLUMNS
            .iter()
            .any(|c| update_by.data.contains_key(*c));
        let touches_ses = [
            "transportType",
            "amazonSesAuthenticationType",
            "amazonSesRoleArn",
            "amazonSesRegion",
            "amazonSesAccessKeyId",
            "amazonSesSecretAccessKey",
        ]
        .iter()
        .any(|c| update_by.data.contains_key(*c));
        if touches_ses {
            let select: Map<String, Value> =
                std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if let Some(existing_id) = rows.first().and_then(|r| extract_uuid_value(r.get("_id"))) {
                let full_existing = ctx
                    .service
                    .find_one_by_id(ctx.table, existing_id, None, &InteractionProps::root())
                    .await?;
                let existing = full_existing.as_ref().unwrap_or(&rows[0]);
                apply_amazon_ses_rules(&mut update_by.data, Some(existing))?;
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

// ---------- 13. CustomNotificationChannelHooks ----------

pub(super) struct CustomNotificationChannelHooks;

pub(super) struct CustomChannelUpdateCarry {
    pub(super) enqueue_add_to_rules_ids: Vec<Uuid>,
    pub(super) reset_delivery_health: bool,
}

/// Default MQTT topic template (`DEFAULT_MQTT_TOPIC_TEMPLATE`).
pub const DEFAULT_MQTT_TOPIC_TEMPLATE: &str = "oneuptime/pages/{{user.email}}";

/// Default MQTT QoS level (`DEFAULT_MQTT_QOS`).
pub const DEFAULT_MQTT_QOS: i64 = 1;

const MQTT_TOPIC_TEMPLATE_TOKENS: &[&str] = &[
    "user.id",
    "user.email",
    "project.id",
    "event",
    "recordType",
    "channel.id",
];

const DELIVERY_TARGET_FIELDS: &[&str] = &[
    "transport",
    "webhookUrl",
    "secret",
    "mqttBrokerUrl",
    "mqttTopicTemplate",
    "mqttQos",
    "mqttRetain",
    "mqttClientIdPrefix",
    "mqttUsername",
    "mqttPassword",
    "mqttClientCertPem",
    "mqttClientKeyPem",
    "mqttCaCertPem",
];

fn normalize_comparable_field(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

fn normalize_raw_secret_field(val: Option<&Value>) -> String {
    match val {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

fn normalize_transport_value(val: Option<&Value>) -> String {
    val.and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http")
        .to_ascii_lowercase()
}

fn value_as_bool_opt(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v != 0),
        _ => false,
    }
}

fn value_as_qos_i64(val: Option<&Value>) -> Option<i64> {
    match val? {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        Value::String(s) => s.trim().parse::<i64>().ok(),
        _ => None,
    }
}

/// Whether `updates` actually changes any of the 13 `DELIVERY_TARGET_FIELDS` on any row
/// (`CustomNotificationChannelService.isChangingDeliveryTarget`, `A5-T2-19`).
pub fn is_changing_delivery_target(rows: &[PgRow], updates: &Map<String, Value>) -> bool {
    rows.iter().any(|row| {
        for &field in DELIVERY_TARGET_FIELDS {
            let Some(next) = updates.get(field) else {
                continue;
            };
            match field {
                "secret" | "mqttPassword" => {
                    if normalize_raw_secret_field(Some(next))
                        != normalize_raw_secret_field(row.get(field))
                    {
                        return true;
                    }
                }
                "transport" => {
                    if normalize_transport_value(Some(next))
                        != normalize_transport_value(row.get(field))
                    {
                        return true;
                    }
                }
                "mqttRetain" => {
                    if value_as_bool_opt(Some(next)) != value_as_bool_opt(row.get(field)) {
                        return true;
                    }
                }
                "mqttQos" => {
                    let next_qos = value_as_qos_i64(Some(next));
                    let cur_qos =
                        value_as_qos_i64(row.get(field)).unwrap_or(DEFAULT_MQTT_QOS);
                    if next_qos != Some(cur_qos) {
                        return true;
                    }
                }
                _ => {
                    if normalize_comparable_field(Some(next))
                        != normalize_comparable_field(row.get(field))
                    {
                        return true;
                    }
                }
            }
        }
        false
    })
}

fn validate_mqtt_broker_url(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DbError::BadData(
            "An MQTT broker URL is required.".to_string(),
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        DbError::BadData(
            "MQTT broker URL must be a valid mqtt://, mqtts://, ws://, or wss:// URL.".to_string(),
        )
    })?;
    if !matches!(parsed.scheme(), "mqtt" | "mqtts" | "ws" | "wss") {
        return Err(DbError::BadData(
            "MQTT broker URL must use mqtt://, mqtts://, ws://, or wss://.".to_string(),
        ));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| DbError::BadData("MQTT broker URL must include a hostname.".to_string()))?;
    if is_forbidden_hostname(host) {
        return Err(DbError::BadData(
            "MQTT broker URL cannot target an internal or loopback address.".to_string(),
        ));
    }
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        if matches!(classify_ip(ip), AddressTier::Forbidden) {
            return Err(DbError::BadData(
                "MQTT broker URL cannot target a loopback, link-local, or metadata address."
                    .to_string(),
            ));
        }
    }
    Ok(trimmed.to_string())
}

fn validate_mqtt_topic_template(raw: &str) -> Result<(), DbError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(DbError::BadData(
            "An MQTT topic template is required.".to_string(),
        ));
    }
    if trimmed.contains('+')
        || trimmed.contains('#')
        || trimmed.chars().any(|c| c.is_control())
    {
        return Err(DbError::BadData(
            "MQTT topic templates cannot contain wildcards (+, #) or control characters."
                .to_string(),
        ));
    }
    let mut rest = trimmed;
    while let Some(open) = rest.find("{{") {
        let after_open = &rest[open + 2..];
        let Some(close) = after_open.find("}}") else {
            break;
        };
        let token = after_open[..close].trim();
        let valid_ident = !token.is_empty()
            && token
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.');
        if valid_ident && !MQTT_TOPIC_TEMPLATE_TOKENS.contains(&token) {
            let supported = MQTT_TOPIC_TEMPLATE_TOKENS
                .iter()
                .map(|t| format!("{{{{{t}}}}}"))
                .collect::<Vec<_>>()
                .join(", ");
            return Err(DbError::BadData(format!(
                "Unsupported MQTT topic template variable \"{{{{{token}}}}}\". Supported variables: {supported}."
            )));
        }
        rest = &after_open[close + 2..];
    }
    Ok(())
}

fn validate_mqtt_client_id_prefix(raw: Option<&str>) -> Result<(), DbError> {
    let Some(s) = raw else {
        return Ok(());
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let ok = (1..=40).contains(&trimmed.len())
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    if !ok {
        return Err(DbError::BadData(
            "MQTT client ID prefix must be 1 to 40 letters, digits, dots, underscores, or hyphens."
                .to_string(),
        ));
    }
    Ok(())
}

pub(super) fn validate_custom_channel_transport(
    data: &mut Map<String, Value>,
    existing: Option<&Map<String, Value>>,
) -> Result<(), DbError> {
    let apply_defaults = existing.is_none();
    let transport = data
        .get("transport")
        .and_then(Value::as_str)
        .or_else(|| existing.and_then(|e| e.get("transport").and_then(Value::as_str)))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("http")
        .to_ascii_lowercase();
    if !matches!(transport.as_str(), "http" | "mqtt") {
        return Err(DbError::BadData(
            "transport must be \"http\" or \"mqtt\".".to_string(),
        ));
    }
    data.insert("transport".to_string(), json!(transport));

    if transport == "http" {
        let url = effective_transport_str(data, existing, "webhookUrl");
        let valid = validate_outbound_http_url(&url, "webhookUrl", true)?;
        if data.contains_key("webhookUrl") || apply_defaults {
            data.insert("webhookUrl".to_string(), json!(valid));
        }
    } else {
        let broker = validate_mqtt_broker_url(&effective_transport_str(
            data,
            existing,
            "mqttBrokerUrl",
        ))?;
        if data.contains_key("mqttBrokerUrl") || apply_defaults {
            data.insert("mqttBrokerUrl".to_string(), json!(broker));
        }

        let mut topic = effective_transport_str(data, existing, "mqttTopicTemplate");
        if topic.is_empty() && apply_defaults {
            topic = DEFAULT_MQTT_TOPIC_TEMPLATE.to_string();
            data.insert("mqttTopicTemplate".to_string(), json!(topic));
        }
        validate_mqtt_topic_template(&topic)?;
        if data.contains_key("mqttTopicTemplate") {
            data.insert("mqttTopicTemplate".to_string(), json!(topic));
        }

        let effective_qos = data
            .get("mqttQos")
            .or_else(|| existing.and_then(|e| e.get("mqttQos")));
        if let Some(qos_val) = effective_qos.filter(|v| !v.is_null()) {
            let Some(qos) = value_as_qos_i64(Some(qos_val)) else {
                return Err(DbError::BadData("MQTT QoS must be 0, 1, or 2.".to_string()));
            };
            if !(0..=2).contains(&qos) {
                return Err(DbError::BadData("MQTT QoS must be 0, 1, or 2.".to_string()));
            }
            if data.contains_key("mqttQos") {
                data.insert("mqttQos".to_string(), json!(qos));
            }
        } else if apply_defaults {
            data.insert("mqttQos".to_string(), json!(DEFAULT_MQTT_QOS));
        }

        if let Some(prefix_val) = data.get("mqttClientIdPrefix") {
            validate_mqtt_client_id_prefix(prefix_val.as_str())?;
        } else if let Some(existing_prefix) =
            existing.and_then(|e| e.get("mqttClientIdPrefix").and_then(Value::as_str))
        {
            validate_mqtt_client_id_prefix(Some(existing_prefix))?;
        }

        let has_cert = !effective_transport_str(data, existing, "mqttClientCertPem").is_empty();
        let has_key = !effective_transport_str(data, existing, "mqttClientKeyPem").is_empty();
        if has_cert != has_key {
            return Err(DbError::BadData(
                "Both a client certificate and a client private key are required for mTLS."
                    .to_string(),
            ));
        }

        if let Some(wh) = data
            .get("webhookUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let valid = validate_outbound_http_url(wh, "webhookUrl", true)?;
            data.insert("webhookUrl".to_string(), json!(valid));
        }
    }
    Ok(())
}

fn effective_transport_str(
    data: &Map<String, Value>,
    existing: Option<&PgRow>,
    key: &str,
) -> String {
    if let Some(val) = data.get(key) {
        return val.as_str().map(str::trim).unwrap_or("").to_string();
    }
    existing
        .and_then(|e| e.get(key).and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or("")
        .to_string()
}

/// The Enterprise job that adds a channel that pages everyone to everybody's on-call rules:
/// queued the moment a channel starts paging everyone, and run every five minutes besides.
pub const ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB: &str =
    "OnCallDutyPolicy:AddCustomChannelToEveryonesRules";

pub(super) async fn enqueue_add_channel_to_rules(pool: &PgPool, channel_id: Uuid) {
    let queue = PgJobQueue::new(pool.clone());
    if queue.ensure_schema().await.is_ok() {
        let mut job = EnqueueJob::new(
            WORKER_QUEUE_NAME,
            json!({
                // The job that adds the channel to everybody's on-call rules, as Node queued it
                // (CustomNotificationChannelService's ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB_NAME).
                "jobName": ADD_CUSTOM_CHANNEL_TO_EVERYONES_RULES_JOB,
                "data": { "customNotificationChannelId": channel_id.to_string() },
            }),
        );
        job.idempotency_key = Some(format!(
            "custom-channel-add-rules:{}:{}",
            channel_id,
            Utc::now().timestamp() / 60
        ));
        let _ = queue.enqueue(&job).await;
    }
}

#[async_trait]
impl ModelHooks for CustomNotificationChannelHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = row_str(&create_by.data, "name").to_string();
        if name.is_empty() {
            return Err(DbError::BadData(
                "Custom notification channel name is required.".to_string(),
            ));
        }
        create_by.data.insert("name".to_string(), json!(name));

        if let Some(pool) = ctx.service.primary_pool() {
            let dup: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "CustomNotificationChannel"
                   WHERE LOWER("name") = LOWER($1) AND "deletedAt" IS NULL"#,
            )
            .bind(&name)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if dup > 0 {
                return Err(DbError::BadData(format!(
                    "A custom notification channel named \"{name}\" already exists."
                )));
            }
        }

        validate_custom_channel_transport(&mut create_by.data, None)?;

        if row_str(&create_by.data, "secret").is_empty() {
            create_by
                .data
                .insert("secret".to_string(), json!(random_hex_secret_32()));
        }
        create_by.data.remove("addedToEveryonesRulesAt");
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_enabled = created
            .get("isEnabled")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let page_everyone = created
            .get("pageEveryoneByDefault")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        if is_enabled && page_everyone {
            if let (Some(pool), Some(id)) = (
                ctx.service.primary_pool(),
                extract_uuid_value(created.get("_id")),
            ) {
                enqueue_add_channel_to_rules(pool, id).await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if let Some(val) = update_by.data.get("secret") {
            let blank = match val {
                Value::Null => true,
                Value::String(s) => s.trim().is_empty(),
                _ => false,
            };
            if blank {
                return Err(DbError::BadData(
                    "A signing secret is required: your service checks every request with it."
                        .to_string(),
                ));
            }
        }
        if let Some(n) = update_by.data.get("name").and_then(Value::as_str) {
            let trimmed = n.trim();
            if trimmed.is_empty() {
                return Err(DbError::BadData(
                    "Custom notification channel name is required.".to_string(),
                ));
            }
            update_by.data.insert("name".to_string(), json!(trimmed));
        }

        let mut select: Map<String, Value> = [
            "_id",
            "isEnabled",
            "pageEveryoneByDefault",
        ]
        .into_iter()
        .chain(DELIVERY_TARGET_FIELDS.iter().copied())
        .map(|col| (col.to_string(), Value::Bool(true)))
        .collect();
        select.insert("name".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;

        if let (Some(pool), Some(new_name)) = (
            ctx.service.primary_pool(),
            update_by.data.get("name").and_then(Value::as_str),
        ) {
            let own_ids: Vec<Uuid> = rows
                .iter()
                .filter_map(|r| extract_uuid_value(r.get("_id")))
                .collect();
            let dup: i64 = sqlx::query_scalar(
                r#"SELECT COUNT(*)::bigint FROM "CustomNotificationChannel"
                   WHERE LOWER("name") = LOWER($1)
                     AND "deletedAt" IS NULL
                     AND NOT ("_id" = ANY($2))"#,
            )
            .bind(new_name)
            .bind(&own_ids)
            .fetch_one(pool)
            .await
            .unwrap_or(0);
            if dup > 0 {
                return Err(DbError::BadData(format!(
                    "A custom notification channel named \"{new_name}\" already exists."
                )));
            }
        }

        let transport_touched = DELIVERY_TARGET_FIELDS
            .iter()
            .any(|c| update_by.data.contains_key(*c));
        if transport_touched {
            if rows.len() == 1 {
                validate_custom_channel_transport(&mut update_by.data, rows.first())?;
            } else {
                for existing in &rows {
                    let mut candidate = update_by.data.clone();
                    validate_custom_channel_transport(&mut candidate, Some(existing))?;
                }
            }
        }

        let reset_delivery_health = is_changing_delivery_target(&rows, &update_by.data);

        let mut enqueue_add_to_rules_ids = Vec::new();
        for row in &rows {
            let Some(id) = extract_uuid_value(row.get("_id")) else {
                continue;
            };
            let was_enabled = row
                .get("isEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let was_page = row
                .get("pageEveryoneByDefault")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let next_enabled = update_by
                .data
                .get("isEnabled")
                .and_then(Value::as_bool)
                .unwrap_or(was_enabled);
            let next_page = update_by
                .data
                .get("pageEveryoneByDefault")
                .and_then(Value::as_bool)
                .unwrap_or(was_page);
            if next_enabled && next_page && !(was_enabled && was_page) {
                enqueue_add_to_rules_ids.push(id);
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(CustomChannelUpdateCarry {
                enqueue_add_to_rules_ids,
                reset_delivery_health,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(carry) = on_update.carry_forward.take::<CustomChannelUpdateCarry>() else {
            return Ok(());
        };
        if let Some(pool) = ctx.service.primary_pool() {
            if carry.reset_delivery_health {
                for &id in updated_ids {
                    let _ = sqlx::query(
                        r#"UPDATE "CustomNotificationChannel"
                           SET "deliveryHealth" = NULL
                           WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
            for id in carry.enqueue_add_to_rules_ids {
                let _ = sqlx::query(
                    r#"UPDATE "CustomNotificationChannel"
                       SET "addedToEveryonesRulesAt" = NULL
                       WHERE "_id" = $1"#,
                )
                .bind(id)
                .execute(pool)
                .await;
                enqueue_add_channel_to_rules(pool, id).await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select: Map<String, Value> =
            std::iter::once(("_id".to_string(), Value::Bool(true))).collect();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        if let Some(pool) = ctx.service.primary_pool() {
            for row in &rows {
                if let Some(id) = extract_uuid_value(row.get("_id")) {
                    let _ = sqlx::query(
                        r#"DELETE FROM "UserNotificationRule"
                           WHERE "customNotificationChannelId" = $1"#,
                    )
                    .bind(id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(OnDelete::new(delete_by))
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

        // 5. validate_custom_channel_transport (bad transport, http ok/bad, mqtt broker/topic/qos/tls/ok)
        let mut bad_tr = Map::from_iter([("transport".into(), json!("carrier-pigeon"))]);
        assert!(validate_custom_channel_transport(&mut bad_tr, None).is_err());
        let mut ok_http = Map::from_iter([
            ("transport".into(), json!("http")),
            ("webhookUrl".into(), json!("https://hooks.example.com/a")),
        ]);
        validate_custom_channel_transport(&mut ok_http, None)?;
        let mut bad_mqtt_url = Map::from_iter([
            ("transport".into(), json!("mqtt")),
            ("mqttBrokerUrl".into(), json!("http://broker.example.com")),
        ]);
        assert!(validate_custom_channel_transport(&mut bad_mqtt_url, None).is_err());
        let mut default_mqtt_topic = Map::from_iter([
            ("transport".into(), json!("mqtt")),
            (
                "mqttBrokerUrl".into(),
                json!("mqtts://broker.example.com:8883"),
            ),
        ]);
        validate_custom_channel_transport(&mut default_mqtt_topic, None)?;
        assert_eq!(
            default_mqtt_topic
                .get("mqttTopicTemplate")
                .and_then(Value::as_str),
            Some(DEFAULT_MQTT_TOPIC_TEMPLATE)
        );
        assert_eq!(
            default_mqtt_topic.get("mqttQos").and_then(Value::as_i64),
            Some(DEFAULT_MQTT_QOS)
        );
        let mut bad_mqtt_topic = Map::from_iter([
            ("transport".into(), json!("mqtt")),
            (
                "mqttBrokerUrl".into(),
                json!("mqtts://broker.example.com:8883"),
            ),
            ("mqttTopicTemplate".into(), json!("alerts/+/wild")),
        ]);
        assert!(validate_custom_channel_transport(&mut bad_mqtt_topic, None).is_err());
        let mut bad_mqtt_qos = Map::from_iter([
            ("transport".into(), json!("mqtt")),
            (
                "mqttBrokerUrl".into(),
                json!("mqtts://broker.example.com:8883"),
            ),
            ("mqttTopicTemplate".into(), json!("alerts/{{id}}")),
            ("mqttQos".into(), json!(9)),
        ]);
        assert!(validate_custom_channel_transport(&mut bad_mqtt_qos, None).is_err());
        let mut bad_mqtt_tls = Map::from_iter([
            ("transport".into(), json!("mqtt")),
            (
                "mqttBrokerUrl".into(),
                json!("mqtts://broker.example.com:8883"),
            ),
            ("mqttTopicTemplate".into(), json!("alerts/{{id}}")),
            ("mqttClientCertPem".into(), json!("CERT")),
        ]);
        assert!(validate_custom_channel_transport(&mut bad_mqtt_tls, None).is_err());
        let mut ok_mqtt = Map::from_iter([
            ("transport".into(), json!("mqtt")),
            (
                "mqttBrokerUrl".into(),
                json!("mqtts://broker.example.com:8883"),
            ),
            ("mqttTopicTemplate".into(), json!("alerts/{{id}}")),
            ("mqttQos".into(), json!(1)),
            ("mqttClientCertPem".into(), json!("CERT")),
            ("mqttClientKeyPem".into(), json!("KEY")),
        ]);
        validate_custom_channel_transport(&mut ok_mqtt, None)?;

        // 6. repair_host_credential_profile_flags & enqueue_add_channel_to_rules via PG
        let _ = repair_host_credential_profile_flags(&pool).await?;
        enqueue_add_channel_to_rules(&pool, Uuid::new_v4()).await;
        Ok(())
    }
}
