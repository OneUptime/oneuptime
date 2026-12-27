//! `TeamMember` and `Monitor` billing job-enqueuing hooks.

use super::project_and_limits::{
    enforce_payg_required, load_project_plan_state, resolve_create_project_id,
};
use super::*;

// ============================================================================
// TeamMember & Monitor Job-Enqueuing Hooks (#14240)
// ============================================================================

async fn enqueue_billing_job(
    pool: &sqlx::PgPool,
    job_name: &str,
    project_id: Uuid,
    dedup_prefix: &str,
    delay_secs: u64,
) {
    let queue = PgJobQueue::new(pool.clone());
    let now = Utc::now();
    let due_at = now + ChronoDuration::seconds(delay_secs as i64);
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": job_name,
            "isScheduledRun": false,
            "dueAt": due_at.to_rfc3339(),
            "data": { "projectId": project_id.to_string() },
        }),
    );
    job.delay = Duration::from_secs(delay_secs);
    job.max_attempts = 3;
    // A change made while the job runs is followed by one more run.
    job.waiting_dedup_key = Some(format!("{dedup_prefix}-{project_id}"));
    if let Err(err) = queue.enqueue(&job).await {
        tracing::warn!("Failed to enqueue billing job {job_name} for {project_id}: {err}");
    }
}

async fn find_affected_project_ids(
    ctx: HookContext<'_>,
    query: &serde_json::Map<String, Value>,
    props: &InteractionProps,
    skip: u64,
    limit: u32,
) -> Vec<Uuid> {
    let mut lookup_query = query.clone();
    if let Some(tid) = props.normalized_tenant_id() {
        lookup_query.insert("projectId".to_string(), Value::String(tid));
    }
    let mut root_props = InteractionProps::root();
    root_props.ignore_hooks = true;
    let Ok(found) = ctx
        .service
        .find_by(
            ctx.table,
            lookup_query,
            None,
            None,
            skip,
            limit,
            &root_props,
            false,
        )
        .await
    else {
        return Vec::new();
    };
    let ids: HashSet<Uuid> = found
        .rows
        .iter()
        .filter_map(|row| extract_uuid_from_row(row, "projectId"))
        .collect();
    ids.into_iter().collect()
}

/// Enqueues `TeamMember:SyncSubscriptionSeats` whenever team memberships are created or deleted.
pub struct TeamMemberBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for TeamMemberBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TeamMemberBillingHooks").finish()
    }
}

impl TeamMemberBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for TeamMemberBillingHooks {
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut ou_db_pg::OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let runtime = self.runtime.get();
        if runtime.is_billing_enabled {
            if let (Some(pool), Some(pid)) = (
                runtime.pool.as_ref(),
                extract_uuid_from_row(&created, "projectId"),
            ) {
                enqueue_billing_job(
                    pool,
                    TEAM_MEMBER_SEAT_SYNC_JOB,
                    pid,
                    "team-member-seat-sync",
                    TEAM_MEMBER_SEAT_SYNC_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(created)
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled {
            return Ok(OnDelete::new(delete_by));
        }
        let pids = find_affected_project_ids(
            ctx,
            &delete_by.query,
            &delete_by.props,
            delete_by.skip,
            delete_by.limit,
        )
        .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pids)) = (
            runtime.pool.as_ref(),
            on_delete.carry_forward.take::<Vec<Uuid>>(),
        ) {
            for pid in pids {
                enqueue_billing_job(
                    pool,
                    TEAM_MEMBER_SEAT_SYNC_JOB,
                    pid,
                    "team-member-seat-sync",
                    TEAM_MEMBER_SEAT_SYNC_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(())
    }
}

/// Enqueues `ActiveMonitoring:ReportUsage` whenever monitors are created, deleted,
/// archived/unarchived, or have active monitoring toggled.
pub struct MonitorBillingHooks {
    runtime: Arc<BillingHookRuntimeCell>,
}

impl fmt::Debug for MonitorBillingHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MonitorBillingHooks").finish()
    }
}

impl MonitorBillingHooks {
    /// Creates hooks bound to `runtime`.
    pub fn new(runtime: Arc<BillingHookRuntimeCell>) -> Self {
        Self { runtime }
    }
}

#[async_trait]
impl ModelHooks for MonitorBillingHooks {
    /// Enforces OneUptime Cloud Free/reseller active monitor limits and PAYG card check
    /// on create (`MonitorService.onBeforeCreate`, `#14483` Finding 3).
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || create_by.props.ignore_hooks {
            return Ok(OnCreate::new(create_by));
        }
        let monitor_type = create_by
            .data
            .get("monitorType")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if monitor_type == "Manual" {
            return Ok(OnCreate::new(create_by));
        }
        if let (Some(pool), Some(project_id)) =
            (runtime.pool.as_ref(), resolve_create_project_id(&create_by))
        {
            enforce_payg_required(&runtime, pool, project_id).await?;
            let (plan_name, is_unpaid, active_monitors_limit) =
                load_project_plan_state(pool, &runtime.plans, project_id).await?;
            if is_unpaid {
                return Err(DbError::BadData(
                    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more monitors.".to_string(),
                ));
            }
            let free_limit = usize::try_from(self.runtime.free_plan_limits().active_monitors)
                .unwrap_or(usize::MAX);
            if let Some(limit) = ActiveMonitorPlanLimit::resolve_with_free_limit(
                active_monitors_limit.map(i64::from),
                plan_name.as_deref() == Some("Free"),
                free_limit,
            ) {
                let store = PgBillingStore::new(pool.clone());
                let count = store
                    .count_active_monitors(project_id)
                    .await
                    .map_err(sqlx_db_err)?;
                if let Some(refusal) =
                    active_monitor_limit_refusal_message(limit, count as usize, 1)
                {
                    return Err(DbError::BadData(refusal));
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut ou_db_pg::OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let runtime = self.runtime.get();
        if runtime.is_billing_enabled {
            if let (Some(pool), Some(pid)) = (
                runtime.pool.as_ref(),
                extract_uuid_from_row(&created, "projectId"),
            ) {
                enqueue_billing_job(
                    pool,
                    ACTIVE_MONITOR_USAGE_REPORT_JOB,
                    pid,
                    "active-monitor-usage",
                    ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled || update_by.props.ignore_hooks {
            return Ok(OnUpdate::new(update_by));
        }
        let new_monitor_type = update_by
            .data
            .get("monitorType")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
            .map(ToString::to_string);
        let activates_monitoring = new_monitor_type.as_deref().is_some_and(|t| t != "Manual")
            || update_by.data.get("disableActiveMonitoring") == Some(&Value::Bool(false))
            || update_by.data.get("isArchived") == Some(&Value::Bool(false));
        let affects_active_count = update_by.data.contains_key("disableActiveMonitoring")
            || update_by.data.contains_key("isArchived")
            || update_by.data.contains_key("monitorType");
        if !affects_active_count {
            return Ok(OnUpdate::new(update_by));
        }
        if activates_monitoring {
            let select = serde_json::Map::from_iter([
                ("projectId".to_string(), Value::Bool(true)),
                ("monitorType".to_string(), Value::Bool(true)),
            ]);
            let monitors = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let mut affected_pids = HashSet::new();
            if let Some(pool) = runtime.pool.as_ref() {
                let mut checked_projects = HashSet::new();
                let mut plan_states = HashMap::new();
                let mut made_active_by_project: HashMap<Uuid, usize> = HashMap::new();
                for monitor in &monitors {
                    let stored_type = monitor.get("monitorType").and_then(Value::as_str);
                    let effective_type = new_monitor_type.as_deref().or(stored_type);
                    if let Some(project_id) = extract_uuid_from_row(monitor, "projectId") {
                        affected_pids.insert(project_id);
                        if effective_type == Some("Manual") {
                            continue;
                        }
                        if checked_projects.insert(project_id) {
                            enforce_payg_required(&runtime, pool, project_id).await?;
                            let plan_state =
                                load_project_plan_state(pool, &runtime.plans, project_id).await?;
                            if plan_state.1 {
                                return Err(DbError::BadData(
                                    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more monitors.".to_string(),
                                ));
                            }
                            plan_states.insert(project_id, plan_state);
                        }
                        if new_monitor_type.as_deref().is_some_and(|t| t != "Manual")
                            && stored_type == Some("Manual")
                        {
                            *made_active_by_project.entry(project_id).or_insert(0) += 1;
                        }
                    }
                }
                for (project_id, adding) in made_active_by_project {
                    if let Some((plan_name, _, active_monitors_limit)) =
                        plan_states.get(&project_id)
                    {
                        let free_limit =
                            usize::try_from(self.runtime.free_plan_limits().active_monitors)
                                .unwrap_or(usize::MAX);
                        if let Some(limit) = ActiveMonitorPlanLimit::resolve_with_free_limit(
                            active_monitors_limit.map(i64::from),
                            plan_name.as_deref() == Some("Free"),
                            free_limit,
                        ) {
                            let store = PgBillingStore::new(pool.clone());
                            let count = store
                                .count_active_monitors(project_id)
                                .await
                                .map_err(sqlx_db_err)?;
                            if let Some(refusal) =
                                active_monitor_limit_refusal_message(limit, count as usize, adding)
                            {
                                return Err(DbError::BadData(refusal));
                            }
                        }
                    }
                }
            }
            return Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(affected_pids.into_iter().collect::<Vec<Uuid>>()),
            ));
        }
        let pids = find_affected_project_ids(
            ctx,
            &update_by.query,
            &update_by.props,
            update_by.skip,
            update_by.limit,
        )
        .await;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pids)) = (
            runtime.pool.as_ref(),
            on_update.carry_forward.take::<Vec<Uuid>>(),
        ) {
            for pid in pids {
                enqueue_billing_job(
                    pool,
                    ACTIVE_MONITOR_USAGE_REPORT_JOB,
                    pid,
                    "active-monitor-usage",
                    ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let runtime = self.runtime.get();
        if !runtime.is_billing_enabled {
            return Ok(OnDelete::new(delete_by));
        }
        let pids = find_affected_project_ids(
            ctx,
            &delete_by.query,
            &delete_by.props,
            delete_by.skip,
            delete_by.limit,
        )
        .await;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(pids),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let runtime = self.runtime.get();
        if let (Some(pool), Some(pids)) = (
            runtime.pool.as_ref(),
            on_delete.carry_forward.take::<Vec<Uuid>>(),
        ) {
            for pid in pids {
                enqueue_billing_job(
                    pool,
                    ACTIVE_MONITOR_USAGE_REPORT_JOB,
                    pid,
                    "active-monitor-usage",
                    ACTIVE_MONITOR_USAGE_REPORT_DELAY_SECS,
                )
                .await;
            }
        }
        Ok(())
    }
}
