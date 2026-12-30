//! On-call readiness evaluation and paging ladder storage for [`PgOnCallStore`].

use super::*;
use crate::readiness::RuleMethod;
use crate::who_is_told::people::read_fallback_picks;
use ou_db_pg::list_order::in_list_order;

/// The columns of a rule that name what it goes to, each with its channel.
const RULE_METHOD_COLUMNS: [(&str, &str); 11] = [
    ("userPushId", "Push"),
    ("userEmailId", "Email"),
    ("userSlackId", "Slack"),
    ("userMicrosoftTeamsId", "Microsoft Teams"),
    ("userMattermostId", "Mattermost"),
    ("customNotificationChannelId", "Custom Channel"),
    ("userSmsId", "SMS"),
    ("userCallId", "Call"),
    ("userWhatsAppId", "WhatsApp"),
    ("userTelegramId", "Telegram"),
    ("userWebhookId", "Webhook"),
];

impl PgOnCallStore {
    pub(super) async fn get_user_readiness_impl(
        &self,
        project_id: &str,
        user_id: &str,
    ) -> Result<Option<UserReadinessProfile>, DomainError> {
        let (Some(project_id), Some(user_id)) = (uuid_of(project_id), uuid_of(user_id)) else {
            return Ok(None);
        };
        let found = self
            .read_readiness(project_id, Whom::Members(Some(user_id)))
            .await?;
        Ok(found.into_iter().next().map(|facts| facts.profile))
    }

    pub(super) async fn list_user_readiness_impl(
        &self,
        project_id: &str,
    ) -> Result<Vec<UserReadinessProfile>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let found = self.read_readiness(project_id, Whom::Members(None)).await?;
        Ok(found.into_iter().map(|facts| facts.profile).collect())
    }

    pub(super) async fn readiness_facts_impl(
        &self,
        project_id: &str,
        user_ids: &[String],
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(Vec::new());
        };
        let user_ids: Vec<Uuid> = user_ids.iter().filter_map(|id| uuid_of(id)).collect();
        self.read_readiness(project_id, Whom::People(&user_ids))
            .await
    }

    pub(super) async fn get_project_readiness_settings_impl(
        &self,
        project_id: &str,
    ) -> Result<ProjectReadinessSettings, DomainError> {
        let Some(project_id) = uuid_of(project_id) else {
            return Ok(ProjectReadinessSettings::default());
        };
        type SettingsRow = (bool, bool, bool, bool, bool, bool, bool);
        let row: Option<SettingsRow> = sqlx::query_as(
            r#"SELECT COALESCE(NOT "disableOnCallNotificationFallback", true),
                      COALESCE("requirePhoneMethodForOnCall", false),
                      "enableSmsNotifications", "enableCallNotifications",
                      "enableWhatsAppNotifications", "enableTelegramNotifications",
                      COALESCE((SELECT g."disablePushNotifications" FROM "GlobalConfig" g
                                WHERE g."_id" = $2 AND g."deletedAt" IS NULL), false)
               FROM "Project"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?;
        Ok(row.map_or_else(
            ProjectReadinessSettings::default,
            |(fallback, phone_required, sms, call, whatsapp, telegram, push_off)| {
                ProjectReadinessSettings {
                    is_fallback_enabled: fallback,
                    require_phone_method_for_on_call: phone_required,
                    enable_sms_notifications: sms,
                    enable_call_notifications: call,
                    enable_whatsapp_notifications: whatsapp,
                    enable_telegram_notifications: telegram,
                    is_push_turned_off_on_server: push_off,
                }
            },
        ))
    }

    pub(super) async fn list_user_paging_rules_for_severity_impl(
        &self,
        project_id: &str,
        user_id: &str,
        kind: TestedKind,
        severity_id: Option<&str>,
    ) -> Result<TestPageUserPagingRules, DomainError> {
        let (Some(project_id), Some(user_id)) = (uuid_of(project_id), uuid_of(user_id)) else {
            return Ok(TestPageUserPagingRules::default());
        };
        let sev_uuid = severity_id.and_then(uuid_of);
        let sev_col = if kind.is_about_alerts() {
            "alertSeverityId"
        } else {
            "incidentSeverityId"
        };
        let mut rules = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT COALESCE("isOptOut", false) AS is_opt_out,
                      COALESCE("notifyAfterMinutes", 0) AS notify_after_minutes,
                      "userEmailId", "userSmsId", "userCallId", "userPushId",
                      "userWhatsAppId", "userTelegramId", "userSlackId",
                      "userMicrosoftTeamsId", "userMattermostId", "userWebhookId",
                      "customNotificationChannelId"
               FROM "UserNotificationRule"
               WHERE "projectId" = $1
                 AND "userId" = $2
                 AND "ruleType" = $3
                 AND ($4::uuid IS NULL OR "{sev_col}" = $4)
                 AND "deletedAt" IS NULL
               ORDER BY COALESCE("notifyAfterMinutes", 0) ASC, "createdAt" ASC, "_id" ASC"#
        )))
        .bind(project_id)
        .bind(user_id)
        .bind(kind.rule_type())
        .bind(sev_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let is_any = !rules.is_empty();
        rules.retain(|row| !row.try_get::<bool, _>("is_opt_out").unwrap_or(false));
        if is_any && rules.is_empty() {
            return Ok(TestPageUserPagingRules {
                is_opted_out: true,
                ..TestPageUserPagingRules::default()
            });
        }

        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT "allowUnverifiedAdminPhoneNotifications"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .unwrap_or(false);

        // Where each method of theirs goes, and whether a page may use it.
        let mut methods_by_id: HashMap<(String, Uuid), (String, bool)> = HashMap::new();
        let mut verified_channels: BTreeSet<String> = BTreeSet::new();
        for (_, id, channel, _, address, is_verified, is_added_by_admin, _) in self
            .load_readiness_personal_methods(project_id, &[user_id])
            .await?
        {
            let is_usable = is_verified
                || (allow_unverified_admin_phone
                    && is_added_by_admin
                    && matches!(channel.as_str(), "SMS" | "Call"));
            if is_usable {
                verified_channels.insert(channel.clone());
            }
            methods_by_id.insert((channel, id), (address.unwrap_or_default(), is_usable));
        }
        let custom_channels_active = custom_channels_are_active(self.enterprise_features.as_ref());
        if custom_channels_active {
            let custom_channels: Vec<(Uuid, String, bool)> = sqlx::query_as(
                r#"SELECT "_id", "name", "isEnabled" FROM "CustomNotificationChannel"
                   WHERE "deletedAt" IS NULL"#,
            )
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;
            for (id, name, is_enabled) in custom_channels {
                methods_by_id.insert(("Custom Channel".to_string(), id), (name, is_enabled));
            }
        }
        let method = |channel: &str, id: Uuid, notify_after_minutes: i32| {
            let (address, is_verified) = methods_by_id.get(&(channel.to_string(), id))?;
            Some(TestPagePreviewRuleMethod {
                channel: channel.to_string(),
                address: address.clone(),
                notify_after_minutes,
                is_verified: *is_verified,
            })
        };

        let picks = read_fallback_picks(
            &self.pool,
            project_id,
            user_id,
            allow_unverified_admin_phone,
            custom_channels_active,
        )
        .await?;
        let mut methods = Vec::new();
        for row in &rules {
            let notify_after = row.try_get::<i32, _>("notify_after_minutes").unwrap_or(0);
            methods.extend(RULE_METHOD_COLUMNS.iter().filter_map(|(column, channel)| {
                let id = row.try_get::<Option<Uuid>, _>(*column).ok().flatten()?;
                method(channel, id, notify_after)
            }));
        }
        Ok(TestPageUserPagingRules {
            has_rule: !rules.is_empty(),
            is_opted_out: false,
            methods,
            fallback: picks
                .iter()
                .filter_map(|pick| method(pick.channel.as_str(), uuid_of(&pick.method_id)?, 0))
                .collect(),
            verified_channels: verified_channels.into_iter().collect(),
        })
    }

    pub(super) async fn upsert_user_readiness_impl(
        &self,
        profile: UserReadinessProfile,
    ) -> Result<(), DomainError> {
        let project_id = id_to_write(&profile.project_id)?;
        let user_id = id_to_write(&profile.user_id)?;
        let email = if profile.user_email.trim().is_empty() {
            format!("{user_id}@example.com")
        } else {
            fit(profile.user_email.trim(), 100)
        };
        let name = fit(&profile.user_name, 50);
        let slug = {
            let base = Slug::get_slug(
                if profile.user_name.trim().is_empty() {
                    &email
                } else {
                    &profile.user_name
                },
                Some(100),
            );
            if base.is_empty() {
                user_id.to_string()
            } else {
                base
            }
        };
        let timezone = profile
            .timezone
            .as_deref()
            .map(str::trim)
            .filter(|tz| !tz.is_empty())
            .map(|tz| fit(tz, 100));

        let mut tx = self.begin().await?;
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "timezone", "version",
                   "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, NULLIF($2, ''), $3, $4, $5, 1, '{SYSTEM_ACTOR}', now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "name" = COALESCE(NULLIF(EXCLUDED."name", ''), "User"."name"),
                   "email" = EXCLUDED."email",
                   "timezone" = EXCLUDED."timezone",
                   "deletedAt" = NULL,
                   "version" = "User"."version" + 1, "updatedAt" = now()"#
        )))
        .bind(user_id)
        .bind(&name)
        .bind(&email)
        .bind(&slug)
        .bind(&timezone)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Ensure accepted TeamMember rows in this project.
        if profile.team_ids.is_empty() {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "userId",
                       "hasAcceptedInvitation", "invitationAcceptedAt", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   SELECT gen_random_uuid(), $1, $2, true, now(), 1, '{SYSTEM_ACTOR}', now(), now()
                   WHERE NOT EXISTS (
                       SELECT 1 FROM "TeamMember" m
                       WHERE m."projectId" = $1 AND m."userId" = $2
                         AND m."hasAcceptedInvitation" = true AND m."deletedAt" IS NULL
                   )"#
            )))
            .bind(project_id)
            .bind(user_id)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        } else {
            let team_ids = ids_to_write(&profile.team_ids)?;
            for team_id in team_ids {
                sqlx::query(sqlx::AssertSqlSafe(format!(
                    r#"INSERT INTO "TeamMember" ("_id", "teamId", "projectId", "userId",
                           "hasAcceptedInvitation", "invitationAcceptedAt", "version",
                           "createdByActorType", "createdAt", "updatedAt")
                       SELECT gen_random_uuid(), $1, $2, $3, true, now(), 1, '{SYSTEM_ACTOR}', now(), now()
                       WHERE NOT EXISTS (
                           SELECT 1 FROM "TeamMember" m
                           WHERE m."teamId" = $1 AND m."projectId" = $2 AND m."userId" = $3
                             AND m."deletedAt" IS NULL
                       )"#
                )))
                .bind(team_id)
                .bind(project_id)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
                sqlx::query(
                    r#"UPDATE "TeamMember"
                       SET "hasAcceptedInvitation" = true,
                           "invitationAcceptedAt" = COALESCE("invitationAcceptedAt", now()),
                           "version" = "version" + 1, "updatedAt" = now()
                       WHERE "teamId" = $1 AND "projectId" = $2 AND "userId" = $3
                         AND "deletedAt" IS NULL AND NOT "hasAcceptedInvitation""#,
                )
                .bind(team_id)
                .bind(project_id)
                .bind(user_id)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
            }
        }

        // Upsert personal notification method rows (preserving raw stored identifiers if
        // the incoming profile carries an already-masked value containing "•••").
        let mut first_method: Option<(&'static str, Uuid)> = None;
        for method in &profile.methods {
            let method_id = id_to_write(&method.method_id)?;
            let table = method_table(&method.method_type).ok_or_else(|| {
                DomainError::BadData(format!(
                    "Unsupported readiness method type: {}",
                    method.method_type
                ))
            })?;
            if first_method.is_none() {
                first_method = Some((table.column, method_id));
            }
            let raw_ident = method.masked_identifier.trim();
            let is_masked = raw_ident.contains(IDENTIFIER_MASK);
            upsert_readiness_method(
                &mut tx,
                table,
                project_id,
                user_id,
                ReadinessMethodUpsert {
                    method_id,
                    raw_ident,
                    is_masked,
                    is_verified: method.is_verified,
                    is_added_by_admin: method.is_added_by_admin,
                },
            )
            .await?;
        }

        // Upsert coverage cells as UserNotificationRule rows where requested.
        for cell in &profile.coverage {
            if !cell.has_rule && !cell.is_opt_out {
                continue;
            }
            let severity_id = optional_id(cell.severity_id.as_deref())?;
            let is_incident = cell.rule_type.to_ascii_lowercase().contains("incident");
            let (inc_sev, alert_sev) = if is_incident {
                (severity_id, None)
            } else {
                (None, severity_id)
            };
            let existing: Option<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "UserNotificationRule"
                   WHERE "projectId" = $1 AND "userId" = $2 AND "ruleType" = $3
                     AND "incidentSeverityId" IS NOT DISTINCT FROM $4
                     AND "alertSeverityId" IS NOT DISTINCT FROM $5
                     AND COALESCE("isOptOut", false) = $6
                     AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(project_id)
            .bind(user_id)
            .bind(fit(&cell.rule_type, 100))
            .bind(inc_sev)
            .bind(alert_sev)
            .bind(cell.is_opt_out)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?;
            if existing.is_none() {
                if cell.is_opt_out {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId",
                               "ruleType", "notifyAfterMinutes", "incidentSeverityId",
                               "alertSeverityId", "isOptOut", "version", "createdByActorType",
                               "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1, $2, $3, 0, $4, $5, true, 1,
                               '{SYSTEM_ACTOR}', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .bind(fit(&cell.rule_type, 100))
                    .bind(inc_sev)
                    .bind(alert_sev)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                } else if let Some((col, mid)) = first_method {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId",
                               "ruleType", "notifyAfterMinutes", "incidentSeverityId",
                               "alertSeverityId", "isOptOut", "{col}", "version",
                               "createdByActorType", "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1, $2, $3, 0, $4, $5, false, $6, 1,
                               '{SYSTEM_ACTOR}', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .bind(fit(&cell.rule_type, 100))
                    .bind(inc_sev)
                    .bind(alert_sev)
                    .bind(mid)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                } else {
                    sqlx::query(sqlx::AssertSqlSafe(format!(
                        r#"INSERT INTO "UserNotificationRule" ("_id", "projectId", "userId",
                               "ruleType", "notifyAfterMinutes", "incidentSeverityId",
                               "alertSeverityId", "isOptOut", "version", "createdByActorType",
                               "createdAt", "updatedAt")
                           VALUES (gen_random_uuid(), $1, $2, $3, 0, $4, $5, false, 1,
                               '{SYSTEM_ACTOR}', now(), now())"#
                    )))
                    .bind(project_id)
                    .bind(user_id)
                    .bind(fit(&cell.rule_type, 100))
                    .bind(inc_sev)
                    .bind(alert_sev)
                    .execute(&mut *tx)
                    .await
                    .map_err(failed)?;
                }
            }
        }

        tx.commit().await.map_err(failed)?;

        if let Some(sent_at) = profile.last_setup_reminder_sent_at {
            self.setup_reminders
                .write()
                .insert((project_id, user_id), sent_at);
        }
        Ok(())
    }

    pub(super) async fn set_default_paging_ladder_impl(
        &self,
        project_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        let stored: Vec<Value> = steps
            .iter()
            .map(|step| {
                let channel = method_table(&step.method_type)
                    .map_or(step.method_type.as_str(), |table| table.channel);
                json!({"channel": channel, "notifyAfterMinutes": step.start_after_minutes})
            })
            .collect();
        let stored = Some(Value::Array(stored))
            .filter(|steps| steps.as_array().is_some_and(|s| !s.is_empty()));
        sqlx::query(
            r#"UPDATE "Project" SET "defaultPagingLadder" = $2, "updatedAt" = now(),
                   "version" = "version" + 1 WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id_to_write(project_id)?)
        .bind(stored)
        .execute(&self.pool)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Saves a person's ladder as their rules of the ladder's four kinds, for each severity of
    /// the project: one rule per step and method. A step that names no method pages each
    /// method of its channel the person may be paged on (verified, where the channel is
    /// verified), as a ladder from the project's default does; a channel they have none of
    /// is left out (`PagingLadderFromDefault.leftOutChannels`).
    pub(super) async fn set_user_paging_ladder_impl(
        &self,
        project_id: &str,
        user_id: &str,
        steps: Vec<PagingLadderStep>,
    ) -> Result<(), DomainError> {
        let rich: Vec<PagingLadderSaveStep> = steps.into_iter().map(Into::into).collect();
        self.apply_user_paging_ladder(project_id, user_id, &rich, &[])
            .await?;
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(crate) enum MaskedIdentifierKind {
    Email,
    Phone,
    Handle,
}

/// Masks a personal notification identifier as Node's `OnCallReadinessService.maskIdentifier`
/// does, never double-masking values that already contain `•••`.
pub(crate) fn mask_identifier(value: Option<&str>, kind: MaskedIdentifierKind) -> String {
    let trimmed = value.map(str::trim).unwrap_or("");
    if trimmed.is_empty() {
        return IDENTIFIER_MASK.to_string();
    }
    if trimmed.contains(IDENTIFIER_MASK) {
        return trimmed.to_string();
    }
    match kind {
        MaskedIdentifierKind::Email => {
            let Some(at_idx) = trimmed.rfind('@') else {
                return mask_identifier(Some(trimmed), MaskedIdentifierKind::Handle);
            };
            if at_idx == 0 {
                return mask_identifier(Some(trimmed), MaskedIdentifierKind::Handle);
            }
            let local = &trimmed[..at_idx];
            let domain = &trimmed[at_idx + 1..];
            let first: String = local.chars().take(1).collect();
            format!("{first}{IDENTIFIER_MASK}@{domain}")
        }
        MaskedIdentifierKind::Phone => {
            let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
            if digits.len() <= REVEALED_PHONE_DIGITS {
                return IDENTIFIER_MASK.to_string();
            }
            let last_four = &digits[digits.len() - REVEALED_PHONE_DIGITS..];
            let prefix = if digits.len() > 10 {
                format!("+{} ", &digits[..digits.len() - 10])
            } else {
                String::new()
            };
            format!("{prefix}{IDENTIFIER_MASK} {IDENTIFIER_MASK} {last_four}")
        }
        MaskedIdentifierKind::Handle => {
            let (prefix, body) = match trimmed.strip_prefix('@') {
                Some(rest) => ("@", rest),
                None => ("", trimmed),
            };
            let head: String = body.chars().take(2).collect();
            format!("{prefix}{head}{IDENTIFIER_MASK}")
        }
    }
}

struct ReadinessMethodUpsert<'a> {
    method_id: Uuid,
    raw_ident: &'a str,
    is_masked: bool,
    is_verified: bool,
    is_added_by_admin: bool,
}

async fn upsert_readiness_method(
    tx: &mut Transaction<'static, Postgres>,
    table: &MethodTable,
    project_id: Uuid,
    user_id: Uuid,
    method: ReadinessMethodUpsert<'_>,
) -> Result<(), DomainError> {
    let ReadinessMethodUpsert {
        method_id,
        raw_ident,
        is_masked,
        is_verified,
        is_added_by_admin,
    } = method;
    match table.table {
        "UserPush" => {
            let device_name = fit(raw_ident, 100);
            let token = method_id.to_string();
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserPush" ("_id", "projectId", "userId", "deviceToken",
                       "deviceType", "deviceName", "isVerified", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 'iOS', NULLIF($5, ''), $6, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "deviceName" = CASE WHEN $7 THEN "UserPush"."deviceName" ELSE EXCLUDED."deviceName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserPush"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&token)
            .bind(&device_name)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserEmail" => {
            let email = if raw_ident.is_empty() {
                format!("{user_id}@example.com")
            } else {
                fit(raw_ident, 100)
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserEmail" ("_id", "projectId", "userId", "email",
                       "isVerified", "isAddedByAdmin", "verificationCode", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, 'verified', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "email" = CASE WHEN $7 THEN "UserEmail"."email" ELSE EXCLUDED."email" END,
                       "isVerified" = EXCLUDED."isVerified",
                       "isAddedByAdmin" = EXCLUDED."isAddedByAdmin", "deletedAt" = NULL,
                       "version" = "UserEmail"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&email)
            .bind(is_verified)
            .bind(is_added_by_admin)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserSMS" | "UserCall" | "UserWhatsApp" => {
            let phone = if raw_ident.is_empty() {
                "+14155550100".to_string()
            } else {
                fit(raw_ident, 30)
            };
            let tbl = table.table;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "{tbl}" ("_id", "projectId", "userId", "phone",
                       "isVerified", "isAddedByAdmin", "verificationCode", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, $5, $6, 'verified', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "phone" = CASE WHEN $7 THEN "{tbl}"."phone" ELSE EXCLUDED."phone" END,
                       "isVerified" = EXCLUDED."isVerified",
                       "isAddedByAdmin" = EXCLUDED."isAddedByAdmin", "deletedAt" = NULL,
                       "version" = "{tbl}"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&phone)
            .bind(is_verified)
            .bind(is_added_by_admin)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserTelegram" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserTelegram" ("_id", "projectId", "userId",
                       "telegramUserHandle", "isVerified", "verificationCode", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 'verified', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "telegramUserHandle" = CASE WHEN $6 THEN "UserTelegram"."telegramUserHandle" ELSE EXCLUDED."telegramUserHandle" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserTelegram"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserSlack" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserSlack" ("_id", "projectId", "userId", "slackUserName",
                       "isVerified", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "slackUserName" = CASE WHEN $6 THEN "UserSlack"."slackUserName" ELSE EXCLUDED."slackUserName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserSlack"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserMicrosoftTeams" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserMicrosoftTeams" ("_id", "projectId", "userId",
                       "microsoftTeamsUserName", "isVerified", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "microsoftTeamsUserName" = CASE WHEN $6 THEN "UserMicrosoftTeams"."microsoftTeamsUserName" ELSE EXCLUDED."microsoftTeamsUserName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserMicrosoftTeams"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserMattermost" => {
            let handle = fit(raw_ident, 100);
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserMattermost" ("_id", "projectId", "userId",
                       "mattermostUserName", "isVerified", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, NULLIF($4, ''), $5, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "mattermostUserName" = CASE WHEN $6 THEN "UserMattermost"."mattermostUserName" ELSE EXCLUDED."mattermostUserName" END,
                       "isVerified" = EXCLUDED."isVerified", "deletedAt" = NULL,
                       "version" = "UserMattermost"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&handle)
            .bind(is_verified)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "UserWebhook" => {
            let name = if raw_ident.is_empty() {
                "Webhook".to_string()
            } else {
                fit(raw_ident, 100)
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "UserWebhook" ("_id", "projectId", "userId", "name",
                       "webhookUrl", "version", "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, $3, $4, 'https://example.com/webhook', 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = CASE WHEN $5 THEN "UserWebhook"."name" ELSE EXCLUDED."name" END,
                       "deletedAt" = NULL,
                       "version" = "UserWebhook"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(project_id)
            .bind(user_id)
            .bind(&name)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        "CustomNotificationChannel" => {
            let name = if raw_ident.is_empty() {
                "Custom Channel".to_string()
            } else {
                fit(raw_ident, 100)
            };
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"INSERT INTO "CustomNotificationChannel" ("_id", "name", "secret",
                       "isEnabled", "pageEveryoneByDefault", "version",
                       "createdByActorType", "createdAt", "updatedAt")
                   VALUES ($1, $2, 'secret', true, true, 1, '{SYSTEM_ACTOR}', now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = CASE WHEN $3 THEN "CustomNotificationChannel"."name" ELSE EXCLUDED."name" END,
                       "isEnabled" = true, "deletedAt" = NULL,
                       "version" = "CustomNotificationChannel"."version" + 1, "updatedAt" = now()"#
            )))
            .bind(method_id)
            .bind(&name)
            .bind(is_masked)
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
        _ => {
            return Err(DomainError::BadData(format!(
                "Unsupported readiness method table: {}",
                table.table
            )));
        }
    }
    Ok(())
}

/// Whose readiness is read.
#[derive(Clone, Copy)]
enum Whom<'a> {
    /// Every member of the project, or the one named.
    Members(Option<Uuid>),
    /// These people, in the project or not.
    People(&'a [Uuid]),
}

/// How somebody who has not joined yet was invited: the name typed for them, and the address.
#[derive(Debug, Default)]
struct Invitation {
    name: Option<String>,
    email: Option<String>,
}

/// Row returned by the 10-table personal notification method union query.
type ReadinessMethodQueryRow = (Uuid, Uuid, String, i32, Option<String>, bool, bool, String);

/// Row returned for each user evaluated in `read_readiness`.
type ReadinessUserRow = (Uuid, String, String, Option<String>, Option<Uuid>);

/// The rules of a person for one kind of page and severity.
#[derive(Debug, Default)]
struct RulesOfCell {
    /// What they go to, when there are any.
    methods: Option<Vec<RuleMethod>>,
    is_opt_out: bool,
}

/// Preloaded coverage, custom channels, and setup-reminder state for `read_readiness`.
struct ReadinessContext {
    custom_channels: Vec<(Uuid, String, bool)>,
    incident_severities: Vec<(Uuid, String)>,
    alert_severities: Vec<(Uuid, String)>,
    coverage_index: HashMap<(Uuid, String, Option<Uuid>), RulesOfCell>,
    custom_channels_by_user: HashMap<Uuid, HashSet<Uuid>>,
    reminder_by_user: HashMap<Uuid, DateTime<Utc>>,
}

impl PgOnCallStore {
    /// What the readiness of `whom` is worked out from, however many they are: somebody with no
    /// account any more is left out.
    async fn read_readiness(
        &self,
        project_id: Uuid,
        whom: Whom<'_>,
    ) -> Result<Vec<ReadinessFacts>, DomainError> {
        // 1. Their memberships of the project's teams, accepted or not, the newest first.
        let asked: Option<Vec<Uuid>> = match whom {
            Whom::Members(member) => member.map(|id| vec![id]),
            Whom::People(people) => Some(people.to_vec()),
        };
        type MembershipRow = (Uuid, Option<Uuid>, bool, Option<String>, Option<String>);
        let memberships: Vec<MembershipRow> = sqlx::query_as(
            r#"SELECT m."userId", m."teamId", m."hasAcceptedInvitation",
                      NULLIF(BTRIM(m."inviteeName"), ''), NULLIF(BTRIM(m."inviteeEmail"), '')
               FROM "TeamMember" m
               WHERE m."projectId" = $1 AND m."deletedAt" IS NULL
                 AND ($2::uuid[] IS NULL OR m."userId" = ANY($2))
               ORDER BY m."createdAt" DESC, m."_id""#,
        )
        .bind(project_id)
        .bind(&asked)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut teams_by_user: BTreeMap<Uuid, BTreeSet<String>> = BTreeMap::new();
        let mut invitations: HashMap<Uuid, Invitation> = HashMap::new();
        for (uid, team_id, is_accepted, name, email) in memberships {
            if is_accepted {
                let teams = teams_by_user.entry(uid).or_default();
                teams.extend(team_id.map(|id| id.to_string()));
            } else {
                let invitation = invitations.entry(uid).or_default();
                invitation.name = invitation.name.take().or(name);
                invitation.email = invitation.email.take().or(email);
            }
        }
        let user_ids: Vec<Uuid> = match (whom, asked) {
            (Whom::People(_), Some(people)) => people,
            _ => teams_by_user.keys().copied().collect(),
        };
        if user_ids.is_empty() {
            return Ok(Vec::new());
        }

        // 2. Load User rows.
        let user_rows: Vec<ReadinessUserRow> = sqlx::query_as(
            r#"SELECT u."_id", COALESCE(u."name", ''), u."email", u."timezone", u."profilePictureId"
               FROM "User" u
               WHERE u."_id" = ANY($1) AND u."deletedAt" IS NULL
               ORDER BY u."_id""#,
        )
        .bind(&user_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        if user_rows.is_empty() {
            return Ok(Vec::new());
        }

        // 3. GlobalConfig.allowUnverifiedAdminPhoneNotifications.
        let allow_unverified_admin_phone: bool = sqlx::query_scalar(
            r#"SELECT "allowUnverifiedAdminPhoneNotifications"
               FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(GLOBAL_CONFIG_ID)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed)?
        .unwrap_or(false);

        // 4. All 10 personal notification method tables (never selecting UserWebhook.webhookUrl).
        let personal_methods = self
            .load_readiness_personal_methods(project_id, &user_ids)
            .await?;

        // 5-7 & 9. Custom channels, severities, rule coverage, and setup reminders.
        let ctx = self.load_readiness_context(project_id, &user_ids).await?;

        // 8. The methods a page may go to none of whose last pages arrived.
        let judged: Vec<(Uuid, &str)> = personal_methods
            .iter()
            .filter(|(_, _, channel, _, _, is_verified, is_added_by_admin, _)| {
                *is_verified
                    || (allow_unverified_admin_phone
                        && *is_added_by_admin
                        && matches!(channel.as_str(), "SMS" | "Call"))
            })
            .map(|(_, method_id, channel, ..)| (*method_id, channel.as_str()))
            .collect();
        let undelivered = self.read_undelivered(project_id, &judged).await?;

        Ok(assemble_readiness_facts(ReadinessAssemblyInput {
            project_id,
            user_rows,
            personal_methods,
            allow_unverified_admin_phone,
            undelivered,
            ctx,
            teams_by_user,
            invitations,
        }))
    }

    async fn load_readiness_personal_methods(
        &self,
        project_id: Uuid,
        user_ids: &[Uuid],
    ) -> Result<Vec<ReadinessMethodQueryRow>, DomainError> {
        sqlx::query_as(
            r#"SELECT m."userId", m."_id", 'Push'::text, 0, m."deviceName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserPush" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Email'::text, 1, m."email"::text,
                      m."isVerified", m."isAddedByAdmin", 'email'::text
               FROM "UserEmail" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Slack'::text, 2, m."slackUserName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserSlack" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Microsoft Teams'::text, 3, m."microsoftTeamsUserName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserMicrosoftTeams" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Mattermost'::text, 4, m."mattermostUserName"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserMattermost" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'SMS'::text, 6, m."phone"::text,
                      m."isVerified", m."isAddedByAdmin", 'phone'::text
               FROM "UserSMS" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Call'::text, 7, m."phone"::text,
                      m."isVerified", m."isAddedByAdmin", 'phone'::text
               FROM "UserCall" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'WhatsApp'::text, 8, m."phone"::text,
                      m."isVerified", m."isAddedByAdmin", 'phone'::text
               FROM "UserWhatsApp" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Telegram'::text, 9, m."telegramUserHandle"::text,
                      m."isVerified", false, 'handle'::text
               FROM "UserTelegram" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL

               UNION ALL

               SELECT m."userId", m."_id", 'Webhook'::text, 10, m."name"::text,
                      true, false, 'handle'::text
               FROM "UserWebhook" m
               WHERE m."projectId" = $1 AND m."userId" = ANY($2) AND m."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(user_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)
    }

    async fn load_readiness_context(
        &self,
        project_id: Uuid,
        user_ids: &[Uuid],
    ) -> Result<ReadinessContext, DomainError> {
        // 5. Enabled server-level custom notification channels: none while custom channels are
        // not active, as no page reaches one then (Node's `getChannelsThatAreOn`).
        let custom_channels: Vec<(Uuid, String, bool)> =
            if custom_channels_are_active(self.enterprise_features.as_ref()) {
                sqlx::query_as(
                    r#"SELECT "_id", "name", "pageEveryoneByDefault"
                       FROM "CustomNotificationChannel"
                       WHERE "isEnabled" = true AND "deletedAt" IS NULL
                       ORDER BY "name", "_id""#,
                )
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?
            } else {
                Vec::new()
            };

        // 6. Severities for the coverage grid.
        let incident_severities: Vec<(Uuid, String)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "name"
               FROM "IncidentSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
               ORDER BY {}"#,
                in_list_order("IncidentSeverity")
            )))
            .bind(project_id)
            .fetch_all(&self.pool)
            .await
            .map_err(failed)?;

        let alert_severities: Vec<(Uuid, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "name"
               FROM "AlertSeverity"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND NOT "isArchived"
               ORDER BY {}"#,
            in_list_order("AlertSeverity")
        )))
        .bind(project_id)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        // 7. User notification rules for coverage & custom channel association.
        let rule_types: Vec<&str> = LADDER_RULE_TYPES.iter().map(|(name, _)| *name).collect();
        let columns = RULE_METHOD_COLUMNS.map(|(column, _)| format!(r#""{column}""#));
        let rule_rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "userId", "ruleType", "incidentSeverityId", "alertSeverityId",
                      COALESCE("isOptOut", false) AS is_opt_out, {}
               FROM "UserNotificationRule"
               WHERE "projectId" = $1 AND "userId" = ANY($2)
                 AND "ruleType" = ANY($3) AND "deletedAt" IS NULL"#,
            columns.join(", ")
        )))
        .bind(project_id)
        .bind(user_ids)
        .bind(&rule_types)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;

        let mut coverage_index: HashMap<(Uuid, String, Option<Uuid>), RulesOfCell> = HashMap::new();
        let mut custom_channels_by_user: HashMap<Uuid, HashSet<Uuid>> = HashMap::new();
        for row in rule_rows {
            let user_id: Uuid = row.try_get("userId").map_err(failed)?;
            let rule_type: String = row.try_get("ruleType").map_err(failed)?;
            let is_incident = LADDER_RULE_TYPES
                .iter()
                .any(|(name, is_incident)| *is_incident && *name == rule_type);
            let severity: Option<Uuid> = row
                .try_get(if is_incident {
                    "incidentSeverityId"
                } else {
                    "alertSeverityId"
                })
                .map_err(failed)?;
            let is_opt_out: bool = row.try_get("is_opt_out").map_err(failed)?;
            let mut named = Vec::new();
            for (column, channel) in RULE_METHOD_COLUMNS {
                if let Some(id) = row.try_get::<Option<Uuid>, _>(column).map_err(failed)? {
                    if channel == "Custom Channel" {
                        custom_channels_by_user
                            .entry(user_id)
                            .or_default()
                            .insert(id);
                    }
                    named.push(RuleMethod {
                        channel,
                        method_id: id.to_string(),
                    });
                }
            }
            let rules = coverage_index
                .entry((user_id, rule_type, severity))
                .or_default();
            if is_opt_out {
                rules.is_opt_out = true;
            } else {
                rules.methods.get_or_insert_default().extend(named);
            }
        }

        // 9. Setup reminder timestamps: in-store map + EmailLog fallback.
        let email_reminders: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
            r#"SELECT "userId", MAX("createdAt")
               FROM "EmailLog"
               WHERE "projectId" = $1
                 AND "userId" = ANY($2)
                 AND "deletedAt" IS NULL
                 AND "status" = 'Success'
                 AND (
                     "subject" ILIKE 'Finish setting up your on-call notifications%'
                     OR "subject" ILIKE 'Finish your on-call notification setup%'
                     OR "subject" ILIKE 'Action needed: nothing can page you%'
                 )
               GROUP BY "userId""#,
        )
        .bind(project_id)
        .bind(user_ids)
        .fetch_all(&self.pool)
        .await
        .map_err(failed)?;
        let mut reminder_by_user: HashMap<Uuid, DateTime<Utc>> =
            email_reminders.into_iter().collect();
        {
            let guard = self.setup_reminders.read();
            for uid in user_ids {
                if let Some(&mem_ts) = guard.get(&(project_id, *uid)) {
                    reminder_by_user
                        .entry(*uid)
                        .and_modify(|existing| {
                            if mem_ts > *existing {
                                *existing = mem_ts;
                            }
                        })
                        .or_insert(mem_ts);
                }
            }
        }

        Ok(ReadinessContext {
            custom_channels,
            incident_severities,
            alert_severities,
            coverage_index,
            custom_channels_by_user,
            reminder_by_user,
        })
    }

    /// Which of `methods` - each with its channel - had none of their last pages arrive, for a
    /// reason that is their owner's, with the codes of it (`OnCallMethodDeliveries`).
    async fn read_undelivered(
        &self,
        project_id: Uuid,
        methods: &[(Uuid, &str)],
    ) -> Result<HashMap<Uuid, Vec<String>>, DomainError> {
        let mut undelivered = HashMap::new();
        for (channel, column) in JUDGED_CHANNELS {
            let ids: Vec<Uuid> = methods
                .iter()
                .filter(|(_, of)| *of == channel)
                .map(|(id, _)| *id)
                .collect();
            if ids.is_empty() {
                continue;
            }
            // An SMS Twilio refused at once has no report of its delivery: its log has the code.
            let sms_code = if channel == "SMS" {
                r#"(SELECT l."errorCode" FROM "SmsLog" l
                    WHERE l."userOnCallLogTimelineId" = sent."_id" AND l."deletedAt" IS NULL
                    ORDER BY l."createdAt" DESC LIMIT 1)"#
            } else {
                "NULL::text"
            };
            let rows: Vec<(Uuid, String, String, Option<String>)> =
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    r#"SELECT sent.method_id, sent."status", COALESCE(sent."statusMessage", ''),
                              {sms_code}
                       FROM (
                           SELECT t."_id", t."{column}" AS method_id, t."status",
                                  t."statusMessage",
                                  ROW_NUMBER() OVER (
                                      PARTITION BY t."{column}"
                                      ORDER BY t."createdAt" DESC, t."_id" DESC
                                  ) AS place
                           FROM "UserOnCallLogTimeline" t
                           WHERE t."projectId" = $1 AND t."{column}" = ANY($2)
                             AND t."deletedAt" IS NULL
                             AND t."createdAt" >= now() - interval '30 days'
                             AND t."status" IN ('Sent', 'Error', 'Not Answered', 'Acknowledged',
                                                'Passed On', 'Success')
                             -- One message told of all that were held.
                             AND NOT starts_with(COALESCE(t."statusMessage", ''), 'SMS held, ')
                       ) sent
                       WHERE sent.place <= $3
                       ORDER BY sent.method_id, sent.place"#
                )))
                .bind(project_id)
                .bind(&ids)
                .bind(i64::try_from(PAGES_JUDGED).unwrap_or(i64::MAX))
                .fetch_all(&self.pool)
                .await
                .map_err(failed)?;
            let mut pages: HashMap<Uuid, Vec<SentPage>> = HashMap::new();
            for (method_id, status, status_message, sms_code) in rows {
                pages.entry(method_id).or_default().push(SentPage {
                    status,
                    status_message,
                    sms_code,
                });
            }
            undelivered.extend(pages.into_iter().filter_map(|(method_id, pages)| {
                Some((method_id, refused_by_recipient(channel, &pages)?))
            }));
        }
        Ok(undelivered)
    }
}

struct ReadinessAssemblyInput {
    project_id: Uuid,
    user_rows: Vec<ReadinessUserRow>,
    personal_methods: Vec<ReadinessMethodQueryRow>,
    allow_unverified_admin_phone: bool,
    undelivered: HashMap<Uuid, Vec<String>>,
    ctx: ReadinessContext,
    teams_by_user: BTreeMap<Uuid, BTreeSet<String>>,
    invitations: HashMap<Uuid, Invitation>,
}

fn assemble_readiness_facts(mut input: ReadinessAssemblyInput) -> Vec<ReadinessFacts> {
    // 10. Group methods per user in display order.
    let mut methods_by_user: HashMap<Uuid, Vec<(i32, ReadinessMethodRecord)>> = HashMap::new();
    for (uid, mid, mtype, rank, raw_ident, is_verified, is_added_by_admin, mask_kind) in
        input.personal_methods
    {
        let kind = match mask_kind.as_str() {
            "email" => MaskedIdentifierKind::Email,
            "phone" => MaskedIdentifierKind::Phone,
            _ => MaskedIdentifierKind::Handle,
        };
        let is_usable_unverified = !is_verified
            && is_added_by_admin
            && input.allow_unverified_admin_phone
            && matches!(mtype.as_str(), "SMS" | "Call");
        methods_by_user.entry(uid).or_default().push((
            rank,
            ReadinessMethodRecord {
                method_id: mid.to_string(),
                method_type: mtype,
                masked_identifier: mask_identifier(raw_ident.as_deref(), kind),
                is_verified,
                is_added_by_admin,
                is_usable_unverified,
                is_undelivered: input.undelivered.contains_key(&mid),
            },
        ));
    }

    // Attach enabled custom notification channels.
    for (uid, _, _, _, _) in &input.user_rows {
        let user_custom = input.ctx.custom_channels_by_user.get(uid);
        for (cid, cname, pages_everyone) in &input.ctx.custom_channels {
            if *pages_everyone || user_custom.is_some_and(|set| set.contains(cid)) {
                methods_by_user.entry(*uid).or_default().push((
                    5,
                    ReadinessMethodRecord {
                        method_id: cid.to_string(),
                        method_type: "Custom Channel".to_string(),
                        // The admin's label for everyone, and no secret of theirs.
                        masked_identifier: cname.clone(),
                        is_verified: true,
                        is_added_by_admin: false,
                        is_usable_unverified: false,
                        is_undelivered: false,
                    },
                ));
            }
        }
    }

    // 11. What each person's readiness is worked out from.
    let project_id_str = input.project_id.to_string();
    let paging_everyone: HashSet<String> = input
        .ctx
        .custom_channels
        .iter()
        .filter(|(_, _, pages_everyone)| *pages_everyone)
        .map(|(id, ..)| id.to_string())
        .collect();
    let mut people = Vec::with_capacity(input.user_rows.len());
    for (uid, mut user_name, mut user_email, timezone, mut profile_pic_id) in input.user_rows {
        let mut user_methods = methods_by_user.remove(&uid).unwrap_or_default();
        user_methods.sort_by(|a, b| {
            a.0.cmp(&b.0)
                .then_with(|| a.1.method_id.cmp(&b.1.method_id))
        });
        let methods: Vec<ReadinessMethodRecord> =
            user_methods.into_iter().map(|(_, m)| m).collect();

        let mut coverage = Vec::new();
        let mut rule_methods = HashMap::new();
        for (rule_type, is_incident) in LADDER_RULE_TYPES {
            let severities = if is_incident {
                &input.ctx.incident_severities
            } else {
                &input.ctx.alert_severities
            };
            for (sev_id, sev_name) in severities {
                let rules = input
                    .ctx
                    .coverage_index
                    .remove(&(uid, rule_type.to_string(), Some(*sev_id)))
                    .unwrap_or_default();
                coverage.push(ReadinessCoverageCellRecord {
                    rule_type: rule_type.to_string(),
                    severity_id: Some(sev_id.to_string()),
                    severity_name: Some(sev_name.clone()),
                    has_rule: rules.methods.is_some(),
                    is_opt_out: rules.is_opt_out,
                });
                if let Some(methods) = rules.methods {
                    rule_methods.insert((rule_type.to_string(), sev_id.to_string()), methods);
                }
            }
        }

        let standing = if input.teams_by_user.contains_key(&uid) {
            Standing::Member
        } else if let Some(invitation) = input.invitations.remove(&uid) {
            // The project sees no more of somebody who has not joined than it invited.
            user_email = invitation.email.unwrap_or(user_email);
            user_name = invitation.name.unwrap_or_else(|| user_email.clone());
            profile_pic_id = None;
            Standing::Invited
        } else {
            Standing::NotAMember
        };
        let undelivered = methods
            .iter()
            .filter_map(|method| {
                let id = Uuid::parse_str(&method.method_id).ok()?;
                Some((
                    method.method_id.clone(),
                    input.undelivered.get(&id)?.clone(),
                ))
            })
            .collect();
        people.push(ReadinessFacts {
            profile: UserReadinessProfile {
                user_id: uid.to_string(),
                project_id: project_id_str.clone(),
                user_name,
                user_email,
                user_profile_picture_id: profile_pic_id.map(|id| id.to_string()),
                timezone,
                methods,
                coverage,
                team_ids: input
                    .teams_by_user
                    .remove(&uid)
                    .map(|teams| teams.into_iter().collect())
                    .unwrap_or_default(),
                last_setup_reminder_sent_at: input.ctx.reminder_by_user.get(&uid).copied(),
            },
            standing,
            undelivered,
            paging_everyone: paging_everyone.clone(),
            rule_methods,
        });
    }
    people
}
