//! The hourly sweep over every project with OneUptime AI on: each rule judged by its fixes, and
//! each detector of AI Insights by people's verdicts (Node's `AdaptiveAutonomyEvaluator`).
//!
//! Projects are read a page at a time and started only while there is time left; a sweep that
//! runs out goes on from where it stopped the next hour, and comes round to the rest after.
//! One project that cannot be evaluated never stops the others.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_cache::CacheBackend;
use ou_db_pg::{DbError, InteractionProps, PgService, PostgresErrorTranslator};
use ou_model_hooks::feed::YELLOW_500;
use ou_model_hooks::js;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::detectors::{audit_note, tune, Verdict, DETECTORS};
use super::kept::Kept;
use super::rules::{
    judge_full_auto, judge_suggest, promotion_texts, told_name, DemotionNotice, FullAutoHealth,
    FullAutoVerdict, RuleRun, RuleState, SuggestHealth, LOOKBACK_DAYS,
};
use crate::auto_remediation::feed::{write_entry, FixNote};
use crate::auto_remediation::iso_time;
use crate::auto_remediation::suggestion::{Subject, SuggestionStatus, VerificationStatus};
use crate::hooks::table;
use crate::notifications::{escape_html, AiNotificationSender, OwnerEmailMessage};
use crate::store::ProjectAiStore;

/// The job that runs the sweep every hour.
pub const JOB_NAME: &str = "AI:EvaluateAdaptiveAutonomy";

/// The projects read at a time.
const PROJECTS_A_PAGE: i64 = 100;
/// The most rules of a project judged.
const MAX_RULES: i64 = 200;
/// The most of a project's fixes read, the last first.
const MAX_FIXES: i64 = 2000;
/// The most verdicts.
const MAX_VERDICTS: i64 = 2000;
/// The most investigations.
const MAX_INVESTIGATIONS: i64 = 1000;
/// The fewest graded investigations that say anything of them.
const MIN_GRADED: i64 = 20;
/// The least share whose root cause has to have been right.
const MIN_RIGHT_SHARE: f64 = 0.6;

/// What the sweep reads, writes and tells through.
#[derive(Clone)]
pub struct AutonomyServices {
    /// The primary database.
    pub pool: PgPool,
    /// The records' service, hooks and all.
    pub db: Arc<PgService>,
    /// The shared cache, which remembers between ticks.
    pub cache: Arc<dyn CacheBackend>,
    /// Who a project's owners are.
    pub projects: Arc<dyn ProjectAiStore>,
    /// What emails them.
    pub emails: Arc<dyn AiNotificationSender>,
    /// The dashboard's address, which the email links into.
    pub dashboard_url: String,
}

impl std::fmt::Debug for AutonomyServices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AutonomyServices")
            .field("emails", &self.emails)
            .field("dashboard_url", &self.dashboard_url)
            .finish_non_exhaustive()
    }
}

/// What one sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutonomyReport {
    /// Projects evaluated.
    pub projects: u64,
    /// Projects that could not be, left to the next sweep.
    pub failed: u64,
    /// What went wrong with the first of them.
    pub first_error: Option<String>,
    /// Rules turned down.
    pub turned_down: u64,
    /// Rules ready to stop asking.
    pub ready: u64,
    /// Detectors that file otherwise than before.
    pub tuned: u64,
    /// Whether it ran out of time: the next sweep goes on from there.
    pub is_cut_short: bool,
}

impl AutonomyReport {
    /// The sweep in words, for the job's run history.
    pub fn summary(&self) -> String {
        format!(
            "evaluated {} project(s){}: {} rule(s) ask for approval again, {} are ready to stop asking, {} detector(s) tuned; {} project(s) could not be evaluated",
            self.projects,
            if self.is_cut_short {
                " before its time ran out"
            } else {
                ""
            },
            self.turned_down,
            self.ready,
            self.tuned,
            self.failed
        )
    }
}

/// A project, as the sweep evaluates it.
struct Project {
    id: Uuid,
    name: Option<String>,
}

/// Evaluates the projects with OneUptime AI on, at `now`, starting none once `has_time` says no
/// (`evaluateAllProjects`). Fails only when the projects cannot be listed.
pub async fn evaluate_all(
    services: &AutonomyServices,
    now: DateTime<Utc>,
    has_time: &(dyn Fn() -> bool + Send + Sync),
) -> Result<AutonomyReport, sqlx::Error> {
    let kept = Kept(services.cache.as_ref());
    let stopped_at = kept.stopped_at(JOB_NAME).await;
    let mut report = AutonomyReport::default();
    let mut started = stopped_at;
    // The projects after the one the last sweep stopped at, then those before it.
    let passes = match stopped_at {
        Some(at) => vec![(Some(at), None), (None, Some(at))],
        None => vec![(None, None)],
    };
    for (mut after, before) in passes {
        loop {
            let projects = read_projects(&services.pool, after, before).await?;
            for project in &projects {
                if !has_time() {
                    kept.keep_stopped_at(JOB_NAME, started).await;
                    report.is_cut_short = true;
                    return Ok(report);
                }
                started = Some(project.id);
                match evaluate_project(services, project, now).await {
                    Ok(done) => {
                        report.projects += 1;
                        report.turned_down += done.turned_down;
                        report.ready += done.ready;
                        report.tuned += done.tuned;
                    }
                    Err(error) => {
                        tracing::error!(
                            project_id = %project.id,
                            %error,
                            "a project's rules and detectors could not be evaluated"
                        );
                        report.failed += 1;
                        report.first_error.get_or_insert_with(|| {
                            format!("Project {} could not be evaluated: {error}", project.id)
                        });
                    }
                }
            }
            let is_last_page = i64::try_from(projects.len()).unwrap_or(i64::MAX) < PROJECTS_A_PAGE;
            match projects.last() {
                Some(last) if !is_last_page => after = Some(last.id),
                _ => break,
            }
        }
    }
    kept.keep_stopped_at(JOB_NAME, None).await;
    Ok(report)
}

async fn read_projects(
    pool: &PgPool,
    after: Option<Uuid>,
    before: Option<Uuid>,
) -> Result<Vec<Project>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", name FROM "Project"
           WHERE "deletedAt" IS NULL AND COALESCE("enableAi", TRUE) = TRUE
             AND ($1::uuid IS NULL OR "_id" > $1) AND ($2::uuid IS NULL OR "_id" < $2)
           ORDER BY "_id" LIMIT $3"#,
    )
    .bind(after)
    .bind(before)
    .bind(PROJECTS_A_PAGE)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Project {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
            })
        })
        .collect()
}

/// A rule that fixes, as it is judged.
struct Rule {
    id: Uuid,
    name: String,
    is_full_auto: bool,
    /// Whether its records are alerts rather than incidents.
    is_for_alerts: bool,
    updated_at: Option<DateTime<Utc>>,
}

/// The fixes of one rule, the last made first.
#[derive(Default)]
struct RuleFixes {
    runs: Vec<RuleRun>,
    /// The incident or alert of the last that was for one.
    last_subject: Option<Subject>,
}

/// What evaluating one project did.
#[derive(Default)]
struct Evaluated {
    turned_down: u64,
    ready: u64,
    tuned: u64,
}

/// Evaluates one project's rules, detectors and investigations (`evaluateProject`).
async fn evaluate_project(
    services: &AutonomyServices,
    project: &Project,
    now: DateTime<Utc>,
) -> Result<Evaluated, DbError> {
    let failed = |error: sqlx::Error| PostgresErrorTranslator::translate_sqlx(&error, None);
    let since = now - Duration::days(LOOKBACK_DAYS);
    let rules = read_rules(&services.pool, project.id)
        .await
        .map_err(failed)?;
    let mut fixes = read_fixes(&services.pool, project.id, since)
        .await
        .map_err(failed)?;
    let kept = Kept(services.cache.as_ref());
    let mut done = Evaluated::default();
    let mut ready = Vec::new();
    for rule in &rules {
        let fixes = fixes.remove(&rule.id).unwrap_or_default();
        let state = kept
            .rule_state(project.id, rule.id)
            .await
            .with_row_changed_at(rule.updated_at);
        if rule.is_full_auto {
            let health = judge_full_auto(&fixes.runs, &state, now);
            if health.verdict == FullAutoVerdict::TurnDown
                && turn_down(services, project, rule, &fixes, &health, &state, now).await?
            {
                done.turned_down += 1;
            }
        } else {
            let health = judge_suggest(&fixes.runs, &state, now);
            if health.is_ready {
                ready.push(recommendation(project.id, rule, &health, now));
            }
        }
    }
    done.ready = ready.len().try_into().unwrap_or(u64::MAX);
    kept.keep_ready_rules(project.id, &ready, now).await;
    done.tuned = tune_detectors(services, project.id, since, now)
        .await
        .map_err(failed)?;
    warn_of_investigations(&services.pool, project.id, since)
        .await
        .map_err(failed)?;
    Ok(done)
}

/// The project's rules that are on and fix.
async fn read_rules(pool: &PgPool, project_id: Uuid) -> Result<Vec<Rule>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", name, "executionMode", "triggerEntityType", "updatedAt"
           FROM "AutoRemediationRule"
           WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "fixes" = TRUE
             AND "deletedAt" IS NULL AND "executionMode" IN ('FullAuto', 'Suggest')
           ORDER BY "_id" LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_RULES)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            Ok(Rule {
                id: row.try_get("_id")?,
                name: row.try_get("name")?,
                is_full_auto: row.try_get::<String, _>("executionMode")? == "FullAuto",
                is_for_alerts: row.try_get::<String, _>("triggerEntityType")? == "Alert",
                updated_at: row.try_get("updatedAt")?,
            })
        })
        .collect()
}

/// The fixes the project's rules made since `since`, by rule.
async fn read_fixes(
    pool: &PgPool,
    project_id: Uuid,
    since: DateTime<Utc>,
) -> Result<HashMap<Uuid, RuleFixes>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "autoRemediationRuleId", "status", "verificationStatus", "incidentId",
                  "alertId", COALESCE("verificationCompletedAt", "approvedAt", "createdAt") AS "at"
           FROM "AutoRemediationSuggestion"
           WHERE "projectId" = $1 AND "autoRemediationRuleId" IS NOT NULL
             AND "createdAt" >= $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(MAX_FIXES)
    .fetch_all(pool)
    .await?;
    let mut fixes: HashMap<Uuid, RuleFixes> = HashMap::new();
    for row in &rows {
        let of_rule = fixes
            .entry(row.try_get("autoRemediationRuleId")?)
            .or_default();
        let incident: Option<Uuid> = row.try_get("incidentId")?;
        let alert: Option<Uuid> = row.try_get("alertId")?;
        if of_rule.last_subject.is_none() {
            of_rule.last_subject = incident
                .map(Subject::Incident)
                .or_else(|| alert.map(Subject::Alert));
        }
        let Some(status) = SuggestionStatus::from_value(row.try_get("status")?) else {
            continue;
        };
        let verification: Option<String> = row.try_get("verificationStatus")?;
        of_rule.runs.push(RuleRun {
            at: row.try_get("at")?,
            status,
            verification: verification
                .as_deref()
                .and_then(VerificationStatus::from_value),
        });
    }
    Ok(fixes)
}

/// Has a rule whose fixes stopped helping ask for approval again, and tells of it: whether this
/// call did (`applySafeRuleDemotion`). A rule a person changed meanwhile is left as they made
/// it.
async fn turn_down(
    services: &AutonomyServices,
    project: &Project,
    rule: &Rule,
    fixes: &RuleFixes,
    health: &FullAutoHealth,
    state: &RuleState,
    now: DateTime<Utc>,
) -> Result<bool, DbError> {
    let row = |columns: &[(&str, Value)]| -> Map<String, Value> {
        columns
            .iter()
            .map(|(column, value)| ((*column).to_string(), value.clone()))
            .collect()
    };
    let changed = services
        .db
        .update_one_by(
            table("AutoRemediationRule")?,
            row(&[
                ("_id", json!(rule.id)),
                ("projectId", json!(project.id)),
                ("executionMode", json!("FullAuto")),
            ]),
            row(&[("executionMode", json!("Suggest"))]),
            &InteractionProps::root(),
        )
        .await?;
    if changed == 0 {
        return Ok(false);
    }
    let notice = DemotionNotice::of(
        &rule.id.to_string(),
        &rule.name,
        project.name.as_deref(),
        health,
    );
    Kept(services.cache.as_ref())
        .keep_rule_state(
            project.id,
            rule.id,
            &RuleState {
                last_demoted_at: Some(now),
                last_promoted_at: state.last_promoted_at,
                last_mode_changed_at: Some(now),
                demotion_count: state.demotion_count + 1,
                last_audit_note: Some(notice.markdown.clone()),
            },
            now,
        )
        .await;
    tracing::info!(
        project_id = %project.id,
        rule_id = %rule.id,
        helped = health.helped,
        judged = health.judged(),
        "a rule that fixed without asking asks for approval again"
    );
    // Told in the channels by nobody: it is the rule that changed, not the incident.
    if let Some(subject) = fixes.last_subject {
        let note = FixNote::on_the_feed(notice.markdown.clone()).in_color(YELLOW_500);
        write_entry(&services.db, project.id, subject, &note).await;
    }
    email_owners(services, project.id, rule, notice).await;
    Ok(true)
}

/// Emails the project's owners that a rule was turned down (`sendDemotionOwnerEmail`). An email
/// that cannot be sent is logged: the rule asks for approval all the same.
async fn email_owners(
    services: &AutonomyServices,
    project_id: Uuid,
    rule: &Rule,
    notice: DemotionNotice,
) {
    let page = if rule.is_for_alerts {
        "alerts/ai/settings"
    } else {
        "incidents/ai/settings"
    };
    let url = escape_html(&format!("{}/{project_id}/{page}", services.dashboard_url));
    let body = format!(
        "{} <br/> <br/> Review AI rule settings here: <a href=\"{url}\">{url}</a>",
        escape_html(&notice.summary)
    );
    let sent = match services.projects.project_owner_recipients(project_id).await {
        Ok(recipients) if recipients.is_empty() => Ok(()),
        Ok(recipients) => {
            services
                .emails
                .send_owner_email(OwnerEmailMessage {
                    project_id,
                    recipients,
                    subject: notice.subject,
                    body,
                    is_html: true,
                })
                .await
        }
        Err(error) => Err(error.to_string()),
    };
    if let Err(error) = sent {
        tracing::error!(
            %project_id,
            rule_id = %rule.id,
            %error,
            "a project's owners were not emailed that a rule asks for approval again"
        );
    }
}

/// A rule that is ready to stop asking, as it is kept
/// (`AdaptiveAutonomyPromotionRecommendation`).
fn recommendation(
    project_id: Uuid,
    rule: &Rule,
    health: &SuggestHealth,
    now: DateTime<Utc>,
) -> Value {
    let (summary, markdown) = promotion_texts(&rule.id.to_string(), &rule.name, health);
    json!({
        "ruleId": rule.id,
        "ruleName": told_name(&rule.name),
        "projectId": project_id,
        "currentMode": "Suggest",
        "recommendedMode": "FullAuto",
        "approvalRate": js::number_value(health.approved_share().unwrap_or_default()),
        "verifiedFixedRate": js::number_value(health.helped_share().unwrap_or_default()),
        "decidedCount": health.decided(),
        "settledRuns": health.judged,
        "recentVerifiedStreak": health.recent_helped,
        "confidenceScore": js::number_value(health.confidence),
        "summaryText": summary,
        "auditMarkdown": markdown,
        "evaluatedAt": iso_time(now),
    })
}

/// Tunes each detector by the verdicts people gave on what it filed since `since`: how many
/// file otherwise now (`evaluateAndPersistDetectorTunings`).
async fn tune_detectors(
    services: &AutonomyServices,
    project_id: Uuid,
    since: DateTime<Utc>,
    now: DateTime<Utc>,
) -> Result<u64, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "insightType", "humanVerdict", "humanVerdictAt", "fingerprint"
           FROM "AIInsight"
           WHERE "projectId" = $1 AND "humanVerdict" IN ('Confirmed', 'Dismissed')
             AND "humanVerdictAt" >= $2 AND "deletedAt" IS NULL
           ORDER BY "humanVerdictAt" DESC LIMIT $3"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(MAX_VERDICTS)
    .fetch_all(&services.pool)
    .await?;
    let mut verdicts: HashMap<String, Vec<Verdict>> = HashMap::new();
    for row in &rows {
        verdicts
            .entry(row.try_get("insightType")?)
            .or_default()
            .push(Verdict {
                is_dismissed: row.try_get::<String, _>("humanVerdict")? == "Dismissed",
                at: row.try_get("humanVerdictAt")?,
                fingerprint: row.try_get("fingerprint")?,
            });
    }
    let kept = Kept(services.cache.as_ref());
    let mut changed = 0;
    for detector in DETECTORS {
        let verdicts = verdicts.remove(detector).unwrap_or_default();
        let before = kept.detector_tuning(project_id, detector).await;
        if verdicts.is_empty() && before.is_none() {
            continue;
        }
        let tuned = tune(before.as_ref(), &verdicts, now);
        kept.keep_detector_tuning(project_id, detector, &tuned)
            .await;
        if tuned.has_changed {
            changed += 1;
            let note = audit_note(&project_id.to_string(), detector, before.as_ref(), &tuned);
            tracing::info!(%project_id, detector, "{note}");
        }
    }
    Ok(changed)
}

/// Warns in the server's log of a project whose investigations find the wrong root cause too
/// often, by the grades they got once their incident's was known
/// (`evaluateProjectInvestigationHealth`).
async fn warn_of_investigations(
    pool: &PgPool,
    project_id: Uuid,
    since: DateTime<Utc>,
) -> Result<(), sqlx::Error> {
    let (graded, right): (i64, i64) = sqlx::query_as(
        r#"SELECT COUNT(*), COUNT(*) FILTER (WHERE run."autoGrade" = 'Match')
           FROM (SELECT "autoGrade", COALESCE("autoGradeAt", "createdAt") AS "at"
                 FROM "AIRun"
                 WHERE "projectId" = $1 AND "runType" = 'Investigation'
                   AND "status" = 'Completed' AND "createdAt" >= $2 AND "deletedAt" IS NULL
                   AND "autoGrade" IN ('Match', 'Partial', 'Mismatch')
                 ORDER BY "createdAt" DESC LIMIT $3) run
           WHERE run."at" >= $2"#,
    )
    .bind(project_id)
    .bind(since)
    .bind(MAX_INVESTIGATIONS)
    .fetch_one(pool)
    .await?;
    let share = right as f64 / graded.max(1) as f64;
    if graded >= MIN_GRADED && share < MIN_RIGHT_SHARE {
        tracing::warn!(
            %project_id,
            "Adaptive Autonomy investigation health warning: the {LOOKBACK_DAYS}-day auto-grade precision is {}% ({right}/{graded}), below the {}% floor",
            js::round(share * 100.0),
            js::round(MIN_RIGHT_SHARE * 100.0)
        );
    }
    Ok(())
}

#[cfg(test)]
#[path = "evaluator_tests.rs"]
mod coverage_tests;
