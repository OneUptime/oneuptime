//! PostgreSQL persistence for Form Follow-Ups, Security Cases, Security Playbook Runs,
//! and Security Blocklist Feeds.

mod security;

use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::state::{
    ActiveFormPrivateUserSession, FormFollowUpDetail, FormFollowUpRecord, FormFollowerRecord,
    FormSecuritySettings, StoreResult, VisitorRequest, VisitorRequests,
};
use chrono::{DateTime, Utc};
use ou_db_pg::Slug;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, Row};
use std::collections::BTreeMap;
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

/// What the submission in `row` created: its type (`or_type` where none is stored), and its id -
/// the submission's own where it names no record.
fn created_record(row: &PgRow, or_type: &str) -> StoreResult<(String, Uuid)> {
    let record_type = row
        .try_get::<Option<String>, _>("targetType")
        .map_err(failed)?
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| or_type.to_string());
    let record: Option<Uuid> =
        match follow_up_target_table_and_column(&canonical_follow_up_type(&record_type)) {
            Some((_, column)) => row.try_get(column).map_err(failed)?,
            None => None,
        };
    let record_id = match record {
        Some(id) => id,
        None => row.try_get("_id").map_err(failed)?,
    };
    Ok((record_type, record_id))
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

const USER_ACTOR: &str = "User";

fn follow_up_actor_type(raw_staff_id: Option<Uuid>) -> &'static str {
    if raw_staff_id.is_some() {
        USER_ACTOR
    } else {
        SYSTEM_ACTOR
    }
}

/// Adds one message to the conversation of `ids`' submission.
async fn add_follow_up_message(
    connection: &mut PgConnection,
    ids: FollowUpIds,
    reply: &Value,
) -> StoreResult<()> {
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
           VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, 1, $12, $13, now())"#,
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
    .bind(follow_up_actor_type(raw_staff_id))
    .bind(created_at)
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
        let (record_type, record_id) = created_record(&row, &canonical)?;

        let follower_rows = sqlx::query(
            r#"SELECT "_id", "email"
               FROM "FormSubmissionFollower"
               WHERE "formSubmissionId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(submission_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut followers = BTreeMap::new();
        for frow in &follower_rows {
            let fid = id_text(frow, "_id").map_err(failed)?;
            followers.insert(fid, frow.try_get("email").map_err(failed)?);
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
            record_id: record_id.to_string(),
            record_type,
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
        }))
    }

    /// Keeps what a submission makes: its own row, and those of who follows it and of what was
    /// written with it. It only adds rows. What comes later is written one row at a time below,
    /// since others write to the same conversation.
    pub(crate) async fn pg_create_follow_up(&self, record: FormFollowUpRecord) -> StoreResult<()> {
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

        let ids = FollowUpIds {
            project: project_uuid,
            form: form_uuid,
            // One that created no record is found by the id it was given.
            submission: if target_exists {
                Uuid::new_v4()
            } else {
                rec_uuid
            },
        };
        let submitter_email = truncate_chars(&record.submitter_email, 100);
        let submitter_opt = (!submitter_email.is_empty()).then_some(submitter_email.as_str());

        sqlx::query(
            r#"INSERT INTO "FormSubmission" (
                   "_id", "projectId", "formId", "answers", "submitterEmail", "targetType",
                   "incidentId", "scheduledMaintenanceId", "alertId",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, 1, $10, now(), now())"#,
        )
        .bind(ids.submission)
        .bind(ids.project)
        .bind(ids.form)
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

        for (id, email) in &record.followers {
            let follower = FormFollowerRecord {
                id: id.clone(),
                email: email.clone(),
                name: None,
                is_submitter: email.eq_ignore_ascii_case(&record.submitter_email),
                access_token: Some(ou_crypto::generate_password_salt()),
                created_at: Utc::now(),
            };
            self.insert_follower(&mut tx, ids, &follower).await?;
        }
        for message in &record.replies {
            add_follow_up_message(&mut tx, ids, message).await?;
        }
        tx.commit().await.map_err(failed)
    }

    /// Adds one follower's row, their access token included.
    async fn insert_follower(
        &self,
        connection: &mut PgConnection,
        ids: FollowUpIds,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        let follower_id = id_of(&follower.id).ok_or_else(not_follow_up_ids)?;
        let name = follower
            .name
            .as_deref()
            .map(|name| truncate_chars(name, 100));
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
        .bind(truncate_chars(follower.email.trim(), 100))
        .bind(name)
        .bind(follower.is_submitter)
        .bind(self.encrypted(follower.access_token.as_deref().unwrap_or_default()))
        .bind(SYSTEM_ACTOR)
        .execute(connection)
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Adds one follower's row, and touches nobody else's.
    pub(crate) async fn pg_add_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        let ids = FollowUpIds::of(detail)?;
        let mut connection = self.pool().acquire().await.map_err(failed)?;
        self.insert_follower(&mut connection, ids, follower).await
    }

    /// Takes one follower's row away, their address with it, and touches nobody else's. What they
    /// wrote stays in the conversation, under their name.
    pub(crate) async fn pg_remove_follow_up_follower(
        &self,
        detail: &FormFollowUpDetail,
        follower: &FormFollowerRecord,
    ) -> StoreResult<()> {
        let ids = FollowUpIds::of(detail)?;
        let follower_id = id_of(&follower.id).ok_or_else(not_follow_up_ids)?;
        sqlx::query(
            r#"DELETE FROM "FormSubmissionFollower"
               WHERE "_id" = $1 AND "formSubmissionId" = $2"#,
        )
        .bind(follower_id)
        .bind(ids.submission)
        .execute(self.pool())
        .await
        .map_err(failed)?;
        Ok(())
    }

    /// Adds one message's row, and touches no other message.
    pub(crate) async fn pg_add_follow_up_message(
        &self,
        detail: &FormFollowUpDetail,
        message: &Value,
    ) -> StoreResult<()> {
        let ids = FollowUpIds::of(detail)?;
        let mut connection = self.pool().acquire().await.map_err(failed)?;
        add_follow_up_message(&mut connection, ids, message).await
    }

    pub(super) async fn hydrate_follow_up_detail(
        &self,
        row: &PgRow,
    ) -> StoreResult<FormFollowUpDetail> {
        let submission_id: Uuid = row.try_get("_id").map_err(failed)?;
        let (record_type, record_id) = created_record(row, "Incident")?;
        let created_at: DateTime<Utc> = row.try_get("createdAt").map_err(failed)?;

        let follower_rows = sqlx::query(
            r#"SELECT "_id", "email", "name", "isSubmitter", "accessToken", "createdAt"
               FROM "FormSubmissionFollower"
               WHERE "formSubmissionId" = $1 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC, "_id" ASC"#,
        )
        .bind(submission_id)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;

        let mut followers_map = BTreeMap::new();
        let mut follower_records = Vec::with_capacity(follower_rows.len());
        for frow in &follower_rows {
            let fid = id_text(frow, "_id").map_err(failed)?;
            let email: String = frow.try_get("email").map_err(failed)?;
            let raw_token: Option<String> = frow.try_get("accessToken").map_err(failed)?;
            followers_map.insert(fid.clone(), email.clone());
            follower_records.push(FormFollowerRecord {
                id: fid,
                email,
                name: frow.try_get("name").map_err(failed)?,
                is_submitter: frow.try_get("isSubmitter").map_err(failed)?,
                access_token: raw_token.map(|t| self.decrypted(t)),
                created_at: frow.try_get("createdAt").map_err(failed)?,
            });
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
            record_id: record_id.to_string(),
            record_type,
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

    /// Asks for the requests themselves (`FormFollowUp.getMyRequests`): among all that a form
    /// takes, the few of one visitor may be far down.
    pub(crate) async fn pg_list_requests_of_visitor(
        &self,
        form_id: &str,
        email: &str,
        all: bool,
    ) -> StoreResult<VisitorRequests> {
        let Some(form) = id_of(form_id) else {
            return Ok(VisitorRequests::default());
        };
        // As followers are stored.
        let email = email.trim().to_ascii_lowercase();
        // One more than is shown tells that there are older ones.
        let read = i64::from(VisitorRequest::LISTED) + 1;
        let mut listed: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT request."_id"
               FROM "FormSubmissionFollower" follower
               JOIN "FormSubmission" request ON request."_id" = follower."formSubmissionId"
               WHERE follower."formId" = $1 AND follower."email" = $3
                 AND follower."deletedAt" IS NULL AND request."deletedAt" IS NULL
               ORDER BY follower."createdAt" DESC, follower."_id" DESC
               LIMIT $2"#,
        )
        .bind(form)
        .bind(read)
        .bind(&email)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        if all {
            let mut newest: Vec<Uuid> = sqlx::query_scalar(
                r#"SELECT "_id" FROM "FormSubmission"
                   WHERE "formId" = $1 AND "deletedAt" IS NULL
                   ORDER BY "createdAt" DESC, "_id" DESC
                   LIMIT $2"#,
            )
            .bind(form)
            .bind(read)
            .fetch_all(self.pool())
            .await
            .map_err(failed)?;
            newest.retain(|request| !listed.contains(request));
            listed.append(&mut newest);
        }
        let has_older = listed.len() > usize::from(VisitorRequest::LISTED);
        listed.truncate(usize::from(VisitorRequest::LISTED));
        let rows = sqlx::query(
            r#"SELECT request."_id", request."title", request."answers", request."targetType",
                      request."incidentId", request."scheduledMaintenanceId", request."alertId",
                      request."createdAt",
                      COALESCE((
                          SELECT MAX(message."createdAt") FROM "FormSubmissionMessage" message
                          WHERE message."formSubmissionId" = request."_id"
                            AND message."deletedAt" IS NULL
                      ), request."createdAt") AS "lastActivityAt",
                      EXISTS (
                          SELECT 1 FROM "FormSubmissionFollower" follower
                          WHERE follower."formSubmissionId" = request."_id"
                            AND follower."email" = $3 AND follower."deletedAt" IS NULL
                      ) AS "isFollowing"
               FROM "FormSubmission" request
               WHERE request."_id" = ANY($1) AND request."formId" = $2
                 AND request."deletedAt" IS NULL"#,
        )
        .bind(&listed)
        .bind(form)
        .bind(&email)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let shown: StoreResult<Vec<VisitorRequest>> = rows
            .iter()
            .map(|row| {
                let (record_type, record_id) = created_record(row, "Incident")?;
                let answers: Option<Value> = row.try_get("answers").map_err(failed)?;
                Ok(VisitorRequest {
                    submission_id: id_text(row, "_id").map_err(failed)?,
                    record_type,
                    record_id: record_id.to_string(),
                    title: row.try_get("title").map_err(failed)?,
                    answers: answers.unwrap_or_else(|| json!({})),
                    created_at: row.try_get("createdAt").map_err(failed)?,
                    last_activity_at: row.try_get("lastActivityAt").map_err(failed)?,
                    is_following: row.try_get("isFollowing").map_err(failed)?,
                })
            })
            .collect();
        Ok(VisitorRequests {
            shown: shown?,
            has_older,
        })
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
        // pg_create_follow_up: invalid UUIDs error, custom target, and Incident FK target
        let mut bad_rec = FormFollowUpRecord {
            record_id: "not-a-uuid".into(),
            record_type: "Incident".into(),
            form_id: form_id.to_string(),
            project_id: project_id.to_string(),
            submitter_email: "alice@example.test".into(),
            answers: json!({}),
            replies: Vec::new(),
            followers: std::collections::BTreeMap::new(),
        };
        assert!(store.create_follow_up(bad_rec.clone()).await.is_err());

        // A custom follow-up is written once: written again, it changes nothing.
        let custom_rec_id = Uuid::new_v4();
        bad_rec.record_type = "CustomTarget".into();
        bad_rec.record_id = custom_rec_id.to_string();
        store.create_follow_up(bad_rec.clone()).await?;
        bad_rec.submitter_email = "updated@example.test".into();
        assert!(store.create_follow_up(bad_rec.clone()).await.is_err());
        let reloaded = store
            .get_follow_up("CustomTarget", &custom_rec_id.to_string())
            .await?;
        assert_eq!(
            reloaded.map(|record| record.submitter_email).as_deref(),
            Some("alice@example.test")
        );

        // Real Incident FK target + hydrate_follow_up_detail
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
        store.create_follow_up(bad_rec).await?;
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

    #[test]
    fn follow_up_actor_type_distinguishes_staff_and_requester() {
        assert_eq!(follow_up_actor_type(Some(Uuid::new_v4())), "User");
        assert_eq!(follow_up_actor_type(None), "System");
    }
}
