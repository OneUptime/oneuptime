//! What a project's AI rules do about an incident or an alert: which of them match, and what
//! each that fixes starts or proposes (Node's `AutoRemediationRuleEngineService`).
//!
//! - A rule that runs runbooks starts them, or proposes them: when it asks first, and when it
//!   started as many in the last hour as it may.
//! - A rule OneUptime AI fixes with - it picks a runbook, composes commands, works through a
//!   cluster's or a host's AI agent or an MCP server - starts nothing on this server yet
//!   (#14876): its entry says that its AI run did not start, and the runbooks it was to pick
//!   from are never started in its stead.
//! - A rule acts once on an incident or alert, and one gets at most
//!   [`MAX_SUGGESTIONS_PER_SUBJECT`] fixes.
//!
//! When an investigation of a new record was queued, its rules wait until that is over, so a
//! fix starts from what was found ([`apply_rules_to_new_record`]). What was decided is kept
//! (`AutoRemediationDecision`), and the record's AI card words it.

use std::collections::HashSet;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use crate::ai_rules::{RuleConditions, RuleEntity, RuleSubject};
use crate::remediation::{
    post_remediation_feed, start_runbook_execution_in_pg, DEFAULT_VERIFICATION_WINDOW_MINUTES,
    MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR, MAX_SUGGESTIONS_PER_SUBJECT,
};

/// What the rules decided about one incident or alert.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RuleEvaluationOutcome {
    /// The decision's row (`AutoRemediationDecision`).
    pub decision_id: Uuid,
    /// Whether it settles a decision that waited for the record's investigation.
    pub settled_waiting_decision: bool,
    /// What it holds, entry by entry.
    pub entries: Vec<Value>,
    /// The fixes started or proposed (`AutoRemediationSuggestion`).
    pub suggestion_ids: Vec<Uuid>,
    /// The runbooks started (`RunbookExecution`).
    pub started_runbook_execution_ids: Vec<Uuid>,
}

/// Asks the rules about an incident (`applyRulesToIncidentById`).
pub async fn evaluate_rules_for_incident(
    pool: &PgPool,
    project_id: Uuid,
    incident_id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    apply_rules(pool, project_id, RuleEntity::Incident, incident_id).await
}

/// Asks the rules about an alert (`applyRulesToAlertById`).
pub async fn evaluate_rules_for_alert(
    pool: &PgPool,
    project_id: Uuid,
    alert_id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    apply_rules(pool, project_id, RuleEntity::Alert, alert_id).await
}

/// The project's switch for fixes of this kind of record.
const fn fixes_switch(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""enableAutomaticIncidentRemediation""#,
        RuleEntity::Alert => r#""enableAutomaticAlertRemediation""#,
    }
}

/// The column that names the record, on fixes and decisions.
const fn subject_column(entity: RuleEntity) -> &'static str {
    match entity {
        RuleEntity::Incident => r#""incidentId""#,
        RuleEntity::Alert => r#""alertId""#,
    }
}

/// What the rules do with a record that was just created (`onIncidentCreated`,
/// `onAlertCreated`): they are asked now, or - when an investigation of it was queued - once
/// that is over. Until then its AI card says that its fixes wait.
pub async fn apply_rules_to_new_record(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
    is_investigation_queued: bool,
) -> Result<(), String> {
    if !is_investigation_queued {
        return apply_rules(pool, project_id, entity, id).await.map(|_| ());
    }
    // A project that fixes nothing by itself has no decision to wait for.
    let sql = format!(
        r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", {}, "stage", "entries")
           SELECT gen_random_uuid(), 1, "_id", $2, 'WaitingForInvestigation', '[]'::jsonb
             FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL AND COALESCE("enableAi", TRUE) AND {} = TRUE"#,
        subject_column(entity),
        fixes_switch(entity)
    );
    sqlx::query(AssertSqlSafe(sql.as_str()))
        .bind(project_id)
        .bind(id)
        .execute(pool)
        .await
        .map(|_| ())
        .map_err(|error| {
            format!("could not record that the fixes wait for the investigation: {error}")
        })
}

/// The incident or alert, and what is decided about it as it goes.
struct Subject<'p> {
    pool: &'p PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
    entries: Vec<Value>,
    suggestion_ids: Vec<Uuid>,
    execution_ids: Vec<Uuid>,
    /// How many more fixes it may get.
    budget: i64,
}

/// A rule, as it is applied.
struct Rule {
    id: Uuid,
    name: String,
    is_unattended: bool,
    fixes: bool,
    /// Whether OneUptime AI works the fix out, rather than its runbooks being run.
    is_ai_fix: bool,
    verification_window_minutes: i64,
    resolves_on_recovery: bool,
    runbooks: Vec<(Uuid, String)>,
}

/// One entry of a decision (`AutoRemediationDecisionEntry`).
fn entry(lane: &str, reason: &str) -> Map<String, Value> {
    let mut entry = Map::new();
    entry.insert("lane".to_string(), json!(lane));
    entry.insert("reason".to_string(), json!(reason));
    entry
}

/// `applyRules`: the project's switches, the fixes the record already has, the rules that
/// match it, and what each that fixes does.
async fn apply_rules(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
    id: Uuid,
) -> Result<RuleEvaluationOutcome, String> {
    let matched_on = RuleSubject::load(pool, project_id, entity, id)
        .await
        .map_err(|error| format!("could not read the {}: {error}", entity.name()))?
        .ok_or_else(|| format!("{} '{id}' not found in project.", entity.name()))?;
    let mut subject = Subject {
        pool,
        project_id,
        entity,
        id,
        entries: Vec::new(),
        suggestion_ids: Vec::new(),
        execution_ids: Vec::new(),
        budget: MAX_SUGGESTIONS_PER_SUBJECT,
    };
    if let Err(error) = subject.decide(&matched_on).await {
        // What was started before it failed stays in the decision.
        tracing::error!(%project_id, subject_id = %id, "AI: could not apply the AI rules: {error}");
        subject
            .entries
            .push(Value::Object(entry("Project", "EvaluationFailed")));
        subject.record().await?;
        return Err(error);
    }
    subject.record().await
}

impl Subject<'_> {
    async fn decide(&mut self, matched_on: &RuleSubject) -> Result<(), String> {
        let sql = format!(
            r#"SELECT COALESCE("enableAi", TRUE) AS "isAiOn", COALESCE({}, FALSE) AS "isFixingOn"
                 FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            fixes_switch(self.entity)
        );
        let project = sqlx::query(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .fetch_optional(self.pool)
            .await
            .map_err(|error| format!("could not read the project's switches: {error}"))?
            .ok_or("Project not found.")?;
        let is = |name: &str| project.try_get::<bool, _>(name).unwrap_or(false);
        for (is_on, reason) in [
            (is("isAiOn"), "EnableAiOff"),
            (is("isFixingOn"), "RemediationOff"),
        ] {
            if !is_on {
                self.entries.push(Value::Object(entry("Project", reason)));
                return Ok(());
            }
        }

        let sql = format!(
            r#"SELECT "autoRemediationRuleId" FROM "AutoRemediationSuggestion"
                WHERE "projectId" = $1 AND {} = $2 AND "deletedAt" IS NULL"#,
            subject_column(self.entity)
        );
        let acted: Vec<Option<Uuid>> = sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .bind(self.id)
            .fetch_all(self.pool)
            .await
            .map_err(|error| format!("could not read the fixes it already has: {error}"))?;
        self.budget -= i64::try_from(acted.len()).unwrap_or(i64::MAX);
        if self.budget <= 0 {
            self.entries
                .push(Value::Object(entry("Project", "SuggestionLimitReached")));
            return Ok(());
        }
        let acted: HashSet<Uuid> = acted.into_iter().flatten().collect();

        let rules = self.rules().await?;
        if rules.is_empty() {
            self.entries
                .push(Value::Object(entry("Rule", "NoRulesConfigured")));
            return Ok(());
        }
        let checked = rules.len();
        let mut matching = Vec::new();
        for rule in rules {
            if rule.matches(self.pool, self.entity, matched_on).await {
                matching.push(rule);
            }
        }
        let Some(first) = matching.first() else {
            let mut nothing = entry("Rule", "NotMatchedByAnyRule");
            nothing.insert("rulesChecked".to_string(), json!(checked));
            self.entries.push(Value::Object(nothing));
            return Ok(());
        };
        if !matching.iter().any(|rule| rule.fixes) {
            let mut only_investigate = first.entry("MatchedRulesDoNotFix");
            only_investigate.insert("rulesChecked".to_string(), json!(matching.len()));
            self.entries.push(Value::Object(only_investigate));
            return Ok(());
        }
        for rule in matching.iter().filter(|rule| rule.fixes) {
            self.apply(rule, &acted).await?;
        }
        Ok(())
    }

    /// The project's enabled rules for this kind of record, by name.
    async fn rules(&self) -> Result<Vec<Rule>, String> {
        let failed = |error: sqlx::Error| format!("could not read the AI rules: {error}");
        let rows = sqlx::query(
            r#"SELECT r."_id", r."name", r."fixes", r."executionMode", r."remediationAction",
                      r."verificationWindowMinutes", r."autoResolveOnVerifiedRecovery",
                      ARRAY(SELECT b."_id" FROM "AutoRemediationRuleRunbook" j
                              JOIN "Runbook" b ON b."_id" = j."runbookId"
                             WHERE j."autoRemediationRuleId" = r."_id" AND b."projectId" = r."projectId"
                               AND b."deletedAt" IS NULL
                             ORDER BY b."name", b."_id") AS "runbookIds",
                      ARRAY(SELECT COALESCE(b."name", '') FROM "AutoRemediationRuleRunbook" j
                              JOIN "Runbook" b ON b."_id" = j."runbookId"
                             WHERE j."autoRemediationRuleId" = r."_id" AND b."projectId" = r."projectId"
                               AND b."deletedAt" IS NULL
                             ORDER BY b."name", b."_id") AS "runbookNames"
                 FROM "AutoRemediationRule" r
                WHERE r."projectId" = $1 AND r."triggerEntityType" = $2
                  AND COALESCE(r."isEnabled", TRUE) AND r."deletedAt" IS NULL
                ORDER BY r."name", r."_id""#,
        )
        .bind(self.project_id)
        .bind(self.entity.name())
        .fetch_all(self.pool)
        .await
        .map_err(failed)?;
        rows.iter()
            .map(|row| {
                let text = |name: &str| row.try_get::<Option<String>, _>(name);
                let flag = |name: &str| row.try_get::<Option<bool>, _>(name);
                let ids: Vec<Uuid> = row.try_get("runbookIds")?;
                let names: Vec<String> = row.try_get("runbookNames")?;
                Ok(Rule {
                    id: row.try_get("_id")?,
                    name: text("name")?.unwrap_or_default(),
                    is_unattended: text("executionMode")?.as_deref() == Some("FullAuto"),
                    fixes: flag("fixes")? != Some(false),
                    is_ai_fix: text("remediationAction")?.as_deref() != Some("Runbooks"),
                    verification_window_minutes: row
                        .try_get::<Option<i32>, _>("verificationWindowMinutes")?
                        .map(i64::from)
                        .filter(|minutes| *minutes > 0)
                        .unwrap_or(DEFAULT_VERIFICATION_WINDOW_MINUTES),
                    resolves_on_recovery: flag("autoResolveOnVerifiedRecovery")? == Some(true),
                    runbooks: ids.into_iter().zip(names).collect(),
                })
            })
            .collect::<Result<_, sqlx::Error>>()
            .map_err(failed)
    }

    /// One matching rule that fixes; `acted` are the rules that acted on the record before.
    async fn apply(&mut self, rule: &Rule, acted: &HashSet<Uuid>) -> Result<(), String> {
        let reason = if self.budget <= 0 {
            Some("RuleSkippedLimit")
        } else if acted.contains(&rule.id) {
            Some("RuleAlreadyProposed")
        } else if rule.is_ai_fix {
            tracing::warn!(rule_id = %rule.id, subject_id = %self.id, "AI: a rule OneUptime AI fixes with matched, and this server does not run those fixes yet (#14876); nothing was started.");
            Some("RuleAiRunNotStarted")
        } else if rule.runbooks.is_empty() {
            Some("RuleHasNoRunbooks")
        } else {
            None
        };
        if let Some(reason) = reason {
            self.entries.push(Value::Object(rule.entry(reason)));
            return Ok(());
        }
        // Counted once, before the rule's own: what it starts below counts too.
        let mut started_in_hour = if rule.is_unattended {
            rule.started_in_the_last_hour(self.pool).await?
        } else {
            0
        };
        for (runbook_id, runbook_name) in &rule.runbooks {
            if self.budget <= 0 {
                self.entries
                    .push(Value::Object(rule.entry("RuleSkippedLimit")));
                break;
            }
            let runbook = Runbook {
                id: *runbook_id,
                name: runbook_name,
            };
            let reason = if !rule.is_unattended {
                self.propose(rule, &runbook, false).await?;
                "RuleRunbookProposed"
            } else if started_in_hour >= MAX_AUTO_EXECUTIONS_PER_RULE_PER_HOUR {
                self.propose(rule, &runbook, true).await?;
                "RuleRunbookProposedByCircuitBreaker"
            } else {
                started_in_hour += 1;
                if self.start(rule, &runbook).await? {
                    "RuleRunbookStarted"
                } else {
                    "RuleRunbookNotStarted"
                }
            };
            let mut decided = rule.entry(reason);
            decided.insert("runbookId".to_string(), json!(runbook.id.to_string()));
            decided.insert("runbookName".to_string(), json!(runbook.name));
            self.entries.push(Value::Object(decided));
            self.budget -= 1;
        }
        Ok(())
    }

    fn incident_id(&self) -> Option<Uuid> {
        (self.entity == RuleEntity::Incident).then_some(self.id)
    }

    fn alert_id(&self) -> Option<Uuid> {
        (self.entity == RuleEntity::Alert).then_some(self.id)
    }

    async fn tell(&self, markdown: &str) {
        post_remediation_feed(
            self.pool,
            self.project_id,
            self.incident_id(),
            self.alert_id(),
            None,
            markdown,
            Utc::now(),
        )
        .await;
    }

    /// Proposes a runbook, which starts once someone approves it (`suggestRunbook`).
    async fn propose(
        &mut self,
        rule: &Rule,
        runbook: &Runbook<'_>,
        started_too_many: bool,
    ) -> Result<(), String> {
        let rationale = if started_too_many {
            "Proposed by a FullAuto rule that was downgraded to suggest-only by the hourly circuit breaker (too many recent auto-executions). Approve to start the runbook."
        } else {
            "Proposed by a matching AI rule. Approve to start the runbook."
        };
        self.keep_suggestion(rule, runbook, None, rationale).await?;
        self.tell(&format!(
            "⚡ **AI rule \"{}\" proposed runbook \"{}\".** Review and approve it with one click to start remediation.",
            ou_markdown::escape_markdown_inline(&rule.name),
            ou_markdown::escape_markdown_inline(runbook.name)
        ))
        .await;
        Ok(())
    }

    /// Starts a runbook (`autoExecuteRunbook`); whether it started.
    async fn start(&mut self, rule: &Rule, runbook: &Runbook<'_>) -> Result<bool, String> {
        let rule_name = ou_markdown::escape_markdown_inline(&rule.name);
        let runbook_name = ou_markdown::escape_markdown_inline(runbook.name);
        let started = match runbook.can_start(self.pool).await? {
            false => None,
            true => start_runbook_execution_in_pg(
                self.pool,
                self.project_id,
                runbook.id,
                self.incident_id(),
                self.alert_id(),
                "AutoRemediation",
                None,
            )
            .await
            .map_err(|error| {
                tracing::error!(rule_id = %rule.id, runbook_id = %runbook.id, "AI: could not start an AI rule's runbook: {error}");
            })
            .ok(),
        };
        let Some(execution_id) = started else {
            self.tell(&format!(
                "⚡ **AI rule \"{rule_name}\" matched, but runbook \"{runbook_name}\" could not be started** (it may be disabled or have no steps)."
            ))
            .await;
            return Ok(false);
        };
        self.execution_ids.push(execution_id);
        self.keep_suggestion(
            rule,
            runbook,
            Some(execution_id),
            "Automatically executed by an AI rule that fixes without asking.",
        )
        .await?;
        self.tell(&format!(
            "⚡ **AI rule \"{rule_name}\" automatically started runbook \"{runbook_name}\".** Follow its progress on the runbook execution page."
        ))
        .await;
        Ok(true)
    }

    /// Keeps a fix: one that runs already, whose verification starts now, or one that waits
    /// for an approval.
    async fn keep_suggestion(
        &mut self,
        rule: &Rule,
        runbook: &Runbook<'_>,
        execution_id: Option<Uuid>,
        rationale: &str,
    ) -> Result<(), String> {
        let snapshot = |name: &str, fallback: &str| -> String {
            let name = if name.is_empty() { fallback } else { name };
            name.chars().take(100).collect()
        };
        let id = Uuid::new_v4();
        let (status, mode) = match execution_id {
            Some(_) => ("AutoExecuted", "FullAuto"),
            None => ("Suggested", "Suggest"),
        };
        let deadline: Option<DateTime<Utc>> =
            execution_id.map(|_| Utc::now() + Duration::minutes(rule.verification_window_minutes));
        sqlx::query(
            r#"INSERT INTO "AutoRemediationSuggestion" (
                   "_id", "version", "projectId", "autoRemediationRuleId", "ruleNameSnapshot",
                   "incidentId", "alertId", "runbookId", "runbookNameSnapshot", "status",
                   "executionMode", "suggestionType", "runbookExecutionId", "verificationStatus",
                   "verificationDeadlineAt", "verificationWindowMinutes", "autoResolveOnRecovery",
                   "rationaleMarkdown"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, $10, 'Runbook', $11, $12, $13, $14, $15, $16)"#,
        )
        .bind(id)
        .bind(self.project_id)
        .bind(rule.id)
        .bind(snapshot(&rule.name, "AI rule"))
        .bind(self.incident_id())
        .bind(self.alert_id())
        .bind(runbook.id)
        .bind(snapshot(runbook.name, "Runbook"))
        .bind(status)
        .bind(mode)
        .bind(execution_id)
        .bind(execution_id.map(|_| "Pending"))
        .bind(deadline)
        .bind(i32::try_from(rule.verification_window_minutes).unwrap_or(i32::MAX))
        .bind(rule.resolves_on_recovery)
        .bind(rationale)
        .execute(self.pool)
        .await
        .map_err(|error| format!("could not keep a rule's fix: {error}"))?;
        self.suggestion_ids.push(id);
        Ok(())
    }

    /// Keeps the decision: the one that waited for the investigation, settled, else a new one.
    async fn record(self) -> Result<RuleEvaluationOutcome, String> {
        let failed =
            |error: sqlx::Error| format!("could not keep what the AI rules decided: {error}");
        let entries = Value::Array(self.entries.clone());
        let column = subject_column(self.entity);
        let sql = format!(
            r#"UPDATE "AutoRemediationDecision"
                  SET "stage" = 'Evaluated', "entries" = $3, "updatedAt" = now(),
                      "version" = "version" + 1
                WHERE "_id" = (
                          SELECT "_id" FROM "AutoRemediationDecision"
                           WHERE "projectId" = $1 AND {column} = $2
                             AND "stage" = 'WaitingForInvestigation' AND "deletedAt" IS NULL
                           ORDER BY "createdAt" DESC LIMIT 1)
                  AND "stage" = 'WaitingForInvestigation'
            RETURNING "_id""#
        );
        let settled: Option<Uuid> = sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
            .bind(self.project_id)
            .bind(self.id)
            .bind(&entries)
            .fetch_optional(self.pool)
            .await
            .map_err(failed)?;
        let decision_id = match settled {
            Some(id) => id,
            None => {
                let sql = format!(
                    r#"INSERT INTO "AutoRemediationDecision" ("_id", "version", "projectId", {column}, "stage", "entries")
                       VALUES (gen_random_uuid(), 1, $1, $2, 'Evaluated', $3) RETURNING "_id""#
                );
                sqlx::query_scalar(AssertSqlSafe(sql.as_str()))
                    .bind(self.project_id)
                    .bind(self.id)
                    .bind(&entries)
                    .fetch_one(self.pool)
                    .await
                    .map_err(failed)?
            }
        };
        Ok(RuleEvaluationOutcome {
            decision_id,
            settled_waiting_decision: settled.is_some(),
            entries: self.entries,
            suggestion_ids: self.suggestion_ids,
            started_runbook_execution_ids: self.execution_ids,
        })
    }
}

impl Rule {
    fn entry(&self, reason: &str) -> Map<String, Value> {
        let mut entry = entry("Rule", reason);
        entry.insert("ruleId".to_string(), json!(self.id.to_string()));
        entry.insert("ruleName".to_string(), json!(self.name));
        entry
    }

    /// Whether the rule matches the record. A fix changes things, so conditions that cannot be
    /// read match nothing.
    async fn matches(&self, pool: &PgPool, entity: RuleEntity, subject: &RuleSubject) -> bool {
        match RuleConditions::load(pool, entity, self.id).await {
            Ok(conditions) => conditions.is_some_and(|conditions| conditions.matches(subject)),
            Err(error) => {
                tracing::error!(rule_id = %self.id, "AI: could not read what an AI rule matches on; it fixes nothing this time: {error}");
                false
            }
        }
    }

    async fn started_in_the_last_hour(&self, pool: &PgPool) -> Result<i64, String> {
        sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "AutoRemediationSuggestion"
                WHERE "autoRemediationRuleId" = $1 AND "status" = 'AutoExecuted'
                  AND "createdAt" > $2 AND "deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .bind(Utc::now() - Duration::hours(1))
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not count what the rule started in the last hour: {error}"))
    }
}

/// A runbook a rule names.
struct Runbook<'n> {
    id: Uuid,
    name: &'n str,
}

impl Runbook<'_> {
    /// Whether it is turned on and has a step to run.
    async fn can_start(&self, pool: &PgPool) -> Result<bool, String> {
        sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "Runbook"
                    WHERE "_id" = $1 AND COALESCE("isEnabled", TRUE) AND "deletedAt" IS NULL
                      AND jsonb_typeof("steps") = 'array' AND jsonb_array_length("steps") > 0)"#,
        )
        .bind(self.id)
        .fetch_one(pool)
        .await
        .map_err(|error| format!("could not read an AI rule's runbook: {error}"))
    }
}
