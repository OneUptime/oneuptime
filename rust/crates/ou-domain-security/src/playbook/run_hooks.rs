//! `SecurityPlaybookRun` model hooks (`SecurityPlaybookRunService.ts`): a run is a copy of its
//! playbook's steps as they are when it starts, so a playbook changed later never changes a run;
//! a playbook runs on a case once at a time; and a run a person changes can only be cancelled.
//! A run made is on the case's timeline and queued.

use super::action::PlaybookAction;
use super::engine::{enqueue_run, EVENT_PLAYBOOK_RUN};
use super::lines;
use super::one_step::{is_one_step_run, TRIGGER_ONEUPTIME_AI};
use super::result::{pending_results, read_results, results_to_json, RunStatus, StepResult};
use super::step::{parse_steps, Step};
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use ou_domain_platform::security_data_hooks::common::{
    id_of, object, select, table, text_of, truthy_text_of,
};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

const INDIGO_500: &str = "#6366f1";
const GRAY_500: &str = "#6b7280";
const TRIGGER_MANUAL: &str = "Manual";
const UNFINISHED: [RunStatus; 4] = [
    RunStatus::Queued,
    RunStatus::Running,
    RunStatus::WaitingForApproval,
    RunStatus::WaitingForOneUptimeAi,
];
/// The steps OneUptime AI takes on a case (`AI_STEP_RUN_ACTIONS`).
const AI_STEPS: [PlaybookAction; 14] = [
    PlaybookAction::SetCasePriority,
    PlaybookAction::SetCaseStatus,
    PlaybookAction::DeclareIncident,
    PlaybookAction::BlockAddress,
    PlaybookAction::LiftAddressBlock,
    PlaybookAction::FixWithAi,
    PlaybookAction::SuspendOktaUser,
    PlaybookAction::EndOktaSessions,
    PlaybookAction::DisableEntraIdUser,
    PlaybookAction::SignOutEntraIdUser,
    PlaybookAction::SuspendGoogleWorkspaceUser,
    PlaybookAction::SignOutGoogleWorkspaceUser,
    PlaybookAction::ContainCrowdStrikeHost,
    PlaybookAction::IsolateDefenderDevice,
];

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn unfinished() -> Value {
    let statuses: Vec<&str> = UNFINISHED.iter().map(|status| status.as_str()).collect();
    json!({ "_type": "Includes", "value": statuses })
}

/// What the one step of a run acts on.
fn values_of(results: &[StepResult]) -> Vec<String> {
    results
        .first()
        .and_then(|result| result.targets.as_ref())
        .into_iter()
        .flatten()
        .map(|target| target.value.trim().to_lowercase())
        .collect()
}

/// Model hooks for `SecurityPlaybookRun` (`SecurityPlaybookRunService`).
#[derive(Debug, Clone)]
pub struct SecurityPlaybookRunHooks {
    pool: Option<PgPool>,
}

impl SecurityPlaybookRunHooks {
    /// The hooks, over the database `pool`: the worker queue's too.
    pub fn new(pool: Option<PgPool>) -> Self {
        Self { pool }
    }

    fn pool(&self) -> Result<&PgPool, DbError> {
        self.pool.as_ref().ok_or_else(|| {
            DbError::Database("the database is not reachable from this process".to_string())
        })
    }
}

async fn find(
    ctx: HookContext<'_>,
    name: &str,
    query: Map<String, Value>,
    columns: &[&str],
    limit: u32,
) -> Result<Vec<PgRow>, DbError> {
    let found = ctx
        .service
        .find_by(
            table(name)?,
            query,
            Some(&select(columns)),
            None,
            0,
            limit,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found.rows)
}

async fn assert_case_exists(
    ctx: HookContext<'_>,
    project_id: &str,
    case_id: &str,
) -> Result<(), DbError> {
    let query = object([("_id", json!(case_id)), ("projectId", json!(project_id))]);
    if find(ctx, "SecurityCase", query, &["_id"], 1).await?.is_empty() {
        return Err(bad_data("That case does not exist."));
    }
    Ok(())
}

/// A run as it starts: queued, at its first step.
fn start(data: &mut PgRow, steps: &[Step], results: &[StepResult]) {
    let steps: Vec<Value> = steps.iter().map(Step::to_json).collect();
    data.extend(object([
        ("steps", json!(steps)),
        ("stepResults", results_to_json(results)),
        ("status", json!(RunStatus::Queued.as_str())),
        ("currentStepIndex", json!(0)),
        ("threatIntelMatched", json!(false)),
    ]));
}

/// Readies a run of one step of its own - a person's, a policy's or OneUptime AI's: refused while
/// the same step waits or runs for the same target on the case (`readyOneStepRun`,
/// `readyAiStepRun`).
async fn ready_one_step(
    ctx: HookContext<'_>,
    data: &mut PgRow,
    project_id: &str,
    case_id: &str,
) -> Result<(), DbError> {
    let is_ai = text_of(data, "trigger") == Some(TRIGGER_ONEUPTIME_AI);
    let steps = parse_steps(data.get("steps")).map_err(bad_data)?;
    let results = read_results(data.get("stepResults"), &steps);
    let values = values_of(&results);
    let action = match steps.as_slice() {
        [step] if is_ai && AI_STEPS.contains(&step.action) => step.action,
        [step] if !is_ai && is_one_step_run(None, &steps) && !values.is_empty() => step.action,
        _ if is_ai => return Err(bad_data("OneUptime AI's run is one step of an action it takes.")),
        _ => {
            return Err(bad_data(
                "A one-step run needs one step of an action it can take, and what it acts on.",
            ))
        }
    };
    assert_case_exists(ctx, project_id, case_id).await?;
    let mut query = object([
        ("projectId", json!(project_id)),
        ("securityCaseId", json!(case_id)),
        ("securityPlaybookId", Value::Null),
        ("status", unfinished()),
    ]);
    if is_ai {
        query.insert("trigger".to_string(), json!(TRIGGER_ONEUPTIME_AI));
    }
    let others = find(
        ctx,
        "SecurityPlaybookRun",
        query,
        &["_id", "steps", "stepResults"],
        100,
    )
    .await?;
    for other in others {
        let Ok(other_steps) = parse_steps(other.get("steps")) else {
            continue;
        };
        if other_steps.first().map(|step| step.action) != Some(action) {
            continue;
        }
        let others = values_of(&read_results(other.get("stepResults"), &other_steps));
        let clash = others.iter().find(|value| values.contains(value));
        let title = action.title();
        if is_ai && (values.is_empty() || others.is_empty() || clash.is_some()) {
            return Err(bad_data(format!(
                "OneUptime AI's {title} is already waiting or running on this case."
            )));
        }
        if let (false, Some(clash)) = (is_ai, clash) {
            return Err(bad_data(format!("{title} is already waiting or running for {clash} on this case. Wait for it to finish, or cancel it first.")));
        }
    }
    start(data, &steps, &results);
    Ok(())
}

#[async_trait]
impl ModelHooks for SecurityPlaybookRunHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_root = create_by.props.is_root;
        let user_id = create_by.props.user_id.clone();
        let data = &mut create_by.data;
        let read = |data: &mut PgRow, keys: [&str; 2], title: &str| {
            relation_id::read_into_id_column(data, &keys, title)
        };
        let case_id = read(data, ["securityCaseId", "securityCase"], "Security Case")?;
        let playbook_id = read(
            data,
            ["securityPlaybookId", "securityPlaybook"],
            "Security Playbook",
        )?;
        let project_id = id_of(data, "projectId");
        if let (true, Some(project_id), Some(case_id), None) =
            (is_root, &project_id, &case_id, &playbook_id)
        {
            ready_one_step(ctx, data, project_id, case_id).await?;
            return Ok(OnCreate::new(create_by));
        }
        let (Some(project_id), Some(case_id), Some(playbook_id)) =
            (project_id, case_id, playbook_id)
        else {
            return Err(bad_data("Choose the case and the playbook to run."));
        };
        let query = object([
            ("_id", json!(playbook_id)),
            ("projectId", json!(project_id)),
        ]);
        let playbook = find(ctx, "SecurityPlaybook", query, &["_id", "name", "steps"], 1)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| bad_data("That playbook does not exist."))?;
        let steps = parse_steps(playbook.get("steps")).map_err(bad_data)?;
        if steps.is_empty() {
            return Err(bad_data(
                "This playbook has no steps yet. Add a step before running it.",
            ));
        }
        assert_case_exists(ctx, &project_id, &case_id).await?;
        let running = object([
            ("projectId", json!(project_id)),
            ("securityCaseId", json!(case_id)),
            ("securityPlaybookId", json!(playbook_id)),
            ("status", unfinished()),
        ]);
        if !find(ctx, "SecurityPlaybookRun", running, &["_id"], 1)
            .await?
            .is_empty()
        {
            return Err(bad_data("This playbook is already running on this case. Wait for it to finish, or cancel it first."));
        }
        let name = text_of(&playbook, "name").unwrap_or_default();
        data.insert("playbookName".to_string(), json!(name));
        start(data, &steps, &pending_results(&steps));
        if !is_root || truthy_text_of(data, "trigger").is_none() {
            data.insert("trigger".to_string(), json!(TRIGGER_MANUAL));
            if let Some(user_id) = user_id.filter(|id| !id.is_empty()) {
                let keys = ["triggeredByUserId", "triggeredByUser"];
                relation_id::stamp(data, &keys, Some(&user_id));
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let ids = id_of(&created, "_id")
            .and_then(|id| Uuid::parse_str(&id).ok())
            .zip(id_of(&created, "projectId"))
            .zip(id_of(&created, "securityCaseId"));
        let Some(((run_id, project_id), case_id)) = ids else {
            return Ok(created);
        };
        let pool = self.pool()?;
        if let Some(playbook_id) = id_of(&created, "securityPlaybookId") {
            let counted = sqlx::query(
                r#"UPDATE "SecurityPlaybook" SET "runCount" = COALESCE("runCount", 0) + 1, "lastRunAt" = NOW() WHERE "_id" = $1::uuid"#,
            )
            .bind(&playbook_id)
            .execute(pool)
            .await;
            if let Err(error) = counted {
                tracing::error!(%error, "SecurityPlaybookRunHooks: run {run_id} could not be counted on its playbook:");
            }
            let name = text_of(&created, "playbookName").unwrap_or_default();
            let trigger = truthy_text_of(&created, "trigger").unwrap_or(TRIGGER_MANUAL);
            let line = lines::playbook_started(name, trigger);
            create_security_case_feed_item(
                ctx.service,
                &SecurityCaseFeedItem {
                    project_id: &project_id,
                    security_case_id: &case_id,
                    feed_info_in_markdown: line.as_str(),
                    event_type: EVENT_PLAYBOOK_RUN,
                    more_information_in_markdown: None,
                    display_color: Some(INDIGO_500),
                    user_id: id_of(&created, "triggeredByUserId").as_deref(),
                    posted_at: None,
                },
            )
            .await;
        }
        enqueue_run(pool, run_id).await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.props.is_root || !update_by.data.contains_key("status") {
            return Ok(OnUpdate::new(update_by));
        }
        if text_of(&update_by.data, "status") != Some(RunStatus::Cancelled.as_str()) {
            return Err(bad_data("A run can only be cancelled. Approve or reject a step waiting for approval from its case."));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "status"]),
            )
            .await?;
        let has_finished = |row: &PgRow| {
            text_of(row, "status")
                .and_then(RunStatus::parse)
                .is_some_and(RunStatus::is_finished)
        };
        if rows.iter().any(has_finished) {
            return Err(bad_data("This run has already finished."));
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let update_by = &on_update.update_by;
        if update_by.props.is_root
            || text_of(&update_by.data, "status") != Some(RunStatus::Cancelled.as_str())
        {
            return Ok(());
        }
        for run_id in updated_ids {
            let run: Result<Option<(Uuid, Uuid, Option<String>)>, sqlx::Error> = sqlx::query_as(
                r#"UPDATE "SecurityPlaybookRun" SET "completedAt" = NOW() WHERE "_id" = $1
                   RETURNING "projectId", "securityCaseId", "playbookName""#,
            )
            .bind(run_id)
            .fetch_optional(self.pool()?)
            .await;
            let (project_id, case_id, name) = match run {
                Ok(Some(run)) => run,
                Ok(None) => continue,
                Err(error) => {
                    tracing::error!(%error, "SecurityPlaybookRunHooks: could not record the cancellation of run {run_id}:");
                    continue;
                }
            };
            let line = lines::playbook_cancelled(&name.unwrap_or_default());
            create_security_case_feed_item(
                ctx.service,
                &SecurityCaseFeedItem {
                    project_id: &project_id.to_string(),
                    security_case_id: &case_id.to_string(),
                    feed_info_in_markdown: line.as_str(),
                    event_type: EVENT_PLAYBOOK_RUN,
                    more_information_in_markdown: None,
                    display_color: Some(GRAY_500),
                    user_id: update_by.props.user_id.as_deref(),
                    posted_at: None,
                },
            )
            .await;
        }
        Ok(())
    }
}
