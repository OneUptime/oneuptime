//! AI insights, security case AI, global LLMs, and chat provider queries for [`PgAiPipelinesStore`].

use super::*;
use std::sync::Arc;

use ou_db_pg::{DbError, PgService};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

use crate::insight_scan::attention::IN_FRONT_OF_PEOPLE;
use crate::pipelines::{GlobalLlmEntry, SecurityCaseAiRecord};
use crate::store::pipelines::{
    truncate_chars, AiInsightAction, AiInsightHighlightRow, AiInsightRecord, AiPipelineStore,
    SecurityCaseAiActionRecord, SecurityCaseEvidenceRecord,
};

impl PgAiPipelinesStore {
    pub(super) async fn pg_create_insight(
        &self,
        insight: AiInsightRecord,
    ) -> Result<AiInsightRecord, DbError> {
        let id = parse_uuid("insightId", &insight.id)?;
        let project_id = parse_uuid("projectId", &insight.project_id)?;
        let triage_run_id = parse_opt_uuid("triageAiRunId", insight.triage_ai_run_id.as_deref())?;
        let fix_run_id = parse_opt_uuid("fixAiRunId", insight.fix_ai_run_id.as_deref())?;
        let verdict_user = parse_opt_uuid(
            "humanVerdictByUserId",
            insight.human_verdict_by_user_id.as_deref(),
        )?;

        let sql = format!(
            r#"INSERT INTO "AIInsight" (
                   "_id", "version", "projectId", "insightType", "status", "severity",
                   "fingerprint", "title", "detailMarkdown", "serviceName", "evidence",
                   "firstSeenAt", "lastSeenAt", "occurrenceCount",
                   "triageAiRunId", "fixAiRunId", "triageSummaryMarkdown", "triageCompletedAt",
                   "humanVerdict", "humanVerdictAt", "humanVerdictByUserId", "classification",
                   "createdByActorType"
               )
               VALUES (
                   $1, 1, $2, $3, $4, $5,
                   $6, $7, $8, $9, $10,
                   $11, $12, $13,
                   $14, $15, $16, $17,
                   $18, $19, $20, $21, 'System'
               )
               RETURNING {INSIGHT_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(truncate_chars(&insight.insight_type, 100))
            .bind(truncate_chars(&insight.status, 100))
            .bind(truncate_chars(&insight.severity, 100))
            .bind(truncate_chars(&insight.fingerprint, 500))
            .bind(truncate_chars(&insight.title, 500))
            .bind(insight.detail_markdown)
            .bind(
                insight
                    .service_name
                    .as_deref()
                    .map(|s| truncate_chars(s, 500)),
            )
            .bind(insight.evidence)
            .bind(insight.first_seen_at)
            .bind(insight.last_seen_at)
            .bind(insight.occurrence_count)
            .bind(triage_run_id)
            .bind(fix_run_id)
            .bind(insight.triage_summary_markdown)
            .bind(insight.triage_completed_at)
            .bind(
                insight
                    .human_verdict
                    .as_deref()
                    .map(|v| truncate_chars(v, 100)),
            )
            .bind(insight.human_verdict_at)
            .bind(verdict_user)
            .bind(
                insight
                    .classification
                    .as_deref()
                    .map(|c| truncate_chars(c, 100)),
            )
            .fetch_one(&self.pool)
            .await
            .map_err(failed("AIInsight"))?;

        map_insight_row(&row).map_err(failed("AIInsight"))
    }

    pub(super) async fn pg_get_insight(
        &self,
        insight_id: &str,
    ) -> Result<Option<AiInsightRecord>, DbError> {
        let Some(id) = parse_lookup_uuid(insight_id) else {
            return Ok(None);
        };
        let sql = format!(
            r#"SELECT {INSIGHT_COLUMNS} FROM "AIInsight" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("AIInsight"))?;
        row.as_ref()
            .map(map_insight_row)
            .transpose()
            .map_err(failed("AIInsight"))
    }

    pub(super) async fn pg_apply_insight_action(
        &self,
        insight_id: &str,
        action: AiInsightAction,
    ) -> Result<Option<AiInsightRecord>, DbError> {
        let id = parse_uuid("insightId", insight_id)?;
        // The open state a closed insight returns to (`AIInsightService.getReopenStatus`):
        // FixOpened while an AI fix task was queued for it, else ActionRequired.
        const REOPEN_STATUS_SQL: &str =
            r#"CASE WHEN "fixAiRunId" IS NOT NULL THEN 'FixOpened' ELSE 'ActionRequired' END"#;
        let (row, unchanged_when_absent) = match action {
            AiInsightAction::Verdict { verdict, user_id } => {
                // `AIInsightService.applyHumanVerdict`: Dismissed closes the insight;
                // Confirmed leaves the status alone unless the insight was closed AS
                // Dismissed, which it reopens (the undo of a misclicked Dismiss).
                let user_uuid = parse_opt_uuid("humanVerdictByUserId", user_id.as_deref())?;
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "humanVerdict" = $1,
                           "humanVerdictAt" = CURRENT_TIMESTAMP,
                           "humanVerdictByUserId" = COALESCE($2, "humanVerdictByUserId"),
                           "status" = CASE
                               WHEN $1 = 'Dismissed' THEN 'Dismissed'
                               WHEN "status" = 'Dismissed' THEN {REOPEN_STATUS_SQL}
                               ELSE "status"
                           END,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $3
                         AND "deletedAt" IS NULL
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(truncate_chars(&verdict, 100))
                    .bind(user_uuid)
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, false)
            }
            AiInsightAction::Resolve { user_id } => {
                // `AIInsightService.resolveInsight`: resolving implies the finding was
                // real, so an insight with no verdict yet is stamped Confirmed (at, by);
                // an existing verdict is left alone. A closed insight is never resolved
                // again (a Dismissed one would trade its 30-day cooldown for 24 hours):
                // the row is returned as it is.
                let user_uuid = parse_opt_uuid("humanVerdictByUserId", user_id.as_deref())?;
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "status" = 'Resolved',
                           "humanVerdict" = COALESCE("humanVerdict", 'Confirmed'),
                           "humanVerdictAt" = CASE
                               WHEN "humanVerdict" IS NULL THEN CURRENT_TIMESTAMP
                               ELSE "humanVerdictAt"
                           END,
                           "humanVerdictByUserId" = CASE
                               WHEN "humanVerdict" IS NULL THEN $2
                               ELSE "humanVerdictByUserId"
                           END,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1
                         AND "deletedAt" IS NULL
                         AND "status" NOT IN ('Resolved', 'Dismissed')
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id)
                    .bind(user_uuid)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, true)
            }
            AiInsightAction::Reopen { as_noted } => {
                // `AIInsightService.reopenInsight`: a closed or a noted insight is in front
                // of people again, or noted where its closing is undone, and the verdict
                // that closed it is cleared (it must not count toward a detector's
                // precision). When a person brought it back stays, so its triage does not
                // set it aside and it does not end before its time, and it waits behind no
                // other insight. One in front of people is returned as it is.
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "status" = CASE
                               WHEN $2 AND "fixAiRunId" IS NULL THEN 'Detected'
                               ELSE {REOPEN_STATUS_SQL}
                           END,
                           "humanVerdict" = NULL,
                           "humanVerdictAt" = CASE WHEN NOT $2 THEN CURRENT_TIMESTAMP END,
                           "humanVerdictByUserId" = NULL,
                           "evidence" = CASE
                               WHEN jsonb_typeof("evidence") = 'object'
                               THEN "evidence" - CASE
                                   WHEN $2 THEN ARRAY['closedBecause']
                                   ELSE ARRAY['closedBecause', 'relatedTo']
                               END
                               ELSE "evidence"
                           END,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $1
                         AND "deletedAt" IS NULL
                         AND "status" IN ('Resolved', 'Dismissed', 'Detected')
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(id)
                    .bind(as_noted)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, true)
            }
            AiInsightAction::RecordTriage {
                triage_ai_run_id,
                summary_markdown,
            } => {
                let run_uuid = parse_opt_uuid("triageAiRunId", triage_ai_run_id.as_deref())?;
                let sql = format!(
                    r#"UPDATE "AIInsight"
                       SET "triageAiRunId" = COALESCE($1, "triageAiRunId"),
                           "triageSummaryMarkdown" = $2,
                           "triageCompletedAt" = CURRENT_TIMESTAMP,
                           "version" = "version" + 1,
                           "updatedAt" = CURRENT_TIMESTAMP
                       WHERE "_id" = $3
                         AND "deletedAt" IS NULL
                       RETURNING {INSIGHT_COLUMNS}"#
                );
                let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(run_uuid)
                    .bind(summary_markdown)
                    .bind(id)
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(failed("AIInsight"))?;
                (row, false)
            }
        };

        if row.is_none() && unchanged_when_absent {
            // A transition the row's status does not allow changed nothing: say how it is.
            return self.get_insight(insight_id).await;
        }

        row.as_ref()
            .map(map_insight_row)
            .transpose()
            .map_err(failed("AIInsight"))
    }

    pub(super) async fn pg_list_asking_insights(
        &self,
        project_id: &str,
        caller: Option<&ou_db_pg::InteractionProps>,
        limit: u32,
    ) -> Result<Vec<AiInsightHighlightRow>, DbError> {
        let project_uuid = parse_uuid("projectId", project_id)?;
        if let (Some(service), Some(props)) = (self.service.as_ref(), caller) {
            // Under the caller's own props (`AIInsightService.findBy`): the read ACL and the
            // owned-through-service scope decide which insights they may see.
            let table = ou_db_pg::find_table("AIInsight")
                .ok_or_else(|| DbError::Database("AIInsight is not a known table".to_string()))?;
            let mut query = serde_json::Map::new();
            query.insert("projectId".to_string(), json!(project_uuid.to_string()));
            query.insert(
                "status".to_string(),
                json!({ "_type": "Includes", "value": IN_FRONT_OF_PEOPLE }),
            );
            let mut select = serde_json::Map::new();
            for column in [
                "_id",
                "title",
                "insightType",
                "severity",
                "serviceName",
                "telemetryServiceId",
                "resourceId",
                "occurrenceCount",
                "firstSeenAt",
                "lastSeenAt",
                "triageSummaryMarkdown",
            ] {
                select.insert(column.to_string(), Value::Bool(true));
            }
            // One column alone: a JSON object does not keep the order of two, and every sort
            // ends with the ID by itself.
            let mut sort = serde_json::Map::new();
            sort.insert("lastSeenAt".to_string(), json!("DESC"));
            let found = service
                .find_by(
                    table,
                    query,
                    Some(&select),
                    Some(&sort),
                    0,
                    limit,
                    props,
                    false,
                )
                .await?;
            return Ok(found
                .rows
                .iter()
                .filter_map(highlight_row_of_json)
                .collect());
        }

        let rows = sqlx::query(
            r#"SELECT "_id", "title", "insightType", "severity", "serviceName",
                      "telemetryServiceId", "resourceId", "occurrenceCount", "firstSeenAt",
                      "lastSeenAt", "triageSummaryMarkdown"
               FROM "AIInsight"
               WHERE "projectId" = $1
                 AND "status" = ANY($2)
                 AND "deletedAt" IS NULL
               ORDER BY "lastSeenAt" DESC, "_id" ASC
               LIMIT $3"#,
        )
        .bind(project_uuid)
        .bind(&IN_FRONT_OF_PEOPLE[..])
        .bind(i64::from(limit))
        .fetch_all(&self.pool)
        .await
        .map_err(failed("AIInsight"))?;
        rows.iter()
            .map(|row| -> Result<AiInsightHighlightRow, sqlx::Error> {
                Ok(AiInsightHighlightRow {
                    id: row.try_get::<Uuid, _>("_id")?.to_string(),
                    title: row.try_get("title")?,
                    insight_type: row.try_get("insightType")?,
                    severity: row.try_get("severity")?,
                    service_name: row.try_get("serviceName")?,
                    telemetry_service_id: opt_uuid_str(row.try_get("telemetryServiceId")?),
                    resource_id: opt_uuid_str(row.try_get("resourceId")?),
                    occurrence_count: row
                        .try_get::<Option<i32>, _>("occurrenceCount")?
                        .map(i64::from),
                    first_seen_at: row.try_get("firstSeenAt")?,
                    last_seen_at: row.try_get("lastSeenAt")?,
                    triage_summary_markdown: row.try_get("triageSummaryMarkdown")?,
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed("AIInsight"))
    }

    pub(super) async fn pg_record_security_case_triage(
        &self,
        case_id: &str,
        project_id: &str,
        triage_summary: &str,
        ai_verdict: Option<&str>,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        let case_uuid = parse_uuid("caseId", case_id)?;
        let project_uuid = parse_uuid("projectId", project_id)?;
        let row = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiTriageReport" = $1,
                   "aiTriagedAt" = CURRENT_TIMESTAMP,
                   "aiVerdict" = COALESCE($2, "aiVerdict"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $3
                 AND "projectId" = $4
                 AND "deletedAt" IS NULL
               RETURNING "_id", "projectId", "aiTriageReport",
                         "aiResponseState", "aiHandOffReason", "aiHoldOutcome""#,
        )
        .bind(triage_summary)
        .bind(ai_verdict.map(|v| truncate_chars(v, 100)))
        .bind(case_uuid)
        .bind(project_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let actions = self.load_security_case_actions_map(case_uuid).await?;
        let response_state: Option<String> = row
            .try_get("aiResponseState")
            .map_err(failed("SecurityCase"))?;
        let hand_off: Option<String> = row
            .try_get("aiHandOffReason")
            .map_err(failed("SecurityCase"))?;
        let hold_outcome: Option<String> = row
            .try_get("aiHoldOutcome")
            .map_err(failed("SecurityCase"))?;
        Ok(Some(SecurityCaseAiRecord {
            case_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            triage_summary: row
                .try_get::<Option<String>, _>("aiTriageReport")
                .map_err(failed("SecurityCase"))?
                .unwrap_or_default(),
            actions,
            taken_over: response_state.as_deref() == Some("HandedToPeople")
                && hand_off.as_deref() == Some("TakenOver")
                || hold_outcome.as_deref() == Some("TakenByPerson"),
            paged: hold_outcome.as_deref() == Some("PageNow"),
        }))
    }

    pub(super) async fn pg_get_security_case_ai(
        &self,
        case_id: &str,
    ) -> Result<Option<SecurityCaseAiRecord>, DbError> {
        let Some(case_uuid) = parse_lookup_uuid(case_id) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"SELECT "_id", "projectId", "aiTriageReport",
                      "aiResponseState", "aiHandOffReason", "aiHoldOutcome"
               FROM "SecurityCase"
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL"#,
        )
        .bind(case_uuid)
        .fetch_optional(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;

        let Some(row) = row else {
            return Ok(None);
        };
        let actions = self.load_security_case_actions_map(case_uuid).await?;
        let response_state: Option<String> = row
            .try_get("aiResponseState")
            .map_err(failed("SecurityCase"))?;
        let hand_off: Option<String> = row
            .try_get("aiHandOffReason")
            .map_err(failed("SecurityCase"))?;
        let hold_outcome: Option<String> = row
            .try_get("aiHoldOutcome")
            .map_err(failed("SecurityCase"))?;
        Ok(Some(SecurityCaseAiRecord {
            case_id: row
                .try_get::<Uuid, _>("_id")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            project_id: row
                .try_get::<Uuid, _>("projectId")
                .map_err(failed("SecurityCase"))?
                .to_string(),
            triage_summary: row
                .try_get::<Option<String>, _>("aiTriageReport")
                .map_err(failed("SecurityCase"))?
                .unwrap_or_default(),
            actions,
            taken_over: response_state.as_deref() == Some("HandedToPeople")
                && hand_off.as_deref() == Some("TakenOver")
                || hold_outcome.as_deref() == Some("TakenByPerson"),
            paged: hold_outcome.as_deref() == Some("PageNow"),
        }))
    }

    pub(super) async fn pg_add_security_case_evidence(
        &self,
        evidence: SecurityCaseEvidenceRecord,
    ) -> Result<SecurityCaseEvidenceRecord, DbError> {
        let id = parse_uuid("evidenceId", &evidence.id)?;
        let project_id = parse_uuid("projectId", &evidence.project_id)?;
        let case_id = parse_uuid("securityCaseId", &evidence.security_case_id)?;
        let row = sqlx::query(
            r#"INSERT INTO "SecurityCaseEvidence" (
                   "_id", "version", "projectId", "securityCaseId",
                   "kind", "name", "description", "url",
                   "eventUid", "eventTime", "eventSnapshot", "createdByActorType"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'System')
               RETURNING "_id", "projectId", "securityCaseId", "kind", "name",
                         "description", "url", "eventUid", "eventTime",
                         "eventSnapshot", "createdAt""#,
        )
        .bind(id)
        .bind(project_id)
        .bind(case_id)
        .bind(truncate_chars(&evidence.kind, 100))
        .bind(truncate_chars(&evidence.name, 500))
        .bind(evidence.description)
        .bind(evidence.url)
        .bind(
            evidence
                .event_uid
                .as_deref()
                .map(|s| truncate_chars(s, 500)),
        )
        .bind(evidence.event_time)
        .bind(evidence.event_snapshot)
        .fetch_one(&self.pool)
        .await
        .map_err(failed("SecurityCaseEvidence"))?;

        map_security_evidence_row(&row).map_err(failed("SecurityCaseEvidence"))
    }

    pub(super) async fn pg_list_security_case_evidence(
        &self,
        case_id: &str,
    ) -> Result<Vec<SecurityCaseEvidenceRecord>, DbError> {
        let Some(case_uuid) = parse_lookup_uuid(case_id) else {
            return Ok(Vec::new());
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "securityCaseId", "kind", "name",
                      "description", "url", "eventUid", "eventTime",
                      "eventSnapshot", "createdAt"
               FROM "SecurityCaseEvidence"
               WHERE "securityCaseId" = $1
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" ASC"#,
        )
        .bind(case_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("SecurityCaseEvidence"))?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_security_evidence_row(row).map_err(failed("SecurityCaseEvidence"))?);
        }
        Ok(list)
    }

    pub(super) async fn pg_take_over_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let case_uuid = parse_uuid("caseId", case_id)?;
        let user_uuid = parse_opt_uuid("userId", user_id)?;
        let res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiResponseState" = 'HandedToPeople',
                   "aiHandOffReason" = 'TakenOver',
                   "aiHoldOutcome" = 'TakenByPerson',
                   "aiHoldEndedAt" = COALESCE("aiHoldEndedAt", CURRENT_TIMESTAMP),
                   "aiHoldEndedByUserId" = COALESCE($1, "aiHoldEndedByUserId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .bind(case_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_page_now_security_case(
        &self,
        case_id: &str,
        user_id: Option<&str>,
    ) -> Result<bool, DbError> {
        let case_uuid = parse_uuid("caseId", case_id)?;
        let user_uuid = parse_opt_uuid("userId", user_id)?;
        let res = sqlx::query(
            r#"UPDATE "SecurityCase"
               SET "aiHoldOutcome" = 'PageNow',
                   "aiHoldEndedAt" = COALESCE("aiHoldEndedAt", CURRENT_TIMESTAMP),
                   "aiHoldEndedByUserId" = COALESCE($1, "aiHoldEndedByUserId"),
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(user_uuid)
        .bind(case_uuid)
        .execute(&self.pool)
        .await
        .map_err(failed("SecurityCase"))?;
        Ok(res.rows_affected() > 0)
    }

    pub(super) async fn pg_create_security_case_ai_action(
        &self,
        action: SecurityCaseAiActionRecord,
    ) -> Result<SecurityCaseAiActionRecord, DbError> {
        let id = parse_uuid("actionId", &action.id)?;
        let project_id = parse_uuid("projectId", &action.project_id)?;
        let case_id = parse_uuid("securityCaseId", &action.security_case_id)?;
        let ai_run_id = parse_opt_uuid("aiRunId", action.ai_run_id.as_deref())?;
        let decided_by = parse_opt_uuid("decidedByUserId", action.decided_by_user_id.as_deref())?;

        let sql = format!(
            r#"INSERT INTO "SecurityCaseAiAction" (
                   "_id", "version", "projectId", "securityCaseId", "aiRunId",
                   "kind", "area", "mode", "status", "reason",
                   "stepKey", "target", "evidence", "report",
                   "askedAt", "decidedAt", "decidedByUserId", "doneAt", "createdByActorType"
               )
               VALUES (
                   $1, 1, $2, $3, $4,
                   $5, $6, $7, $8, $9,
                   $10, $11, $12, $13,
                   $14, $15, $16, $17, 'System'
               )
               RETURNING {SECURITY_ACTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(id)
            .bind(project_id)
            .bind(case_id)
            .bind(ai_run_id)
            .bind(truncate_chars(&action.kind, 100))
            .bind(action.area.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(action.mode.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(truncate_chars(&action.status, 100))
            .bind(truncate_chars(&action.reason, 100))
            .bind(action.step_key.as_deref().map(|s| truncate_chars(s, 100)))
            .bind(action.target.as_deref().map(|s| truncate_chars(s, 500)))
            .bind(action.evidence)
            .bind(action.report)
            .bind(action.asked_at)
            .bind(action.decided_at)
            .bind(decided_by)
            .bind(action.done_at)
            .fetch_one(&self.pool)
            .await
            .map_err(failed("SecurityCaseAiAction"))?;

        map_security_action_row(&row).map_err(failed("SecurityCaseAiAction"))
    }

    pub(super) async fn pg_decide_security_case_ai_action(
        &self,
        case_id: &str,
        action_id: &str,
        decision: &str,
        user_id: Option<&str>,
    ) -> Result<Option<SecurityCaseAiActionRecord>, DbError> {
        if !matches!(decision, "approve" | "reject") {
            return Err(DbError::BadData(
                "decision must be 'approve' or 'reject'".to_string(),
            ));
        }
        let case_uuid = parse_uuid("caseId", case_id)?;
        let action_uuid = parse_uuid("actionId", action_id)?;
        let user_uuid = parse_opt_uuid("decidedByUserId", user_id)?;
        let (status, reason, mark_done) = if decision == "approve" {
            ("Done", "Approved", true)
        } else {
            ("Declined", "DeclinedByPerson", false)
        };
        let sql = format!(
            r#"UPDATE "SecurityCaseAiAction"
               SET "status" = $1,
                   "reason" = $2,
                   "decidedAt" = CURRENT_TIMESTAMP,
                   "decidedByUserId" = COALESCE($3, "decidedByUserId"),
                   "doneAt" = CASE WHEN $4 THEN COALESCE("doneAt", CURRENT_TIMESTAMP) ELSE "doneAt" END,
                   "version" = "version" + 1,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $5
                 AND "securityCaseId" = $6
                 AND "deletedAt" IS NULL
               RETURNING {SECURITY_ACTION_COLUMNS}"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(status)
            .bind(reason)
            .bind(user_uuid)
            .bind(mark_done)
            .bind(action_uuid)
            .bind(case_uuid)
            .fetch_optional(&self.pool)
            .await
            .map_err(failed("SecurityCaseAiAction"))?;

        row.as_ref()
            .map(map_security_action_row)
            .transpose()
            .map_err(failed("SecurityCaseAiAction"))
    }

    pub(super) async fn pg_list_global_llms(&self) -> Result<Vec<GlobalLlmEntry>, DbError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "llmType", "modelName", "isDefault"
               FROM "LlmProvider"
               WHERE "isGlobalLlm" = true
                 AND "projectId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "isDefault" DESC, "createdAt" DESC"#,
        )
        .fetch_all(&self.pool)
        .await
        .map_err(failed("LlmProvider"))?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_global_llm_row(row).map_err(failed("LlmProvider"))?);
        }
        Ok(list)
    }

    pub(super) async fn pg_list_chat_providers(
        &self,
        project_id: Option<&str>,
    ) -> Result<Vec<GlobalLlmEntry>, DbError> {
        let Some(project_uuid) = project_id.and_then(parse_lookup_uuid) else {
            return self.list_global_llms().await;
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "llmType", "modelName", "isDefault"
               FROM "LlmProvider"
               WHERE (
                   "projectId" = $1
                   OR ("projectId" IS NULL AND "isGlobalLlm" = true)
               )
                 AND "deletedAt" IS NULL
               ORDER BY ("projectId" IS NULL) ASC, "isDefault" DESC, "name" ASC"#,
        )
        .bind(project_uuid)
        .fetch_all(&self.pool)
        .await
        .map_err(failed("LlmProvider"))?;

        let mut list = Vec::with_capacity(rows.len());
        for row in &rows {
            list.push(map_global_llm_row(row).map_err(failed("LlmProvider"))?);
        }
        Ok(list)
    }

    pub(super) fn pg_pg_pool(&self) -> Option<&sqlx::PgPool> {
        Some(&self.pool)
    }

    pub(super) fn pg_pg_service(&self) -> Option<Arc<PgService>> {
        self.service.clone()
    }

    pub(super) fn pg_encryption_keys(&self) -> Option<(&str, Option<&str>)> {
        Some((
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        ))
    }
}

#[cfg(test)]
#[path = "insights_and_security_tests.rs"]
mod coverage_tests;
