//! What a security case's Response Plan is built from, read in one place for whoever needs the
//! plan: OneUptime's checks of its steps ([`super::runner`]) and OneUptime AI's look at the case
//! ([`crate::security_case_ai_look`]).

use crate::security_case_context::matches::{build_case_matches, SecurityCaseMatchesJson};
use crate::security_case_step_checks::response_plan::{
    is_security_case_taken, read_playbook_runs, ResponsePlanAiInput, ResponsePlanInput,
    ResponsePlaybook, ResponseStepCheck, ResponseTask, SecurityCaseStage,
};
use crate::security_case_step_checks::types::{
    read_step_check_evidence, SecurityCaseStepCheckState,
};
use crate::security_case_values::{
    CaseValues, ACKNOWLEDGED_STATUS, CLOSED_STATUS, CONTAINED_STATUS,
};
use crate::security_signals::entities::{read_security_entities, SecurityEntity};
use chrono::{DateTime, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{InteractionProps, PgService};
use ou_model_hooks::feed::member_name;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// A case, as its checks and OneUptime AI's look read it.
#[derive(Debug, Clone)]
pub(crate) struct CaseRecord {
    pub(crate) id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) grouping_key: String,
    /// `SC-12`, as the project numbers its cases.
    pub(crate) number: String,
    pub(crate) title: String,
    pub(crate) status_id: Option<Uuid>,
    pub(crate) priority_id: Option<Uuid>,
    pub(crate) entities: Option<Value>,
    pub(crate) mitre_tactics: Vec<String>,
    pub(crate) mitre_techniques: Vec<String>,
    pub(crate) assigned_to_user_id: Option<Uuid>,
    pub(crate) incident_id: Option<Uuid>,
    pub(crate) detection_count: i32,
    pub(crate) created_at: DateTime<Utc>,
    pub(crate) first_detected_at: Option<DateTime<Utc>>,
    pub(crate) last_detected_at: Option<DateTime<Utc>>,
    pub(crate) closed_at: Option<DateTime<Utc>>,
    pub(crate) next_step_check_at: Option<DateTime<Utc>>,
    /// What OneUptime AI's triage made of the case.
    pub(crate) ai_verdict: Option<String>,
    pub(crate) ai_suggested_priority_id: Option<Uuid>,
    pub(crate) ai_suggested_playbook_id: Option<Uuid>,
    pub(crate) ai_triage_report: Option<String>,
    pub(crate) has_steering_text: bool,
    /// Where OneUptime AI's work on the case stands.
    pub(crate) ai_response_state: Option<String>,
    pub(crate) ai_took_case_at: Option<DateTime<Utc>>,
    pub(crate) ai_next_look_at: Option<DateTime<Utc>>,
}

const CASE_SELECT_SQL: &str = r#"SELECT "_id", "projectId", "groupingKey", "caseNumberWithPrefix",
    "title", "securityCaseStatusId", "securityCasePriorityId", "entities", "mitreTactics",
    "mitreTechniques", "assignedToUserId", "incidentId", "detectionCount", "createdAt",
    "firstDetectedAt", "lastDetectedAt", "closedAt", "nextStepCheckAt", "aiVerdict",
    "aiSuggestedSecurityCasePriorityId", "aiSuggestedPlaybookId", "aiTriageReport",
    "aiTriagePromptInjectionSuspected", "aiResponseState", "aiTookCaseAt", "aiNextLookAt"
    FROM "SecurityCase""#;

impl CaseRecord {
    /// The case `case_id` of `project_id`; none when there is no such case.
    pub(crate) async fn read(
        pool: &PgPool,
        project_id: Uuid,
        case_id: Uuid,
    ) -> Result<Option<Self>, String> {
        let sql = format!(
            r#"{CASE_SELECT_SQL}
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
        );
        let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(case_id)
            .bind(project_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| format!("failed to load security case {case_id}: {e}"))?;
        Ok(row.as_ref().and_then(Self::of))
    }

    /// The cases whose steps are due a check at `now`, the longest due first.
    pub(super) async fn read_due(
        pool: &PgPool,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<Vec<Self>, String> {
        let sql = format!(
            r#"{CASE_SELECT_SQL}
               WHERE "nextStepCheckAt" <= $1 AND "deletedAt" IS NULL
               ORDER BY "nextStepCheckAt" ASC
               LIMIT $2"#
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(now)
            .bind(limit)
            .fetch_all(pool)
            .await
            .map_err(|e| format!("failed to load due security cases: {e}"))?;
        Ok(rows.iter().filter_map(Self::of).collect())
    }

    fn of(row: &PgRow) -> Option<Self> {
        let id_in = |column: &str| row.try_get::<Option<Uuid>, _>(column).ok().flatten();
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let json = |column: &str| row.try_get::<Option<Value>, _>(column).ok().flatten();
        let at = |column: &str| {
            row.try_get::<Option<DateTime<Utc>>, _>(column)
                .ok()
                .flatten()
        };
        Some(Self {
            id: row.try_get("_id").ok()?,
            project_id: row.try_get("projectId").ok()?,
            grouping_key: text("groupingKey").unwrap_or_default(),
            number: text("caseNumberWithPrefix").unwrap_or_default(),
            title: text("title").unwrap_or_default(),
            status_id: id_in("securityCaseStatusId"),
            priority_id: id_in("securityCasePriorityId"),
            entities: json("entities"),
            mitre_tactics: texts(json("mitreTactics")),
            mitre_techniques: texts(json("mitreTechniques")),
            assigned_to_user_id: id_in("assignedToUserId"),
            incident_id: id_in("incidentId"),
            detection_count: row.try_get("detectionCount").unwrap_or_default(),
            created_at: at("createdAt").unwrap_or_else(Utc::now),
            first_detected_at: at("firstDetectedAt"),
            last_detected_at: at("lastDetectedAt"),
            closed_at: at("closedAt"),
            next_step_check_at: at("nextStepCheckAt"),
            ai_verdict: text("aiVerdict"),
            ai_suggested_priority_id: id_in("aiSuggestedSecurityCasePriorityId"),
            ai_suggested_playbook_id: id_in("aiSuggestedPlaybookId"),
            ai_triage_report: text("aiTriageReport"),
            has_steering_text: row
                .try_get::<Option<bool>, _>("aiTriagePromptInjectionSuspected")
                .ok()
                .flatten()
                == Some(true),
            ai_response_state: text("aiResponseState"),
            ai_took_case_at: at("aiTookCaseAt"),
            ai_next_look_at: at("aiNextLookAt"),
        })
    }

    /// Where the case stands, by its status.
    pub(crate) fn stage(&self, values: &CaseValues) -> SecurityCaseStage {
        match values.status_stage(self.status_id) {
            Some(ACKNOWLEDGED_STATUS) => SecurityCaseStage::Acknowledged,
            Some(CONTAINED_STATUS) => SecurityCaseStage::Contained,
            Some(CLOSED_STATUS) => SecurityCaseStage::Closed,
            _ => SecurityCaseStage::New,
        }
    }

    /// What the case is about.
    pub(crate) fn entities(&self) -> Vec<SecurityEntity> {
        read_security_entities(self.entities.as_ref())
    }

    /// The case's detections and what they matched, read as OneUptime itself; none when the case
    /// is gone (`SecurityCaseMatches.build`).
    pub(crate) async fn matches(
        &self,
        pool: &PgPool,
        service: &PgService,
        clickhouse: Option<&ClickHouseClient>,
        now: DateTime<Utc>,
    ) -> Result<Option<SecurityCaseMatchesJson>, String> {
        let mut props = InteractionProps::root();
        props.tenant_id = Some(self.project_id.to_string());
        build_case_matches(
            pool,
            service,
            clickhouse,
            self.project_id,
            self.id,
            &props,
            now,
        )
        .await
        .map_err(|error| error.to_string())
    }
}

/// OneUptime's check of one step, as it is stored.
#[derive(Debug, Clone)]
pub(super) struct StepCheckRow {
    pub(super) id: Uuid,
    pub(super) step_key: String,
    pub(super) state: String,
    pub(super) evidence: Option<Value>,
    pub(super) checked_at: Option<DateTime<Utc>>,
    pub(super) state_since: Option<DateTime<Utc>>,
    pub(super) next_check_at: Option<DateTime<Utc>>,
}

/// What the Response Plan of a case is built from.
#[derive(Debug, Clone)]
pub(crate) struct PlanFacts {
    /// The checks of its steps, as they are stored.
    pub(super) check_rows: Vec<StepCheckRow>,
    /// What the plan is built from. The case's detections are read apart
    /// ([`CaseRecord::matches`]), because each reader decides itself what it makes of detections
    /// it cannot read.
    pub(crate) input: ResponsePlanInput,
}

impl PlanFacts {
    /// Reads what the plan of `case` is built from, its project's priorities and statuses being
    /// `values`.
    pub(crate) async fn read(
        pool: &PgPool,
        case: &CaseRecord,
        values: &CaseValues,
    ) -> Result<Self, String> {
        let (project_id, case_id) = (case.project_id, case.id);
        let (playbooks, runs, tasks, check_rows) = tokio::try_join!(
            load_enabled_playbooks(pool, project_id),
            load_playbook_runs(pool, project_id, case_id),
            load_case_tasks(pool, project_id, case_id),
            load_step_check_rows(pool, project_id, case_id),
        )?;
        let (ran_playbook_ids, playbook_run_states) = read_playbook_runs(&runs);
        let input = ResponsePlanInput {
            entities: case.entities(),
            mitre_tactics: case.mitre_tactics.clone(),
            mitre_techniques: case.mitre_techniques.clone(),
            is_assigned: is_security_case_taken(
                case.assigned_to_user_id,
                case.ai_took_case_at,
                case.ai_response_state.as_deref(),
            ),
            has_incident: case.incident_id.is_some(),
            stage: case.stage(values),
            has_contained_status: values.contained_status().is_some(),
            matches: None,
            playbooks,
            ran_playbook_ids,
            playbook_run_states,
            tasks,
            ai: Some(ResponsePlanAiInput {
                suggested_playbook_id: case.ai_suggested_playbook_id.map(|id| id.to_string()),
                report: case.ai_triage_report.clone(),
            }),
            checks: check_rows.iter().filter_map(StepCheckRow::read).collect(),
        };
        Ok(Self { check_rows, input })
    }
}

impl StepCheckRow {
    /// The check, when it reads.
    fn read(&self) -> Option<ResponseStepCheck> {
        let step_key = self.step_key.trim();
        let state = SecurityCaseStepCheckState::parse(&self.state)?;
        let evidence = read_step_check_evidence(self.evidence.as_ref())?;
        (!step_key.is_empty()).then(|| ResponseStepCheck {
            step_key: step_key.to_string(),
            state,
            evidence,
            checked_at: self.checked_at,
            state_since: self.state_since,
        })
    }
}

fn texts(value: Option<Value>) -> Vec<String> {
    match value {
        Some(Value::Array(items)) => items
            .into_iter()
            .filter_map(|item| item.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

async fn load_enabled_playbooks(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<ResponsePlaybook>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "name", "steps"
           FROM "SecurityPlaybook"
           WHERE "projectId" = $1
             AND COALESCE("isEnabled", true) = true
             AND "deletedAt" IS NULL
           ORDER BY "name" ASC
           LIMIT 100"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load enabled playbooks: {e}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let name: String = row
            .try_get::<Option<String>, _>("name")
            .ok()
            .flatten()
            .unwrap_or_default();
        let steps_raw: Option<Value> = row.try_get("steps").ok().flatten();
        // Match Node's `readResponsePlaybooks`: read each step's `action` independently so a step
        // whose config cannot be parsed is left out rather than dropping the whole playbook.
        let mut actions: Vec<String> = Vec::new();
        if let Some(Value::Array(steps)) = steps_raw {
            for step in steps {
                if let Some(act) = step
                    .as_object()
                    .and_then(|obj| obj.get("action"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    if !actions.iter().any(|a| a == act) {
                        actions.push(act.to_string());
                    }
                }
            }
        }
        let trimmed_name = name.trim();
        let display_name = if trimmed_name.is_empty() {
            id.to_string()
        } else {
            trimmed_name.to_string()
        };
        out.push(ResponsePlaybook {
            id: id.to_string(),
            name: display_name,
            actions,
        });
    }
    Ok(out)
}

async fn load_playbook_runs(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<(String, String)>, String> {
    let rows = sqlx::query(
        r#"SELECT "securityPlaybookId", "status"
           FROM "SecurityPlaybookRun"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load playbook runs: {e}"))?;

    Ok(rows
        .into_iter()
        .map(|row| {
            let pb_id = row
                .try_get::<Option<Uuid>, _>("securityPlaybookId")
                .ok()
                .flatten()
                .map(|u| u.to_string())
                .unwrap_or_default();
            let status = row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default();
            (pb_id, status)
        })
        .collect())
}

async fn load_case_tasks(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<ResponseTask>, String> {
    let rows = sqlx::query(
        r#"SELECT task."_id", task."isDone", task."doneAt", task."responseStepKey",
                  person."name", person."email"::text AS "email"
           FROM "SecurityCaseTask" task
           LEFT JOIN "User" person ON person."_id" = task."doneByUserId"
           WHERE task."projectId" = $1
             AND task."securityCaseId" = $2
             AND task."deletedAt" IS NULL
           ORDER BY task."createdAt" ASC
           LIMIT 200"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load security case tasks: {e}"))?;

    let mut out = Vec::new();
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        let text = |column: &str| row.try_get::<Option<String>, _>(column).ok().flatten();
        let step_key = text("responseStepKey").unwrap_or_default();
        let trimmed = step_key.trim();
        if trimmed.is_empty() {
            continue;
        }
        out.push(ResponseTask {
            id: id.to_string(),
            response_step_key: trimmed.to_string(),
            is_done: row
                .try_get::<Option<bool>, _>("isDone")
                .ok()
                .flatten()
                .unwrap_or(false),
            done_at: row.try_get("doneAt").ok().flatten(),
            done_by_name: Some(member_name(
                text("name").as_deref(),
                text("email").as_deref(),
            ))
            .filter(|name| !name.is_empty()),
        });
    }
    Ok(out)
}

async fn load_step_check_rows(
    pool: &PgPool,
    project_id: Uuid,
    security_case_id: Uuid,
) -> Result<Vec<StepCheckRow>, String> {
    let rows = sqlx::query(
        r#"SELECT "_id", "stepKey", "state", "evidence", "checkedAt", "stateSince", "nextCheckAt"
           FROM "SecurityCaseStepCheck"
           WHERE "projectId" = $1
             AND "securityCaseId" = $2
             AND "deletedAt" IS NULL
           LIMIT 100"#,
    )
    .bind(project_id)
    .bind(security_case_id)
    .fetch_all(pool)
    .await
    .map_err(|e| format!("failed to load step check rows: {e}"))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Ok(id) = row.try_get::<Uuid, _>("_id") else {
            continue;
        };
        out.push(StepCheckRow {
            id,
            step_key: row
                .try_get::<Option<String>, _>("stepKey")
                .ok()
                .flatten()
                .unwrap_or_default(),
            state: row
                .try_get::<Option<String>, _>("state")
                .ok()
                .flatten()
                .unwrap_or_default(),
            evidence: row.try_get("evidence").ok().flatten(),
            checked_at: row.try_get("checkedAt").ok().flatten(),
            state_since: row.try_get("stateSince").ok().flatten(),
            next_check_at: row.try_get("nextCheckAt").ok().flatten(),
        });
    }
    Ok(out)
}
