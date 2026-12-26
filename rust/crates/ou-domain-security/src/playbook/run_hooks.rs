//! `SecurityPlaybookRun` model hooks (`SecurityPlaybookRunService.ts`): creating a run is starting
//! one. It names the case and the playbook, and gets the playbook's steps as they are now - so a
//! playbook changed or disabled later never changes a run - a pending result for each, and a
//! place in the queue. A disabled playbook is not run, whoever asks for it. A playbook runs on a
//! case once at a time, and a run a person changes can only be cancelled.
//!
//! A run a person or a request starts always names its playbook. The runs of one step with no
//! playbook - a person's or an automatic response policy's from a case, and OneUptime AI's on a
//! case it works - are started by [`start_one_step_run`] and [`start_ai_step_run`] alone, as
//! OneUptime, and readied by their own rules: one step of an action such a run takes, on the
//! case it names, once at a time on the same values.

use super::action::PlaybookAction;
use super::engine::{enqueue_run, EVENT_PLAYBOOK_RUN};
use super::lines;
use super::one_step::{
    read_ai_step_run_values, read_one_step_run, AI_STEP_RUN_ACTIONS, ONE_STEP_RUN_ACTIONS,
    TRIGGER_AUTOMATIC_RESPONSE, TRIGGER_ONEUPTIME_AI,
};
use super::result::{pending_results, results_to_json, RunStatus};
use super::step::{parse_steps, Step};
use async_trait::async_trait;
use chrono::Utc;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
use ou_db_pg::writes_with_record::WritesWithRecord;
use ou_db_pg::{
    relation_id, CreateBy, CreateResult, DbError, HookContext, InteractionProps, ModelHooks,
    OnCreate, OnUpdate, PgRow, PgService, UpdateBy,
};
use ou_domain_platform::security_case_ai_response::nudge_ai_look_now;
use ou_domain_platform::security_case_ai_runs::{AiStep, AiStepStarter};
use ou_domain_platform::security_data_hooks::common::{
    id_of, object, select, table, text_of, truthy_text_of,
};
use ou_domain_platform::security_data_hooks::security_case_feed::{
    create_security_case_feed_item, SecurityCaseFeedItem,
};
use ou_domain_platform::security_playbook_one_step::{
    OneStepBlockRunRequest, OneStepBlockRunStarter,
};
use ou_domain_platform::PlatformError;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const INDIGO_500: &str = "#6366f1";
const GRAY_500: &str = "#6b7280";
/// A run a person started (`SecurityPlaybookTrigger.Manual`).
pub const TRIGGER_MANUAL: &str = "Manual";
/// The statuses of a run that is not over (`UNFINISHED_SECURITY_PLAYBOOK_RUN_STATUSES`).
pub const UNFINISHED: [RunStatus; 4] = [
    RunStatus::Queued,
    RunStatus::Running,
    RunStatus::WaitingForApproval,
    RunStatus::WaitingForOneUptimeAi,
];

/// What marks a create as a one-step run [`start_one_step_run`] makes: honored on OneUptime's own
/// creates alone (Node's `oneStepRuns`).
const ONE_STEP_RUN_MARK: &str = "securityPlaybookOneStepRun";
/// What marks a create as one of OneUptime AI's runs [`start_ai_step_run`] makes (Node's
/// `aiStepRuns`).
const AI_STEP_RUN_MARK: &str = "securityPlaybookAiStepRun";
/// The longest name a run keeps.
const PLAYBOOK_NAME_MAX_LENGTH: usize = 100;

/// A person's or an automatic response policy's run of one step from a case
/// (`OneStepRunRequest`).
#[derive(Debug, Clone)]
pub struct OneStepRunRequest {
    /// The case's project.
    pub project_id: Uuid,
    /// The case.
    pub security_case_id: Uuid,
    /// The person who asked for it: the run is theirs, and approved by someone else.
    pub user_id: Option<Uuid>,
    /// The automatic response policy that asked for it.
    pub automatic_response_policy_id: Option<Uuid>,
    /// The policy's name, which its run goes by.
    pub policy_name: Option<String>,
    /// One step of an action a one-step run takes, as a playbook stores it.
    pub step: Value,
    /// What it acts on (`SecurityPlaybookTarget`s), picked by the person and checked by the caller.
    pub targets: Vec<Value>,
}

/// The action a step stored as `step` names, as it stores it.
fn action_name(step: &Value) -> String {
    step.get("action")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string()
}

/// `step`'s run as it starts: its step as a run reads it back and a pending result, the first
/// one's targets `targets`. Refused when the step cannot run.
fn one_step_of(step: &Value, targets: Option<&[Value]>) -> Result<(Value, Value), DbError> {
    let steps = parse_steps(Some(&json!([step]))).map_err(bad_data)?;
    let stored: Vec<Value> = steps.iter().map(Step::to_json).collect();
    let mut results = results_to_json(&pending_results(&steps));
    if let (Some(targets), Some(first)) = (targets, results.get_mut(0)) {
        first["targets"] = json!(targets);
    }
    Ok((json!(stored), results))
}

/// Starts a person's or an automatic response policy's run of one step from a case, as OneUptime
/// (`startOneStepRun`): through the engine as any run - its approval, its timeline and its audit -
/// with no playbook written first. The caller checks the person may run it and that its targets
/// are the case's to act on.
///
/// # Errors
///
/// A step no one-step run takes, a run nobody or both asked for, and whatever its hooks refuse.
pub async fn start_one_step_run(
    service: &PgService,
    request: &OneStepRunRequest,
) -> Result<CreateResult, DbError> {
    start_one_step_run_with(service, request, Vec::new()).await
}

/// [`start_one_step_run`], with what `writes` says written with the run: all of it, or nothing.
pub(crate) async fn start_one_step_run_with(
    service: &PgService,
    request: &OneStepRunRequest,
    writes: Vec<Arc<dyn WritesWithRecord>>,
) -> Result<CreateResult, DbError> {
    let name = action_name(&request.step);
    let action =
        PlaybookAction::parse(&name).filter(|action| ONE_STEP_RUN_ACTIONS.contains(action));
    let Some(action) = action else {
        return Err(bad_data(format!(
            "\"{name}\" cannot be run on its own from a case."
        )));
    };
    if request.user_id.is_none() == request.automatic_response_policy_id.is_none() {
        return Err(bad_data(
            "A one-step run is asked for by a person or by an automatic response policy.",
        ));
    }
    let (steps, results) = one_step_of(&request.step, Some(&request.targets))?;
    let mut data = object([
        ("projectId", json!(request.project_id)),
        ("securityCaseId", json!(request.security_case_id)),
        ("playbookName", json!(action.title())),
        ("steps", steps),
        ("stepResults", results),
    ]);
    match (request.automatic_response_policy_id, request.user_id) {
        (Some(policy_id), _) => {
            // The policy's, by its name: "Scanners".
            let name: String = request
                .policy_name
                .as_deref()
                .filter(|name| !name.is_empty())
                .unwrap_or(action.title())
                .chars()
                .take(PLAYBOOK_NAME_MAX_LENGTH)
                .collect();
            data.insert("playbookName".to_string(), json!(name));
            data.insert("trigger".to_string(), json!(TRIGGER_AUTOMATIC_RESPONSE));
            data.insert(
                "securityAutomaticResponsePolicyId".to_string(),
                json!(policy_id),
            );
        }
        (None, user_id) => {
            data.insert("trigger".to_string(), json!(TRIGGER_MANUAL));
            data.insert("triggeredByUserId".to_string(), json!(user_id));
        }
    }
    create_marked(service, data, ONE_STEP_RUN_MARK, writes).await
}

/// Live implementation of [`OneStepBlockRunStarter`] backed by [`start_one_step_run`] and the
/// server's hooked [`PgService`], wired onto `PlatformDomainState` by `ou-app`.
#[derive(Debug, Clone)]
pub struct EngineOneStepRunStarter {
    service: Arc<PgService>,
}

impl EngineOneStepRunStarter {
    /// Constructs a starter using the server's hooked database service.
    pub fn new(service: Arc<PgService>) -> Self {
        Self { service }
    }
}

#[async_trait]
impl OneStepBlockRunStarter for EngineOneStepRunStarter {
    async fn start(&self, request: OneStepBlockRunRequest) -> Result<Uuid, PlatformError> {
        let created = start_one_step_run(
            &self.service,
            &OneStepRunRequest {
                project_id: request.project_id,
                security_case_id: request.security_case_id,
                user_id: Some(request.user_id),
                automatic_response_policy_id: None,
                policy_name: None,
                step: request.step,
                targets: request.targets,
            },
        )
        .await
        .map_err(|error| match error {
            DbError::Database(why) => PlatformError::Internal(why),
            said => PlatformError::Refused {
                code: said.exception_code(),
                message: said.to_string(),
            },
        })?;
        created
            .record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::try_parse(id).ok())
            .ok_or_else(|| {
                PlatformError::Internal("The block's run was started without an id.".to_string())
            })
    }
}

#[async_trait]
impl AiStepStarter for EngineOneStepRunStarter {
    async fn start(&self, step: AiStep) -> Result<(), String> {
        let started = start_ai_step_run(&self.service, &step).await;
        started.map(|_| ()).map_err(|error| error.to_string())
    }
}

/// Starts one step of OneUptime AI's on a case it works, as OneUptime (`startAiStepRun`): through
/// the engine as any run, with no playbook and no person behind it; its trigger says it is
/// OneUptime AI's. The responder decides what to run and on what, and that the project lets it.
///
/// # Errors
///
/// A step of an action OneUptime AI does not take, and whatever its hooks refuse.
pub async fn start_ai_step_run(
    service: &PgService,
    request: &AiStep,
) -> Result<CreateResult, DbError> {
    let name = action_name(&request.step);
    let action = PlaybookAction::parse(&name).filter(|action| AI_STEP_RUN_ACTIONS.contains(action));
    let Some(action) = action else {
        return Err(bad_data(format!(
            "\"{name}\" is not an action OneUptime AI runs on a case."
        )));
    };
    let (steps, results) = one_step_of(&request.step, request.targets.as_deref())?;
    let data = object([
        ("_id", json!(request.run_id)),
        ("projectId", json!(request.project_id)),
        ("securityCaseId", json!(request.security_case_id)),
        ("playbookName", json!(action.title())),
        ("trigger", json!(TRIGGER_ONEUPTIME_AI)),
        ("steps", steps),
        ("stepResults", results),
    ]);
    create_marked(service, data, AI_STEP_RUN_MARK, Vec::new()).await
}

/// Creates the run `data`, as OneUptime, marked so its hooks ready it by `mark`'s rules, and with
/// it what `writes` says.
async fn create_marked(
    service: &PgService,
    data: PgRow,
    mark: &str,
    writes: Vec<Arc<dyn WritesWithRecord>>,
) -> Result<CreateResult, DbError> {
    let mut create_by = CreateBy::new(data, InteractionProps::root());
    create_by.writes = writes;
    create_by
        .misc_data_props
        .insert(mark.to_string(), json!(true));
    // Its future kept on the heap, as `PgService::create` keeps a create's.
    Box::pin(service.create_with(table("SecurityPlaybookRun")?, create_by)).await
}

fn bad_data(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

fn unfinished() -> Value {
    let statuses: Vec<&str> = UNFINISHED.iter().map(|status| status.as_str()).collect();
    json!({ "_type": "Includes", "value": statuses })
}

/// Model hooks for `SecurityPlaybookRun` (`SecurityPlaybookRunService`).
#[derive(Debug, Clone)]
pub struct SecurityPlaybookRunHooks {
    pool: Option<PgPool>,
    messaging: Arc<dyn WorkspaceMessaging>,
}

impl SecurityPlaybookRunHooks {
    /// The hooks, over the database `pool` - the worker queue's too - with `messaging` drawing a
    /// run's approval messages again.
    pub fn new(pool: Option<PgPool>, messaging: Arc<dyn WorkspaceMessaging>) -> Self {
        Self { pool, messaging }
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

/// A run as it starts: queued, at its first step, each step pending.
fn start(data: &mut PgRow, steps: &[Step]) {
    let stored: Vec<Value> = steps.iter().map(Step::to_json).collect();
    data.extend(object([
        ("steps", json!(stored)),
        ("stepResults", results_to_json(&pending_results(steps))),
        ("status", json!(RunStatus::Queued.as_str())),
        ("currentStepIndex", json!(0)),
        ("threatIntelMatched", json!(false)),
    ]));
}

/// The project and the case a run of one step names; none when it names either not.
fn named_case(
    data: &mut PgRow,
    tenant: Option<String>,
) -> Result<Option<(String, String)>, DbError> {
    let case_id = relation_id::read_into_id_column(
        data,
        &["securityCaseId", "securityCase"],
        "Security Case",
    )?;
    let project_id = id_of(data, "projectId").or(tenant);
    Ok(project_id.zip(case_id))
}

/// Refuses a run on a case the project does not have.
async fn case_exists(ctx: HookContext<'_>, project_id: &str, case_id: &str) -> Result<(), DbError> {
    let case = object([("_id", json!(case_id)), ("projectId", json!(project_id))]);
    if find(ctx, "SecurityCase", case, &["_id"], 1)
        .await?
        .is_empty()
    {
        return Err(bad_data("That case does not exist."));
    }
    Ok(())
}

/// The unfinished runs of no playbook on a case, with their steps.
async fn unfinished_without_playbook(
    ctx: HookContext<'_>,
    project_id: &str,
    case_id: &str,
    trigger: Option<&str>,
) -> Result<Vec<PgRow>, DbError> {
    let mut query = object([
        ("projectId", json!(project_id)),
        ("securityCaseId", json!(case_id)),
        ("securityPlaybookId", json!({ "_type": "IsNull" })),
        ("status", unfinished()),
    ]);
    if let Some(trigger) = trigger {
        query.insert("trigger".to_string(), json!(trigger));
    }
    find(
        ctx,
        "SecurityPlaybookRun",
        query,
        &["_id", "securityPlaybookId", "steps", "stepResults"],
        100,
    )
    .await
}

/// A run as it starts, its steps and results as its starter gave them.
fn queue(data: &mut PgRow) {
    data.extend(object([
        ("status", json!(RunStatus::Queued.as_str())),
        ("currentStepIndex", json!(0)),
        ("threatIntelMatched", json!(false)),
    ]));
}

/// A one-step run as it starts (`readyOneStepRun`): queued, its step and its targets as its
/// starter gave them. One unfinished one-step run of an action on a value at a time: a second
/// click on Block while the first waits for approval must not ask twice.
async fn ready_one_step_run(
    ctx: HookContext<'_>,
    mut create_by: CreateBy,
) -> Result<OnCreate, DbError> {
    let tenant = create_by.props.normalized_tenant_id();
    let data = &mut create_by.data;
    let Some((project_id, case_id)) = named_case(data, tenant)? else {
        return Err(bad_data("A one-step run names its case."));
    };
    data.insert("projectId".to_string(), json!(project_id));
    let read = read_one_step_run(false, data.get("steps"), data.get("stepResults"))
        .filter(|(_, values)| !values.is_empty());
    let Some((action, values)) = read else {
        return Err(bad_data(
            "A one-step run needs one step of an action it can take, and what it acts on.",
        ));
    };
    case_exists(ctx, &project_id, &case_id).await?;
    let wanted: Vec<String> = values
        .iter()
        .map(|value| value.trim().to_lowercase())
        .collect();
    for run in unfinished_without_playbook(ctx, &project_id, &case_id, None).await? {
        let other = read_one_step_run(
            id_of(&run, "securityPlaybookId").is_some(),
            run.get("steps"),
            run.get("stepResults"),
        );
        let Some((other_action, other_values)) = other else {
            continue;
        };
        let clash = other_values
            .iter()
            .find(|value| wanted.contains(&value.trim().to_lowercase()));
        if let (true, Some(clash)) = (other_action == action, clash) {
            return Err(bad_data(format!(
                "{} is already waiting or running for {clash} on this case. Wait for it to finish, or cancel it first.",
                action.title()
            )));
        }
    }
    queue(data);
    Ok(OnCreate::new(create_by))
}

/// One of OneUptime AI's steps as it starts (`readyAiStepRun`): queued, its step and its targets
/// as its starter gave them. One unfinished run of an action of OneUptime AI's on a case at a
/// time - on the same targets, for an action on entities: a look that starts it again while it
/// waits for approval must not ask twice.
async fn ready_ai_step_run(
    ctx: HookContext<'_>,
    mut create_by: CreateBy,
) -> Result<OnCreate, DbError> {
    let tenant = create_by.props.normalized_tenant_id();
    let data = &mut create_by.data;
    let Some((project_id, case_id)) = named_case(data, tenant)? else {
        return Err(bad_data("OneUptime AI's step names its case."));
    };
    data.insert("projectId".to_string(), json!(project_id));
    let steps = parse_steps(data.get("steps")).map_err(bad_data)?;
    let action = match steps.as_slice() {
        [only] if AI_STEP_RUN_ACTIONS.contains(&only.action) => only.action,
        _ => {
            return Err(bad_data(
                "OneUptime AI's run is one step of an action it takes.",
            ))
        }
    };
    case_exists(ctx, &project_id, &case_id).await?;
    let values: Vec<String> = read_ai_step_run_values(data.get("steps"), data.get("stepResults"))
        .iter()
        .map(|value| value.trim().to_lowercase())
        .collect();
    let unfinished =
        unfinished_without_playbook(ctx, &project_id, &case_id, Some(TRIGGER_ONEUPTIME_AI)).await?;
    for run in unfinished {
        let other = parse_steps(run.get("steps"))
            .ok()
            .and_then(|steps| steps.first().map(|step| step.action));
        if other != Some(action) {
            continue;
        }
        let other_values = read_ai_step_run_values(run.get("steps"), run.get("stepResults"));
        let is_same_target = values.is_empty()
            || other_values.is_empty()
            || other_values
                .iter()
                .any(|value| values.contains(&value.trim().to_lowercase()));
        if is_same_target {
            return Err(bad_data(format!(
                "OneUptime AI's {} is already waiting or running on this case.",
                action.title()
            )));
        }
    }
    queue(data);
    Ok(OnCreate::new(create_by))
}

#[async_trait]
impl ModelHooks for SecurityPlaybookRunHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_root = create_by.props.is_root;
        let is_marked = |mark: &str| create_by.misc_data_props.get(mark) == Some(&json!(true));
        // A one-step run, as start_one_step_run alone makes one; one of OneUptime AI's steps, as
        // start_ai_step_run alone makes one.
        if is_root && is_marked(ONE_STEP_RUN_MARK) {
            return ready_one_step_run(ctx, create_by).await;
        }
        if is_root && is_marked(AI_STEP_RUN_MARK) {
            return ready_ai_step_run(ctx, create_by).await;
        }
        let user_id = create_by.props.user_id.clone();
        let tenant = create_by.props.normalized_tenant_id();
        let data = &mut create_by.data;
        let case_id = relation_id::read_into_id_column(
            data,
            &["securityCaseId", "securityCase"],
            "Security Case",
        )?;
        let playbook_id = relation_id::read_into_id_column(
            data,
            &["securityPlaybookId", "securityPlaybook"],
            "Security Playbook",
        )?;
        let project_id = id_of(data, "projectId").or(tenant);
        let (Some(project_id), Some(case_id), Some(playbook_id)) =
            (project_id, case_id, playbook_id)
        else {
            return Err(bad_data("Choose the case and the playbook to run."));
        };
        data.insert("projectId".to_string(), json!(project_id));
        let query = object([
            ("_id", json!(playbook_id)),
            ("projectId", json!(project_id)),
        ]);
        let columns = ["_id", "name", "steps", "isEnabled"];
        let playbook = find(ctx, "SecurityPlaybook", query, &columns, 1)
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| bad_data("That playbook does not exist."))?;
        if playbook.get("isEnabled") == Some(&json!(false)) {
            return Err(bad_data(
                "This playbook is disabled. Enable it before running it.",
            ));
        }
        let steps = parse_steps(playbook.get("steps")).map_err(bad_data)?;
        if steps.is_empty() {
            return Err(bad_data(
                "This playbook has no steps yet. Add a step before running it.",
            ));
        }
        let case = object([("_id", json!(case_id)), ("projectId", json!(project_id))]);
        if find(ctx, "SecurityCase", case, &["_id"], 1)
            .await?
            .is_empty()
        {
            return Err(bad_data("That case does not exist."));
        }
        // One unfinished run of a playbook on a case at a time: a second click on Run, or a
        // detection joining while the first run waits for approval, must not act twice.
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
        start(data, &steps);
        // A person's run is a Manual one, whatever they sent; the launcher names its own trigger.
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
            .and_then(|id| Uuid::try_parse(&id).ok())
            .zip(id_of(&created, "projectId"))
            .zip(id_of(&created, "securityCaseId"));
        let Some(((run_id, project_id), case_id)) = ids else {
            return Ok(created);
        };
        let pool = self.pool()?;
        if let Some(playbook_id) = id_of(&created, "securityPlaybookId") {
            let counted = sqlx::query(
                r#"UPDATE "SecurityPlaybook"
                   SET "runCount" = COALESCE("runCount", 0) + 1, "lastRunAt" = NOW()
                   WHERE "_id" = $1::uuid"#,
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
        // The recovery pass queues it again when this fails.
        enqueue_run(pool, run_id).await;
        Ok(created)
    }

    /// What a person may change on a run is whether it goes on: an unfinished run can be
    /// cancelled, and nothing else. Approving and rejecting a step go through the run's own
    /// routes, which say who decided.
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

    /// A cancelled run's end is stamped and said on its case, and its approval messages drawn
    /// again (`recordCancellation`).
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
            type Cancelled = (Uuid, Uuid, Option<String>, Option<String>);
            let run: Result<Option<Cancelled>, sqlx::Error> = sqlx::query_as(
                r#"UPDATE "SecurityPlaybookRun" SET "completedAt" = NOW() WHERE "_id" = $1
                   RETURNING "projectId", "securityCaseId", "playbookName", "trigger""#,
            )
            .bind(run_id)
            .fetch_optional(self.pool()?)
            .await;
            let (project_id, case_id, name, trigger) = match run {
                Ok(Some(run)) => run,
                Ok(None) => continue,
                Err(error) => {
                    tracing::error!(%error, "SecurityPlaybookRunHooks: could not record the cancellation of run {run_id}:");
                    continue;
                }
            };
            // A person turned a step of OneUptime AI's down: it goes on with the case from there.
            if trigger.as_deref() == Some(TRIGGER_ONEUPTIME_AI) {
                nudge_ai_look_now(self.pool()?, project_id, case_id, Utc::now()).await;
            }
            // A step that waited for approval, or was approved and had not run: every copy of its
            // message in Slack and Microsoft Teams says the run was cancelled, and asks nobody.
            let messaging = Arc::clone(&self.messaging);
            let (project, run) = (project_id.to_string(), run_id.to_string());
            ou_runtime::requests::spawn(async move {
                messaging.refresh_playbook_approvals(&project, &run).await;
            });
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
