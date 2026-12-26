//! Closed-loop overview summary and autonomy update handlers.

use super::autonomy_cache::*;
use super::*;
use crate::code_task::access::{select_of, table, Repository};
use crate::unified_approval::{
    ApprovalContext, ApprovalError, UnifiedApprovalItem, UnifiedApprovalListOptions,
};
use crate::AiError;
use chrono::{DateTime, Duration, Utc};
use ou_code_host::task_type::CodeFixTaskType;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

// ---------------------------------------------------------------------------------------------
// The summary's sources
// ---------------------------------------------------------------------------------------------

/// The approval as the overview lists it (`toPendingApprovalItem`).
pub(super) fn pending_approval_item(item: &UnifiedApprovalItem) -> Value {
    let mut out = Map::new();
    out.insert("id".to_string(), json!(item.id));
    out.insert("engine".to_string(), json!(item.engine.as_str()));
    out.insert("engineLabel".to_string(), json!(item.engine.label()));
    out.insert("sourceRecordId".to_string(), json!(item.source_record_id));
    out.insert("title".to_string(), json!(item.title));
    out.insert("summary".to_string(), json!(item.summary));
    out.insert("riskLevel".to_string(), json!(item.risk_level.as_str()));
    out.insert("status".to_string(), json!(item.status.as_str()));
    out.insert(
        "requiredApprovals".to_string(),
        json!(item.required_approvals),
    );
    out.insert(
        "receivedApprovals".to_string(),
        json!(item.received_approvals),
    );
    if let Some(fingerprint) = item.plan_fingerprint.as_ref().filter(|f| !f.is_empty()) {
        out.insert("planFingerprint".to_string(), json!(fingerprint));
    }
    out.insert("createdAt".to_string(), json!(trust::iso(item.created_at)));
    if let Some(expires_at) = item.expires_at {
        out.insert("expiresAt".to_string(), json!(trust::iso(expires_at)));
    }
    if let Some(path) = item.deep_link_path.as_ref().filter(|path| !path.is_empty()) {
        out.insert("deepLinkPath".to_string(), json!(path));
    }
    out.insert(
        "canCurrentUserApprove".to_string(),
        json!(item.can_current_user_approve),
    );
    if let Some(reason) = item
        .cannot_approve_reason
        .as_ref()
        .filter(|r| !r.is_empty())
    {
        out.insert("cannotApproveReason".to_string(), json!(reason));
    }
    out.insert(
        "requiresDismissReason".to_string(),
        json!(item.requires_dismiss_reason),
    );
    if let Some(step) = item
        .metadata
        .as_ref()
        .and_then(|metadata| metadata.get("approvalStep"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|step| !step.is_empty())
    {
        out.insert("expectedApprovalStep".to_string(), json!(step));
    }
    Value::Object(out)
}

/// The SLOs' deployment gate, as the overview reads it (`evaluateSloErrorBudgetState` with no
/// tiers or burn-rate rules): the enabled, unarchived SLOs and those that froze deployments.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct SloSummary {
    pub(super) evaluated: u64,
    pub(super) frozen: u64,
}

/// The pull requests AI opened, as `getOutcomeStats` counts them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct OutcomeFigures {
    pub(super) merged: i64,
    pub(super) open: i64,
    pub(super) verified: i64,
    pub(super) regressed: i64,
}

/// What the overview scores lanes on (`ScopedOutcomeLoadResult`).
#[derive(Debug, Default)]
pub(super) struct HistoricalOutcomes {
    pub(super) outcomes: Vec<AutonomyTaskOutcome>,
    pub(super) demotions: HashMap<CodeFixTaskType, AutonomyDemotion>,
    pub(super) degraded: bool,
}

pub(super) fn row_text(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::to_string)
        .filter(|text| !text.is_empty())
}

pub(super) fn row_id(row: &Map<String, Value>, key: &str) -> String {
    row_text(row, key)
        .map(|id| id.trim().to_ascii_lowercase())
        .unwrap_or_default()
}

pub(super) fn row_time(row: &Map<String, Value>, key: &str) -> Option<DateTime<Utc>> {
    match row.get(key)? {
        Value::String(text) => trust::parse_time(text),
        Value::Object(object) => object
            .get("value")
            .and_then(Value::as_str)
            .and_then(trust::parse_time),
        _ => None,
    }
}

impl ClosedLoopState {
    pub(super) async fn read_pending_approvals(
        &self,
        caller: &Caller,
        now: DateTime<Utc>,
        degraded: &mut Degraded,
    ) -> (Vec<Value>, usize) {
        let Some(user_id) = caller.user_id() else {
            return (Vec::new(), 0);
        };
        let context = ApprovalContext::new(&caller.project_id, user_id, &caller.props, now);
        let options = UnifiedApprovalListOptions {
            limit: Some(CLOSED_LOOP_OVERVIEW_MAX_PENDING_APPROVALS),
            ..UnifiedApprovalListOptions::default()
        };
        let result = self
            .approvals
            .list_pending_approvals(&context, &options)
            .await;
        if !result.degraded_engines.is_empty() {
            degraded.push("approvals");
        }
        (
            result.items.iter().map(pending_approval_item).collect(),
            result.total_count,
        )
    }

    pub(super) async fn count_detected_insights(
        &self,
        caller: &Caller,
        window_start: DateTime<Utc>,
        degraded: &mut Degraded,
    ) -> Option<u64> {
        let counted = async {
            let query = query_of([
                ("projectId", json!(caller.project_id)),
                (
                    "createdAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": trust::iso(window_start) }),
                ),
            ]);
            self.service
                .count_by(table("AIInsight")?, query, None, &caller.props, false)
                .await
        }
        .await;
        match counted {
            Ok(count) => Some(count.count),
            Err(error) if is_permission_or_plan_error(&error) => None,
            Err(error) => {
                tracing::warn!(project_id = %caller.project_id, "ClosedLoopOverviewReader: failed to count AI insights: {error}");
                degraded.push("insights");
                None
            }
        }
    }

    pub(super) async fn read_outcome_figures(
        &self,
        caller: &Caller,
        degraded: &mut Degraded,
    ) -> Option<OutcomeFigures> {
        match crate::code_task::pull_requests::stats(&self.code, &caller.props).await {
            Ok(stats) => {
                let figure = |key: &str| stats.get(key).and_then(Value::as_i64).unwrap_or(0);
                Some(OutcomeFigures {
                    merged: figure("merged"),
                    open: figure("open"),
                    verified: figure("verifiedInProduction"),
                    regressed: figure("regressedInProduction"),
                })
            }
            Err(error) if is_permission_or_plan_error(&error) => None,
            Err(error) => {
                tracing::warn!(project_id = %caller.project_id, "ClosedLoopOverviewReader: failed to read AI fix outcome stats: {error}");
                degraded.push("pull-request-outcomes");
                None
            }
        }
    }

    pub(super) async fn read_repositories(
        &self,
        caller: &Caller,
        scoped: Option<&Repository>,
        degraded: &mut Degraded,
    ) -> Option<Vec<Repository>> {
        if let Some(scoped) = scoped {
            return Some(vec![scoped.clone()]);
        }
        match caller
            .access(&self.service)
            .list_readable_repositories()
            .await
        {
            Ok(repositories) => Some(repositories),
            Err(error) if is_permission_or_plan_error(&error) => None,
            Err(error) => {
                tracing::warn!(project_id = %caller.project_id, "ClosedLoopOverviewReader: failed to list readable repositories: {error}");
                degraded.push("repositories");
                Some(Vec::new())
            }
        }
    }

    pub(super) async fn read_project_opt_in(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectOptIn>, ou_cache::CacheError> {
        Ok(cached_object(
            self.cache.as_ref(),
            AUTONOMY_PROJECT_OPT_IN_NAMESPACE,
            project_id,
        )
        .await?
        .and_then(|raw| parse_project_opt_in(&raw, project_id)))
    }

    pub(super) async fn read_repository_opt_in(
        &self,
        project_id: &str,
        repository_id: &str,
    ) -> Result<Option<RepositoryOptIn>, ou_cache::CacheError> {
        Ok(cached_object(
            self.cache.as_ref(),
            AUTONOMY_REPO_OPT_IN_NAMESPACE,
            &format!("{project_id}:{repository_id}"),
        )
        .await?
        .and_then(|raw| parse_repository_opt_in(&raw, project_id, repository_id)))
    }

    pub(super) async fn read_project_ai_switch(
        &self,
        caller: &Caller,
        degraded: &mut Degraded,
    ) -> Option<bool> {
        let read = async {
            self.service
                .find_one_by_id(
                    table("Project")?,
                    caller.project_uuid,
                    Some(&select_of(&["_id", "enableAi"])),
                    &caller.props,
                )
                .await
        }
        .await;
        match read {
            Ok(project) => project.map(|row| row.get("enableAi") != Some(&Value::Bool(false))),
            Err(error) if is_permission_or_plan_error(&error) => None,
            Err(error) => {
                tracing::warn!(project_id = %caller.project_id, "ClosedLoopOverviewReader: failed to read the project's AI switch: {error}");
                degraded.push("project-ai");
                None
            }
        }
    }

    pub(super) async fn read_slo_summary(
        &self,
        caller: &Caller,
        degraded: &mut Degraded,
    ) -> SloSummary {
        match self.count_slos(caller).await {
            Ok(summary) => summary,
            Err(error) if is_permission_or_plan_error(&error) => SloSummary::default(),
            Err(error) => {
                tracing::debug!(project_id = %caller.project_id, "ClosedLoopOverviewReader: could not evaluate the SLO freeze summary: {error}");
                degraded.push("slo-status");
                SloSummary::default()
            }
        }
    }

    /// The enabled SLOs the caller may read, and how many of them stop deployments: each counted
    /// by the database, however many there are.
    async fn count_slos(&self, caller: &Caller) -> Result<SloSummary, DbError> {
        let slos = table("ServiceLevelObjective")?;
        let enabled = query_of([
            ("projectId", json!(caller.project_id)),
            ("isEnabled", json!(true)),
            ("isArchived", json!(false)),
        ]);
        let mut that_stop_deployments = enabled.clone();
        that_stop_deployments.insert("deploymentsAllowed".to_string(), json!(false));
        let evaluated = self
            .service
            .count_by(slos, enabled, None, &caller.props, false)
            .await?
            .count;
        let frozen = self
            .service
            .count_by(slos, that_stop_deployments, None, &caller.props, false)
            .await?
            .count;
        Ok(SloSummary { evaluated, frozen })
    }

    pub(super) async fn count_ai_rules(
        &self,
        caller: &Caller,
        degraded: &mut Degraded,
    ) -> Option<u64> {
        let counted = async {
            let query = query_of([
                ("projectId", json!(caller.project_id)),
                ("isEnabled", json!(true)),
            ]);
            self.service
                .count_by(
                    table("AutoRemediationRule")?,
                    query,
                    None,
                    &caller.props,
                    false,
                )
                .await
        }
        .await;
        match counted {
            Ok(count) => Some(count.count),
            Err(error) if is_permission_or_plan_error(&error) => None,
            Err(error) => {
                tracing::warn!(project_id = %caller.project_id, "ClosedLoopOverviewReader: failed to count the project's AI rules: {error}");
                degraded.push("auto-remediation-rules");
                None
            }
        }
    }

    pub(super) async fn read_runners(
        &self,
        caller: &Caller,
        degraded: &mut Degraded,
    ) -> Option<Vec<Map<String, Value>>> {
        let read = async {
            self.service
                .find_by(
                    table("Runner")?,
                    query_of([("projectId", json!(caller.project_id))]),
                    Some(&select_of(&["_id", "hostInfo", "connectionStatus"])),
                    None,
                    0,
                    MAX_RUNNERS_SUMMARY_SCAN,
                    &caller.props,
                    false,
                )
                .await
        }
        .await;
        match read {
            Ok(found) => Some(found.rows),
            Err(error) if is_permission_or_plan_error(&error) => None,
            Err(error) => {
                tracing::warn!(project_id = %caller.project_id, "ClosedLoopOverviewReader: failed to read the project's Runners: {error}");
                degraded.push("runners");
                None
            }
        }
    }

    /// `readLessonsCount`: the current lessons kept for the first 100 repositories.
    pub(super) async fn count_lessons(
        &self,
        project_id: &str,
        repositories: &[Repository],
        now: DateTime<Utc>,
        degraded: &mut Degraded,
    ) -> u64 {
        let mut total = 0_u64;
        let mut failed = false;
        for repository in repositories
            .iter()
            .take(MAX_REPOSITORIES_FOR_LESSONS_AND_DEMOTIONS)
        {
            let repository_id = repository.id.to_string();
            let key =
                format!("{CODE_REPOSITORY_LESSON_CACHE_NAMESPACE}-{project_id}:{repository_id}");
            match self.cache.get(&key).await {
                Ok(Some(raw)) => {
                    total += count_current_lessons(&raw, project_id, &repository_id, now) as u64;
                }
                Ok(None) => {}
                Err(_) => failed = true,
            }
        }
        if failed {
            degraded.push("lessons");
        }
        total
    }

    /// `readScopedHistoricalOutcomes`: the pull requests AI opened in the window that the
    /// caller may read, in the repositories they may read, each in its run's lane, and the
    /// demotions kept for those lanes.
    pub(super) async fn read_historical_outcomes(
        &self,
        caller: &Caller,
        repositories: &[Repository],
        repository_id: Option<Uuid>,
        window_start: DateTime<Utc>,
    ) -> HistoricalOutcomes {
        let project_id = caller.project_id.as_str();
        let readable: HashSet<String> = repositories
            .iter()
            .map(|repository| repository.id.to_string())
            .collect();
        let mut result = HistoricalOutcomes::default();
        let read = async {
            let mut query = query_of([
                ("projectId", json!(project_id)),
                (
                    "createdAt",
                    json!({ "_type": "GreaterThanOrEqual", "value": trust::iso(window_start) }),
                ),
            ]);
            if let Some(repository_id) = repository_id {
                query.insert(
                    "codeRepositoryId".to_string(),
                    json!(repository_id.to_string()),
                );
            }
            let sort = query_of([("createdAt", json!("DESC"))]);
            self.service
                .find_by(
                    table("AIAgentTaskPullRequest")?,
                    query,
                    Some(&select_of(&[
                        "_id",
                        "projectId",
                        "codeRepositoryId",
                        "aiRunId",
                        "pullRequestNumber",
                        "pullRequestState",
                        "ciStatus",
                        "productionStatus",
                        "productionStatusAt",
                        "runnerVerificationStatus",
                        "mergedAt",
                        "createdAt",
                    ])),
                    Some(&sort),
                    0,
                    MAX_HISTORICAL_OUTCOMES_SCAN,
                    &caller.props,
                    false,
                )
                .await
        }
        .await;
        let pull_requests = match read {
            Ok(found) => found.rows,
            Err(error) => {
                if !is_permission_or_plan_error(&error) {
                    tracing::warn!(project_id, "ClosedLoopOverviewReader: failed to read historical pull requests: {error}");
                    result.degraded = true;
                }
                Vec::new()
            }
        };
        let in_scope = |row: &Map<String, Value>| {
            let repository = row_id(row, "codeRepositoryId");
            row_id(row, "projectId") == project_id
                && (readable.is_empty() || repository.is_empty() || readable.contains(&repository))
        };
        let mut run_ids: Vec<String> = Vec::new();
        for row in pull_requests.iter().filter(|row| in_scope(row)) {
            let run_id = row_id(row, "aiRunId");
            if strict_uuid(&run_id).is_some() && !run_ids.contains(&run_id) {
                run_ids.push(run_id);
            }
        }
        let mut task_type_of_run: HashMap<String, CodeFixTaskType> = HashMap::new();
        if !run_ids.is_empty() && caller.user_id().is_some() {
            let read = async {
                let query = query_of([
                    ("projectId", json!(project_id)),
                    ("_id", json!({ "_type": "Includes", "value": run_ids })),
                ]);
                self.service
                    .find_by(
                        table("AIRun")?,
                        query,
                        Some(&select_of(&["_id", "projectId", "codeFixTaskType"])),
                        None,
                        0,
                        u32::try_from(run_ids.len()).unwrap_or(u32::MAX),
                        &caller.props,
                        false,
                    )
                    .await
            }
            .await;
            match read {
                Ok(found) => {
                    for run in &found.rows {
                        let run_id = row_id(run, "_id");
                        let run_project = row_id(run, "projectId");
                        if run_id.is_empty()
                            || (!run_project.is_empty() && run_project != project_id)
                        {
                            continue;
                        }
                        let task_type = CodeFixTaskType::from_database_value(
                            run.get("codeFixTaskType").and_then(Value::as_str),
                        );
                        task_type_of_run.insert(run_id, task_type);
                    }
                }
                Err(error) => {
                    tracing::debug!(
                        project_id,
                        "ClosedLoopOverviewReader: could not resolve AIRun task types: {error}"
                    );
                }
            }
        }
        for row in pull_requests.iter().filter(|row| in_scope(row)) {
            let (Some(state), Some(created_at)) = (
                row_text(row, "pullRequestState"),
                row_time(row, "createdAt"),
            ) else {
                continue;
            };
            let run_id = row_id(row, "aiRunId");
            let task_type = task_type_of_run
                .get(&run_id)
                .copied()
                .unwrap_or(CodeFixTaskType::FixException);
            let repository = row_id(row, "codeRepositoryId");
            let merged_at = row_time(row, "mergedAt");
            result.outcomes.push(AutonomyTaskOutcome {
                pull_request_id: row_id(row, "_id"),
                pull_request_number: row.get("pullRequestNumber").and_then(Value::as_i64),
                project_id: project_id.to_string(),
                code_repository_id: if repository.is_empty() {
                    PROJECT_SCOPE_REPOSITORY_SENTINEL.to_string()
                } else {
                    repository
                },
                task_type,
                pull_request_state: state,
                ci_status: row_text(row, "ciStatus"),
                production_status: row_text(row, "productionStatus"),
                created_at,
                merged_at,
                settled_at: Some(
                    row_time(row, "productionStatusAt")
                        .or(merged_at)
                        .unwrap_or(created_at),
                ),
            });
        }
        let mut task_types: Vec<CodeFixTaskType> =
            DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.to_vec();
        for outcome in &result.outcomes {
            if !task_types.contains(&outcome.task_type) {
                task_types.push(outcome.task_type);
            }
        }
        let mut repository_ids: Vec<String> = repositories
            .iter()
            .map(|repository| repository.id.to_string())
            .collect();
        repository_ids.dedup();
        for repository_id in repository_ids
            .iter()
            .take(MAX_REPOSITORIES_FOR_LESSONS_AND_DEMOTIONS)
        {
            for task_type in &task_types {
                let key = format!("{project_id}:{repository_id}:{}", task_type.as_str());
                let Ok(Some(raw)) =
                    cached_object(self.cache.as_ref(), AUTONOMY_DEMOTION_NAMESPACE, &key).await
                else {
                    continue;
                };
                let Some(demotion) = parse_demotion(&raw).filter(|demotion| {
                    demotion.project_id == project_id
                        && demotion.code_repository_id == *repository_id
                        && demotion.task_type == *task_type
                }) else {
                    continue;
                };
                let newer = result
                    .demotions
                    .get(task_type)
                    .is_none_or(|existing| demotion.demoted_at_time() > existing.demoted_at_time());
                if newer {
                    result.demotions.insert(*task_type, demotion);
                }
            }
        }
        result
    }

    /// The level people hold a lane at: none when nobody does or it cannot be read.
    pub(super) async fn lane_cap(
        &self,
        project_id: &str,
        task_type: CodeFixTaskType,
        repository_id: Option<&str>,
    ) -> Option<AutonomyTrustLevel> {
        lane_cap(self.cache.as_ref(), project_id, task_type, repository_id)
            .await
            .ok()
            .flatten()
    }

    /// Keeps or clears a lane's cap (`setLaneCap`).
    pub(super) async fn set_lane_cap(
        &self,
        project_id: &str,
        task_type: CodeFixTaskType,
        max_level: Option<AutonomyTrustLevel>,
        repository_id: Option<&str>,
        updated_by: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), ApprovalError> {
        let key = format!(
            "{AUTONOMY_LANE_CAP_NAMESPACE}-{}",
            lane_cap_key(project_id, task_type, repository_id)
        );
        let result = match max_level {
            None => self.cache.delete(&key).await,
            Some(level) => {
                let mut payload = json!({
                    "projectId": project_id.trim().to_ascii_lowercase(),
                    "taskType": task_type.as_str(),
                    "maxLevel": level.value(),
                    "updatedAt": trust::iso(now),
                });
                if let (Some(user), Some(object)) = (updated_by, payload.as_object_mut()) {
                    object.insert("updatedByUserId".to_string(), json!(user));
                }
                self.cache
                    .set(&key, payload.to_string(), LANE_CAP_TTL)
                    .await
            }
        };
        result.map_err(cache_failure)
    }

    /// Each lane's summary, scored on `history` as `view` reads it. One that people hold is
    /// listed for as long as they do, also when it has no outcomes to score: whoever wants to let
    /// go of it finds it here.
    pub(super) async fn lanes(
        &self,
        caller: &Caller,
        history: &HistoricalOutcomes,
        view: &LaneView<'_>,
        now: DateTime<Utc>,
    ) -> Vec<Value> {
        let repository = view.repository_id.map(|id| id.to_string());
        let scope = repository
            .clone()
            .unwrap_or_else(|| PROJECT_SCOPE_REPOSITORY_SENTINEL.to_string());
        let thresholds = AutonomyTrustThresholds::looking_back(view.window_days);
        let always = display_task_types(history);
        let mut listed = always.clone();
        listed.extend(
            CodeFixTaskType::ALL
                .into_iter()
                .filter(|task_type| !always.contains(task_type)),
        );
        let mut lanes = Vec::new();
        for task_type in listed {
            let held = self
                .lane_cap(&caller.project_id, task_type, repository.as_deref())
                .await;
            if held.is_none() && !always.contains(&task_type) {
                continue;
            }
            let evaluation = score_lane(
                caller,
                history,
                task_type,
                view.repository_id,
                &scope,
                &thresholds,
                now,
            );
            lanes.push(lane_summary(
                &evaluation,
                view.opted_in.contains(&task_type),
                held,
                view.can_manage,
            ));
        }
        lanes
    }
}

/// How the overview reads its lanes: in one repository or the whole project, over a window,
/// for a caller who may or may not change them.
#[derive(Debug, Clone, Copy)]
pub(super) struct LaneView<'a> {
    pub(super) repository_id: Option<Uuid>,
    pub(super) opted_in: &'a [CodeFixTaskType],
    pub(super) can_manage: bool,
    pub(super) window_days: i64,
}

/// The lanes the overview shows (`collectDisplayTaskTypes`): the core lanes, then those with
/// outcomes, then those with demotions.
pub(super) fn display_task_types(history: &HistoricalOutcomes) -> Vec<CodeFixTaskType> {
    let mut ordered: Vec<CodeFixTaskType> = DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.to_vec();
    for outcome in &history.outcomes {
        if !ordered.contains(&outcome.task_type) {
            ordered.push(outcome.task_type);
        }
    }
    let mut demoted: Vec<CodeFixTaskType> = history.demotions.keys().copied().collect();
    demoted.sort_by_key(|task_type| task_type.as_str());
    for task_type in demoted {
        if !ordered.contains(&task_type) {
            ordered.push(task_type);
        }
    }
    ordered
}

/// One lane scored in `scope`: project-wide outcomes and demotions are read as the project's.
pub(super) fn score_lane(
    caller: &Caller,
    history: &HistoricalOutcomes,
    task_type: CodeFixTaskType,
    repository_id: Option<Uuid>,
    scope: &str,
    thresholds: &AutonomyTrustThresholds,
    now: DateTime<Utc>,
) -> AutonomyTrustEvaluation {
    let outcomes: Vec<AutonomyTaskOutcome> = history
        .outcomes
        .iter()
        .filter(|outcome| outcome.task_type == task_type)
        .map(|outcome| {
            let mut outcome = outcome.clone();
            if repository_id.is_none() {
                outcome.code_repository_id = scope.to_string();
            }
            outcome
        })
        .collect();
    let demotion = history.demotions.get(&task_type).map(|demotion| {
        let mut demotion = demotion.clone();
        if repository_id.is_none() {
            demotion.code_repository_id = scope.to_string();
        }
        demotion
    });
    score(
        &caller.project_id,
        scope,
        task_type,
        &outcomes,
        demotion.as_ref(),
        thresholds,
        now,
    )
}

pub(super) fn cache_failure(error: ou_cache::CacheError) -> ApprovalError {
    ApprovalError::from(AiError::Internal(format!(
        "The AI autonomy preferences could not be kept: {error}"
    )))
}

impl ClosedLoopState {
    /// `readSummary`.
    pub(super) async fn read_summary(
        &self,
        caller: &Caller,
        request: SummaryRequest,
        now: DateTime<Utc>,
    ) -> Result<Value, ApprovalError> {
        let window_days = request
            .window_days
            .unwrap_or(CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS)
            .clamp(
                CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS,
                CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS,
            );
        let window_start = now - Duration::days(window_days);
        let mut degraded = Degraded::default();
        let scoped = match request.code_repository_id {
            Some(repository_id) => Some(
                caller
                    .access(&self.service)
                    .find_readable_repository(repository_id)
                    .await?
                    .ok_or_else(|| ApprovalError::not_found(REPOSITORY_NOT_FOUND_MESSAGE))?,
            ),
            None => None,
        };
        let (pending, pending_total) = self
            .read_pending_approvals(caller, now, &mut degraded)
            .await;
        let detected = self
            .count_detected_insights(caller, window_start, &mut degraded)
            .await;
        let figures = self.read_outcome_figures(caller, &mut degraded).await;
        let repositories = self
            .read_repositories(caller, scoped.as_ref(), &mut degraded)
            .await;
        let project_opt_in = match self.read_project_opt_in(&caller.project_id).await {
            Ok(opt_in) => opt_in,
            Err(_) => {
                degraded.push("autonomy-opt-in");
                None
            }
        };
        let repository_opt_in = match request.code_repository_id {
            None => None,
            Some(repository_id) => Some(
                match self
                    .read_repository_opt_in(&caller.project_id, &repository_id.to_string())
                    .await
                {
                    Ok(opt_in) => opt_in,
                    Err(_) => {
                        degraded.push("autonomy-opt-in");
                        None
                    }
                },
            ),
        };
        let project_ai_enabled = self.read_project_ai_switch(caller, &mut degraded).await;
        let slos = self.read_slo_summary(caller, &mut degraded).await;
        let ai_rules = self.count_ai_rules(caller, &mut degraded).await;
        let runners = self.read_runners(caller, &mut degraded).await;
        let repositories_for_scan: Vec<Repository> = repositories.clone().unwrap_or_default();
        let lessons = match &repositories {
            None => None,
            Some(_) => Some(
                self.count_lessons(
                    &caller.project_id,
                    &repositories_for_scan,
                    now,
                    &mut degraded,
                )
                .await,
            ),
        };
        let history = self
            .read_historical_outcomes(
                caller,
                &repositories_for_scan,
                request.code_repository_id,
                window_start,
            )
            .await;
        if history.degraded {
            degraded.push("autonomy-outcomes");
        }
        let can_manage = caller.can_manage_autonomy();
        let opted_in = effective_opted_in_task_types(
            project_opt_in.as_ref(),
            repository_opt_in.as_ref().map(Option::as_ref),
        );
        let view = LaneView {
            repository_id: request.code_repository_id,
            opted_in: &opted_in,
            can_manage,
            window_days,
        };
        let lanes = self.lanes(caller, &history, &view, now).await;
        let verified = figures.map(|figures| figures.verified);
        let regressed = figures.map(|figures| figures.regressed);
        let settled = verified.unwrap_or(0) + regressed.unwrap_or(0);
        let verification_rate = match (verified, regressed) {
            (Some(verified), Some(_)) if settled > 0 => {
                Some(((verified as f64 / settled as f64) * 100.0).round() as i64)
            }
            _ => None,
        };
        // No policy gateway rules are registered on this server: the rules counted are the
        // project's AI rules.
        let (sandbox_mode, sandbox_label) = sandbox_summary(runners.as_deref());
        let production_review_enabled = repositories_for_scan
            .iter()
            .filter(|repository| repository.is_production_review_enabled == Some(true))
            .count();
        Ok(json!({
            "projectId": caller.project_id,
            "generatedAt": trust::iso(now),
            "windowDays": window_days,
            "canManageAutonomy": can_manage,
            "pendingApprovals": pending,
            "pendingApprovalsTotalCount": pending_total,
            "funnel": {
                "windowDays": window_days,
                "detected": detected,
                "fixed": figures.map(|figures| figures.merged),
                "openFixes": figures.map(|figures| figures.open),
                "verifiedInProduction": verified,
                "regressedInProduction": regressed,
                "lessonsLearned": lessons,
                "verificationRatePercent": verification_rate,
            },
            "autonomyLanes": lanes,
            "advancedSettings": {
                "projectAiEnabled": project_ai_enabled,
                "projectAutoMergeOptIn": project_opt_in.as_ref().is_some_and(|opt_in| opt_in.enabled),
                "optedInTaskTypes": task_type_names(&opted_in),
                "sloDeploymentsAllowed": slos.frozen == 0,
                "frozenSloCount": slos.frozen,
                "evaluatedSloCount": slos.evaluated,
                "activePolicyRuleCount": ai_rules,
                "autoRemediationRuleCount": ai_rules,
                "connectedRepositoryCount": repositories_for_scan.len(),
                "productionReviewEnabledRepositoryCount": production_review_enabled,
                "sandboxMode": sandbox_mode,
                "sandboxRuntimeLabel": sandbox_label,
            },
            "degradedSources": degraded.0,
        }))
    }

    /// `updateAutonomyPreference`: keeps a person's choice for one lane, within what the lane
    /// earned.
    pub(super) async fn update_autonomy(
        &self,
        caller: &Caller,
        request: AutonomyRequest,
        now: DateTime<Utc>,
    ) -> Result<Value, ApprovalError> {
        caller.props.assert_credential_can_write()?;
        let task_type = request.task_type;
        let target = request.target_level;
        let can_manage = caller.can_manage_autonomy();
        let scoped = match request.code_repository_id {
            Some(repository_id) => {
                let access = caller.access(&self.service);
                let repository = access
                    .find_readable_repository(repository_id)
                    .await?
                    .ok_or_else(|| ApprovalError::not_found(REPOSITORY_NOT_FOUND_MESSAGE))?;
                if !can_manage && !access.can_ask(repository_id).await? {
                    return Err(ApprovalError::not_authorized(
                        CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
                    ));
                }
                Some(repository)
            }
            None if !can_manage => {
                return Err(ApprovalError::not_authorized(
                    CLOSED_LOOP_AUTONOMY_PERMISSION_DENIED_MESSAGE,
                ));
            }
            None => None,
        };
        let window_days = request
            .window_days
            .unwrap_or(CLOSED_LOOP_OVERVIEW_DEFAULT_WINDOW_DAYS)
            .clamp(
                CLOSED_LOOP_OVERVIEW_MIN_WINDOW_DAYS,
                CLOSED_LOOP_OVERVIEW_MAX_WINDOW_DAYS,
            );
        let window_start = now - Duration::days(window_days);
        let repositories = match scoped {
            Some(repository) => vec![repository],
            None => {
                caller
                    .access(&self.service)
                    .list_readable_repositories()
                    .await?
            }
        };
        let history = self
            .read_historical_outcomes(
                caller,
                &repositories,
                request.code_repository_id,
                window_start,
            )
            .await;
        if history.degraded {
            return Err(ApprovalError::bad_data(OUTCOMES_UNREADABLE_MESSAGE));
        }
        let repository = request.code_repository_id.map(|id| id.to_string());
        let scope = repository
            .clone()
            .unwrap_or_else(|| PROJECT_SCOPE_REPOSITORY_SENTINEL.to_string());
        let thresholds = AutonomyTrustThresholds::looking_back(window_days);
        let evaluation = score_lane(
            caller,
            &history,
            task_type,
            request.code_repository_id,
            &scope,
            &thresholds,
            now,
        );
        let label = lane_label(task_type);
        if target == AutonomyTrustLevel::AutoMergeCanary {
            if !evaluation.is_allowlisted_task_type {
                return Err(ApprovalError::bad_data(format!(
                    "{label} is not allowlisted for Level 3 policy-gated auto-merge."
                )));
            }
            if evaluation.is_demoted {
                return Err(ApprovalError::bad_data(
                    "Level 3 auto-merge cannot be enabled while a post-regression demotion lock is active for this lane.",
                ));
            }
        }
        let actor = caller.user_id().map(str::to_string);
        let project_id = caller.project_id.as_str();
        let cache = self.cache.as_ref();
        let held = lane_cap(cache, project_id, task_type, repository.as_deref())
            .await
            .map_err(cache_failure)?;
        // A lane that is held at the level it earned, or above it, is let go of by any level above
        // that one. A held lane gets few pull requests, so it may have lost the level it had.
        let lets_go = target < AutonomyTrustLevel::AutoMergeCanary
            && held.is_some_and(|held| evaluation.earned_level <= held && held < target);
        if target > evaluation.earned_level && !lets_go {
            return Err(ApprovalError::bad_data(format!(
                "Cannot set {label} to {} because its current earned trust level is {}.",
                target.label(),
                evaluation.earned_level.label()
            )));
        }
        let held_for_project = match &repository {
            Some(_) => lane_cap(cache, project_id, task_type, None)
                .await
                .map_err(cache_failure)?,
            None => None,
        };
        if let Some(held) = held_for_project.filter(|held| *held < target) {
            return Err(ApprovalError::bad_data(format!(
                "Cannot set {label} to {} in one repository because it is held at {} for the whole project.",
                target.label(),
                held.label()
            )));
        }
        // What is held from now on: Level 0 whatever the lane earned, for OneUptime AI opens pull
        // requests of a lane that nobody holds as the project's switches and AI rules say.
        let uncapped = evaluation
            .earned_level
            .min(AutonomyTrustLevel::AutoPullRequestWithCiRepair);
        let hold = (target == AutonomyTrustLevel::Manual || target < uncapped).then_some(target);
        let existing_project = self
            .read_project_opt_in(project_id)
            .await
            .map_err(cache_failure)?;
        let existing_repository = match &repository {
            Some(repository) => self
                .read_repository_opt_in(project_id, repository)
                .await
                .map_err(cache_failure)?,
            None => None,
        };
        let mut next_project = existing_project.clone();
        let mut next_repository = existing_repository.clone();
        let updated_at = trust::iso(now);
        if target == AutonomyTrustLevel::AutoMergeCanary {
            let mut allowed = match &existing_project {
                Some(opt_in) if opt_in.enabled => effective_opted_in_task_types(Some(opt_in), None),
                _ => Vec::new(),
            };
            if !allowed.contains(&task_type) {
                allowed.push(task_type);
            }
            let updated = ProjectOptIn {
                enabled: true,
                allowed_task_types: Some(allowed),
            };
            self.keep_project_opt_in(project_id, &updated, &updated_at, actor.as_deref())
                .await?;
            next_project = Some(updated);
            if let Some(repository) = &repository {
                let mut allowed = match &existing_repository {
                    Some(opt_in) if opt_in.enabled => opt_in
                        .allowed_task_types
                        .clone()
                        .unwrap_or_else(|| DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.to_vec()),
                    _ => Vec::new(),
                };
                if !allowed.contains(&task_type) {
                    allowed.push(task_type);
                }
                let updated = RepositoryOptIn {
                    enabled: true,
                    allowed_task_types: Some(allowed),
                    kept: existing_repository
                        .as_ref()
                        .map(|opt_in| opt_in.kept.clone())
                        .unwrap_or_default(),
                };
                self.keep_repository_opt_in(
                    project_id,
                    repository,
                    &updated,
                    &updated_at,
                    actor.as_deref(),
                )
                .await?;
                next_repository = Some(updated);
            }
        } else {
            match (&repository, &existing_repository, &existing_project) {
                (Some(repository), Some(opt_in), _) if opt_in.enabled => {
                    let remaining: Vec<CodeFixTaskType> = opt_in
                        .allowed_task_types
                        .clone()
                        .unwrap_or_else(|| DEFAULT_AUTO_MERGE_ALLOWLISTED_TASK_TYPES.to_vec())
                        .into_iter()
                        .filter(|allowed| *allowed != task_type)
                        .collect();
                    let updated = RepositoryOptIn {
                        enabled: !remaining.is_empty(),
                        allowed_task_types: Some(remaining),
                        kept: opt_in.kept.clone(),
                    };
                    self.keep_repository_opt_in(
                        project_id,
                        repository,
                        &updated,
                        &updated_at,
                        actor.as_deref(),
                    )
                    .await?;
                    next_repository = Some(updated);
                }
                (None, _, Some(opt_in)) if opt_in.enabled => {
                    let remaining: Vec<CodeFixTaskType> =
                        effective_opted_in_task_types(Some(opt_in), None)
                            .into_iter()
                            .filter(|allowed| *allowed != task_type)
                            .collect();
                    let updated = ProjectOptIn {
                        enabled: !remaining.is_empty(),
                        allowed_task_types: Some(remaining),
                    };
                    self.keep_project_opt_in(project_id, &updated, &updated_at, actor.as_deref())
                        .await?;
                    next_project = Some(updated);
                }
                _ => {}
            }
        }
        self.set_lane_cap(
            project_id,
            task_type,
            hold,
            repository.as_deref(),
            actor.as_deref(),
            now,
        )
        .await?;
        let opted_in = effective_opted_in_task_types(
            next_project.as_ref(),
            repository.as_ref().map(|_| next_repository.as_ref()),
        );
        let lane = lane_summary(
            &evaluation,
            opted_in.contains(&task_type),
            [hold, held_for_project].into_iter().flatten().min(),
            true,
        );
        Ok(json!({
            "lane": lane,
            "projectAutoMergeOptIn": next_project.as_ref().is_some_and(|opt_in| opt_in.enabled),
            "optedInTaskTypes": task_type_names(&opted_in),
        }))
    }

    /// `AutoMergeEligibilityGate.setProjectOptIn`.
    pub(super) async fn keep_project_opt_in(
        &self,
        project_id: &str,
        opt_in: &ProjectOptIn,
        updated_at: &str,
        updated_by: Option<&str>,
    ) -> Result<(), ApprovalError> {
        let mut payload = Map::new();
        payload.insert("projectId".to_string(), json!(project_id));
        payload.insert("enabled".to_string(), json!(opt_in.enabled));
        if let Some(allowed) = &opt_in.allowed_task_types {
            payload.insert(
                "allowedTaskTypes".to_string(),
                json!(task_type_names(allowed)),
            );
        }
        payload.insert("updatedAt".to_string(), json!(updated_at));
        if let Some(user) = updated_by {
            payload.insert("updatedByUserId".to_string(), json!(user));
        }
        keep_object(
            self.cache.as_ref(),
            AUTONOMY_PROJECT_OPT_IN_NAMESPACE,
            project_id,
            &Value::Object(payload),
        )
        .await
        .map_err(cache_failure)
    }

    /// `AutoMergeEligibilityGate.setRepositoryOptIn`.
    pub(super) async fn keep_repository_opt_in(
        &self,
        project_id: &str,
        repository_id: &str,
        opt_in: &RepositoryOptIn,
        updated_at: &str,
        updated_by: Option<&str>,
    ) -> Result<(), ApprovalError> {
        let mut payload = Map::new();
        payload.insert("projectId".to_string(), json!(project_id));
        payload.insert("codeRepositoryId".to_string(), json!(repository_id));
        payload.insert("enabled".to_string(), json!(opt_in.enabled));
        if let Some(allowed) = &opt_in.allowed_task_types {
            payload.insert(
                "allowedTaskTypes".to_string(),
                json!(task_type_names(allowed)),
            );
        }
        for (key, value) in &opt_in.kept {
            payload.insert(key.clone(), value.clone());
        }
        payload.insert("updatedAt".to_string(), json!(updated_at));
        if let Some(user) = updated_by {
            payload.insert("updatedByUserId".to_string(), json!(user));
        }
        keep_object(
            self.cache.as_ref(),
            AUTONOMY_REPO_OPT_IN_NAMESPACE,
            &format!("{project_id}:{repository_id}"),
            &Value::Object(payload),
        )
        .await
        .map_err(cache_failure)
    }
}

#[cfg(test)]
#[path = "summary_tests.rs"]
mod summary_tests;
