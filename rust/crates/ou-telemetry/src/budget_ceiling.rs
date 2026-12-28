//! What a project may send is the most that can be divided inside it: an ingestion key's budgets
//! and rate limits, a team's or a label's budgets, and the shares the project's admins give its
//! signals are refused above it when they are saved, with the most that can be set
//! (`TelemetryIngestionBudgetValidation`). The project's limits are read as they are now, not as
//! the ingest keeps them, and a read that fails refuses the save instead of passing it as if
//! nothing were set.

use crate::auth::BudgetSignal;
use crate::budget_gate::{
    format_budget_gb, format_budget_mb_per_sec, gb_to_bytes, mb_to_bytes, read_instance_settings,
    read_project_overrides, resolve_project_daily, resolve_project_limit, tighter,
    InstanceBudgetSettings, ProjectBudgetOverrides,
};
use async_trait::async_trait;
use ou_db_pg::query::validate_uuid;
use ou_db_pg::{
    relation_id, CreateBy, DbError, HookContext, ModelHooks, OnCreate, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;

/// Each signal with the columns of its daily budget, its rate limit and its share of the
/// project's budget.
const SIGNALS: [(BudgetSignal, &str, &str, &str); 5] = [
    (
        BudgetSignal::Logs,
        "logsDailyIngestionBudgetInGB",
        "logsIngestionRateLimitInMBPerSecond",
        "projectLogsDailyIngestionBudgetInGB",
    ),
    (
        BudgetSignal::Traces,
        "tracesDailyIngestionBudgetInGB",
        "tracesIngestionRateLimitInMBPerSecond",
        "projectTracesDailyIngestionBudgetInGB",
    ),
    (
        BudgetSignal::Metrics,
        "metricsDailyIngestionBudgetInGB",
        "metricsIngestionRateLimitInMBPerSecond",
        "projectMetricsDailyIngestionBudgetInGB",
    ),
    (
        BudgetSignal::Profiles,
        "profilesDailyIngestionBudgetInGB",
        "profilesIngestionRateLimitInMBPerSecond",
        "projectProfilesDailyIngestionBudgetInGB",
    ),
    (
        BudgetSignal::SecurityEvents,
        "securityEventsDailyIngestionBudgetInGB",
        "securityEventsIngestionRateLimitInMBPerSecond",
        "projectSecurityEventsDailyIngestionBudgetInGB",
    ),
];

const TOTAL_DAILY: &str = "totalDailyIngestionBudgetInGB";

/// The budgets a project has now: the server's defaults, and its own.
#[derive(Debug)]
pub(crate) struct ProjectBudgets {
    instance: InstanceBudgetSettings,
    project: ProjectBudgetOverrides,
}

impl ProjectBudgets {
    pub(crate) async fn read(pool: &PgPool, project_id: &str) -> Result<Self, DbError> {
        let failed = |error: sqlx::Error| DbError::Database(error.to_string());
        let project_id = validate_uuid(project_id)?;
        let project = read_project_overrides(pool, project_id).await;
        Ok(Self {
            instance: read_instance_settings(pool).await.map_err(failed)?,
            project: project.map_err(failed)?.unwrap_or_default(),
        })
    }

    /// The most the project may send of `signal` a day, in bytes: the tighter of its budget for
    /// it and its total. None for no limit.
    pub(crate) fn daily_limit(&self, signal: BudgetSignal) -> Option<u64> {
        let (total, own) = resolve_project_daily(signal, &self.instance, Some(&self.project));
        tighter(own, total)
    }

    /// The same of its rate limits, in bytes a second.
    fn rate_limit(&self, signal: BudgetSignal) -> Option<u64> {
        let (instance, project) = (&self.instance, &self.project);
        let total = resolve_project_limit(
            project.total.rate_mb_per_sec,
            instance.total.rate_mb_per_sec,
            mb_to_bytes,
        );
        let own = resolve_project_limit(
            project.signals.get(signal).rate_mb_per_sec,
            instance.signals.get(signal).rate_mb_per_sec,
            mb_to_bytes,
        );
        tighter(own, total)
    }
}

/// What is set and the most that can be, when it is more than that.
pub(crate) fn above(set: Option<u64>, most: Option<u64>) -> Option<(u64, u64)> {
    set.zip(most).filter(|(set, most)| set > most)
}

fn number(data: &PgRow, column: &str) -> Option<f64> {
    data.get(column).and_then(Value::as_f64)
}

/// Refuses a key's budget or rate limit above what its project may send
/// (`assertIngestionKeyBudgetsWithinProject`).
async fn refuse_key_above_project(
    ctx: HookContext<'_>,
    project_id: &str,
    data: &PgRow,
) -> Result<(), DbError> {
    let Some(pool) = ctx.service.primary_pool() else {
        return Ok(());
    };
    let budgets = ProjectBudgets::read(pool, project_id).await?;
    for (signal, daily, rate, _) in SIGNALS {
        let words = signal.words();
        let set = number(data, daily).and_then(gb_to_bytes);
        if let Some((set, most)) = above(set, budgets.daily_limit(signal)) {
            let (set, most) = (format_budget_gb(set), format_budget_gb(most));
            return Err(DbError::BadData(format!("This key's daily {words} budget ({set}) is more than the project's ({most}). A key's budget can only subdivide its project's: set {most} or less, or leave it empty to use the project's.")));
        }
        let set = number(data, rate).and_then(mb_to_bytes);
        if let Some((set, most)) = above(set, budgets.rate_limit(signal)) {
            let (set, most) = (
                format_budget_mb_per_sec(set),
                format_budget_mb_per_sec(most),
            );
            return Err(DbError::BadData(format!("This key's {words} rate limit ({set}) is more than the project's ({most}). A key's limit can only subdivide its project's: set {most} or less, or leave it empty to use the project's.")));
        }
    }
    Ok(())
}

/// Whether `data` sets a budget or a rate limit of a key: emptying one is always fine.
fn sets_a_key_budget(data: &PgRow) -> bool {
    SIGNALS
        .iter()
        .any(|(_, daily, rate, _)| number(data, daily).or(number(data, rate)).is_some())
}

/// `TelemetryIngestionKey`: its budgets are within its project's. The key's own hooks have read
/// each as a number before.
#[derive(Debug, Clone, Copy, Default)]
pub struct KeyBudgetHooks;

#[async_trait]
impl ModelHooks for KeyBudgetHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let CreateBy { data, props, .. } = &create_by;
        let of_the_row = || data.get("projectId").and_then(relation_id::read);
        let project_id = props.tenant_id.clone().or_else(of_the_row);
        if let Some(project_id) = project_id.filter(|_| sets_a_key_budget(data)) {
            refuse_key_above_project(ctx, &project_id, data).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if sets_a_key_budget(&update_by.data) {
            let select = Map::from_iter([("projectId".to_string(), json!(true))]);
            let keys = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            let project_of = |key: &PgRow| key.get("projectId").and_then(relation_id::read);
            let projects: BTreeSet<String> = keys.iter().filter_map(project_of).collect();
            for project_id in projects {
                refuse_key_above_project(ctx, &project_id, &update_by.data).await?;
            }
        }
        Ok(OnUpdate::new(update_by))
    }
}

/// Refuses the share of a signal that a write of a project sets above what the server's admin
/// gives the project, for the signal or in total, as the same write leaves them
/// (`assertProjectSignalSharesWithinProject`).
pub async fn refuse_shares_above_project(
    pool: &PgPool,
    project_id: &str,
    data: &PgRow,
) -> Result<(), DbError> {
    let ProjectBudgets { instance, project } = ProjectBudgets::read(pool, project_id).await?;
    let left = |column: &str, stored: Option<f64>| data.get(column).map_or(stored, Value::as_f64);
    let total = left(TOTAL_DAILY, project.total.daily_gb);
    let total = resolve_project_limit(total, instance.total.daily_gb, gb_to_bytes);
    for (signal, daily, _, share) in SIGNALS {
        let default = instance.signals.get(signal).daily_gb;
        let given = left(daily, project.signals.get(signal).daily_gb);
        let given = resolve_project_limit(given, default, gb_to_bytes);
        let set = number(data, share).and_then(gb_to_bytes);
        let Some((set, most)) = above(set, tighter(given, total)) else {
            continue;
        };
        let words = signal.words();
        let whole = if given == Some(most) {
            format!("the project's {words} budget")
        } else {
            "the project's total daily budget".to_string()
        };
        let (set, most) = (format_budget_gb(set), format_budget_gb(most));
        return Err(DbError::BadData(format!("This project's daily {words} budget ({set}) is more than {whole} ({most}). A signal share can only subdivide what the instance admin gives the project: set {most} or less, or leave it empty.")));
    }
    Ok(())
}
