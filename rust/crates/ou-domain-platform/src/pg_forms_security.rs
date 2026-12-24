//! PostgreSQL persistence for Form Follow-Ups, Security Cases, Security Playbook Runs,
//! and Security Blocklist Feeds.

mod security;

use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::state::{
    ActiveFormPrivateUserSession, FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord,
    FormSecuritySettings, StoreResult,
};
use chrono::{DateTime, Utc};
use ou_db_pg::Slug;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

pub(super) fn truncate_chars(value: &str, max: usize) -> String {
    value.chars().take(max).collect()
}

pub(super) fn slug_of(name: &str, fallback: &str) -> String {
    Slug::get_slug(
        if name.trim().is_empty() {
            fallback
        } else {
            name
        },
        Some(100),
    )
}

pub(super) fn sha256_hex(bytes: &[u8]) -> String {
    ou_crypto::sha256_hex(bytes)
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

/// The rows a follower or a message of a form's submission belongs to.
#[derive(Debug, Clone, Copy)]
struct FollowUpIds {
    project: Uuid,
    form: Uuid,
    submission: Uuid,
}

impl FollowUpIds {
    fn of(detail: &FormFollowUpDetail) -> StoreResult<Self> {
        let read = || {
            Some(Self {
                project: id_of(&detail.record.project_id)?,
                form: id_of(&detail.record.form_id)?,
                submission: id_of(&detail.submission_id)?,
            })
        };
        read().ok_or_else(not_follow_up_ids)
    }
}

fn not_follow_up_ids() -> crate::PlatformError {
    failed(sqlx::Error::Protocol(
        "A form follow-up's IDs must be UUIDs.".to_string(),
    ))
}

/// Writes one message of the conversation of `ids`' submission, and answers its row's id.
async fn write_follow_up_message(
    connection: &mut PgConnection,
    ids: FollowUpIds,
    reply: &Value,
) -> StoreResult<Uuid> {
    let msg_id = reply
        .get("id")
        .and_then(Value::as_str)
        .and_then(id_of)
        .unwrap_or_else(Uuid::new_v4);

    let raw_staff_id = reply
        .get("staffUserId")
        .or_else(|| reply.get("createdByUserId"))
        .and_then(Value::as_str)
        .and_then(id_of);
    let raw_follower_id = reply
        .get("formSubmissionFollowerId")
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
    let message = reply
        .get("message")
        .or_else(|| reply.get("text"))
        .and_then(Value::as_str);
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
               "author", "createdByUserId", "formSubmissionFollowerId",
               "authorName", "authorEmail", "message", "files",
               "version", "createdByActorType", "createdAt", "updatedAt"
           )
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1, $12, $13, now())
           ON CONFLICT ("_id") DO UPDATE SET
               "author" = EXCLUDED."author",
               "createdByUserId" = EXCLUDED."createdByUserId",
               "formSubmissionFollowerId" = COALESCE(
                   EXCLUDED."formSubmissionFollowerId",
                   "FormSubmissionMessage"."formSubmissionFollowerId"
               ),
               "authorName" = EXCLUDED."authorName",
               "authorEmail" = EXCLUDED."authorEmail",
               "message" = EXCLUDED."message",
               "files" = EXCLUDED."files",
               "deletedAt" = NULL,
               "version" = "FormSubmissionMessage"."version" + 1,
               "updatedAt" = now()"#,
    )
    .bind(msg_id)
    .bind(ids.project)
    .bind(ids.form)
    .bind(ids.submission)
    .bind(truncate_chars(author_str, 100))
    .bind(raw_staff_id)
    .bind(raw_follower_id)
    .bind(author_name)
    .bind(author_email)
    .bind(message)
    .bind(files)
    .bind(SYSTEM_ACTOR)
    .bind(created_at)
    .execute(connection)
    .await
    .map_err(failed)?;
    Ok(msg_id)
}

/// Takes away the row of somebody who stopped following `submission` as `email` and now follows
/// it again as `follower_id`: an address has one row in each submission.
async fn clear_stopped_follower(
    connection: &mut PgConnection,
    submission: Uuid,
    email: &str,
    follower_id: Uuid,
) -> StoreResult<()> {
    sqlx::query(
        r#"DELETE FROM "FormSubmissionFollower"
           WHERE "formSubmissionId" = $1
             AND "email" = $2
             AND "_id" <> $3
             AND "deletedAt" IS NOT NULL"#,
    )
    .bind(submission)
    .bind(email)
    .bind(follower_id)
    .execute(connection)
    .await
    .map_err(failed)?;
    Ok(())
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
            r#"SELECT "_id", "author", "createdByUserId", "formSubmissionFollowerId",
                      "authorName", "authorEmail", "message", "files", "createdAt"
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
            let follower_id: Option<Uuid> =
                mrow.try_get("formSubmissionFollowerId").map_err(failed)?;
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
            if let Some(fid) = follower_id {
                obj.insert(
                    "formSubmissionFollowerId".to_string(),
                    Value::String(fid.to_string()),
                );
            }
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
            return Err(not_follow_up_ids());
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

        let ids = FollowUpIds {
            project: project_uuid,
            form: form_uuid,
            submission: submission_id,
        };
        self.pg_sync_follow_up_followers(&mut tx, ids, &record)
            .await?;
        self.pg_sync_follow_up_messages(&mut tx, ids, &record)
            .await?;

        tx.commit().await.map_err(failed)
    }

    /// Adds one follower's row, their access token included, and touches nobody else's.
    pub(crate) async fn pg_add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        let ids = FollowUpIds::of(detail)?;
        let follower_id = id_of(&follower.id).ok_or_else(not_follow_up_ids)?;
        let email = truncate_chars(follower.email.trim(), 100);
        let mut tx = self.pool().begin().await.map_err(failed)?;
        clear_stopped_follower(&mut tx, ids.submission, &email, follower_id).await?;
        sqlx::query(
            r#"INSERT INTO "FormSubmissionFollower" (
                   "_id", "projectId", "formId", "formSubmissionId",
                   "email", "name", "isSubmitter", "accessToken",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, 1, $9, now(), now())"#,
        )
        .bind(follower_id)
        .bind(ids.project)
        .bind(ids.form)
        .bind(ids.submission)
        .bind(email)
        .bind(
            follower
                .name
                .as_deref()
                .map(|name| truncate_chars(name, 100)),
        )
        .bind(follower.is_submitter)
        .bind(self.encrypted(follower.access_token.as_deref().unwrap_or_default()))
        .bind(SYSTEM_ACTOR)
        .execute(&mut *tx)
        .await
        .map_err(failed)?;
        tx.commit().await.map_err(failed)
    }

    /// Adds one message's row, and touches no other message.
    pub(crate) async fn pg_add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()> {
        let ids = FollowUpIds::of(detail)?;
        let mut connection = self.pool().acquire().await.map_err(failed)?;
        write_follow_up_message(&mut connection, ids, message)
            .await
            .map(|_| ())
    }

    async fn pg_sync_follow_up_followers(
        &self,
        connection: &mut PgConnection,
        ids: FollowUpIds,
        record: &FormFollowUpRecord,
    ) -> StoreResult<()> {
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

            clear_stopped_follower(connection, ids.submission, &email, fid).await?;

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
            .bind(ids.project)
            .bind(ids.form)
            .bind(ids.submission)
            .bind(&email)
            .bind(is_submitter)
            .bind(encrypted_token)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *connection)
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
        .bind(ids.submission)
        .bind(&active_follower_ids)
        .execute(&mut *connection)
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
            .bind(ids.project)
            .bind(ids.form)
            .bind(ids.submission)
            .bind(&email)
            .bind(is_submitter)
            .bind(encrypted_token)
            .bind(SYSTEM_ACTOR)
            .execute(&mut *connection)
            .await
            .map_err(failed)?;
        }

        Ok(())
    }

    async fn pg_sync_follow_up_messages(
        &self,
        connection: &mut PgConnection,
        ids: FollowUpIds,
        record: &FormFollowUpRecord,
    ) -> StoreResult<()> {
        // Sync FormSubmissionMessage rows.
        let mut kept_message_ids: Vec<Uuid> = Vec::with_capacity(record.replies.len());
        for reply in &record.replies {
            kept_message_ids.push(write_follow_up_message(connection, ids, reply).await?);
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
        .bind(ids.submission)
        .bind(&kept_message_ids)
        .execute(&mut *connection)
        .await
        .map_err(failed)?;

        Ok(())
    }

    pub(super) async fn hydrate_follow_up_detail(
        &self,
        row: &PgRow,
    ) -> StoreResult<FormFollowUpDetail> {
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
            r#"SELECT "_id", "author", "createdByUserId", "formSubmissionFollowerId",
                      "authorName", "authorEmail", "message", "files", "createdAt"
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
            let follower_id: Option<Uuid> =
                mrow.try_get("formSubmissionFollowerId").map_err(failed)?;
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
            if let Some(fid) = follower_id {
                obj.insert(
                    "formSubmissionFollowerId".to_string(),
                    Value::String(fid.to_string()),
                );
            }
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

        let title = row
            .try_get::<Option<String>, _>("title")
            .ok()
            .flatten()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let status_page_id = row
            .try_get::<Option<Uuid>, _>("statusPageId")
            .ok()
            .flatten()
            .map(|u| u.to_string());

        Ok(FormFollowUpDetail {
            submission_id: submission_id.to_string(),
            record,
            followers: follower_records,
            created_at,
            title,
            status_page_id,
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
                      "title", "statusPageId",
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
                      "title", "statusPageId",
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{PlatformConfig, PlatformStore};

    #[tokio::test]
    async fn pg_forms_follow_up_lookup_covers_all_target_types_and_missing_session(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let form_id = Uuid::new_v4();
        let sub_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'FU Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("fu-proj-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "Form"
                 ("_id", "version", "projectId", "name", "shareKey", "targetType", "isEnabled", "enableFollowUps", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Follow Up Form', $3, 'Incident', true, true, NOW(), NOW())"#,
        )
        .bind(form_id)
        .bind(project_id)
        .bind(Uuid::new_v4())
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "FormSubmission"
                 ("_id", "version", "projectId", "formId", "submitterEmail", "targetType", "answers", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'user@example.test', 'CustomTarget', '[]'::jsonb, NOW(), NOW())"#,
        )
        .bind(sub_id)
        .bind(project_id)
        .bind(form_id)
        .execute(&pool)
        .await?;

        let cfg = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &cfg);

        // Non-FK custom targetType hits the `None =>` SQL branch in pg_get_follow_up!
        let fu = store
            .get_follow_up("CustomTarget", &sub_id.to_string())
            .await?;
        assert!(fu.is_some());
        if let Some(rec) = fu {
            assert_eq!(rec.form_id, form_id.to_string());
            assert_eq!(rec.submitter_email, "user@example.test");
        }

        // Missing Incident / ScheduledMaintenance / Alert follow-ups return None cleanly
        assert!(store
            .get_follow_up("Incident", &Uuid::new_v4().to_string())
            .await?
            .is_none());
        assert!(store
            .get_follow_up("ScheduledMaintenance", &Uuid::new_v4().to_string())
            .await?
            .is_none());
        assert!(store
            .get_follow_up("Alert", &Uuid::new_v4().to_string())
            .await?
            .is_none());
        // pg_upsert_follow_up: invalid UUIDs error, custom target insert + update, and Incident FK target
        let mut bad_rec = FormFollowUpRecord {
            record_id: "not-a-uuid".into(),
            record_type: "Incident".into(),
            form_id: form_id.to_string(),
            project_id: project_id.to_string(),
            submitter_email: "alice@example.test".into(),
            answers: json!({}),
            replies: Vec::new(),
            followers: std::collections::BTreeMap::new(),
            stopped_emails: std::collections::HashSet::new(),
        };
        assert!(store.upsert_follow_up(bad_rec.clone()).await.is_err());

        // Valid custom follow-up upsert (insert then update)
        let custom_rec_id = Uuid::new_v4();
        bad_rec.record_type = "CustomTarget".into();
        bad_rec.record_id = custom_rec_id.to_string();
        store.upsert_follow_up(bad_rec.clone()).await?;
        bad_rec.submitter_email = "updated@example.test".into();
        store.upsert_follow_up(bad_rec.clone()).await?;
        let reloaded = store
            .get_follow_up("CustomTarget", &custom_rec_id.to_string())
            .await?;
        assert!(reloaded.is_some());

        // Real Incident FK target upsert + hydrate_follow_up_detail
        let inc_state_id = Uuid::new_v4();
        let inc_sev_id = Uuid::new_v4();
        let inc_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isCreatedState", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Investigating', $3, '#ff0000', 1, true, NOW(), NOW())"#,
        )
        .bind(inc_state_id)
        .bind(project_id)
        .bind(format!("fu-st-{}", inc_state_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'SEV1', $3, '#ff0000', 1, NOW(), NOW())"#,
        )
        .bind(inc_sev_id)
        .bind(project_id)
        .bind(format!("fu-sev-{}", inc_sev_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug", "currentIncidentStateId", "incidentSeverityId", "declaredAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Checkout Down', $3, $4, $5, NOW(), NOW(), NOW())"#,
        )
        .bind(inc_id)
        .bind(project_id)
        .bind(format!("fu-inc-{}", inc_id.simple()))
        .bind(inc_state_id)
        .bind(inc_sev_id)
        .execute(&pool)
        .await?;
        bad_rec.record_type = "Incident".into();
        bad_rec.record_id = inc_id.to_string();
        store.upsert_follow_up(bad_rec).await?;
        let inc_fu = store.get_follow_up("Incident", &inc_id.to_string()).await?;
        assert!(inc_fu.is_some());

        assert!(store
            .find_active_form_private_user_session(
                &form_id.to_string(),
                &Uuid::new_v4().to_string(),
                &Uuid::new_v4().to_string(),
                false,
                Utc::now(),
            )
            .await?
            .is_none());
        Ok(())
    }
}
