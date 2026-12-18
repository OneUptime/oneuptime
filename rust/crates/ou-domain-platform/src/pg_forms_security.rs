//! PostgreSQL persistence for Form Follow-Ups, Security Cases, Security Playbook Runs,
//! and Security Blocklist Feeds.

use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::state::{
    ActiveFormPrivateUserSession, BlocklistFeedEntry, FormFollowUpDetail, FormFollowUpRecord,
    FormFollowerRecord, FormSecuritySettings, PlaybookRunStatus, PlaybookStepResult,
    PlaybookStepTarget, SecurityBlocklistFeedRecord, SecurityCaseRecord, SecurityPlaybookRunRecord,
    StoreResult,
};
use chrono::{DateTime, Utc};
use ou_db_pg::Slug;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::postgres::PgRow;
use sqlx::{Postgres, Row, Transaction};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

fn slug_of(name: &str, fallback: &str) -> String {
    Slug::get_slug(
        if name.trim().is_empty() {
            fallback
        } else {
            name
        },
        Some(100),
    )
}

fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

// ============================================================================
// Form Follow-Ups
// ============================================================================

pub(crate) fn canonical_follow_up_type(raw: &str) -> String {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    match lower.as_str() {
        "incident" => "Incident".to_string(),
        "scheduled-maintenance"
        | "scheduled_maintenance"
        | "scheduledmaintenance"
        | "scheduled maintenance" => "ScheduledMaintenance".to_string(),
        "alert" => "Alert".to_string(),
        _ => trimmed.to_string(),
    }
}

pub(crate) fn follow_up_target_table_and_column(
    canonical_type: &str,
) -> Option<(&'static str, &'static str)> {
    match canonical_type {
        "Incident" => Some(("Incident", "incidentId")),
        "ScheduledMaintenance" => Some(("ScheduledMaintenance", "scheduledMaintenanceId")),
        "Alert" => Some(("Alert", "alertId")),
        _ => None,
    }
}

impl PgPlatformStore {
    pub(crate) async fn pg_get_follow_up(
        &self,
        record_type: &str,
        record_id: &str,
    ) -> StoreResult<Option<FormFollowUpRecord>> {
        let Some(rec_uuid) = id_of(record_id) else {
            return Ok(None);
        };
        let canonical = canonical_follow_up_type(record_type);
        let row = match follow_up_target_table_and_column(&canonical) {
            Some((_, fk_col)) => {
                let sql = format!(
                    r#"SELECT "_id", "projectId", "formId", "submitterEmail", "answers",
                              "targetType", "incidentId", "scheduledMaintenanceId", "alertId"
                       FROM "FormSubmission"
                       WHERE "deletedAt" IS NULL
                         AND (
                             "{fk_col}" = $1
                             OR ("_id" = $1 AND lower(COALESCE("targetType", '')) = lower($2))
                         )
                       ORDER BY "createdAt" DESC, "_id" DESC
                       LIMIT 1"#
                );
                sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(rec_uuid)
                    .bind(&canonical)
                    .fetch_optional(self.pool())
                    .await
                    .map_err(failed)?
            }
            None => sqlx::query(
                r#"SELECT "_id", "projectId", "formId", "submitterEmail", "answers",
                          "targetType", "incidentId", "scheduledMaintenanceId", "alertId"
                   FROM "FormSubmission"
                   WHERE "deletedAt" IS NULL
                     AND "_id" = $1
                     AND lower(COALESCE("targetType", '')) = lower($2)
                   ORDER BY "createdAt" DESC, "_id" DESC
                   LIMIT 1"#,
            )
            .bind(rec_uuid)
            .bind(&canonical)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?,
        };

        let Some(row) = row else {
            return Ok(None);
        };

        let submission_id: Uuid = row.try_get("_id").map_err(failed)?;
        let stored_type = row
            .try_get::<Option<String>, _>("targetType")
            .map_err(failed)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| canonical.clone());
        let target_uuid = match canonical_follow_up_type(&stored_type).as_str() {
            "Incident" => row
                .try_get::<Option<Uuid>, _>("incidentId")
                .map_err(failed)?,
            "ScheduledMaintenance" => row
                .try_get::<Option<Uuid>, _>("scheduledMaintenanceId")
                .map_err(failed)?,
            "Alert" => row.try_get::<Option<Uuid>, _>("alertId").map_err(failed)?,
            _ => None,
        };
        let resolved_record_id = target_uuid.unwrap_or(submission_id).to_string();

        let follower_rows = sqlx::query(
            r#"SELECT "_id", "email", "deletedAt"
               FROM "FormSubmissionFollower"
               WHERE "formSubmissionId" = $1
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(submission_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut followers = BTreeMap::new();
        let mut stopped_emails = HashSet::new();
        for frow in &follower_rows {
            let fid = id_text(frow, "_id").map_err(failed)?;
            let email: String = frow.try_get("email").map_err(failed)?;
            let deleted_at: Option<DateTime<Utc>> = frow.try_get("deletedAt").map_err(failed)?;
            if deleted_at.is_some() {
                stopped_emails.insert(email);
            } else {
                followers.insert(fid, email);
            }
        }

        let msg_rows = sqlx::query(
            r#"SELECT "_id", "author", "createdByUserId", "authorName", "authorEmail",
                      "message", "files", "createdAt"
               FROM "FormSubmissionMessage"
               WHERE "formSubmissionId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(submission_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut replies = Vec::with_capacity(msg_rows.len());
        for mrow in &msg_rows {
            let mid = id_text(mrow, "_id").map_err(failed)?;
            let author: String = mrow.try_get("author").map_err(failed)?;
            let staff_user_id: Option<Uuid> = mrow.try_get("createdByUserId").map_err(failed)?;
            let author_name: Option<String> = mrow.try_get("authorName").map_err(failed)?;
            let author_email: Option<String> = mrow.try_get("authorEmail").map_err(failed)?;
            let message: Option<String> = mrow.try_get("message").map_err(failed)?;
            let files: Option<Value> = mrow.try_get("files").map_err(failed)?;
            let created_at: DateTime<Utc> = mrow.try_get("createdAt").map_err(failed)?;

            let mut obj = Map::new();
            obj.insert("id".to_string(), Value::String(mid));
            obj.insert("author".to_string(), Value::String(author));
            obj.insert(
                "staffUserId".to_string(),
                staff_user_id
                    .map(|u| Value::String(u.to_string()))
                    .unwrap_or(Value::Null),
            );
            if let Some(name) = author_name {
                obj.insert("authorName".to_string(), Value::String(name));
            }
            if let Some(email) = author_email {
                obj.insert("authorEmail".to_string(), Value::String(email));
            }
            obj.insert(
                "message".to_string(),
                Value::String(message.unwrap_or_default()),
            );
            if let Some(files) = files {
                obj.insert("files".to_string(), files);
            }
            obj.insert(
                "createdAt".to_string(),
                Value::String(created_at.to_rfc3339()),
            );
            replies.push(Value::Object(obj));
        }

        Ok(Some(FormFollowUpRecord {
            record_id: resolved_record_id,
            record_type: stored_type,
            form_id: id_text(&row, "formId").map_err(failed)?,
            project_id: id_text(&row, "projectId").map_err(failed)?,
            submitter_email: row
                .try_get::<Option<String>, _>("submitterEmail")
                .map_err(failed)?
                .unwrap_or_default(),
            answers: row
                .try_get::<Option<Value>, _>("answers")
                .map_err(failed)?
                .unwrap_or_else(|| json!({})),
            replies,
            followers,
            stopped_emails,
        }))
    }

    pub(crate) async fn pg_upsert_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
        let (Some(rec_uuid), Some(form_uuid), Some(project_uuid)) = (
            id_of(&record.record_id),
            id_of(&record.form_id),
            id_of(&record.project_id),
        ) else {
            return Err(failed(sqlx::Error::Protocol(
                "A form follow-up's IDs must be UUIDs.".to_string(),
            )));
        };
        let canonical = canonical_follow_up_type(&record.record_type);
        let mut tx = self.pool().begin().await.map_err(failed)?;

        // Check FK target existence before binding incidentId / scheduledMaintenanceId / alertId.
        let mut incident_id: Option<Uuid> = None;
        let mut scheduled_maintenance_id: Option<Uuid> = None;
        let mut alert_id: Option<Uuid> = None;
        let mut target_exists = false;

        if let Some((table, fk_col)) = follow_up_target_table_and_column(&canonical) {
            let exists_sql = format!(
                r#"SELECT EXISTS(SELECT 1 FROM "{table}" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#
            );
            target_exists = sqlx::query_scalar::<_, bool>(sqlx::AssertSqlSafe(exists_sql.as_str()))
                .bind(rec_uuid)
                .fetch_one(&mut *tx)
                .await
                .map_err(failed)?;
            if target_exists {
                match fk_col {
                    "incidentId" => incident_id = Some(rec_uuid),
                    "scheduledMaintenanceId" => scheduled_maintenance_id = Some(rec_uuid),
                    "alertId" => alert_id = Some(rec_uuid),
                    _ => {}
                }
            }
        }

        // Locate existing FormSubmission if already stored for this (record_type, record_id).
        let existing_sub_id: Option<Uuid> = match follow_up_target_table_and_column(&canonical) {
            Some((_, fk_col)) => {
                let sql = format!(
                    r#"SELECT "_id" FROM "FormSubmission"
                       WHERE "deletedAt" IS NULL
                         AND (
                             "{fk_col}" = $1
                             OR ("_id" = $1 AND lower(COALESCE("targetType", '')) = lower($2))
                         )
                       ORDER BY "createdAt" DESC, "_id" DESC
                       LIMIT 1"#
                );
                sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(rec_uuid)
                    .bind(&canonical)
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(failed)?
            }
            None => sqlx::query_scalar(
                r#"SELECT "_id" FROM "FormSubmission"
                   WHERE "deletedAt" IS NULL
                     AND "_id" = $1
                     AND lower(COALESCE("targetType", '')) = lower($2)
                   LIMIT 1"#,
            )
            .bind(rec_uuid)
            .bind(&canonical)
            .fetch_optional(&mut *tx)
            .await
            .map_err(failed)?,
        };

        let submission_id = existing_sub_id.unwrap_or_else(|| {
            if target_exists {
                Uuid::new_v4()
            } else {
                rec_uuid
            }
        });

        let submitter_email = truncate_chars(&record.submitter_email, 100);
        let submitter_opt = (!submitter_email.is_empty()).then_some(submitter_email.as_str());

        sqlx::query(
            r#"INSERT INTO "FormSubmission" (
                   "_id", "projectId", "formId", "answers", "submitterEmail", "targetType",
                   "incidentId", "scheduledMaintenanceId", "alertId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "answers" = EXCLUDED."answers",
                   "submitterEmail" = EXCLUDED."submitterEmail",
                   "targetType" = EXCLUDED."targetType",
                   "incidentId" = COALESCE(EXCLUDED."incidentId", "FormSubmission"."incidentId"),
                   "scheduledMaintenanceId" = COALESCE(
                       EXCLUDED."scheduledMaintenanceId",
                       "FormSubmission"."scheduledMaintenanceId"
                   ),
                   "alertId" = COALESCE(EXCLUDED."alertId", "FormSubmission"."alertId"),
                   "deletedAt" = NULL,
                   "version" = "FormSubmission"."version" + 1,
                   "updatedAt" = now()"#,
        )
        .bind(submission_id)
        .bind(project_uuid)
        .bind(form_uuid)
        .bind(&record.answers)
        .bind(submitter_opt)
        .bind(truncate_chars(&canonical, 100))
        .bind(incident_id)
        .bind(scheduled_maintenance_id)
        .bind(alert_id)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Sync FormSubmissionFollower rows.
        let mut active_follower_ids: Vec<Uuid> = Vec::with_capacity(record.followers.len());
        let mut active_follower_emails: HashSet<String> = HashSet::new();

        for (fid_str, raw_email) in &record.followers {
            let email = truncate_chars(raw_email.trim(), 100);
            if email.is_empty() {
                continue;
            }
            let fid = id_of(fid_str).unwrap_or_else(Uuid::new_v4);
            active_follower_ids.push(fid);
            active_follower_emails.insert(email.to_ascii_lowercase());

            // Clear any previously soft-deleted row holding the same (formSubmissionId, email)
            // under a different ID so the unique index is never violated.
            sqlx::query(
                r#"DELETE FROM "FormSubmissionFollower"
                   WHERE "formSubmissionId" = $1
                     AND "email" = $2
                     AND "_id" <> $3
                     AND "deletedAt" IS NOT NULL"#,
            )
            .bind(submission_id)
            .bind(&email)
            .bind(fid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

            let raw_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            let encrypted_token = self.encrypted(&raw_token);
            let is_submitter = email.eq_ignore_ascii_case(&record.submitter_email);

            sqlx::query(
                r#"INSERT INTO "FormSubmissionFollower" (
                       "_id", "projectId", "formId", "formSubmissionId",
                       "email", "isSubmitter", "accessToken",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "email" = EXCLUDED."email",
                       "isSubmitter" = EXCLUDED."isSubmitter",
                       "deletedAt" = NULL,
                       "version" = "FormSubmissionFollower"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(fid)
            .bind(project_uuid)
            .bind(form_uuid)
            .bind(submission_id)
            .bind(&email)
            .bind(is_submitter)
            .bind(encrypted_token)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        // Soft-delete any active follower no longer in record.followers.
        sqlx::query(
            r#"UPDATE "FormSubmissionFollower"
               SET "deletedAt" = now(),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "formSubmissionId" = $1
                 AND "deletedAt" IS NULL
                 AND NOT ("_id" = ANY($2))"#,
        )
        .bind(submission_id)
        .bind(&active_follower_ids)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Persist explicitly stopped emails (if not already present as a soft-deleted row).
        for raw_stopped in &record.stopped_emails {
            let email = truncate_chars(raw_stopped.trim(), 100);
            if email.is_empty() || active_follower_emails.contains(&email.to_ascii_lowercase()) {
                continue;
            }
            let raw_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
            let encrypted_token = self.encrypted(&raw_token);
            let is_submitter = email.eq_ignore_ascii_case(&record.submitter_email);
            sqlx::query(
                r#"INSERT INTO "FormSubmissionFollower" (
                       "_id", "projectId", "formId", "formSubmissionId",
                       "email", "isSubmitter", "accessToken",
                       "version", "createdByActorType", "createdAt", "updatedAt", "deletedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, 1, $8, now(), now(), now())
                   ON CONFLICT ("formSubmissionId", "email") DO UPDATE SET
                       "deletedAt" = COALESCE("FormSubmissionFollower"."deletedAt", now()),
                       "version" = "FormSubmissionFollower"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_uuid)
            .bind(form_uuid)
            .bind(submission_id)
            .bind(&email)
            .bind(is_submitter)
            .bind(encrypted_token)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        // Sync FormSubmissionMessage rows.
        let mut kept_message_ids: Vec<Uuid> = Vec::with_capacity(record.replies.len());
        for reply in &record.replies {
            let msg_id = reply
                .get("id")
                .and_then(Value::as_str)
                .and_then(id_of)
                .unwrap_or_else(Uuid::new_v4);
            kept_message_ids.push(msg_id);

            let raw_staff_id = reply
                .get("staffUserId")
                .or_else(|| reply.get("createdByUserId"))
                .and_then(Value::as_str)
                .and_then(id_of);
            let author_str = reply
                .get("author")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(
                    if raw_staff_id.is_some() || reply.get("staffUserId").is_some() {
                        "Team"
                    } else {
                        "Requester"
                    },
                );
            let author_name = reply
                .get("authorName")
                .and_then(Value::as_str)
                .map(|s| truncate_chars(s, 100));
            let author_email = reply
                .get("authorEmail")
                .and_then(Value::as_str)
                .map(|s| truncate_chars(s, 100));
            let message = reply.get("message").and_then(Value::as_str);
            let files = reply.get("files").filter(|v| !v.is_null());
            let created_at = reply
                .get("createdAt")
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc))
                .unwrap_or_else(Utc::now);

            sqlx::query(
                r#"INSERT INTO "FormSubmissionMessage" (
                       "_id", "projectId", "formId", "formSubmissionId",
                       "author", "createdByUserId", "authorName", "authorEmail",
                       "message", "files",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 1, $11, $12, now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "author" = EXCLUDED."author",
                       "createdByUserId" = EXCLUDED."createdByUserId",
                       "authorName" = EXCLUDED."authorName",
                       "authorEmail" = EXCLUDED."authorEmail",
                       "message" = EXCLUDED."message",
                       "files" = EXCLUDED."files",
                       "deletedAt" = NULL,
                       "version" = "FormSubmissionMessage"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(msg_id)
            .bind(project_uuid)
            .bind(form_uuid)
            .bind(submission_id)
            .bind(truncate_chars(author_str, 100))
            .bind(raw_staff_id)
            .bind(author_name)
            .bind(author_email)
            .bind(message)
            .bind(files)
            .bind(SYSTEM_ACTOR)
            .bind(created_at)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        sqlx::query(
            r#"UPDATE "FormSubmissionMessage"
               SET "deletedAt" = now(),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "formSubmissionId" = $1
                 AND "deletedAt" IS NULL
                 AND NOT ("_id" = ANY($2))"#,
        )
        .bind(submission_id)
        .bind(&kept_message_ids)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        tx.commit().await.map_err(failed)
    }

    async fn hydrate_follow_up_detail(&self, row: &PgRow) -> StoreResult<FormFollowUpDetail> {
        let submission_id: Uuid = row.try_get("_id").map_err(failed)?;
        let stored_type = row
            .try_get::<Option<String>, _>("targetType")
            .map_err(failed)?
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Incident".to_string());
        let target_uuid = match canonical_follow_up_type(&stored_type).as_str() {
            "Incident" => row
                .try_get::<Option<Uuid>, _>("incidentId")
                .map_err(failed)?,
            "ScheduledMaintenance" => row
                .try_get::<Option<Uuid>, _>("scheduledMaintenanceId")
                .map_err(failed)?,
            "Alert" => row.try_get::<Option<Uuid>, _>("alertId").map_err(failed)?,
            _ => None,
        };
        let resolved_record_id = target_uuid.unwrap_or(submission_id).to_string();
        let created_at: DateTime<Utc> = row.try_get("createdAt").map_err(failed)?;

        let follower_rows = sqlx::query(
            r#"SELECT "_id", "email", "name", "isSubmitter", "accessToken", "createdAt", "deletedAt"
               FROM "FormSubmissionFollower"
               WHERE "formSubmissionId" = $1
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(submission_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut followers_map = BTreeMap::new();
        let mut stopped_emails = HashSet::new();
        let mut follower_records = Vec::new();
        for frow in &follower_rows {
            let fid = id_text(frow, "_id").map_err(failed)?;
            let email: String = frow.try_get("email").map_err(failed)?;
            let deleted_at: Option<DateTime<Utc>> = frow.try_get("deletedAt").map_err(failed)?;
            if deleted_at.is_some() {
                stopped_emails.insert(email);
            } else {
                let name: Option<String> = frow.try_get("name").map_err(failed)?;
                let is_submitter: bool = frow.try_get("isSubmitter").map_err(failed)?;
                let raw_token: Option<String> = frow.try_get("accessToken").map_err(failed)?;
                let decrypted_token = raw_token.map(|t| self.decrypted(t));
                let f_created: DateTime<Utc> = frow.try_get("createdAt").map_err(failed)?;
                followers_map.insert(fid.clone(), email.clone());
                follower_records.push(FormFollowerRecord {
                    id: fid,
                    email,
                    name,
                    is_submitter,
                    access_token: decrypted_token,
                    created_at: f_created,
                });
            }
        }

        let msg_rows = sqlx::query(
            r#"SELECT "_id", "author", "createdByUserId", "authorName", "authorEmail",
                      "message", "files", "createdAt"
               FROM "FormSubmissionMessage"
               WHERE "formSubmissionId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(submission_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut replies = Vec::with_capacity(msg_rows.len());
        for mrow in &msg_rows {
            let mid = id_text(mrow, "_id").map_err(failed)?;
            let author: String = mrow.try_get("author").map_err(failed)?;
            let staff_user_id: Option<Uuid> = mrow.try_get("createdByUserId").map_err(failed)?;
            let author_name: Option<String> = mrow.try_get("authorName").map_err(failed)?;
            let author_email: Option<String> = mrow.try_get("authorEmail").map_err(failed)?;
            let message: Option<String> = mrow.try_get("message").map_err(failed)?;
            let files: Option<Value> = mrow.try_get("files").map_err(failed)?;
            let m_created: DateTime<Utc> = mrow.try_get("createdAt").map_err(failed)?;

            let mut obj = Map::new();
            obj.insert("id".to_string(), Value::String(mid));
            obj.insert("author".to_string(), Value::String(author));
            obj.insert(
                "staffUserId".to_string(),
                staff_user_id
                    .map(|u| Value::String(u.to_string()))
                    .unwrap_or(Value::Null),
            );
            if let Some(name) = author_name {
                obj.insert("authorName".to_string(), Value::String(name));
            }
            if let Some(email) = author_email {
                obj.insert("authorEmail".to_string(), Value::String(email));
            }
            obj.insert(
                "message".to_string(),
                Value::String(message.unwrap_or_default()),
            );
            if let Some(files) = files {
                obj.insert("files".to_string(), files);
            }
            obj.insert(
                "createdAt".to_string(),
                Value::String(m_created.to_rfc3339()),
            );
            replies.push(Value::Object(obj));
        }

        let record = FormFollowUpRecord {
            record_id: resolved_record_id,
            record_type: stored_type,
            form_id: id_text(row, "formId").map_err(failed)?,
            project_id: id_text(row, "projectId").map_err(failed)?,
            submitter_email: row
                .try_get::<Option<String>, _>("submitterEmail")
                .map_err(failed)?
                .unwrap_or_default(),
            answers: row
                .try_get::<Option<Value>, _>("answers")
                .map_err(failed)?
                .unwrap_or_else(|| json!({})),
            replies,
            followers: followers_map,
            stopped_emails,
        };

        Ok(FormFollowUpDetail {
            submission_id: submission_id.to_string(),
            record,
            followers: follower_records,
            created_at,
        })
    }

    pub(crate) async fn pg_set_follow_up_follower_token(
        &self,
        follower_id: &str,
        access_token: &str,
    ) -> StoreResult<()> {
        let Some(fid) = id_of(follower_id) else {
            return Ok(());
        };
        let encrypted = self.encrypted(access_token);
        sqlx::query(
            r#"UPDATE "FormSubmissionFollower"
               SET "accessToken" = $2,
                   "updatedAt" = now()
               WHERE "_id" = $1"#,
        )
        .bind(fid)
        .bind(encrypted)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }

    pub(crate) async fn pg_find_form_follow_up_by_id(
        &self,
        form_id: &str,
        submission_or_record_id: &str,
    ) -> StoreResult<Option<FormFollowUpDetail>> {
        let (Some(form_uuid), Some(target_uuid)) = (id_of(form_id), id_of(submission_or_record_id))
        else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "formId", "submitterEmail", "answers",
                      "targetType", "incidentId", "scheduledMaintenanceId", "alertId", "createdAt"
               FROM "FormSubmission"
               WHERE "deletedAt" IS NULL
                 AND "formId" = $1
                 AND (
                     "_id" = $2
                     OR "incidentId" = $2
                     OR "scheduledMaintenanceId" = $2
                     OR "alertId" = $2
                 )
               ORDER BY "createdAt" DESC, "_id" DESC
               LIMIT 1"#,
        )
        .bind(form_uuid)
        .bind(target_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        match row {
            Some(row) => Ok(Some(self.hydrate_follow_up_detail(&row).await?)),
            None => Ok(None),
        }
    }

    pub(crate) async fn pg_find_form_follow_up_by_follower(
        &self,
        form_id: &str,
        follower_id: &str,
    ) -> StoreResult<Option<(FormFollowUpDetail, FormFollowerRecord)>> {
        let (Some(form_uuid), Some(fid)) = (id_of(form_id), id_of(follower_id)) else {
            return Ok(None);
        };
        let submission_uuid: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "formSubmissionId"
               FROM "FormSubmissionFollower"
               WHERE "_id" = $1
                 AND "formId" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(fid)
        .bind(form_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(sub_id) = submission_uuid else {
            return Ok(None);
        };
        let Some(detail) = self
            .pg_find_form_follow_up_by_id(form_id, &sub_id.to_string())
            .await?
        else {
            return Ok(None);
        };
        let Some(follower) = detail
            .followers
            .iter()
            .find(|f| f.id.eq_ignore_ascii_case(follower_id))
            .cloned()
        else {
            return Ok(None);
        };
        Ok(Some((detail, follower)))
    }

    pub(crate) async fn pg_list_form_follow_ups(
        &self,
        form_id: &str,
    ) -> StoreResult<Vec<FormFollowUpDetail>> {
        let Some(form_uuid) = id_of(form_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "formId", "submitterEmail", "answers",
                      "targetType", "incidentId", "scheduledMaintenanceId", "alertId", "createdAt"
               FROM "FormSubmission"
               WHERE "deletedAt" IS NULL AND "formId" = $1
               ORDER BY "createdAt" DESC, "_id" DESC
               LIMIT 200"#,
        )
        .bind(form_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            out.push(self.hydrate_follow_up_detail(row).await?);
        }
        Ok(out)
    }

    pub(crate) async fn pg_get_form_security_settings(
        &self,
        form_id: &str,
    ) -> StoreResult<FormSecuritySettings> {
        let Some(form_uuid) = id_of(form_id) else {
            return Ok(FormSecuritySettings::default());
        };
        let row = sqlx::query(
            r#"SELECT "requireSsoForLogin", "enableFollowUps",
                      "allowSignedInVisitorsToSeeAllRequests"
               FROM "Form"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(form_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(FormSecuritySettings::default());
        };
        Ok(FormSecuritySettings {
            require_sso_for_login: row.try_get("requireSsoForLogin").map_err(failed)?,
            enable_follow_ups: row.try_get("enableFollowUps").map_err(failed)?,
            allow_signed_in_visitors_to_see_all_requests: row
                .try_get("allowSignedInVisitorsToSeeAllRequests")
                .map_err(failed)?,
        })
    }

    pub(crate) async fn pg_find_active_form_private_user_session(
        &self,
        form_id: &str,
        session_id: &str,
        private_user_id: &str,
        require_sso_for_login: bool,
        now: DateTime<Utc>,
    ) -> StoreResult<Option<ActiveFormPrivateUserSession>> {
        let (Some(form_uuid), Some(session_uuid), Some(user_uuid)) =
            (id_of(form_id), id_of(session_id), id_of(private_user_id))
        else {
            return Ok(None);
        };
        // Mirrors `PrivateUserSessionServiceBase.findSignedInSession` + `addSignInRule`
        // + `isLoginCodeSession` against `FormPrivateUserSession`, `FormPrivateUser`,
        // `FormSSO`, and `FormOIDC`.
        let row = sqlx::query(
            r#"SELECT s."_id" AS "sessionId",
                      u."_id" AS "privateUserId",
                      u."email" AS "email"
               FROM "FormPrivateUserSession" s
               INNER JOIN "FormPrivateUser" u
                 ON u."_id" = s."formPrivateUserId"
               LEFT JOIN "FormSSO" sso
                 ON sso."_id" = s."formSsoId"
               LEFT JOIN "FormOIDC" oidc
                 ON oidc."_id" = s."formOidcId"
               WHERE s."_id" = $1
                 AND s."formId" = $2
                 AND s."formPrivateUserId" = $3
                 AND s."deletedAt" IS NULL
                 AND u."formId" = $2
                 AND u."deletedAt" IS NULL
                 AND s."isRevoked" = false
                 AND s."refreshTokenExpiresAt" > $4
                 AND COALESCE(s."additionalInfo"->>'oneuptimePrivateUserSessionPurpose', '') <> 'login-code'
                 AND (
                     (NOT $5 AND s."formSsoId" IS NULL AND s."formOidcId" IS NULL)
                     OR (
                         s."formSsoId" IS NOT NULL
                         AND sso."_id" = s."formSsoId"
                         AND sso."formId" = s."formId"
                         AND sso."isEnabled" = true
                         AND sso."deletedAt" IS NULL
                         AND (sso."signInsEndedAt" IS NULL OR sso."signInsEndedAt" < s."createdAt")
                     )
                     OR (
                         s."formOidcId" IS NOT NULL
                         AND oidc."_id" = s."formOidcId"
                         AND oidc."formId" = s."formId"
                         AND oidc."isEnabled" = true
                         AND oidc."deletedAt" IS NULL
                         AND (oidc."signInsEndedAt" IS NULL OR oidc."signInsEndedAt" < s."createdAt")
                     )
                 )
               LIMIT 1"#,
        )
        .bind(session_uuid)
        .bind(form_uuid)
        .bind(user_uuid)
        .bind(now)
        .bind(require_sso_for_login)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let email = row
            .try_get::<Option<String>, _>("email")
            .map_err(failed)?
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if email.is_empty() {
            return Ok(None);
        }
        Ok(Some(ActiveFormPrivateUserSession {
            session_id: id_text(&row, "sessionId").map_err(failed)?,
            private_user_id: id_text(&row, "privateUserId").map_err(failed)?,
            email,
        }))
    }
}

// ============================================================================
// Security Cases
// ============================================================================

async fn resolve_or_create_case_status(
    tx: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    desired_name: &str,
) -> Result<Uuid, sqlx::Error> {
    let trimmed = desired_name.trim();
    if !trimmed.is_empty() {
        if let Some(found) = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "SecurityCaseStatus"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND lower("name") = lower($2)
               ORDER BY "order" ASC, "_id" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(trimmed)
        .fetch_optional(&mut **tx)
        .await?
        {
            return Ok(found);
        }
    }
    if let Some(fallback) = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "SecurityCaseStatus"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(fallback);
    }
    let id = Uuid::new_v4();
    let name = if trimmed.is_empty() {
        "Open".to_string()
    } else {
        truncate_chars(trimmed, 100)
    };
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" (
               "_id", "projectId", "name", "slug", "color", "isNewStatus", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, '#4A90E2', true, 1, 1, $5, now(), now())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(slug_of(&name, "case-status"))
    .bind(SYSTEM_ACTOR)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

async fn resolve_or_create_case_priority(
    tx: &mut Transaction<'_, Postgres>,
    project_id: Uuid,
    desired_name: &str,
) -> Result<Uuid, sqlx::Error> {
    let trimmed = desired_name.trim();
    if !trimmed.is_empty() {
        if let Some(found) = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "_id" FROM "SecurityCasePriority"
               WHERE "projectId" = $1 AND "deletedAt" IS NULL AND lower("name") = lower($2)
               ORDER BY "order" ASC, "_id" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(trimmed)
        .fetch_optional(&mut **tx)
        .await?
        {
            return Ok(found);
        }
    }
    if let Some(fallback) = sqlx::query_scalar::<_, Uuid>(
        r#"SELECT "_id" FROM "SecurityCasePriority"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
           ORDER BY "order" ASC, "_id" ASC LIMIT 1"#,
    )
    .bind(project_id)
    .fetch_optional(&mut **tx)
    .await?
    {
        return Ok(fallback);
    }
    let id = Uuid::new_v4();
    let name = if trimmed.is_empty() {
        "Medium".to_string()
    } else {
        truncate_chars(trimmed, 100)
    };
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" (
               "_id", "projectId", "name", "slug", "color", "order",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, '#F5A623', 1, 1, $5, now(), now())"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(&name)
    .bind(slug_of(&name, "case-priority"))
    .bind(SYSTEM_ACTOR)
    .execute(&mut **tx)
    .await?;
    Ok(id)
}

const SECURITY_CASE_SELECT: &str = r#"
    SELECT c."_id", c."projectId", c."title", c."incidentId",
           c."aiVerdict", c."aiTriagedAt", c."aiResponseState",
           st."name" AS "statusName",
           pr."name" AS "priorityName"
    FROM "SecurityCase" c
    LEFT JOIN "SecurityCaseStatus" st ON st."_id" = c."securityCaseStatusId"
    LEFT JOIN "SecurityCasePriority" pr ON pr."_id" = c."securityCasePriorityId"
"#;

impl PgPlatformStore {
    async fn hydrate_security_case(&self, row: &PgRow) -> Result<SecurityCaseRecord, sqlx::Error> {
        let case_id: Uuid = row.try_get("_id")?;
        let ai_verdict: Option<String> = row.try_get("aiVerdict")?;
        let ai_triaged_at: Option<DateTime<Utc>> = row.try_get("aiTriagedAt")?;
        let ai_triage_status = ai_verdict.filter(|s| !s.is_empty()).unwrap_or_else(|| {
            if ai_triaged_at.is_some() {
                "Completed".to_string()
            } else {
                String::new()
            }
        });
        let ai_response_status = row
            .try_get::<Option<String>, _>("aiResponseState")?
            .unwrap_or_default();

        let action_rows = sqlx::query(
            r#"SELECT "_id", "stepKey", "status"
               FROM "SecurityCaseAiAction"
               WHERE "securityCaseId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(case_id)
        .fetch_all(self.pool())
        .await?;

        let mut ai_response_actions = BTreeMap::new();
        for arow in &action_rows {
            let aid = id_text(arow, "_id")?;
            let step_key: Option<String> = arow.try_get("stepKey")?;
            let key = step_key.filter(|s| !s.is_empty()).unwrap_or(aid);
            let status: String = arow.try_get("status")?;
            ai_response_actions.insert(key, status);
        }

        let evidence_rows = sqlx::query(
            r#"SELECT e."_id", e."kind", e."name", e."fileName", e."eventUid",
                      e."eventSnapshot", f."name" AS "storedFileName", f."file" AS "fileBytes"
               FROM "SecurityCaseEvidence" e
               LEFT JOIN "File" f ON f."_id" = e."fileId" AND f."deletedAt" IS NULL
               WHERE e."securityCaseId" = $1 AND e."deletedAt" IS NULL
               ORDER BY e."createdAt" ASC, e."_id" ASC"#,
        )
        .bind(case_id)
        .fetch_all(self.pool())
        .await?;

        let mut evidence_files = BTreeMap::new();
        let mut attached_events = Vec::new();
        for erow in &evidence_rows {
            let kind: String = erow.try_get("kind")?;
            if kind == "File" {
                if let Some(bytes) = erow.try_get::<Option<Vec<u8>>, _>("fileBytes")? {
                    let eid = id_text(erow, "_id")?;
                    let key = erow
                        .try_get::<Option<String>, _>("eventUid")?
                        .filter(|s| !s.is_empty())
                        .unwrap_or(eid);
                    let file_name = erow
                        .try_get::<Option<String>, _>("fileName")?
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            erow.try_get::<Option<String>, _>("storedFileName")
                                .ok()
                                .flatten()
                                .filter(|s| !s.is_empty())
                        })
                        .unwrap_or_else(|| erow.try_get::<String, _>("name").unwrap_or_default());
                    evidence_files.insert(key, (file_name, bytes));
                }
            } else if let Some(snapshot) = erow.try_get::<Option<Value>, _>("eventSnapshot")? {
                attached_events.push(snapshot);
            }
        }

        Ok(SecurityCaseRecord {
            id: case_id.to_string(),
            project_id: id_text(row, "projectId")?,
            title: row.try_get("title")?,
            severity: row
                .try_get::<Option<String>, _>("priorityName")?
                .unwrap_or_default(),
            status: row
                .try_get::<Option<String>, _>("statusName")?
                .unwrap_or_default(),
            declared_incident_id: row
                .try_get::<Option<Uuid>, _>("incidentId")?
                .map(|u| u.to_string()),
            ai_triage_status,
            ai_response_status,
            ai_response_actions,
            evidence_files,
            attached_events,
        })
    }

    pub(crate) async fn pg_get_security_case(
        &self,
        project_id: &str,
        case_id: &str,
    ) -> StoreResult<Option<SecurityCaseRecord>> {
        let (Some(project_uuid), Some(case_uuid)) = (id_of(project_id), id_of(case_id)) else {
            return Ok(None);
        };
        let sql = format!(
            r#"{SECURITY_CASE_SELECT}
               WHERE c."_id" = $1 AND c."projectId" = $2 AND c."deletedAt" IS NULL"#
        );
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(case_uuid)
            .bind(project_uuid)
            .fetch_optional(self.pool())
            .await
            .map_err(failed)?
        else {
            return Ok(None);
        };
        self.hydrate_security_case(&row)
            .await
            .map(Some)
            .map_err(failed)
    }

    pub(crate) async fn pg_list_security_cases(
        &self,
        project_id: &str,
    ) -> StoreResult<Vec<SecurityCaseRecord>> {
        let Some(project_uuid) = id_of(project_id) else {
            return Ok(Vec::new());
        };
        let sql = format!(
            r#"{SECURITY_CASE_SELECT}
               WHERE c."projectId" = $1 AND c."deletedAt" IS NULL
               ORDER BY c."createdAt" ASC, c."_id" ASC"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(project_uuid)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
        let mut cases = Vec::with_capacity(rows.len());
        for row in &rows {
            cases.push(self.hydrate_security_case(row).await.map_err(failed)?);
        }
        Ok(cases)
    }

    pub(crate) async fn pg_upsert_security_case(
        &self,
        record: SecurityCaseRecord,
    ) -> StoreResult<()> {
        let (Some(case_uuid), Some(project_uuid)) = (id_of(&record.id), id_of(&record.project_id))
        else {
            return Err(failed(sqlx::Error::Protocol(
                "A security case's IDs must be UUIDs.".to_string(),
            )));
        };
        let mut tx = self.pool().begin().await.map_err(failed)?;

        let status_id = resolve_or_create_case_status(&mut tx, project_uuid, &record.status)
            .await
            .map_err(failed)?;
        let priority_id = resolve_or_create_case_priority(&mut tx, project_uuid, &record.severity)
            .await
            .map_err(failed)?;

        // FK safety: only bind incidentId if the Incident row exists.
        let incident_id: Option<Uuid> = match record.declared_incident_id.as_deref().and_then(id_of)
        {
            Some(inc_uuid) => {
                let exists: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE "_id" = $1 AND "deletedAt" IS NULL)"#,
                )
                .bind(inc_uuid)
                .fetch_one(&mut *tx)
                .await
                .map_err(failed)?;
                exists.then_some(inc_uuid)
            }
            None => None,
        };

        let ai_triage_opt = (!record.ai_triage_status.trim().is_empty())
            .then(|| truncate_chars(record.ai_triage_status.trim(), 100));
        let ai_response_opt = (!record.ai_response_status.trim().is_empty())
            .then(|| truncate_chars(record.ai_response_status.trim(), 100));

        sqlx::query(
            r#"INSERT INTO "SecurityCase" (
                   "_id", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId",
                   "incidentId", "aiVerdict", "aiResponseState",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, now(), now())
               ON CONFLICT ("_id") DO UPDATE SET
                   "title" = EXCLUDED."title",
                   "securityCaseStatusId" = EXCLUDED."securityCaseStatusId",
                   "securityCasePriorityId" = EXCLUDED."securityCasePriorityId",
                   "incidentId" = EXCLUDED."incidentId",
                   "aiVerdict" = EXCLUDED."aiVerdict",
                   "aiResponseState" = EXCLUDED."aiResponseState",
                   "deletedAt" = NULL,
                   "version" = "SecurityCase"."version" + 1,
                   "updatedAt" = now()"#,
        )
        .bind(case_uuid)
        .bind(project_uuid)
        .bind(truncate_chars(&record.title, 500))
        .bind(status_id)
        .bind(priority_id)
        .bind(incident_id)
        .bind(ai_triage_opt)
        .bind(ai_response_opt)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Sync SecurityCaseAiAction rows.
        let mut kept_action_ids: Vec<Uuid> = Vec::with_capacity(record.ai_response_actions.len());
        for (action_key, action_status) in &record.ai_response_actions {
            let step_key = truncate_chars(action_key, 100);
            let action_id = if let Some(uuid) = id_of(action_key) {
                uuid
            } else {
                sqlx::query_scalar::<_, Uuid>(
                    r#"SELECT "_id" FROM "SecurityCaseAiAction"
                       WHERE "securityCaseId" = $1 AND "stepKey" = $2 AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC LIMIT 1"#,
                )
                .bind(case_uuid)
                .bind(&step_key)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?
                .unwrap_or_else(Uuid::new_v4)
            };
            kept_action_ids.push(action_id);

            sqlx::query(
                r#"INSERT INTO "SecurityCaseAiAction" (
                       "_id", "projectId", "securityCaseId", "kind", "status", "reason", "stepKey",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, 'Action', $4, '', $5, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "status" = EXCLUDED."status",
                       "stepKey" = EXCLUDED."stepKey",
                       "deletedAt" = NULL,
                       "version" = "SecurityCaseAiAction"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(action_id)
            .bind(project_uuid)
            .bind(case_uuid)
            .bind(truncate_chars(action_status, 100))
            .bind(&step_key)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        sqlx::query(
            r#"UPDATE "SecurityCaseAiAction"
               SET "deletedAt" = now(),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "securityCaseId" = $1
                 AND "deletedAt" IS NULL
                 AND NOT ("_id" = ANY($2))"#,
        )
        .bind(case_uuid)
        .bind(&kept_action_ids)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Sync evidence files (File + SecurityCaseEvidence kind = 'File').
        let mut kept_file_evidence_ids: Vec<Uuid> = Vec::with_capacity(record.evidence_files.len());
        for (ev_key, (file_name, bytes)) in &record.evidence_files {
            let parsed_ev_uuid = id_of(ev_key);
            let existing: Option<(Uuid, Option<Uuid>)> = if let Some(euuid) = parsed_ev_uuid {
                sqlx::query_as(
                    r#"SELECT "_id", "fileId" FROM "SecurityCaseEvidence"
                       WHERE "_id" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(euuid)
                .bind(case_uuid)
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?
            } else {
                sqlx::query_as(
                    r#"SELECT "_id", "fileId" FROM "SecurityCaseEvidence"
                       WHERE "securityCaseId" = $1
                         AND "kind" = 'File'
                         AND "eventUid" = $2
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" ASC LIMIT 1"#,
                )
                .bind(case_uuid)
                .bind(truncate_chars(ev_key, 500))
                .fetch_optional(&mut *tx)
                .await
                .map_err(failed)?
            };

            let (ev_id, file_id) = match existing {
                Some((eid, Some(fid))) => (eid, fid),
                Some((eid, None)) => (eid, Uuid::new_v4()),
                None => (parsed_ev_uuid.unwrap_or_else(Uuid::new_v4), Uuid::new_v4()),
            };
            kept_file_evidence_ids.push(ev_id);

            let short_file_name = truncate_chars(file_name, 100);
            sqlx::query(
                r#"INSERT INTO "File" (
                       "_id", "projectId", "file", "name", "fileType", "slug",
                       "isPublic", "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, 'application/octet-stream', $5, false, 1, $6, now(), now())
                   ON CONFLICT ("_id") DO UPDATE SET
                       "file" = EXCLUDED."file",
                       "name" = EXCLUDED."name",
                       "deletedAt" = NULL,
                       "version" = "File"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(file_id)
            .bind(project_uuid)
            .bind(bytes)
            .bind(&short_file_name)
            .bind(slug_of(&short_file_name, "evidence"))
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

            let key_tag = parsed_ev_uuid
                .is_none()
                .then(|| truncate_chars(ev_key, 500));
            let size_i32 = i32::try_from(bytes.len()).unwrap_or(i32::MAX);
            let digest = sha256_hex(bytes);

            sqlx::query(
                r#"INSERT INTO "SecurityCaseEvidence" (
                       "_id", "projectId", "securityCaseId", "kind", "name",
                       "fileId", "fileName", "fileType", "fileSizeInBytes", "sha256", "eventUid",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES (
                       $1, $2, $3, 'File', $4, $5, $6, 'application/octet-stream',
                       $7, $8, $9, 1, $10, now(), now()
                   )
                   ON CONFLICT ("_id") DO UPDATE SET
                       "name" = COALESCE(NULLIF("SecurityCaseEvidence"."name", ''), EXCLUDED."name"),
                       "fileId" = EXCLUDED."fileId",
                       "fileName" = EXCLUDED."fileName",
                       "fileSizeInBytes" = EXCLUDED."fileSizeInBytes",
                       "sha256" = EXCLUDED."sha256",
                       "eventUid" = EXCLUDED."eventUid",
                       "deletedAt" = NULL,
                       "version" = "SecurityCaseEvidence"."version" + 1,
                       "updatedAt" = now()"#,
            )
            .bind(ev_id)
            .bind(project_uuid)
            .bind(case_uuid)
            .bind(truncate_chars(file_name, 500))
            .bind(file_id)
            .bind(&short_file_name)
            .bind(size_i32)
            .bind(&digest)
            .bind(key_tag)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        sqlx::query(
            r#"UPDATE "SecurityCaseEvidence"
               SET "deletedAt" = now(),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "securityCaseId" = $1
                 AND "kind" = 'File'
                 AND "deletedAt" IS NULL
                 AND NOT ("_id" = ANY($2))"#,
        )
        .bind(case_uuid)
        .bind(&kept_file_evidence_ids)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        // Sync attached events (SecurityCaseEvidence kind = 'Event').
        let existing_events: Vec<Value> = sqlx::query_scalar(
            r#"SELECT "eventSnapshot" FROM "SecurityCaseEvidence"
               WHERE "securityCaseId" = $1
                 AND "kind" = 'Event'
                 AND "eventSnapshot" IS NOT NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(case_uuid)
        .fetch_all(&mut *tx)
        .await
        .map_err(failed)?;

        if existing_events != record.attached_events {
            sqlx::query(
                r#"UPDATE "SecurityCaseEvidence"
                   SET "deletedAt" = now(),
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "securityCaseId" = $1
                     AND "kind" = 'Event'
                     AND "deletedAt" IS NULL"#,
            )
            .bind(case_uuid)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

            for event in &record.attached_events {
                let ev_name = event
                    .get("name")
                    .or_else(|| event.get("title"))
                    .or_else(|| event.get("type"))
                    .and_then(Value::as_str)
                    .unwrap_or("Security Event");
                let ev_uid = event
                    .get("uid")
                    .or_else(|| event.get("id"))
                    .and_then(Value::as_str)
                    .map(|s| truncate_chars(s, 500));

                sqlx::query(
                    r#"INSERT INTO "SecurityCaseEvidence" (
                           "_id", "projectId", "securityCaseId", "kind", "name",
                           "eventUid", "eventSnapshot",
                           "version", "createdByActorType", "createdAt", "updatedAt"
                       )
                       VALUES ($1, $2, $3, 'Event', $4, $5, $6, 1, $7, now(), now())"#,
                )
                .bind(Uuid::new_v4())
                .bind(project_uuid)
                .bind(case_uuid)
                .bind(truncate_chars(ev_name, 500))
                .bind(ev_uid)
                .bind(event)
                .bind(SYSTEM_ACTOR)
                .execute(&mut *tx)
                .await
                .map_err(failed)?;
            }
        }

        tx.commit().await.map_err(failed)
    }
}

// ============================================================================
// Security Playbook Runs
// ============================================================================

fn playbook_status_to_db(status: PlaybookRunStatus) -> &'static str {
    match status {
        PlaybookRunStatus::Queued => "Queued",
        PlaybookRunStatus::Running => "Running",
        PlaybookRunStatus::WaitingForApproval => "Waiting for Approval",
        PlaybookRunStatus::Completed => "Succeeded",
        PlaybookRunStatus::Failed => "Failed",
        PlaybookRunStatus::Rejected => "Cancelled",
    }
}

fn expected_playbook_db_statuses(status: PlaybookRunStatus) -> Vec<&'static str> {
    match status {
        PlaybookRunStatus::Queued => vec!["Queued"],
        PlaybookRunStatus::Running => vec!["Running"],
        PlaybookRunStatus::WaitingForApproval => {
            vec!["Waiting for Approval", "Pending Approval"]
        }
        PlaybookRunStatus::Completed => vec!["Succeeded", "Completed"],
        PlaybookRunStatus::Failed => vec!["Failed"],
        PlaybookRunStatus::Rejected => vec!["Cancelled", "Rejected"],
    }
}

fn parse_playbook_status(raw: &str) -> PlaybookRunStatus {
    match raw {
        "Queued" => PlaybookRunStatus::Queued,
        "Running" => PlaybookRunStatus::Running,
        "Waiting for Approval" | "Pending Approval" | "Waiting for OneUptime AI" => {
            PlaybookRunStatus::WaitingForApproval
        }
        "Succeeded" | "Completed" => PlaybookRunStatus::Completed,
        "Failed" => PlaybookRunStatus::Failed,
        "Cancelled" | "Rejected" => PlaybookRunStatus::Rejected,
        _ => PlaybookRunStatus::Queued,
    }
}

fn is_terminal_playbook_status(status: PlaybookRunStatus) -> bool {
    matches!(
        status,
        PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Rejected
    )
}

fn encode_playbook_step_results(record: &SecurityPlaybookRunRecord) -> Value {
    let steps_val = serde_json::to_value(&record.step_results).unwrap_or_else(|_| json!([]));
    // Keep Node's plain JSON array shape whenever triggeredByUserId fits the UUID column.
    if record.triggered_by_user_id.is_empty() || id_of(&record.triggered_by_user_id).is_some() {
        steps_val
    } else {
        json!({
            "stepResults": steps_val,
            "triggeredByUserId": record.triggered_by_user_id,
        })
    }
}

fn parse_step_result_item(val: &Value, fallback_index: usize) -> PlaybookStepResult {
    if let Ok(parsed) = serde_json::from_value::<PlaybookStepResult>(val.clone()) {
        return parsed;
    }
    let step_id = val
        .get("stepId")
        .or_else(|| val.get("id"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let step_index = val
        .get("stepIndex")
        .and_then(Value::as_u64)
        .and_then(|v| usize::try_from(v).ok())
        .unwrap_or(fallback_index);
    let title = val
        .get("title")
        .or_else(|| val.get("name"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let targets = val
        .get("targets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|item| {
                    serde_json::from_value::<PlaybookStepTarget>(item.clone())
                        .ok()
                        .or_else(|| {
                            let value = item
                                .get("value")
                                .and_then(Value::as_str)
                                .or_else(|| item.as_str())?
                                .to_string();
                            let kind = item
                                .get("kind")
                                .and_then(Value::as_str)
                                .unwrap_or("ip")
                                .to_string();
                            let state = item
                                .get("state")
                                .or_else(|| item.get("status"))
                                .and_then(Value::as_str)
                                .unwrap_or("Pending")
                                .to_string();
                            Some(PlaybookStepTarget { value, kind, state })
                        })
                })
                .collect()
        })
        .unwrap_or_default();
    let decision = val
        .get("decision")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let decided_by_user_id = val
        .get("decidedByUserId")
        .or_else(|| val.get("approvedByUserId"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let decision_comment = val
        .get("decisionComment")
        .or_else(|| val.get("approvalComment"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let kept_targets = val
        .get("keptTargets")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();
    PlaybookStepResult {
        step_id,
        step_index,
        title,
        targets,
        decision,
        decided_by_user_id,
        decision_comment,
        kept_targets,
    }
}

fn decode_playbook_step_results(val: Option<Value>) -> (Vec<PlaybookStepResult>, Option<String>) {
    match val {
        Some(Value::Array(arr)) => {
            let steps = arr
                .iter()
                .enumerate()
                .map(|(i, item)| parse_step_result_item(item, i))
                .collect();
            (steps, None)
        }
        Some(Value::Object(obj)) => {
            let triggered_override = obj
                .get("triggeredByUserId")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let steps = obj
                .get("stepResults")
                .or_else(|| obj.get("steps"))
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .enumerate()
                        .map(|(i, item)| parse_step_result_item(item, i))
                        .collect()
                })
                .unwrap_or_default();
            (steps, triggered_override)
        }
        _ => (Vec::new(), None),
    }
}

impl PgPlatformStore {
    pub(crate) async fn pg_get_playbook_run(
        &self,
        project_id: &str,
        run_id: &str,
    ) -> StoreResult<Option<SecurityPlaybookRunRecord>> {
        let (Some(project_uuid), Some(run_uuid)) = (id_of(project_id), id_of(run_id)) else {
            return Ok(None);
        };
        let Some(row) = sqlx::query(
            r#"SELECT r."_id", r."projectId", r."playbookName", r."status",
                      r."triggeredByUserId", r."currentStepIndex", r."stepResults", r."version",
                      sc."_id" AS "activeCaseId"
               FROM "SecurityPlaybookRun" r
               LEFT JOIN "SecurityCase" sc
                 ON sc."_id" = r."securityCaseId" AND sc."deletedAt" IS NULL
               WHERE r."_id" = $1 AND r."projectId" = $2 AND r."deletedAt" IS NULL"#,
        )
        .bind(run_uuid)
        .bind(project_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?
        else {
            return Ok(None);
        };

        let status_raw: String = row.try_get("status").map_err(failed)?;
        let current_step_i32: i32 = row.try_get("currentStepIndex").map_err(failed)?;
        let version_i32: i32 = row.try_get("version").map_err(failed)?;
        let step_results_val: Option<Value> = row.try_get("stepResults").map_err(failed)?;
        let (step_results, triggered_override) = decode_playbook_step_results(step_results_val);

        let triggered_by_user_id = row
            .try_get::<Option<Uuid>, _>("triggeredByUserId")
            .map_err(failed)?
            .map(|u| u.to_string())
            .or(triggered_override)
            .unwrap_or_default();

        Ok(Some(SecurityPlaybookRunRecord {
            id: id_text(&row, "_id").map_err(failed)?,
            project_id: id_text(&row, "projectId").map_err(failed)?,
            security_case_id: row
                .try_get::<Option<Uuid>, _>("activeCaseId")
                .map_err(failed)?
                .map(|u| u.to_string()),
            playbook_name: row
                .try_get::<Option<String>, _>("playbookName")
                .map_err(failed)?
                .unwrap_or_default(),
            status: parse_playbook_status(&status_raw),
            triggered_by_user_id,
            current_step_index: usize::try_from(current_step_i32).unwrap_or(0),
            step_results,
            version: u64::try_from(version_i32).unwrap_or(1),
        }))
    }

    pub(crate) async fn pg_cas_playbook_run(
        &self,
        expected_version: u64,
        expected_status: PlaybookRunStatus,
        updated: SecurityPlaybookRunRecord,
    ) -> StoreResult<bool> {
        let (Some(run_uuid), Some(project_uuid)) = (id_of(&updated.id), id_of(&updated.project_id))
        else {
            return Ok(false);
        };
        let Ok(expected_ver_i32) = i32::try_from(expected_version) else {
            return Ok(false);
        };
        let next_ver_i32 = expected_ver_i32.saturating_add(1);
        let expected_statuses = expected_playbook_db_statuses(expected_status);
        let new_status = playbook_status_to_db(updated.status);
        let step_results_val = encode_playbook_step_results(&updated);
        let current_step_i32 = i32::try_from(updated.current_step_index).unwrap_or(0);
        let is_running = updated.status == PlaybookRunStatus::Running;
        let is_terminal = is_terminal_playbook_status(updated.status);

        let result = sqlx::query(
            r#"UPDATE "SecurityPlaybookRun"
               SET "status" = $1,
                   "version" = $2,
                   "currentStepIndex" = $3,
                   "stepResults" = $4,
                   "startedAt" = CASE WHEN $5 THEN COALESCE("startedAt", now()) ELSE "startedAt" END,
                   "completedAt" = CASE WHEN $6 THEN COALESCE("completedAt", now()) ELSE "completedAt" END,
                   "updatedAt" = now()
               WHERE "_id" = $7
                 AND "projectId" = $8
                 AND "version" = $9
                 AND "status" = ANY($10)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(new_status)
        .bind(next_ver_i32)
        .bind(current_step_i32)
        .bind(step_results_val)
        .bind(is_running)
        .bind(is_terminal)
        .bind(run_uuid)
        .bind(project_uuid)
        .bind(expected_ver_i32)
        .bind(&expected_statuses)
        .execute(self.pool())
        .await
        .map_err(failed)?;

        Ok(result.rows_affected() == 1)
    }

    pub(crate) async fn pg_upsert_playbook_run(
        &self,
        record: SecurityPlaybookRunRecord,
    ) -> StoreResult<()> {
        let (Some(run_uuid), Some(project_uuid)) = (id_of(&record.id), id_of(&record.project_id))
        else {
            return Err(failed(sqlx::Error::Protocol(
                "A playbook run's IDs must be UUIDs.".to_string(),
            )));
        };
        let mut tx = self.pool().begin().await.map_err(failed)?;

        // SecurityPlaybookRun.securityCaseId is NOT NULL REFERENCES SecurityCase(_id).
        let requested_case = match record.security_case_id.as_deref().and_then(id_of) {
            Some(cid) => {
                let exists: bool = sqlx::query_scalar(
                    r#"SELECT EXISTS(SELECT 1 FROM "SecurityCase" WHERE "_id" = $1)"#,
                )
                .bind(cid)
                .fetch_one(&mut *tx)
                .await
                .map_err(failed)?;
                exists.then_some(cid)
            }
            None => None,
        };

        let security_case_id = if let Some(cid) = requested_case {
            cid
        } else if let Some(existing_cid) = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT "securityCaseId" FROM "SecurityPlaybookRun" WHERE "_id" = $1"#,
        )
        .bind(run_uuid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?
        {
            existing_cid
        } else {
            // Create a soft-deleted holder SecurityCase so the FK constraint holds
            // without showing up in active list_security_cases queries.
            let status_id = resolve_or_create_case_status(&mut tx, project_uuid, "Open")
                .await
                .map_err(failed)?;
            let priority_id = resolve_or_create_case_priority(&mut tx, project_uuid, "Medium")
                .await
                .map_err(failed)?;
            let holder_id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "SecurityCase" (
                       "_id", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId",
                       "version", "createdByActorType", "createdAt", "updatedAt", "deletedAt"
                   )
                   VALUES ($1, $2, $3, $4, $5, 1, $6, now(), now(), now())"#,
            )
            .bind(holder_id)
            .bind(project_uuid)
            .bind(truncate_chars(
                if record.playbook_name.is_empty() {
                    "Playbook Run"
                } else {
                    &record.playbook_name
                },
                500,
            ))
            .bind(status_id)
            .bind(priority_id)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
            holder_id
        };

        let status_db = playbook_status_to_db(record.status);
        let step_results_val = encode_playbook_step_results(&record);
        let current_step_i32 = i32::try_from(record.current_step_index).unwrap_or(0);
        let version_i32 = i32::try_from(record.version.max(1)).unwrap_or(1);
        let triggered_uuid = id_of(&record.triggered_by_user_id);
        let is_running = record.status == PlaybookRunStatus::Running;
        let is_terminal = is_terminal_playbook_status(record.status);

        sqlx::query(
            r#"INSERT INTO "SecurityPlaybookRun" (
                   "_id", "projectId", "securityCaseId", "playbookName", "triggeredByUserId",
                   "status", "stepResults", "currentStepIndex", "startedAt", "completedAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4, $5, $6, $7, $8,
                   CASE WHEN $9 THEN now() END,
                   CASE WHEN $10 THEN now() END,
                   $11, $12, now(), now()
               )
               ON CONFLICT ("_id") DO UPDATE SET
                   "securityCaseId" = EXCLUDED."securityCaseId",
                   "playbookName" = EXCLUDED."playbookName",
                   "triggeredByUserId" = EXCLUDED."triggeredByUserId",
                   "status" = EXCLUDED."status",
                   "stepResults" = EXCLUDED."stepResults",
                   "currentStepIndex" = EXCLUDED."currentStepIndex",
                   "startedAt" = COALESCE("SecurityPlaybookRun"."startedAt", EXCLUDED."startedAt"),
                   "completedAt" = COALESCE("SecurityPlaybookRun"."completedAt", EXCLUDED."completedAt"),
                   "deletedAt" = NULL,
                   "version" = GREATEST("SecurityPlaybookRun"."version" + 1, EXCLUDED."version"),
                   "updatedAt" = now()"#,
        )
        .bind(run_uuid)
        .bind(project_uuid)
        .bind(security_case_id)
        .bind(truncate_chars(&record.playbook_name, 100))
        .bind(triggered_uuid)
        .bind(status_db)
        .bind(step_results_val)
        .bind(current_step_i32)
        .bind(is_running)
        .bind(is_terminal)
        .bind(version_i32)
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;

        tx.commit().await.map_err(failed)
    }
}

// ============================================================================
// Security Blocklist Feeds
// ============================================================================

impl PgPlatformStore {
    pub(crate) async fn pg_get_blocklist_feed(
        &self,
        feed_id: &str,
    ) -> StoreResult<Option<SecurityBlocklistFeedRecord>> {
        let Some(feed_uuid) = id_of(feed_id) else {
            return Ok(None);
        };
        let Some(row) = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "allowedSourceAddresses",
                      "secret", "previousSecret", "previousSecretExpiresAt",
                      "revokedAt", "lastFetchedAt"
               FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .fetch_optional(self.pool())
        .await
        .map_err(failed)?
        else {
            return Ok(None);
        };

        let project_uuid: Uuid = row.try_get("projectId").map_err(failed)?;
        let revoked_at: Option<DateTime<Utc>> = row.try_get("revokedAt").map_err(failed)?;
        let is_revoked = revoked_at.is_some();

        let secret_hash = if is_revoked {
            None
        } else {
            row.try_get::<Option<String>, _>("secret")
                .map_err(failed)?
                .filter(|s| !s.is_empty())
        };
        let previous_secret_hash = if is_revoked {
            None
        } else {
            row.try_get::<Option<String>, _>("previousSecret")
                .map_err(failed)?
                .filter(|s| !s.is_empty())
        };
        let previous_secret_expires_at = if is_revoked {
            None
        } else {
            row.try_get::<Option<DateTime<Utc>>, _>("previousSecretExpiresAt")
                .map_err(failed)?
        };

        let source_ip_allowlist: Vec<String> = row
            .try_get::<Option<String>, _>("allowedSourceAddresses")
            .map_err(failed)?
            .unwrap_or_default()
            .split(|c: char| c == ',' || c.is_whitespace())
            .map(str::trim)
            .filter(|entry| !entry.is_empty())
            .map(ToString::to_string)
            .collect();

        let block_rows = sqlx::query(
            r#"SELECT "value", "reason"
               FROM "SecurityBlock"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND "state" = 'Active'
                 AND "indicatorType" IN ('IpAddress', 'IpRange', 'Cidr')
                 AND ("expiresAt" IS NULL OR "expiresAt" > now())
                 AND (
                     "action" = 'Block'
                     OR ("action" = 'Challenge' AND "challengeFallsBackToBlock" = true)
                 )
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(project_uuid)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut entries = Vec::with_capacity(block_rows.len());
        for brow in &block_rows {
            let address: String = brow.try_get("value").map_err(failed)?;
            let comment: Option<String> = brow
                .try_get::<Option<String>, _>("reason")
                .map_err(failed)?
                .filter(|s| !s.trim().is_empty());
            let is_ipv6 = address.contains(':');
            entries.push(BlocklistFeedEntry {
                address,
                is_ipv6,
                comment,
                active: true,
            });
        }

        let fetch_count_i64: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "SecurityBlocklistFeedFetch"
               WHERE "securityBlocklistFeedId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .fetch_one(self.pool())
        .await
        .map_err(failed)?;

        Ok(Some(SecurityBlocklistFeedRecord {
            id: feed_uuid.to_string(),
            project_id: project_uuid.to_string(),
            name: row.try_get("name").map_err(failed)?,
            secret_hash,
            previous_secret_hash,
            previous_secret_expires_at,
            source_ip_allowlist,
            entries,
            protected_addresses: HashSet::new(),
            protection_check_unavailable: false,
            fetch_count: u64::try_from(fetch_count_i64).unwrap_or(0),
            last_fetched_at: row.try_get("lastFetchedAt").map_err(failed)?,
        }))
    }

    /// Holds every entry of `feed` to everything its project protects as it is served
    /// (`SecurityBlocklistFeedProtection.check`): an address can become a protected one after it
    /// was blocked. When what would protect an entry cannot be read, nothing new is served; a
    /// feed with nothing to serve has nothing to hold back.
    pub(crate) async fn pg_hold_blocklist_feed_to_protections(
        &self,
        mut feed: SecurityBlocklistFeedRecord,
    ) -> StoreResult<SecurityBlocklistFeedRecord> {
        if !feed.entries.iter().any(|entry| entry.active) {
            return Ok(feed);
        }
        let Some(project_uuid) = id_of(&feed.project_id) else {
            feed.protection_check_unavailable = true;
            return Ok(feed);
        };
        let protection = self
            .protected_addresses()
            .feed_protection(project_uuid)
            .await;
        feed.protected_addresses = protection
            .protections
            .iter()
            .map(|protection| protection.protected_value.clone())
            .collect();
        feed.protection_check_unavailable = !protection.is_readable;
        Ok(feed)
    }

    pub(crate) async fn pg_upsert_blocklist_feed(
        &self,
        record: SecurityBlocklistFeedRecord,
    ) -> StoreResult<()> {
        let (Some(feed_uuid), Some(project_uuid)) = (id_of(&record.id), id_of(&record.project_id))
        else {
            return Err(failed(sqlx::Error::Protocol(
                "A blocklist feed's IDs must be UUIDs.".to_string(),
            )));
        };

        let allowed = if record.source_ip_allowlist.is_empty() {
            None
        } else {
            Some(record.source_ip_allowlist.join("\n"))
        };
        let secret = record
            .secret_hash
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 255));
        let previous_secret = record
            .previous_secret_hash
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|s| truncate_chars(s, 255));

        sqlx::query(
            r#"INSERT INTO "SecurityBlocklistFeed" (
                   "_id", "projectId", "name", "allowedSourceAddresses",
                   "secret", "secretMadeAt", "previousSecret", "previousSecretExpiresAt",
                   "revokedAt", "lastFetchedAt",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4,
                   $5, CASE WHEN $5 IS NOT NULL THEN now() END,
                   $6, $7,
                   CASE WHEN $5 IS NULL THEN now() END,
                   $8,
                   1, $9, now(), now()
               )
               ON CONFLICT ("_id") DO UPDATE SET
                   "name" = EXCLUDED."name",
                   "allowedSourceAddresses" = EXCLUDED."allowedSourceAddresses",
                   "secret" = EXCLUDED."secret",
                   "secretMadeAt" = CASE
                       WHEN EXCLUDED."secret" IS DISTINCT FROM "SecurityBlocklistFeed"."secret"
                            AND EXCLUDED."secret" IS NOT NULL
                       THEN now()
                       ELSE "SecurityBlocklistFeed"."secretMadeAt"
                   END,
                   "previousSecret" = EXCLUDED."previousSecret",
                   "previousSecretExpiresAt" = EXCLUDED."previousSecretExpiresAt",
                   "revokedAt" = CASE
                       WHEN EXCLUDED."secret" IS NULL
                       THEN COALESCE("SecurityBlocklistFeed"."revokedAt", now())
                       ELSE NULL
                   END,
                   "lastFetchedAt" = COALESCE(
                       EXCLUDED."lastFetchedAt",
                       "SecurityBlocklistFeed"."lastFetchedAt"
                   ),
                   "deletedAt" = NULL,
                   "version" = "SecurityBlocklistFeed"."version" + 1,
                   "updatedAt" = now()"#,
        )
        .bind(feed_uuid)
        .bind(project_uuid)
        .bind(truncate_chars(&record.name, 100))
        .bind(allowed)
        .bind(secret)
        .bind(previous_secret)
        .bind(record.previous_secret_expires_at)
        .bind(record.last_fetched_at)
        .bind(SYSTEM_ACTOR)
        .execute(self.pool())
        .await
        .map_err(failed)?;

        Ok(())
    }

    pub(crate) async fn pg_record_blocklist_feed_fetch(
        &self,
        feed_id: &str,
        fetched_at: DateTime<Utc>,
    ) -> StoreResult<()> {
        let Some(feed_uuid) = id_of(feed_id) else {
            return Ok(());
        };
        let mut tx = self.pool().begin().await.map_err(failed)?;
        let prev_row: Option<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT "projectId", "lastFetchedAt"
               FROM "SecurityBlocklistFeed"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(feed_uuid)
        .fetch_optional(&mut *tx)
        .await
        .map_err(failed)?;

        if let Some((project_uuid, prev_fetched_at)) = prev_row {
            let interval_secs: Option<i32> = prev_fetched_at.and_then(|prev| {
                let delta = (fetched_at - prev).num_seconds();
                (delta > 0).then(|| i32::try_from(delta).unwrap_or(i32::MAX))
            });

            sqlx::query(
                r#"UPDATE "SecurityBlocklistFeed"
                   SET "lastFetchedAt" = $2,
                       "usualFetchIntervalInSeconds" = CASE
                           WHEN $3 IS NULL THEN "usualFetchIntervalInSeconds"
                           WHEN "usualFetchIntervalInSeconds" IS NULL THEN $3
                           ELSE (("usualFetchIntervalInSeconds" * 3 + $3) / 4)::integer
                       END,
                       "stoppedReadingToldAt" = NULL,
                       "version" = "version" + 1,
                       "updatedAt" = now()
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(feed_uuid)
            .bind(fetched_at)
            .bind(interval_secs)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;

            sqlx::query(
                r#"INSERT INTO "SecurityBlocklistFeedFetch" (
                       "_id", "projectId", "securityBlocklistFeedId", "fetchedAt",
                       "version", "createdByActorType", "createdAt", "updatedAt"
                   )
                   VALUES ($1, $2, $3, $4, 1, $5, now(), now())"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_uuid)
            .bind(feed_uuid)
            .bind(fetched_at)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *tx)
            .await
            .map_err(failed)?;
        }

        tx.commit().await.map_err(failed)
    }
}
