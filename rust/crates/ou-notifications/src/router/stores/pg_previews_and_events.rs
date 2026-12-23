//! Postgres queries for status-page previews, Telegram verification claims, on-call keypad digits, and email delivery events.

use std::collections::HashSet;

use chrono::{DateTime, Utc};
use ou_db_pg::on_call_run_feed::OnCallRunFeedNews;
use ou_db_pg::{find_table, DbError, InteractionProps};
use serde_json::{json, Map, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::email_log::clip_text;
use crate::notification_records::{
    record_keypad_answer, KeypadAnswer, KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM,
};
use crate::sending_health::{
    record_server_sending_outcome, ServerSendingChannel, ServerSendingOutcome,
};
use crate::telegram_updates::{
    is_valid_verification_token_shape, is_verification_token_expired,
    mint_unusable_verification_value, TelegramVerificationOutcome,
};

use super::*;

impl PgNotificationDataStore {
    /// Checks whether `caller_props` may read `incident_id` inside `proj_uuid` through `PgService`,
    /// enforcing tenant isolation, label/owner permissions, block rows, and private-incident rules.
    async fn caller_may_read_incident(
        &self,
        proj_uuid: Uuid,
        inc_uuid: Uuid,
        caller_props: &InteractionProps,
    ) -> Result<bool, DbError> {
        let Some(table) = find_table("Incident") else {
            return Err(DbError::Database("Incident table missing".to_owned()));
        };
        let mut scoped_props = caller_props.clone();
        scoped_props.is_multi_tenant_request = false;
        scoped_props.tenant_id = Some(proj_uuid.to_string());

        let mut select = Map::new();
        select.insert("_id".to_owned(), Value::Bool(true));
        select.insert("projectId".to_owned(), Value::Bool(true));

        match self
            .service
            .find_one_by_id(table, inc_uuid, Some(&select), &scoped_props)
            .await
        {
            Ok(Some(row)) => Ok(pg_string_field(&row, "projectId")
                .is_some_and(|pid| pid.eq_ignore_ascii_case(&proj_uuid.to_string()))),
            Ok(None) | Err(DbError::NotAuthorized(_) | DbError::Forbidden(_)) => Ok(false),
            Err(err) => Err(err),
        }
    }

    /// Returns the subset of `candidate_ids` in `proj_uuid` that `caller_props` may read on
    /// `StatusPage` through `PgService` (enforcing tenant, label, owner, and block permissions).
    async fn readable_status_page_ids(
        &self,
        proj_uuid: Uuid,
        candidate_ids: &[Uuid],
        caller_props: &InteractionProps,
    ) -> Result<HashSet<Uuid>, DbError> {
        if candidate_ids.is_empty() {
            return Ok(HashSet::new());
        }
        let Some(table) = find_table("StatusPage") else {
            return Err(DbError::Database("StatusPage table missing".to_owned()));
        };
        let mut scoped_props = caller_props.clone();
        scoped_props.is_multi_tenant_request = false;
        scoped_props.tenant_id = Some(proj_uuid.to_string());

        let id_values: Vec<Value> = candidate_ids
            .iter()
            .map(|id| Value::String(id.to_string()))
            .collect();
        let mut query = Map::new();
        query.insert(
            "_id".to_owned(),
            json!({ "_type": "Includes", "value": id_values }),
        );
        query.insert("projectId".to_owned(), Value::String(proj_uuid.to_string()));

        let mut select = Map::new();
        select.insert("_id".to_owned(), Value::Bool(true));

        match self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                candidate_ids.len().min(u32::MAX as usize) as u32,
                &scoped_props,
                false,
            )
            .await
        {
            Ok(result) => Ok(result
                .rows
                .iter()
                .filter_map(|row| pg_string_field(row, "_id"))
                .filter_map(|raw| Uuid::try_parse(&raw).ok())
                .collect()),
            Err(DbError::NotAuthorized(_) | DbError::Forbidden(_)) => Ok(HashSet::new()),
            Err(err) => Err(err),
        }
    }

    /// Looks up the newest linked custom email template for `status_page_id` in `proj_uuid`
    /// matching `event_type` and `notificationMethod = 'Email'`.
    async fn find_custom_email_template(
        &self,
        proj_uuid: Uuid,
        status_page_id: Uuid,
        event_type: &str,
    ) -> Result<Option<(String, Option<String>, Option<String>)>, DbError> {
        let row = sqlx::query(
            r#"
            SELECT t."templateName", t."emailSubject", t."templateBody"
            FROM "StatusPageSubscriberNotificationTemplateStatusPage" l
            JOIN "StatusPageSubscriberNotificationTemplate" t
              ON t."_id" = l."statusPageSubscriberNotificationTemplateId"
            WHERE l."statusPageId" = $1
              AND l."projectId" = $2
              AND l."deletedAt" IS NULL
              AND t."projectId" = $2
              AND t."eventType" = $3
              AND t."notificationMethod" = 'Email'
              AND t."deletedAt" IS NULL
            ORDER BY t."createdAt" DESC
            LIMIT 1
            "#,
        )
        .bind(status_page_id)
        .bind(proj_uuid)
        .bind(event_type)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        Ok(row.map(|r| {
            (
                r.get::<Option<String>, _>("templateName")
                    .unwrap_or_default(),
                r.get::<Option<String>, _>("emailSubject"),
                r.get::<Option<String>, _>("templateBody"),
            )
        }))
    }

    pub(super) async fn find_preview_incident_impl(
        &self,
        project_id: &str,
        incident_id: &str,
        caller_props: &InteractionProps,
    ) -> Result<Option<PreviewIncidentRecord>, DbError> {
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(None);
        };
        let Ok(inc_uuid) = parse_uuid(incident_id) else {
            return Ok(None);
        };
        // Enforce caller read permissions (including label/owner scoping and private-incident
        // visibility) BEFORE reading any incident details, so unreadable incidents return None
        // (404) without leaking private-incident existence.
        if !self
            .caller_may_read_incident(proj_uuid, inc_uuid, caller_props)
            .await?
        {
            return Ok(None);
        }

        let row = sqlx::query(
            r#"
            SELECT i."_id", i."projectId", i."title", i."description",
                   i."isPrivate", i."isVisibleOnStatusPage", i."customFields",
                   sev."name" AS "sevName", sev."color" AS "sevColor",
                   st."name" AS "stateName", st."color" AS "stateColor"
            FROM "Incident" i
            LEFT JOIN "IncidentSeverity" sev
              ON sev."_id" = i."incidentSeverityId" AND sev."deletedAt" IS NULL
            LEFT JOIN "IncidentState" st
              ON st."_id" = i."currentIncidentStateId" AND st."deletedAt" IS NULL
            WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL
            "#,
        )
        .bind(inc_uuid)
        .bind(proj_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let Some(r) = row else {
            return Ok(None);
        };

        // Read incident's monitors, explicit status pages, and labels from join tables.
        let monitor_rows = sqlx::query(
            r#"
            SELECT "monitorId"
            FROM "IncidentMonitor"
            WHERE "incidentId" = $1
            "#,
        )
        .bind(inc_uuid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let monitor_ids = monitor_rows
            .into_iter()
            .filter_map(|m| {
                m.try_get::<Uuid, _>("monitorId")
                    .ok()
                    .map(|u| u.to_string())
            })
            .collect();

        let status_page_rows = sqlx::query(
            r#"
            SELECT "statusPageId"
            FROM "IncidentStatusPage"
            WHERE "incidentId" = $1
            "#,
        )
        .bind(inc_uuid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();
        let status_page_ids = status_page_rows
            .into_iter()
            .filter_map(|sp| {
                sp.try_get::<Uuid, _>("statusPageId")
                    .ok()
                    .map(|u| u.to_string())
            })
            .collect();

        let label_names: Vec<String> = sqlx::query_scalar(
            r#"
            SELECT l."name"
            FROM "IncidentLabel" il
            JOIN "Label" l ON l."_id" = il."labelId"
            WHERE il."incidentId" = $1
              AND l."projectId" = $2
              AND l."deletedAt" IS NULL
            ORDER BY l."name" ASC
            "#,
        )
        .bind(inc_uuid)
        .bind(proj_uuid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        Ok(Some(PreviewIncidentRecord {
            id: r.get::<Uuid, _>("_id").to_string(),
            project_id: r.get::<Uuid, _>("projectId").to_string(),
            title: r.get::<Option<String>, _>("title").unwrap_or_default(),
            description: r
                .get::<Option<String>, _>("description")
                .unwrap_or_default(),
            is_private: r.get::<Option<bool>, _>("isPrivate").unwrap_or(false),
            is_visible_on_status_page: r
                .get::<Option<bool>, _>("isVisibleOnStatusPage")
                .unwrap_or(true),
            monitor_ids,
            status_page_ids,
            severity_name: r.try_get::<Option<String>, _>("sevName").ok().flatten(),
            severity_color: r.try_get::<Option<String>, _>("sevColor").ok().flatten(),
            state_name: r.try_get::<Option<String>, _>("stateName").ok().flatten(),
            state_color: r.try_get::<Option<String>, _>("stateColor").ok().flatten(),
            label_names,
            custom_fields: r.try_get::<Option<Value>, _>("customFields").ok().flatten(),
        }))
    }

    pub(super) async fn load_preview_draft_metadata_impl(
        &self,
        project_id: &str,
        severity_id: Option<&str>,
        label_ids: &[String],
    ) -> Result<PreviewDraftMetadata, DbError> {
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(PreviewDraftMetadata::default());
        };

        let (severity_name, severity_color) =
            if let Some(sev_uuid) = severity_id.and_then(|raw| parse_uuid(raw).ok()) {
                let row = sqlx::query(
                    r#"
                SELECT "name", "color"
                FROM "IncidentSeverity"
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                LIMIT 1
                "#,
                )
                .bind(sev_uuid)
                .bind(proj_uuid)
                .fetch_optional(&self.pool)
                .await
                .map_err(|e| DbError::Database(e.to_string()))?;
                match row {
                    Some(r) => (
                        r.try_get::<Option<String>, _>("name").ok().flatten(),
                        r.try_get::<Option<String>, _>("color").ok().flatten(),
                    ),
                    None => (None, None),
                }
            } else {
                (None, None)
            };

        let label_uuids: Vec<Uuid> = label_ids
            .iter()
            .filter_map(|id| parse_uuid(id).ok())
            .collect();
        let label_names: Vec<String> = if label_uuids.is_empty() {
            Vec::new()
        } else {
            sqlx::query_scalar(
                r#"
                SELECT "name"
                FROM "Label"
                WHERE "_id" = ANY($1) AND "projectId" = $2 AND "deletedAt" IS NULL
                ORDER BY "name" ASC
                "#,
            )
            .bind(&label_uuids)
            .bind(proj_uuid)
            .fetch_all(&self.pool)
            .await
            .unwrap_or_default()
        };

        let cf_rows = sqlx::query(
            r#"
            SELECT "name", "variableKey", "customFieldType",
                   COALESCE("includeInSubscriberNotifications", FALSE) AS "includeInSub"
            FROM "IncidentCustomField"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
            ORDER BY "sortOrder" ASC NULLS LAST, "createdAt" ASC, "_id" ASC
            "#,
        )
        .bind(proj_uuid)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_default();

        let custom_field_defs = cf_rows
            .into_iter()
            .filter_map(|r| {
                let name = r.try_get::<String, _>("name").ok()?;
                let variable_key = r
                    .try_get::<Option<String>, _>("variableKey")
                    .ok()
                    .flatten()
                    .map(|k| k.trim().to_owned())
                    .filter(|k| !k.is_empty());
                let field_type = r
                    .try_get::<Option<String>, _>("customFieldType")
                    .ok()
                    .flatten();
                let include_in_subscriber_notifications =
                    r.try_get::<bool, _>("includeInSub").unwrap_or(false);
                Some(PreviewCustomFieldDef {
                    name,
                    variable_key,
                    field_type,
                    include_in_subscriber_notifications,
                })
            })
            .collect();

        Ok(PreviewDraftMetadata {
            severity_name,
            severity_color,
            label_names,
            custom_field_defs,
        })
    }

    pub(super) async fn list_preview_status_pages_impl(
        &self,
        project_id: &str,
        monitor_ids: &[String],
        status_page_ids: &[String],
        event_type: &str,
        caller_props: &InteractionProps,
    ) -> Result<PreviewStatusPagesResult, DbError> {
        let Ok(proj_uuid) = parse_uuid(project_id) else {
            return Ok(PreviewStatusPagesResult::default());
        };

        let mut candidate_page_ids: HashSet<Uuid> = HashSet::new();
        for sp_id in status_page_ids {
            if let Ok(u) = parse_uuid(sp_id) {
                candidate_page_ids.insert(u);
            }
        }

        let mon_uuids: Vec<Uuid> = monitor_ids
            .iter()
            .filter_map(|m| parse_uuid(m).ok())
            .collect();
        if !mon_uuids.is_empty() {
            let res_rows = sqlx::query(
                r#"
                SELECT DISTINCT "statusPageId"
                FROM "StatusPageResource"
                WHERE "projectId" = $1
                  AND "monitorId" = ANY($2)
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(proj_uuid)
            .bind(&mon_uuids)
            .fetch_all(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
            for row in res_rows {
                if let Some(sp_id) = row.get::<Option<Uuid>, _>("statusPageId") {
                    candidate_page_ids.insert(sp_id);
                }
            }
        }

        if candidate_page_ids.is_empty() {
            return Ok(PreviewStatusPagesResult::default());
        }

        let sp_uuids: Vec<Uuid> = candidate_page_ids.into_iter().collect();
        let page_rows = sqlx::query(
            r#"
            SELECT "_id", "name", "pageTitle",
                   COALESCE("isPublicStatusPage", TRUE) AS "isPublicStatusPage",
                   "defaultLanguage",
                   "sendSubscriberNotifications", "showIncidentsOnStatusPage",
                   "smtpConfigId", "logoFileId",
                   COALESCE("enableCustomSubscriberEmailNotificationFooterText", FALSE) AS "customFooterOn",
                   "subscriberEmailNotificationFooterText"
            FROM "StatusPage"
            WHERE "projectId" = $1
              AND "_id" = ANY($2)
              AND "deletedAt" IS NULL
            ORDER BY "name" ASC
            "#,
        )
        .bind(proj_uuid)
        .bind(&sp_uuids)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let existing_ids: Vec<Uuid> = page_rows.iter().map(|r| r.get::<Uuid, _>("_id")).collect();
        let readable_ids = self
            .readable_status_page_ids(proj_uuid, &existing_ids, caller_props)
            .await?;

        let mut readable_pages = Vec::with_capacity(readable_ids.len());
        let mut hidden_notifying_page_count = 0u64;
        let mut any_page_shows_incidents = false;

        for row in page_rows {
            let sp_id: Uuid = row.get("_id");
            let send_subscriber_notifications = row
                .get::<Option<bool>, _>("sendSubscriberNotifications")
                .unwrap_or(true);
            let show_incidents_on_status_page = row
                .get::<Option<bool>, _>("showIncidentsOnStatusPage")
                .unwrap_or(true);
            any_page_shows_incidents |= show_incidents_on_status_page;

            if !readable_ids.contains(&sp_id) {
                if show_incidents_on_status_page && send_subscriber_notifications {
                    hidden_notifying_page_count += 1;
                }
                continue;
            }

            let counts = sqlx::query(
                r#"
                SELECT
                    COUNT(*) FILTER (WHERE "subscriberEmail" IS NOT NULL AND "subscriberEmail" <> '') AS email_count,
                    COUNT(*) FILTER (WHERE "subscriberPhone" IS NOT NULL AND "subscriberPhone" <> '') AS sms_count,
                    COUNT(*) FILTER (WHERE "subscriberWebhook" IS NOT NULL AND "subscriberWebhook" <> '') AS webhook_count,
                    COUNT(*) FILTER (WHERE "slackIncomingWebhookUrl" IS NOT NULL AND "slackIncomingWebhookUrl" <> '') AS slack_count,
                    COUNT(*) FILTER (WHERE "microsoftTeamsIncomingWebhookUrl" IS NOT NULL AND "microsoftTeamsIncomingWebhookUrl" <> '') AS teams_count
                FROM "StatusPageSubscriber"
                WHERE "statusPageId" = $1
                  AND "projectId" = $2
                  AND "deletedAt" IS NULL
                  AND COALESCE("isUnsubscribed", FALSE) = FALSE
                  AND COALESCE("isSubscriptionConfirmed", TRUE) = TRUE
                "#,
            )
            .bind(sp_id)
            .bind(proj_uuid)
            .fetch_one(&self.pool)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;

            let custom_domain: Option<String> = sqlx::query_scalar(
                r#"
                SELECT "fullDomain"
                FROM "StatusPageDomain"
                WHERE "statusPageId" = $1 AND "deletedAt" IS NULL
                  AND (COALESCE("isSslProvisioned", FALSE) = TRUE
                       OR COALESCE("isCustomCertificate", FALSE) = TRUE
                       OR COALESCE("isCnameVerified", FALSE) = TRUE)
                ORDER BY (COALESCE("isSslProvisioned", FALSE) OR COALESCE("isCustomCertificate", FALSE)) DESC,
                         "createdAt" ASC
                LIMIT 1
                "#,
            )
            .bind(sp_id)
            .fetch_optional(&self.pool)
            .await
            .ok()
            .flatten()
            .map(|d: String| d.trim().trim_end_matches('/').to_owned())
            .filter(|d| !d.is_empty());

            let affected_resources: Vec<String> = if mon_uuids.is_empty() {
                Vec::new()
            } else {
                sqlx::query_scalar(
                    r#"
                    SELECT COALESCE(NULLIF(TRIM("displayName"), ''), 'Resource')
                    FROM "StatusPageResource"
                    WHERE "statusPageId" = $1
                      AND "projectId" = $2
                      AND "monitorId" = ANY($3)
                      AND "deletedAt" IS NULL
                    ORDER BY "order" ASC NULLS LAST, "createdAt" ASC, "_id" ASC
                    "#,
                )
                .bind(sp_id)
                .bind(proj_uuid)
                .bind(&mon_uuids)
                .fetch_all(&self.pool)
                .await
                .unwrap_or_default()
            };

            let custom_template = self
                .find_custom_email_template(proj_uuid, sp_id, event_type)
                .await?;
            let (custom_template_name, custom_template_subject, custom_template_body) =
                match custom_template {
                    Some((name, subject, body)) => {
                        let name = (!name.trim().is_empty()).then_some(name);
                        (name, subject, body)
                    }
                    None => (None, None, None),
                };

            let custom_footer_on = row.try_get::<bool, _>("customFooterOn").unwrap_or(false);
            let raw_footer = row
                .try_get::<Option<String>, _>("subscriberEmailNotificationFooterText")
                .ok()
                .flatten()
                .filter(|s| !s.trim().is_empty());
            let footer_text = if custom_footer_on {
                raw_footer
            } else {
                // Keep custom footer text if explicitly saved without toggle on legacy rows,
                // or None so the default template uses its standard footer.
                raw_footer
            };

            readable_pages.push(PreviewStatusPageRecord {
                status_page_id: sp_id.to_string(),
                name: row.get::<Option<String>, _>("name").unwrap_or_default(),
                page_title: row
                    .try_get::<Option<String>, _>("pageTitle")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
                is_public_status_page: row.try_get::<bool, _>("isPublicStatusPage").unwrap_or(true),
                default_language: row
                    .try_get::<Option<String>, _>("defaultLanguage")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty()),
                custom_domain,
                affected_resources,
                send_subscriber_notifications,
                show_incidents_on_status_page,
                smtp_config_id: row
                    .get::<Option<Uuid>, _>("smtpConfigId")
                    .map(|u| u.to_string()),
                logo_file_id: row
                    .get::<Option<Uuid>, _>("logoFileId")
                    .map(|u| u.to_string()),
                footer_text,
                email_subscribers: counts.get::<i64, _>("email_count").max(0) as u64,
                sms_subscribers: counts.get::<i64, _>("sms_count").max(0) as u64,
                webhook_subscribers: counts.get::<i64, _>("webhook_count").max(0) as u64,
                slack_subscribers: counts.get::<i64, _>("slack_count").max(0) as u64,
                microsoft_teams_subscribers: counts.get::<i64, _>("teams_count").max(0) as u64,
                custom_template_name,
                custom_template_subject,
                custom_template_body,
            });
        }

        Ok(PreviewStatusPagesResult {
            readable_pages,
            hidden_notifying_page_count,
            any_page_shows_incidents,
        })
    }

    pub(super) async fn claim_telegram_verification_code_impl(
        &self,
        code: &str,
        chat_id: &str,
        code_expiry_minutes: i64,
    ) -> Result<TelegramVerificationOutcome, DbError> {
        if !is_valid_verification_token_shape(code) {
            return Ok(TelegramVerificationOutcome::Invalid);
        }
        if is_verification_token_expired(code, Utc::now(), code_expiry_minutes) {
            return Ok(TelegramVerificationOutcome::Expired);
        }
        let db = |e: sqlx::Error| DbError::Database(e.to_string());
        let pending = sqlx::query(
            r#"SELECT "_id", "projectId", "userId" FROM "UserTelegram"
               WHERE "verificationCode" = $1 AND "isVerified" = FALSE AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(code)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let Some(row) = pending else {
            return Ok(TelegramVerificationOutcome::Invalid);
        };
        let id: Uuid = row.get("_id");
        let (Some(project_id), Some(user_id)): (Option<Uuid>, Option<Uuid>) =
            (row.get("projectId"), row.get("userId"))
        else {
            return Ok(TelegramVerificationOutcome::Invalid);
        };
        if !self
            .has_active_project_membership(&project_id.to_string(), &user_id.to_string())
            .await?
        {
            return Ok(TelegramVerificationOutcome::Invalid);
        }
        // Compare-and-set: of two chats that send one leaked link at once, only the
        // statement that still finds the code, unverified, binds the row - and burns the
        // code in the same statement, so it can never be used again.
        let updated = sqlx::query(
            r#"UPDATE "UserTelegram"
               SET "isVerified" = TRUE, "telegramChatId" = $2, "verificationCode" = $3,
                   "updatedAt" = NOW(), "version" = "version" + 1
               WHERE "_id" = $1
                 AND "isVerified" = FALSE
                 AND "verificationCode" = $4
                 AND EXISTS (
                   SELECT 1 FROM "TeamMember"
                   WHERE "projectId" = $5 AND "userId" = $6
                     AND "hasAcceptedInvitation" = TRUE AND "deletedAt" IS NULL
                   FOR KEY SHARE
                 )"#,
        )
        .bind(id)
        .bind(chat_id)
        .bind(mint_unusable_verification_value())
        .bind(code)
        .bind(project_id)
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        if updated.rows_affected() != 1 {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
        let claimed = sqlx::query(
            r#"SELECT "isVerified", "telegramChatId" FROM "UserTelegram"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        let is_bound = claimed.is_some_and(|row| {
            row.get::<Option<bool>, _>("isVerified") == Some(true)
                && row.get::<Option<String>, _>("telegramChatId").as_deref() == Some(chat_id)
        });
        if !is_bound {
            return Ok(TelegramVerificationOutcome::AlreadyClaimed);
        }
        Ok(TelegramVerificationOutcome::Verified(ClaimedTelegramRow {
            id: id.to_string(),
            project_id: project_id.to_string(),
            user_id: user_id.to_string(),
        }))
    }

    pub(super) async fn apply_on_call_keypad_digit_impl(
        &self,
        timeline_id: &str,
        digit: &str,
    ) -> Result<bool, DbError> {
        let Ok(uuid) = parse_uuid(timeline_id) else {
            return Ok(false);
        };
        let row = sqlx::query(
            r#"
            SELECT "userNotificationLogId", "onCallDutyPolicyExecutionLogId", "status"
            FROM "UserOnCallLogTimeline"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;
        let Some(row) = row else {
            return Ok(false);
        };
        let user_log_id: Option<Uuid> = row.get("userNotificationLogId");
        let exec_log_id: Option<Uuid> = row.get("onCallDutyPolicyExecutionLogId");
        let trimmed = digit.trim();
        // The server's incidents domain answers it as a key pressed on Twilio's call: the
        // notification, then the run and the record, credited to the person.
        if let Some(answers) = self.keypad_answers.get() {
            return match trimmed {
                "1" => {
                    answers
                        .acknowledge(
                            uuid,
                            &KEYPAD_ACKNOWLEDGEMENT_MOVES_ON_FROM,
                            "Acknowledged via phone keypad.",
                        )
                        .await
                }
                "2" | "3" => answers.pass_on(uuid).await,
                _ => Ok(false),
            };
        }
        if trimmed == "1" {
            // Written through the records' service, so the run's chat message and the step's
            // channel list are drawn again, as for a key pressed on Twilio's call.
            let acknowledged = KeypadAnswer::Acknowledged { at: Utc::now() };
            if !record_keypad_answer(
                &self.service,
                uuid,
                acknowledged,
                "Acknowledged via phone keypad.",
            )
            .await?
            {
                return Ok(false);
            }
            if let Some(uid) = user_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "UserOnCallLog"
                    SET "status" = 'Completed',
                        "statusMessage" = 'Acknowledged via phone keypad.',
                        "updatedAt" = NOW()
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    "#,
                )
                .bind(uid)
                .execute(&self.pool)
                .await;
            }
            if let Some(eid) = exec_log_id {
                let ended = sqlx::query(
                    r#"
                    UPDATE "OnCallDutyPolicyExecutionLog"
                    SET "status" = 'Execution Completed',
                        "acknowledgedAt" = COALESCE("acknowledgedAt", NOW()),
                        "statusMessage" = 'Acknowledged via phone keypad.',
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND COALESCE("status", '') NOT IN (
                        'Execution Completed',
                        'Execution Completed - No One Notified'
                      )
                    "#,
                )
                .bind(eid)
                .execute(&self.pool)
                .await;
                if matches!(ended, Ok(res) if res.rows_affected() > 0) {
                    self.run_feed
                        .tell_run(eid, OnCallRunFeedNews::StatusWritten)
                        .await;
                }
            }
            return Ok(true);
        }
        if trimmed == "2" || trimmed == "3" {
            let msg = "User passed the page on via phone keypad.";
            if !record_keypad_answer(&self.service, uuid, KeypadAnswer::PassedOn, msg).await? {
                return Ok(false);
            }
            if let Some(uid) = user_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "UserOnCallLog"
                    SET "status" = 'Passed On',
                        "statusMessage" = $2,
                        "updatedAt" = NOW()
                    WHERE "_id" = $1 AND "deletedAt" IS NULL
                    "#,
                )
                .bind(uid)
                .bind(msg)
                .execute(&self.pool)
                .await;
            }
            if let Some(eid) = exec_log_id {
                let _ = sqlx::query(
                    r#"
                    UPDATE "OnCallDutyPolicyExecutionLog"
                    SET "status" = 'Executing',
                        "statusMessage" = $2,
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND COALESCE("status", '') NOT IN (
                        'Execution Completed',
                        'Execution Completed - No One Notified'
                      )
                    "#,
                )
                .bind(eid)
                .bind(msg)
                .execute(&self.pool)
                .await;
            }
            return Ok(true);
        }
        Ok(false)
    }

    pub(super) async fn record_email_delivery_event_impl(
        &self,
        provider: &str,
        kind: EmailDeliveryEventKind,
        message_ids: &[String],
        recipient: Option<&str>,
        detail: Option<&str>,
        code: Option<&str>,
    ) -> Result<u64, DbError> {
        let mut normalized_ids: Vec<String> = Vec::new();
        for raw in message_ids {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            normalized_ids.push(trimmed.to_owned());
            let bare = trimmed.trim_start_matches('<').trim_end_matches('>');
            if !bare.is_empty() && bare != trimmed {
                normalized_ids.push(bare.to_owned());
            }
            if let Some((prefix, _)) = bare.split_once('.') {
                if !prefix.is_empty() && !normalized_ids.iter().any(|x| x == prefix) {
                    normalized_ids.push(prefix.to_owned());
                }
            }
        }
        if normalized_ids.is_empty() {
            return Ok(0);
        }
        let target_status = match kind {
            EmailDeliveryEventKind::Delivered => "Delivered",
            EmailDeliveryEventKind::Bounced => "Bounced",
            EmailDeliveryEventKind::Spam => "Marked as Spam",
        };
        let allowed_prev: &[&str] = match kind {
            EmailDeliveryEventKind::Delivered => &["Success"],
            EmailDeliveryEventKind::Bounced | EmailDeliveryEventKind::Spam => {
                &["Success", "Delivered"]
            }
        };
        let status_msg = match (detail, code) {
            (Some(d), Some(c)) if !d.is_empty() && !c.is_empty() => {
                format!("{provider}: {d} ({c})")
            }
            (Some(d), _) if !d.is_empty() => format!("{provider}: {d}"),
            (_, Some(c)) if !c.is_empty() => format!("{provider}: {target_status} ({c})"),
            _ => format!("{provider}: {target_status}"),
        };
        let clipped_msg = clip_text(&status_msg, 500);
        let recip = recipient.map(str::trim).filter(|s| !s.is_empty());

        let updated_rows = sqlx::query(
            r#"
            UPDATE "EmailLog"
            SET "status" = $2,
                "statusMessage" = $3,
                "updatedAt" = NOW()
            WHERE "deletedAt" IS NULL
              AND "providerMessageId" = ANY($1)
              AND ($4::text IS NULL OR LOWER("toEmail") = LOWER($4))
              AND COALESCE("status", '') = ANY($5)
            RETURNING "_id", "userOnCallLogTimelineId", "projectSmtpConfigId", "projectId",
                      "createdAt"
            "#,
        )
        .bind(&normalized_ids)
        .bind(target_status)
        .bind(&clipped_msg)
        .bind(recip)
        .bind(allowed_prev)
        .fetch_all(&self.pool)
        .await
        .map_err(|e| DbError::Database(e.to_string()))?;

        let count = updated_rows.len() as u64;
        for row in &updated_rows {
            // How the mail service said it ended, for OneUptime Health > Delivery: counted as an
            // email of the server's own settings, as only theirs keep the mail service's id,
            // once, by the event that moved its log (`EmailEventRecorder.count`).
            let project_id = row
                .get::<Option<Uuid>, _>("projectId")
                .map(|id| id.to_string());
            crate::delivery_reports::count_email_event(
                kind == EmailDeliveryEventKind::Delivered,
                kind == EmailDeliveryEventKind::Spam,
                crate::delivery_reports::ReportedMessage {
                    provider: crate::delivery_reports::email_event_provider(provider),
                    config: ou_delivery_ledger::DeliveryConfig::Server,
                    is_on_call_page: row
                        .get::<Option<Uuid>, _>("userOnCallLogTimelineId")
                        .is_some(),
                    project_id: project_id.as_deref(),
                    written_at: row
                        .try_get::<Option<DateTime<Utc>>, _>("createdAt")
                        .ok()
                        .flatten(),
                },
                crate::delivery_reports::bounce_reason(code, detail),
            );
            if kind == EmailDeliveryEventKind::Bounced {
                if let Some(tid) = row.get::<Option<Uuid>, _>("userOnCallLogTimelineId") {
                    let _ = self
                        .record_on_call_timeline_provider_report(
                            &tid.to_string(),
                            "Error",
                            &page_bounce_line(detail, code),
                        )
                        .await;
                }
            }
            let is_server_email = row.get::<Option<Uuid>, _>("projectSmtpConfigId").is_none();
            if is_server_email {
                let outcome = match kind {
                    EmailDeliveryEventKind::Delivered => {
                        ServerSendingOutcome::success(ServerSendingChannel::Email)
                    }
                    EmailDeliveryEventKind::Bounced | EmailDeliveryEventKind::Spam => {
                        ServerSendingOutcome::recipient_refusal(
                            ServerSendingChannel::Email,
                            recip.unwrap_or(""),
                            &clipped_msg,
                            code.map(str::to_owned),
                        )
                    }
                };
                let _ = record_server_sending_outcome(&self.pool, &outcome).await;
            }
        }
        Ok(count)
    }
}
