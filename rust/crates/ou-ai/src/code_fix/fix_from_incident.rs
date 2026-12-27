//! AI SRE - the fix pull request of an incident's or alert's investigation (Node's
//! `FixFromIncidentTaskTrigger`, the `FixFromIncident` recipe), in two forms.
//!
//! ASKED BY A PERSON: after an investigation posts its analysis and records that a change in
//! the code is recommended, "Open fix pull request" on the record's AI card queues the fix,
//! made from the stored copy of that analysis. The recommendation stays a server-side gate, so
//! a stale or forged page cannot turn an investigation that blamed no code into a pull request.
//! The click starts a code task on the person's behalf, so it is held to the repositories they
//! may use in Code ([`super::start_gate`]): a pick they may not use is refused, without one the
//! record's monitor is resolved among theirs only, and the run is held to the repository
//! decided.
//!
//! ON ITS OWN: while the record's fixing switch ("Fix new incidents automatically", or alerts)
//! is on and the AI rules let it ([`super::automatic_pull_requests`]), an investigation whose
//! classification positively says the cause is in the code queues the same fix with no click,
//! once its recommendation is durable. It opens in one of the repositories the rules allow, for
//! review: never merged. It never fails the investigation.
//!
//! What the Remediation step of the AI card says about the fix - being written, done, the one
//! step in the way, or ready to open, and why OneUptime AI did not open it on its own - is
//! [`suggestion_for_subject`].

use ou_code_host::allowance::{
    to_stored_code_repository_ids, CodeRepositoryAllowance, EVERY_CODE_REPOSITORY,
};
use ou_code_host::task_type::CodeFixTaskType;
use ou_db_pg::{DbError, InteractionProps, PgService};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use uuid::Uuid;

use super::automatic_pull_requests::{
    decide, describe, AutomaticFixPullRequest, AutomaticFixPullRequestBlocker,
};
use super::fix_budget::{budget_refusal, FixLane};
use super::on_its_way::{find_turn_on_its_way, Problem};
use super::rule_notes::name_rules;
use super::start_gate::{
    is_everyones_blocker, keep_allowed, repository_choices, suggestion_blocker, PolicyAsk,
    Refusals, ResolutionFacts,
};
use super::subject_run::{
    enqueue, has_connected_repository, investigation_snapshot, latest_investigation,
    run_repository_allowance, subject_service_name, SubjectRun,
};
use super::suggested_fixes::SuggestedFixes;
use super::suggestion::{
    code_fix_offer, finished_fix_outcome, FinishedFixOutcome, Offer, OfferInput,
    FINISHED_FIX_STATUSES,
};
use crate::ai_rules::{pull_request_rules, PullRequestRules, RuleEntity};
use crate::closed_loop::held_levels::held_at_manual;
use crate::code_task::readiness::{resolvable_repositories, resolve_by_name};
use crate::investigation_card::{posted_report_of, SubjectKind};

/// `NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE`: no repository the agent could open the fix
/// pull request in.
pub const NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE: &str = "No connected repository exists for this project, so the agent has nowhere to open the fix pull request. Connect one in Code.";

/// `PICK_A_REPOSITORY_FOR_THE_CODE_FIX_MESSAGES.incident`.
pub const PICK_A_REPOSITORY_FOR_AN_INCIDENT_FIX_MESSAGE: &str = "Several repositories are connected, and none could be matched to this incident's monitor. Pick the one that holds the code to fix.";

/// `PICK_A_REPOSITORY_FOR_THE_CODE_FIX_MESSAGES.alert`.
pub const PICK_A_REPOSITORY_FOR_AN_ALERT_FIX_MESSAGE: &str = "Several repositories are connected, and none could be matched to this alert's monitor. Pick the one that holds the code to fix.";

/// The incident or alert a fix is of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FixSubject {
    /// Which of the two it is.
    pub kind: SubjectKind,
    /// Its id.
    pub id: Uuid,
}

impl FixSubject {
    /// The incident, when it is one.
    pub fn incident_id(self) -> Option<Uuid> {
        (self.kind == SubjectKind::Incident).then_some(self.id)
    }

    /// The alert, when it is one.
    pub fn alert_id(self) -> Option<Uuid> {
        (self.kind == SubjectKind::Alert).then_some(self.id)
    }

    fn label(self) -> &'static str {
        self.kind.name()
    }

    /// The kind of record the AI rules match.
    pub(crate) fn entity(self) -> RuleEntity {
        self.kind.rule_entity()
    }

    fn problem(self) -> Option<Problem> {
        Problem::of_subject(
            CodeFixTaskType::FixFromIncident,
            self.incident_id(),
            self.alert_id(),
        )
    }

    fn refusals(self) -> Refusals {
        Refusals {
            no_connected_repository: NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE,
            pick_a_repository: match self.kind {
                SubjectKind::Incident => PICK_A_REPOSITORY_FOR_AN_INCIDENT_FIX_MESSAGE,
                SubjectKind::Alert => PICK_A_REPOSITORY_FOR_AN_ALERT_FIX_MESSAGE,
            },
        }
    }
}

fn failed(error: sqlx::Error) -> DbError {
    DbError::Database(format!(
        "the fix of an investigation could not be decided: {error}"
    ))
}

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// What a person's click on "Open fix pull request" asks.
#[derive(Debug, Clone)]
pub struct FixAsked<'a> {
    /// The project of the record.
    pub project_id: Uuid,
    /// The investigation the card showed: a stale click is refused, never switched to a newer
    /// analysis.
    pub investigation_run_id: Uuid,
    /// The record.
    pub subject: FixSubject,
    /// Who clicked.
    pub user_id: Uuid,
    /// Their permissions, pinned to the project: whose repositories the fix may use.
    pub person: &'a InteractionProps,
    /// The repository they picked, when the step asked for a pick.
    pub picked_repository_id: Option<Uuid>,
}

/// `createFixTaskFromInvestigation`: queues the fix pull request of the record's latest
/// investigation for the person, and answers its run. Refused, naming the gate: no latest
/// completed investigation that recommends a change in the code with its analysis posted as
/// recorded, no connected repository, a fix of the record on its way, a repository the person
/// may not use, what Code's gate says (the plan and the bill first), or a pick to make.
/// The caller has checked that the person may read the record and act on it.
pub async fn create_fix_task(fixes: &SuggestedFixes, asked: FixAsked<'_>) -> Result<Uuid, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    let subject = asked.subject;
    let label = subject.label();
    let mut connection = pool.acquire().await.map_err(failed)?;

    // The latest investigation, as the card shows it: an older recommendation never stands
    // for a newer analysis that did not recommend a change, is still running or failed.
    let Some(latest) = latest_investigation(
        &mut connection,
        asked.project_id,
        subject.incident_id(),
        subject.alert_id(),
    )
    .await?
    else {
        return Err(bad(format!(
            "No completed AI investigation exists for this {label} — the fix task uses the investigation's posted analysis as its context. Wait for the investigation to complete, or enable AI investigations in the AI settings."
        )));
    };
    if latest.id != asked.investigation_run_id {
        return Err(bad(format!(
            "A newer AI investigation is now available for this {label}. Refresh the page before creating a fix task."
        )));
    }
    if latest.status != "Completed" {
        return Err(bad(format!(
            "The latest AI investigation for this {label} has not completed, so a fix task cannot be created from an older analysis. Wait for the latest investigation to complete successfully."
        )));
    }
    match latest.code_fix_recommendation.as_deref() {
        Some("Recommended") => {}
        Some("Pending") => {
            return Err(bad(format!(
                "The latest AI investigation for this {label} is still deciding whether a code fix is appropriate. Wait for that recommendation to finish before creating a fix task."
            )))
        }
        _ => {
            return Err(bad(format!(
                "The latest AI investigation for this {label} did not recommend a code fix, so a fix pull request task cannot be created from it."
            )))
        }
    }
    // The analysis the recommendation covered, as it was kept with it.
    let snapshot = investigation_snapshot(latest.task_context.as_ref())
        .filter(|(run_id, _)| *run_id == latest.id.to_string());
    let Some((_, analysis)) = snapshot else {
        return Err(bad(format!(
            "The latest AI investigation for this {label} has no complete stored analysis snapshot, so a fix task cannot be created safely. Run a new investigation and try again."
        )));
    };
    // The report the person saw, which must be the one the recommendation covered.
    let posted = posted_report_of(
        pool,
        subject.kind,
        subject.id,
        latest.id,
        latest.completed_at,
    )
    .await
    .map_err(failed)?;
    let Some(posted) = posted else {
        return Err(bad(format!(
            "No posted investigation analysis exists for this {label} and investigation run. Refresh the page and wait for the report to finish publishing before creating a fix task."
        )));
    };
    if posted != analysis {
        return Err(bad(format!(
            "The posted investigation analysis for this {label} does not match its durable recommendation snapshot. Run a new investigation before creating a fix task."
        )));
    }

    if !has_connected_repository(db, pool, asked.project_id, None).await? {
        return Err(bad(NO_CONNECTED_REPOSITORY_FOR_CODE_FIX_MESSAGE));
    }
    // Repeated clicks never fan out into a second pull request.
    if let Some(problem) = subject.problem() {
        if find_turn_on_its_way(&mut connection, asked.project_id, &problem)
            .await
            .map_err(failed)?
            .is_some()
        {
            return Err(bad(format!(
                "A fix pull request task is already queued or running for this {label}. Track its progress in Code."
            )));
        }
    }
    drop(connection);

    let mut task_context = Map::from_iter([
        (
            "sourceInvestigationRunId".to_string(),
            json!(asked.investigation_run_id.to_string()),
        ),
        (
            "sourceInvestigationAnalysisMarkdown".to_string(),
            json!(posted),
        ),
    ]);
    let facts = ResolutionFacts {
        stack_trace: None,
        service_name: subject_service_name(
            pool,
            asked.project_id,
            subject.incident_id(),
            subject.alert_id(),
        )
        .await?,
    };
    let code_repository_id = fixes
        .start_gate()
        .decide_repository(
            asked.project_id,
            &mut task_context,
            asked.person,
            asked.picked_repository_id,
            &facts,
            subject.refusals(),
            &PolicyAsk {
                task_type: CodeFixTaskType::FixFromIncident,
                incident_id: subject.incident_id(),
                alert_id: subject.alert_id(),
            },
        )
        .await?;
    enqueue(
        db,
        pool,
        SubjectRun {
            project_id: asked.project_id,
            task_type: Some(CodeFixTaskType::FixFromIncident),
            incident_id: subject.incident_id(),
            alert_id: subject.alert_id(),
            user_id: Some(asked.user_id),
            task_context,
            llm_provider_id: None,
            code_repository_id: Some(code_repository_id),
            ..SubjectRun::default()
        },
    )
    .await
}

/// Why OneUptime AI did not open the fix pull request on its own
/// (`AutomaticCodeFixBlocker`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AutomaticCodeFixBlocker {
    /// Enable AI is off for the project.
    AiOff,
    /// "Fix new incidents automatically" (or alerts) is off.
    FixOff,
    /// The AI rules could not be read.
    RulesUnreadable,
    /// AI rules are set up and none that fixes matches the record.
    NoMatchingRule,
    /// The AI rules that match have fix pull requests off.
    PullRequestOff,
    /// No connected repository the AI rules allow.
    NoRepository,
    /// People hold these fixes at Level 0 under AI Insights > Autonomy.
    HeldAtManual,
    /// OneUptime AI already opened its share of fix pull requests today.
    DailyLimit,
    /// Nothing stops it now: it opens on its own only when an investigation ends, and what
    /// stopped it then has changed since. A person opens it now.
    ChangedSince,
}

impl AutomaticCodeFixBlocker {
    /// As the wire writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AiOff => "AiOff",
            Self::FixOff => "FixOff",
            Self::RulesUnreadable => "RulesUnreadable",
            Self::NoMatchingRule => "NoMatchingRule",
            Self::PullRequestOff => "PullRequestOff",
            Self::NoRepository => "NoRepository",
            Self::HeldAtManual => "HeldAtManual",
            Self::DailyLimit => "DailyLimit",
            Self::ChangedSince => "ChangedSince",
        }
    }

    /// The rules' blocker, as the Remediation step names it
    /// (`AUTOMATIC_CODE_FIX_BLOCKER_BY_RULE_BLOCKER`).
    fn of_rules(blocker: AutomaticFixPullRequestBlocker) -> Self {
        match blocker {
            AutomaticFixPullRequestBlocker::FixOff => Self::FixOff,
            AutomaticFixPullRequestBlocker::RulesUnreadable => Self::RulesUnreadable,
            AutomaticFixPullRequestBlocker::NoMatchingRule => Self::NoMatchingRule,
            AutomaticFixPullRequestBlocker::PullRequestOff => Self::PullRequestOff,
        }
    }
}

/// A fix pull request of the record, as the step reads it (`InvestigationCodeFixRun`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvestigationFix {
    /// Its task in Code.
    pub task_id: Uuid,
    /// No person asked for it.
    pub is_automatic: bool,
}

/// What the Remediation step says about the fix in the code the record's investigation
/// recommends (`InvestigationCodeFixSuggestion`).
#[derive(Debug, Clone, PartialEq)]
pub struct InvestigationCodeFixSuggestion {
    /// What the step offers.
    pub offer: Offer,
    /// Done: how the fix came out.
    pub fix_outcome: Option<FinishedFixOutcome>,
    /// SetUp: what Code's gate says stands in the way (none: a repository to connect).
    pub blocker: Option<Value>,
    /// InProgress or Done: the fix's task in Code.
    pub task_id: Option<Uuid>,
    /// InProgress or Done: OneUptime AI opened it on its own.
    pub is_automatic: bool,
    /// Act or SetUp: why OneUptime AI did not open it on its own.
    pub automatic_blocker: Option<AutomaticCodeFixBlocker>,
    /// Act, when several repositories the person may use are connected and none is named like
    /// the record's monitor: those to pick from.
    pub repositories: Vec<Value>,
}

impl InvestigationCodeFixSuggestion {
    /// `NO_INVESTIGATION_CODE_FIX_SUGGESTION`: nothing to say.
    pub fn none() -> Self {
        Self {
            offer: Offer::None,
            fix_outcome: None,
            blocker: None,
            task_id: None,
            is_automatic: false,
            automatic_blocker: None,
            repositories: Vec::new(),
        }
    }

    /// `HIDDEN_INVESTIGATION_CODE_FIX_SUGGESTION`: the fix is there, in a task the reader may
    /// not read - nothing of it, and no task to link to.
    pub fn hidden() -> Self {
        Self {
            offer: Offer::Done,
            fix_outcome: Some(FinishedFixOutcome::Hidden),
            ..Self::none()
        }
    }

    /// `investigationCodeFixSuggestionToJSON`.
    pub fn to_json(&self) -> Value {
        json!({
            "offer": self.offer.as_str(),
            "fixOutcome": self.fix_outcome.map(FinishedFixOutcome::as_str),
            "blocker": self.blocker,
            "aiRunId": self.task_id.map(|id| id.to_string()),
            "isAutomatic": self.is_automatic,
            "automaticBlocker": self.automatic_blocker.map(AutomaticCodeFixBlocker::as_str),
            "repositories": self.repositories,
        })
    }
}

/// What the step's answer is decided from (`InvestigationCodeFixSuggestionInput`).
#[derive(Debug, Clone, Default)]
pub struct SuggestionInput {
    /// The project has AI on.
    pub is_ai_enabled: bool,
    /// The latest investigation completed and recommends a change in the code.
    pub is_code_fix_recommended: bool,
    /// A fix pull request of the record queued or being written.
    pub active_fix: Option<InvestigationFix>,
    /// The latest one that did its work, and how it stands: none while a reply in Code works.
    pub finished_fix: Option<(InvestigationFix, Option<FinishedFixOutcome>)>,
    /// The project has a repository OneUptime AI can open a pull request in.
    pub has_connected_repository: bool,
    /// What Code's gate says, when it says anything.
    pub blocker: Option<Value>,
    /// Why it was not opened on its own (read only when no fix exists).
    pub automatic_blocker: Option<AutomaticCodeFixBlocker>,
    /// The repositories the person may pick for it.
    pub repositories: Vec<Value>,
}

/// `getInvestigationCodeFixSuggestion`.
pub fn investigation_code_fix_suggestion(input: SuggestionInput) -> InvestigationCodeFixSuggestion {
    // A reply to the finished fix is under way: work in progress.
    let is_working_again = input
        .finished_fix
        .as_ref()
        .is_some_and(|(_, outcome)| outcome.is_none());
    let offer = code_fix_offer(OfferInput {
        is_ai_enabled: input.is_ai_enabled,
        applies: input.is_code_fix_recommended,
        has_active_fix: input.active_fix.is_some() || is_working_again,
        has_finished_fix: input.finished_fix.is_some(),
        has_connected_repository: input.has_connected_repository,
        is_blocked: input.blocker.is_some(),
        // The investigation's report is on screen: worth the one setup step.
        is_backed_by_evidence: true,
    });
    match offer {
        Offer::None => InvestigationCodeFixSuggestion::none(),
        Offer::InProgress | Offer::Done => {
            let run = input
                .active_fix
                .or_else(|| input.finished_fix.as_ref().map(|(fix, _)| *fix));
            InvestigationCodeFixSuggestion {
                offer,
                fix_outcome: if offer == Offer::Done {
                    input
                        .finished_fix
                        .as_ref()
                        .and_then(|(_, outcome)| *outcome)
                } else {
                    None
                },
                blocker: None,
                task_id: run.map(|run| run.task_id),
                is_automatic: run.is_some_and(|run| run.is_automatic),
                automatic_blocker: None,
                repositories: Vec::new(),
            }
        }
        Offer::SetUp | Offer::Act => {
            // A pick is the fix's own step, and one repository is no choice.
            let repositories = if offer == Offer::Act && input.repositories.len() > 1 {
                input.repositories
            } else {
                Vec::new()
            };
            InvestigationCodeFixSuggestion {
                offer,
                fix_outcome: None,
                // A repository to connect comes first: Code's gate needs one to ask.
                blocker: input
                    .blocker
                    .filter(|_| offer == Offer::SetUp && input.has_connected_repository),
                task_id: None,
                is_automatic: false,
                automatic_blocker: input.automatic_blocker,
                repositories,
            }
        }
    }
}

/// The project's AI switch and the record's fixing switch, as the triggers read them: none
/// when the project is gone.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProjectSwitches {
    /// Enable AI (`enableAi !== false`).
    pub is_ai_on: bool,
    /// Fix new incidents (or alerts) automatically (`=== true`).
    pub is_fixing_on: bool,
}

/// The project's switches for the record's kind.
pub(crate) async fn project_switches(
    pool: &PgPool,
    project_id: Uuid,
    entity: RuleEntity,
) -> Result<Option<ProjectSwitches>, sqlx::Error> {
    let switch = match entity {
        RuleEntity::Incident => r#""enableAutomaticIncidentRemediation""#,
        RuleEntity::Alert => r#""enableAutomaticAlertRemediation""#,
    };
    let sql = format!(
        r#"SELECT COALESCE("enableAi", TRUE) AS "isAiOn", COALESCE({switch}, FALSE) AS "isFixingOn"
             FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_optional(pool)
        .await?;
    row.map(|row| {
        Ok(ProjectSwitches {
            is_ai_on: row.try_get("isAiOn")?,
            is_fixing_on: row.try_get("isFixingOn")?,
        })
    })
    .transpose()
}

/// The newest fix pull request of the record that did its work.
#[derive(Debug, Clone)]
struct FinishedRun {
    id: Uuid,
    status: String,
    user_id: Option<Uuid>,
    code_task_id: Option<Uuid>,
}

async fn finished_run(
    pool: &PgPool,
    project_id: Uuid,
    subject: FixSubject,
) -> Result<Option<FinishedRun>, sqlx::Error> {
    let column = match subject.kind {
        SubjectKind::Incident => r#""triggeredByIncidentId""#,
        SubjectKind::Alert => r#""triggeredByAlertId""#,
    };
    let sql = format!(
        r#"SELECT "_id", "status", "userId", "codeTaskId" FROM "AIRun"
            WHERE "projectId" = $1 AND "runType" = 'CodeFix' AND "codeFixTaskType" = $2
              AND "status" = ANY($3) AND {column} = $4 AND "deletedAt" IS NULL
            ORDER BY "createdAt" DESC, "_id" DESC
            LIMIT 1"#
    );
    let statuses: Vec<String> = FINISHED_FIX_STATUSES
        .iter()
        .map(ToString::to_string)
        .collect();
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(project_id)
        .bind(CodeFixTaskType::FixFromIncident.as_str())
        .bind(statuses)
        .bind(subject.id)
        .fetch_optional(pool)
        .await?;
    row.map(|row| {
        Ok(FinishedRun {
            id: row.try_get("_id")?,
            status: row
                .try_get::<Option<String>, _>("status")?
                .unwrap_or_default(),
            user_id: row.try_get("userId")?,
            code_task_id: row.try_get("codeTaskId")?,
        })
    })
    .transpose()
}

/// The status of a task's latest turn (`CodeTaskRuns.getLatestTurn`): its newest reply, or the
/// task itself.
async fn latest_turn(
    pool: &PgPool,
    project_id: Uuid,
    task_id: Uuid,
) -> Result<Option<(Option<String>, Option<bool>)>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "status", "needsUserInput" FROM "AIRun"
            WHERE "projectId" = $1 AND "runType" = 'CodeFix' AND "deletedAt" IS NULL
              AND ("_id" = $2 OR "codeTaskId" = $2)
            ORDER BY ("codeTaskId" IS NULL) ASC, "createdAt" DESC, "_id" DESC
            LIMIT 1"#,
    )
    .bind(project_id)
    .bind(task_id)
    .fetch_optional(pool)
    .await?;
    row.map(|row| Ok((row.try_get("status")?, row.try_get("needsUserInput")?)))
        .transpose()
}

/// `getSuggestionForSubject`: what the Remediation step of the record's AI card says about the
/// fix in the code its investigation recommends, for `reader` - who may read the record, as the
/// caller checked. Asks only what the answer needs. A fix in a task the reader may not read
/// says it is there, and nothing more; the pull request it would open is offered by the rule a
/// click is held to.
pub async fn suggestion_for_subject(
    fixes: &SuggestedFixes,
    project_id: Uuid,
    subject: FixSubject,
    reader: &InteractionProps,
) -> Result<InvestigationCodeFixSuggestion, DbError> {
    let (db, pool) = (fixes.db(), fixes.pool());
    let switches = project_switches(pool, project_id, subject.entity())
        .await
        .map_err(failed)?;
    let Some(switches) = switches.filter(|switches| switches.is_ai_on) else {
        return Ok(InvestigationCodeFixSuggestion::none());
    };
    let mut connection = pool.acquire().await.map_err(failed)?;
    let latest = latest_investigation(
        &mut connection,
        project_id,
        subject.incident_id(),
        subject.alert_id(),
    )
    .await?;
    if !latest
        .as_ref()
        .is_some_and(|latest| latest.recommends_code_fix())
    {
        return Ok(InvestigationCodeFixSuggestion::none());
    }
    let latest_id = latest.map(|latest| latest.id);

    // The fix on its way - its first turn, Try again, or a reply - or the newest that did its
    // work: the step never offers a second fix beside one.
    let active = match subject.problem() {
        Some(problem) => find_turn_on_its_way(&mut connection, project_id, &problem)
            .await
            .map_err(failed)?,
        None => None,
    };
    drop(connection);
    let finished = match active {
        Some(_) => None,
        None => finished_run(pool, project_id, subject)
            .await
            .map_err(failed)?,
    };
    let fix_task_id = active.map(|turn| turn.task_id()).or_else(|| {
        finished
            .as_ref()
            .map(|run| run.code_task_id.unwrap_or(run.id))
    });
    if let Some(task_id) = fix_task_id {
        let readable = fixes
            .runs(project_id)
            .readable_ids(&[task_id], reader)
            .await?;
        if !readable.contains(&task_id) {
            return Ok(InvestigationCodeFixSuggestion::hidden());
        }
    }
    let finished_fix = match (&finished, fix_task_id) {
        (Some(run), Some(task_id)) => {
            let latest = latest_turn(pool, project_id, task_id)
                .await
                .map_err(failed)?;
            let (status, needs_user_input) = latest.unwrap_or((Some(run.status.clone()), None));
            Some((
                InvestigationFix {
                    task_id,
                    is_automatic: run.user_id.is_none(),
                },
                finished_fix_outcome(&run.status, status.as_deref(), needs_user_input),
            ))
        }
        _ => None,
    };

    // A fix on its way or done was opened in a repository: whether one is still connected does
    // not change what the step links to.
    let has_fix = active.is_some() || finished_fix.is_some();
    let mut has_connected = has_fix || has_connected_repository(db, pool, project_id, None).await?;
    let mut blocker = None;
    let mut repositories = Vec::new();
    if !has_fix && has_connected {
        let start_gate = fixes.start_gate();
        let usage = start_gate.usable_repositories(project_id, reader).await?;
        has_connected = usage.connected_count > 0;
        if has_connected {
            let facts = ResolutionFacts {
                stack_trace: None,
                service_name: subject_service_name(
                    pool,
                    project_id,
                    subject.incident_id(),
                    subject.alert_id(),
                )
                .await?,
            };
            let start = start_gate
                .check(
                    reader,
                    project_id,
                    &facts,
                    &usage.allowance,
                    &PolicyAsk {
                        task_type: CodeFixTaskType::FixFromIncident,
                        incident_id: subject.incident_id(),
                        alert_id: subject
                            .alert_id()
                            .filter(|_| subject.incident_id().is_none()),
                    },
                    &Map::new(),
                )
                .await;
            // Connected, and none the reader may use: nothing they do here opens it - unless
            // what stops everyone in the project comes first.
            if usage.usable.is_empty() && !is_everyones_blocker(start.blocker.as_ref()) {
                return Ok(InvestigationCodeFixSuggestion::none());
            }
            blocker = start
                .blocker
                .as_ref()
                .map(|blocker| suggestion_blocker(blocker, start.code_repository_id));
            // The record's monitor names none of the reader's repositories for certain.
            if start.code_repository_id.is_none() {
                repositories = repository_choices(&usage);
            }
        }
    }
    let automatic_blocker = if has_fix {
        None
    } else {
        Some(automatic_blocker(db, pool, project_id, subject, switches).await?)
    };
    tracing::debug!(%project_id, investigation = ?latest_id, "AI: the fix pull request of an investigation was read for its card");
    Ok(investigation_code_fix_suggestion(SuggestionInput {
        is_ai_enabled: true,
        is_code_fix_recommended: true,
        active_fix: active.map(|turn| InvestigationFix {
            task_id: turn.task_id(),
            is_automatic: turn.user_id.is_none(),
        }),
        finished_fix,
        has_connected_repository: has_connected,
        blocker,
        automatic_blocker,
        repositories,
    }))
}

/// `getAutomaticCodeFixBlocker`: why OneUptime AI did not open the fix pull request on its own,
/// asked with the automatic trigger's own gates in its order, with the project's settings of
/// now. Nothing stopping it now is [`AutomaticCodeFixBlocker::ChangedSince`].
async fn automatic_blocker(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    subject: FixSubject,
    switches: ProjectSwitches,
) -> Result<AutomaticCodeFixBlocker, DbError> {
    if !switches.is_ai_on {
        return Ok(AutomaticCodeFixBlocker::AiOff);
    }
    let fix = AutomaticFixPullRequest::CodeFix;
    if let Some(blocker) = decide(
        switches.is_fixing_on,
        Some(&PullRequestRules::default()),
        fix,
    )
    .blocker
    {
        return Ok(AutomaticCodeFixBlocker::of_rules(blocker));
    }
    let rules = pull_request_rules(pool, project_id, subject.entity(), subject.id).await;
    let decision = decide(switches.is_fixing_on, rules.as_ref(), fix);
    if let Some(blocker) = decision.blocker {
        return Ok(AutomaticCodeFixBlocker::of_rules(blocker));
    }
    if !has_connected_repository(db, pool, project_id, Some(&decision.repositories)).await? {
        return Ok(AutomaticCodeFixBlocker::NoRepository);
    }
    let recipe = CodeFixTaskType::FixFromIncident;
    let context = context_of_allowance(&decision.repositories);
    let repository = resolve_repository(db, pool, project_id, (subject, recipe), &context).await;
    if held_at_manual(pool, project_id, recipe, repository)
        .await?
        .is_some()
    {
        return Ok(AutomaticCodeFixBlocker::HeldAtManual);
    }
    let mut connection = pool.acquire().await.map_err(failed)?;
    let lane = FixLane::of(subject.incident_id(), subject.alert_id());
    if budget_refusal(&mut connection, project_id, lane)
        .await
        .map_err(failed)?
        .is_some()
    {
        return Ok(AutomaticCodeFixBlocker::DailyLimit);
    }
    Ok(AutomaticCodeFixBlocker::ChangedSince)
}

/// What the automatic gate reads (`AutoFixTaskGateInput`).
#[derive(Debug, Clone, Copy, Default)]
pub struct AutoFixGateInput<'a> {
    /// The project's switches: none when it is gone.
    pub project: Option<ProjectSwitches>,
    /// The record's kind: none for neither or both.
    pub entity: Option<RuleEntity>,
    /// The AI rules, once read: `Some(None)` when they could not be; `None` while they have
    /// not been read, which asks only the project's switches.
    pub rules: Option<Option<&'a PullRequestRules>>,
    /// A connected repository the rules allow exists.
    pub has_connected_repository: bool,
    /// A fix of the record is on its way.
    pub has_fix_on_its_way: bool,
}

/// What the automatic gate decides (`AutoFixTaskGateDecision`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutoFixDecision {
    /// Whether the fix is queued.
    pub enqueue: bool,
    /// Why not, for the debug log; or that it passed.
    pub reason: String,
    /// The repositories it may open in, once it may open.
    pub repositories: CodeRepositoryAllowance,
    /// The LLM provider the rules that open it pick.
    pub llm_provider_id: Option<Uuid>,
    /// The rules that open it.
    pub ai_rule_ids: Vec<Uuid>,
}

impl AutoFixDecision {
    /// What the context of its run starts with: the repositories that hold it, and the rules
    /// whose notes its agent reads.
    pub(crate) fn task_context(&self) -> Map<String, Value> {
        let mut context = context_of_allowance(&self.repositories);
        name_rules(&mut context, &self.ai_rule_ids);
        context
    }
}

/// `shouldAutoEnqueueFixTask`: Enable AI, the record's fixing switch and its AI rules, a
/// repository they allow, and no fix of the record on its way. The investigation has already
/// durably recommended a change in the code.
pub fn should_auto_enqueue(input: AutoFixGateInput<'_>) -> AutoFixDecision {
    automatic_gate(
        input,
        AutomaticFixPullRequest::CodeFix,
        CodeFixTaskType::FixFromIncident,
    )
}

/// The gates of a pull request OneUptime AI opens on its own for an incident or an alert
/// (`pull_request`, of the recipe `recipe`): Enable AI, the record's fixing switch and the AI
/// rules' switch for that pull request, a repository they allow, and no run of the recipe on
/// its way for the record.
pub(crate) fn automatic_gate(
    input: AutoFixGateInput<'_>,
    pull_request: AutomaticFixPullRequest,
    recipe: CodeFixTaskType,
) -> AutoFixDecision {
    let skip = |reason: String| AutoFixDecision {
        enqueue: false,
        reason,
        repositories: EVERY_CODE_REPOSITORY,
        llm_provider_id: None,
        ai_rule_ids: Vec::new(),
    };
    let Some(project) = input.project else {
        return skip("project not found".to_string());
    };
    if !project.is_ai_on {
        return skip("AI is disabled for the project".to_string());
    }
    let Some(entity) = input.entity else {
        return skip("exactly one incident or alert subject is required".to_string());
    };
    let not_read = PullRequestRules::default();
    let rules = input.rules.unwrap_or(Some(&not_read));
    let decision = decide(project.is_fixing_on, rules, pull_request);
    if let Some(blocker) = decision.blocker {
        return skip(describe(blocker, entity, pull_request));
    }
    if !input.has_connected_repository {
        return skip("project has no connected repository the AI rules allow".to_string());
    }
    if input.has_fix_on_its_way {
        return skip(format!(
            "a non-terminal {} run already exists for this subject",
            recipe.as_str()
        ));
    }
    AutoFixDecision {
        enqueue: true,
        reason: "passed fixing, rule, repository and dedupe gates".to_string(),
        repositories: decision.repositories,
        llm_provider_id: decision.llm_provider_id,
        ai_rule_ids: decision.ai_rule_ids,
    }
}

/// `autoEnqueueFromRecommendedInvestigation`: queues the fix pull request of an investigation
/// that durably recommends a change in the code, when the project lets OneUptime AI open it on
/// its own. Never fails: every failure is logged, as a follow-up must not fail the
/// investigation. No person asked for it, so the rules' repositories hold it.
pub async fn auto_enqueue_from_recommended_investigation(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    investigation_run_id: Uuid,
    analysis: &str,
    subject: FixSubject,
) {
    match auto_enqueue(
        db,
        pool,
        project_id,
        investigation_run_id,
        analysis,
        subject,
    )
    .await
    {
        Ok(Ok(run_id)) => tracing::info!(
            %project_id,
            %run_id,
            "AI: queued the fix pull request of {} {} after a confident investigation.",
            subject.label(),
            subject.id
        ),
        Ok(Err(reason)) => tracing::debug!(
            %project_id,
            "AI: not auto-enqueueing fix task - {reason}."
        ),
        Err(error) => tracing::error!(
            %project_id,
            "AI: failed to auto-enqueue fix task: {error}"
        ),
    }
}

/// The automatic form's gates, in Node's order: the run, or why none was queued.
async fn auto_enqueue(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    investigation_run_id: Uuid,
    analysis: &str,
    subject: FixSubject,
) -> Result<Result<Uuid, String>, DbError> {
    if analysis.trim().is_empty() {
        return Ok(Err(
            "the recommended investigation has no complete stored analysis snapshot".to_string(),
        ));
    }
    let project = project_switches(pool, project_id, subject.entity())
        .await
        .map_err(failed)?;
    // The cheapest gate first: the project's switches, before the rules are read.
    let switches_only = should_auto_enqueue(AutoFixGateInput {
        project,
        entity: Some(subject.entity()),
        rules: None,
        has_connected_repository: true,
        has_fix_on_its_way: false,
    });
    if !switches_only.enqueue {
        return Ok(Err(switches_only.reason));
    }
    // The source is read again once the engine durably settled it: an older overlapping
    // investigation never authorizes a fix once a newer one is the latest.
    let mut connection = pool.acquire().await.map_err(failed)?;
    let latest = latest_investigation(
        &mut connection,
        project_id,
        subject.incident_id(),
        subject.alert_id(),
    )
    .await?;
    let is_source = latest.is_some_and(|latest| {
        latest.id == investigation_run_id
            && latest.recommends_code_fix()
            && investigation_snapshot(latest.task_context.as_ref())
                == Some((investigation_run_id.to_string(), analysis.to_string()))
    });
    if !is_source {
        return Ok(Err(
            "the source is no longer the latest durably Recommended investigation".to_string(),
        ));
    }
    let lane = FixLane::of(subject.incident_id(), subject.alert_id());
    if let Some(reason) = budget_refusal(&mut connection, project_id, lane)
        .await
        .map_err(failed)?
    {
        return Ok(Err(reason));
    }
    let rules = pull_request_rules(pool, project_id, subject.entity(), subject.id).await;
    let with_rules = should_auto_enqueue(AutoFixGateInput {
        project,
        entity: Some(subject.entity()),
        rules: Some(rules.as_ref()),
        has_connected_repository: true,
        has_fix_on_its_way: false,
    });
    if !with_rules.enqueue {
        return Ok(Err(with_rules.reason));
    }
    let has_connected =
        has_connected_repository(db, pool, project_id, Some(&with_rules.repositories)).await?;
    let on_its_way = match subject.problem() {
        Some(problem) => find_turn_on_its_way(&mut connection, project_id, &problem)
            .await
            .map_err(failed)?
            .is_some(),
        None => false,
    };
    drop(connection);
    let decision = should_auto_enqueue(AutoFixGateInput {
        project,
        entity: Some(subject.entity()),
        rules: Some(rules.as_ref()),
        has_connected_repository: has_connected,
        has_fix_on_its_way: on_its_way,
    });
    if !decision.enqueue {
        return Ok(Err(decision.reason));
    }
    let mut task_context = decision.task_context();
    task_context.extend([
        (
            "sourceInvestigationRunId".to_string(),
            json!(investigation_run_id.to_string()),
        ),
        (
            "sourceInvestigationAnalysisMarkdown".to_string(),
            json!(analysis),
        ),
    ]);
    let recipe = CodeFixTaskType::FixFromIncident;
    let code_repository_id =
        resolve_repository(db, pool, project_id, (subject, recipe), &task_context).await;
    if let Some(held) = held_at_manual(pool, project_id, recipe, code_repository_id).await? {
        return Ok(Err(held));
    }
    let run_id = enqueue(
        db,
        pool,
        SubjectRun {
            project_id,
            task_type: Some(recipe),
            incident_id: subject.incident_id(),
            alert_id: subject.alert_id(),
            user_id: None,
            task_context,
            llm_provider_id: decision.llm_provider_id,
            code_repository_id,
            ..SubjectRun::default()
        },
    )
    .await?;
    Ok(Ok(run_id))
}

/// The context of a run held to the repositories `allowance` allows.
fn context_of_allowance(allowance: &CodeRepositoryAllowance) -> Map<String, Value> {
    to_stored_code_repository_ids(allowance)
        .map(|ids| ("allowedCodeRepositoryIds".to_string(), json!(ids)))
        .into_iter()
        .collect()
}

/// `CodeFixRunRepository.resolveForNewRun`: the repository a new run of the record's fix of
/// `recipe` is queued on - the one named like the record's monitor among those its context
/// allows, or the only one - or none, when none resolves or the lookup fails: a queued run is
/// never held back for it, and says so when it starts.
pub(crate) async fn resolve_repository(
    db: &PgService,
    pool: &PgPool,
    project_id: Uuid,
    (subject, recipe): (FixSubject, CodeFixTaskType),
    task_context: &Map<String, Value>,
) -> Option<Uuid> {
    let resolve = async {
        let context = Value::Object(task_context.clone());
        let allowance = run_repository_allowance(Some(&context));
        let resolvable = keep_allowed(
            &allowance,
            resolvable_repositories(db, pool, project_id).await?,
        );
        let service_name =
            subject_service_name(pool, project_id, subject.incident_id(), subject.alert_id())
                .await?;
        Ok::<_, DbError>(resolve_by_name(service_name.as_deref(), &resolvable))
    };
    resolve.await.unwrap_or_else(|error| {
        tracing::error!(%project_id, "Could not decide the repository of a new {} run; it is queued without one: {error}", recipe.as_str());
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(n: u128, is_automatic: bool) -> InvestigationFix {
        InvestigationFix {
            task_id: Uuid::from_u128(n),
            is_automatic,
        }
    }

    fn ready() -> SuggestionInput {
        SuggestionInput {
            is_ai_enabled: true,
            is_code_fix_recommended: true,
            has_connected_repository: true,
            automatic_blocker: Some(AutomaticCodeFixBlocker::FixOff),
            ..SuggestionInput::default()
        }
    }

    #[test]
    fn the_step_offers_the_fix_in_the_order_a_person_meets_the_answers() {
        let act = investigation_code_fix_suggestion(ready());
        assert_eq!(act.offer, Offer::Act);
        assert_eq!(act.automatic_blocker, Some(AutomaticCodeFixBlocker::FixOff));
        // Nothing recommended: nothing said.
        let none = investigation_code_fix_suggestion(SuggestionInput {
            is_code_fix_recommended: false,
            ..ready()
        });
        assert_eq!(none, InvestigationCodeFixSuggestion::none());
        // On its way: its task, and who asked, and nothing else.
        let working = investigation_code_fix_suggestion(SuggestionInput {
            active_fix: Some(fix(7, true)),
            ..ready()
        });
        assert_eq!(
            (
                working.offer,
                working.task_id,
                working.is_automatic,
                working.automatic_blocker
            ),
            (Offer::InProgress, Some(Uuid::from_u128(7)), true, None)
        );
        // Done, and a reply working on it again.
        let done = investigation_code_fix_suggestion(SuggestionInput {
            finished_fix: Some((fix(8, false), Some(FinishedFixOutcome::Fixed))),
            ..ready()
        });
        assert_eq!(
            (done.offer, done.fix_outcome),
            (Offer::Done, Some(FinishedFixOutcome::Fixed))
        );
        let again = investigation_code_fix_suggestion(SuggestionInput {
            finished_fix: Some((fix(8, false), None)),
            ..ready()
        });
        assert_eq!((again.offer, again.fix_outcome), (Offer::InProgress, None));
    }

    #[test]
    fn a_setup_step_says_what_code_says_only_once_a_repository_is_connected() {
        let blocker = json!({ "type": "NoAgent", "message": "No Runner is online." });
        let blocked = investigation_code_fix_suggestion(SuggestionInput {
            blocker: Some(blocker.clone()),
            ..ready()
        });
        assert_eq!(
            (blocked.offer, blocked.blocker),
            (Offer::SetUp, Some(blocker.clone()))
        );
        let no_repository = investigation_code_fix_suggestion(SuggestionInput {
            has_connected_repository: false,
            blocker: Some(blocker),
            ..ready()
        });
        assert_eq!(
            (no_repository.offer, no_repository.blocker),
            (Offer::SetUp, None)
        );
        // One repository is no choice; two are.
        let one = investigation_code_fix_suggestion(SuggestionInput {
            repositories: vec![json!({ "id": "a", "name": "a" })],
            ..ready()
        });
        assert!(one.repositories.is_empty());
        let two = investigation_code_fix_suggestion(SuggestionInput {
            repositories: vec![json!({ "id": "a" }), json!({ "id": "b" })],
            ..ready()
        });
        assert_eq!(two.repositories.len(), 2);
    }

    #[test]
    fn the_suggestion_is_written_as_the_dashboard_reads_it() {
        assert_eq!(
            InvestigationCodeFixSuggestion::hidden().to_json(),
            json!({
                "offer": "Done", "fixOutcome": "Hidden", "blocker": null, "aiRunId": null,
                "isAutomatic": false, "automaticBlocker": null, "repositories": [],
            })
        );
    }

    #[test]
    fn the_automatic_fix_passes_every_gate_or_says_which_stopped_it() {
        let on = ProjectSwitches {
            is_ai_on: true,
            is_fixing_on: true,
        };
        let input = AutoFixGateInput {
            project: Some(on),
            entity: Some(RuleEntity::Incident),
            rules: None,
            has_connected_repository: true,
            has_fix_on_its_way: false,
        };
        assert!(should_auto_enqueue(input).enqueue);
        for (input, reason) in [
            (
                AutoFixGateInput {
                    project: None,
                    ..input
                },
                "project not found",
            ),
            (
                AutoFixGateInput {
                    project: Some(ProjectSwitches {
                        is_ai_on: false,
                        ..on
                    }),
                    ..input
                },
                "AI is disabled for the project",
            ),
            (
                AutoFixGateInput {
                    entity: None,
                    ..input
                },
                "exactly one incident or alert subject is required",
            ),
            (
                AutoFixGateInput {
                    project: Some(ProjectSwitches {
                        is_fixing_on: false,
                        ..on
                    }),
                    ..input
                },
                "project has fixing new incidents automatically off, and its fix pull requests open only while it is on",
            ),
            (
                AutoFixGateInput {
                    rules: Some(None),
                    ..input
                },
                "the AI rules could not be read, so no fix pull requests open",
            ),
            (
                AutoFixGateInput {
                    has_connected_repository: false,
                    ..input
                },
                "project has no connected repository the AI rules allow",
            ),
            (
                AutoFixGateInput {
                    has_fix_on_its_way: true,
                    ..input
                },
                "a non-terminal FixFromIncident run already exists for this subject",
            ),
        ] {
            let decided = should_auto_enqueue(input);
            assert_eq!((decided.enqueue, decided.reason.as_str()), (false, reason));
        }
    }
}

#[cfg(test)]
#[path = "fix_from_incident_tests.rs"]
mod coverage_tests;
