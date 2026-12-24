//! PostgreSQL persistence for Security Cases, Playbook Runs, and Blocklist Feeds.

use super::*;
use crate::pg_store::{failed, id_of, id_text, PgPlatformStore, SYSTEM_ACTOR};
use crate::security_blocklist_reconciler::types::entry_comment;
use crate::security_data::{blocklist_feed_entries, BLOCKLIST_FEED_MAX_ENTRIES};
use crate::state::{
    PlaybookRunStatus, PlaybookStepResult, PlaybookStepTarget, SecurityBlocklistFeedRecord,
    SecurityCaseRecord, SecurityPlaybookRunRecord, StoreResult,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{Postgres, Row, Transaction};
use std::collections::{BTreeMap, HashSet};
use uuid::Uuid;

// ============================================================================
// Security Cases
// ============================================================================

pub(super) async fn resolve_or_create_case_status(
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

pub(super) async fn resolve_or_create_case_priority(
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

pub(super) const SECURITY_CASE_SELECT: &str = r#"
    SELECT c."_id", c."projectId", c."title", c."incidentId",
           c."aiVerdict", c."aiTriagedAt", c."aiResponseState",
           st."name" AS "statusName",
           pr."name" AS "priorityName"
    FROM "SecurityCase" c
    LEFT JOIN "SecurityCaseStatus" st ON st."_id" = c."securityCaseStatusId"
    LEFT JOIN "SecurityCasePriority" pr ON pr."_id" = c."securityCasePriorityId"
"#;

impl PgPlatformStore {
    pub(super) async fn hydrate_security_case(
        &self,
        row: &PgRow,
    ) -> Result<SecurityCaseRecord, sqlx::Error> {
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
               LEFT JOIN "File" f
                 ON f."_id" = e."fileId"
                AND f."projectId" = e."projectId"
                AND f."deletedAt" IS NULL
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

        pg_sync_security_case_evidence_files(
            &mut tx,
            project_uuid,
            case_uuid,
            &record.evidence_files,
        )
        .await?;
        pg_sync_security_case_attached_events(
            &mut tx,
            project_uuid,
            case_uuid,
            &record.attached_events,
        )
        .await?;

        tx.commit().await.map_err(failed)
    }
}

async fn pg_sync_security_case_evidence_files(
    tx: &mut Transaction<'_, Postgres>,
    project_uuid: Uuid,
    case_uuid: Uuid,
    evidence_files: &BTreeMap<String, (String, Vec<u8>)>,
) -> StoreResult<()> {
    // Sync evidence files (File + SecurityCaseEvidence kind = 'File').
    let mut kept_file_evidence_ids: Vec<Uuid> = Vec::with_capacity(evidence_files.len());
    for (ev_key, (file_name, bytes)) in evidence_files {
        let parsed_ev_uuid = id_of(ev_key);
        let existing: Option<(Uuid, Option<Uuid>)> = if let Some(euuid) = parsed_ev_uuid {
            sqlx::query_as(
                r#"SELECT "_id", "fileId" FROM "SecurityCaseEvidence"
                   WHERE "_id" = $1 AND "securityCaseId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(euuid)
            .bind(case_uuid)
            .fetch_optional(&mut **tx)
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
            .fetch_optional(&mut **tx)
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
        .execute(&mut **tx)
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
        .execute(&mut **tx)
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
    .execute(&mut **tx)
    .await
    .map_err(failed)?;

    Ok(())
}

async fn pg_sync_security_case_attached_events(
    tx: &mut Transaction<'_, Postgres>,
    project_uuid: Uuid,
    case_uuid: Uuid,
    attached_events: &[Value],
) -> StoreResult<()> {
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
    .fetch_all(&mut **tx)
    .await
    .map_err(failed)?;

    if existing_events != attached_events {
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
        .execute(&mut **tx)
        .await
        .map_err(failed)?;

        for event in attached_events {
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
            .execute(&mut **tx)
            .await
            .map_err(failed)?;
        }
    }

    Ok(())
}

// ============================================================================
// Security Playbook Runs
// ============================================================================

pub(super) fn playbook_status_to_db(status: PlaybookRunStatus) -> &'static str {
    match status {
        PlaybookRunStatus::Queued => "Queued",
        PlaybookRunStatus::Running => "Running",
        PlaybookRunStatus::WaitingForApproval => "Waiting for Approval",
        PlaybookRunStatus::Completed => "Succeeded",
        PlaybookRunStatus::Failed => "Failed",
        PlaybookRunStatus::Rejected => "Cancelled",
    }
}

pub(super) fn expected_playbook_db_statuses(status: PlaybookRunStatus) -> Vec<&'static str> {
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

pub(super) fn parse_playbook_status(raw: &str) -> PlaybookRunStatus {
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

pub(super) fn is_terminal_playbook_status(status: PlaybookRunStatus) -> bool {
    matches!(
        status,
        PlaybookRunStatus::Completed | PlaybookRunStatus::Failed | PlaybookRunStatus::Rejected
    )
}

pub(super) fn encode_playbook_step_results(record: &SecurityPlaybookRunRecord) -> Value {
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

pub(super) fn parse_step_result_item(val: &Value, fallback_index: usize) -> PlaybookStepResult {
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

pub(super) fn decode_playbook_step_results(
    val: Option<Value>,
) -> (Vec<PlaybookStepResult>, Option<String>) {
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

        let blocks: Vec<(String, Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
            r#"SELECT b."value", c."caseNumberWithPrefix", b."expiresAt"
               FROM "SecurityBlock" AS b
               LEFT JOIN "SecurityCase" AS c ON c."_id" = b."securityCaseId" AND c."deletedAt" IS NULL
               WHERE b."projectId" = $1
                 AND b."deletedAt" IS NULL
                 AND b."state" = 'Active'
                 AND b."indicatorType" IN ('IpAddress', 'IpRange', 'Cidr')
                 AND (b."expiresAt" IS NULL OR b."expiresAt" > now())
                 AND (
                     b."action" = 'Block'
                     OR (b."action" = 'Challenge' AND b."challengeFallsBackToBlock" = true)
                 )
               ORDER BY b."createdAt" ASC, b."_id" ASC
               LIMIT $2"#,
        )
        .bind(project_uuid)
        .bind(BLOCKLIST_FEED_MAX_ENTRIES)
        .fetch_all(self.pool())
        .await
        .map_err(failed)?;
        let entries =
            blocklist_feed_entries(blocks.into_iter().map(|(value, case_number, expires_at)| {
                (value, entry_comment(case_number.as_deref(), expires_at))
            }));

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
