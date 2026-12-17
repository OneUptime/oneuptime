//! `SecurityPlaybookRun` model hooks (`SecurityPlaybookRunService.ts`): creating a run is starting
//! one. It names the case and the playbook, and gets the playbook's steps as they are now - so a
//! playbook changed later never changes a run - a pending result for each, and a place in the
//! queue. A playbook runs on a case once at a time, and a run a person changes can only be
//! cancelled.
//!
//! Node also readied the one-step runs a person, an automatic response policy or OneUptime AI
//! started from a case, with no playbook; this server starts none yet (#14511), so a run always
//! names its playbook here.

use super::engine::{enqueue_run, EVENT_PLAYBOOK_RUN};
use super::lines;
use super::result::{pending_results, results_to_json, RunStatus};
use super::step::{parse_steps, Step};
use async_trait::async_trait;
use ou_db_pg::workspace_messaging::WorkspaceMessaging;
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

#[async_trait]
impl ModelHooks for SecurityPlaybookRunHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let is_root = create_by.props.is_root;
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
            // A step that waited for approval, or was approved and had not run: every copy of its
            // message in Slack and Microsoft Teams says the run was cancelled, and asks nobody.
            let messaging = Arc::clone(&self.messaging);
            let (project, run) = (project_id.to_string(), run_id.to_string());
            tokio::spawn(async move {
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
