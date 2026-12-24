//! What may be saved of a team's or a label's daily ingestion budget inside a project
//! (`TelemetryIngestionTeamLabelBudgetService`): it is one team's or one label's, for good;
//! each signal's budget is a number of GB above 0 and no more than the project's own, read as
//! it is now; and a budget with none set would limit nothing. What is saved, changed or
//! deleted applies at once to the ingest of the server that saved it, and within a minute on
//! every other ([`crate::budget_gate::forget_project_attribution`]).

use crate::auth::BudgetSignal;
use crate::budget_gate::{
    forget_project_attribution, format_budget_gb, gb_to_bytes, PgValkeyBudgetGate,
};
use crate::server_cache::server_cache;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// A budget for a team and a label, or for neither (`TEAM_LABEL_BUDGET_NEEDS_ONE_TARGET`).
pub const NEEDS_ONE_TARGET: &str =
    "Choose a team or a label for the budget: one of them, not both.";
/// A budget with none set (`TEAM_LABEL_BUDGET_NEEDS_A_BUDGET`).
pub const NEEDS_A_BUDGET: &str = "Set a daily budget for at least one signal.";
/// A budget given to another team or label.
pub const TARGET_CANNOT_CHANGE: &str =
    "A budget's team or label cannot be changed. Delete it and add one for the other team or label.";

/// The most a daily budget can be (`TELEMETRY_INGESTION_BUDGET_MAX_DAILY_GB`).
const MAX_DAILY_GB: f64 = 1_000_000.0;

/// The signals a team or a label has a budget for, with their columns and what a refusal calls
/// them (`TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS`).
const SIGNALS: [(BudgetSignal, &str, &str); 4] = [
    (
        BudgetSignal::Logs,
        "logsDailyIngestionBudgetInGB",
        "Logs daily budget",
    ),
    (
        BudgetSignal::Traces,
        "tracesDailyIngestionBudgetInGB",
        "Traces daily budget",
    ),
    (
        BudgetSignal::Metrics,
        "metricsDailyIngestionBudgetInGB",
        "Metrics daily budget",
    ),
    (
        BudgetSignal::Profiles,
        "profilesDailyIngestionBudgetInGB",
        "Profiles daily budget",
    ),
];

/// The two names of a budget's team and of its label, id column first.
const TEAM: [&str; 2] = ["teamId", "team"];
const LABEL: [&str; 2] = ["labelId", "label"];

fn bad(message: impl Into<String>) -> DbError {
    DbError::BadData(message.into())
}

/// A budget as it is kept: a number of GB, or none for an empty one
/// (`getTelemetryIngestionBudgetValueProblem`).
fn read_daily_gb(value: &Value, label: &str) -> Result<Option<f64>, DbError> {
    let sent = match value {
        Value::Null => return Ok(None),
        Value::String(text) if text.is_empty() => return Ok(None),
        Value::Number(number) => number.as_f64(),
        Value::String(text) => text.trim().parse::<f64>().ok(),
        _ => None,
    };
    let problem = match sent.filter(|gb| gb.is_finite()) {
        None => "A daily budget must be a number of GB per day.",
        Some(gb) if gb <= 0.0 => {
            "A daily budget must be more than 0\u{a0}GB per day. Leave it empty for no limit."
        }
        Some(gb) if gb > MAX_DAILY_GB => "A daily budget can be at most 1,000,000\u{a0}GB per day.",
        Some(gb) if gb_to_bytes(gb).is_none() => "A daily budget must be at least one byte.",
        Some(gb) => return Ok(Some(gb)),
    };
    Err(bad(format!("{label} is invalid. {problem}")))
}

/// Writes each daily budget `data` sends as it is kept, and answers the ones it sets
/// (`applyTeamLabelBudgetColumnRules`).
fn normalise_budgets(data: &mut PgRow) -> Result<Vec<(BudgetSignal, f64)>, DbError> {
    let mut set = Vec::new();
    for (signal, column, label) in SIGNALS {
        let Some(sent) = data.get(column) else {
            continue;
        };
        let gb = read_daily_gb(sent, label)?;
        data.insert(column.to_string(), json!(gb));
        if let Some(gb) = gb {
            set.push((signal, gb));
        }
    }
    Ok(set)
}

/// The hooks of `TelemetryIngestionTeamLabelBudget`.
#[derive(Debug, Clone, Default)]
pub struct TeamLabelBudgetHooks {
    pool: Option<PgPool>,
}

impl TeamLabelBudgetHooks {
    /// The hooks, reading the projects' own budgets from `pool`.
    pub fn new(pool: Option<PgPool>) -> Self {
        Self { pool }
    }

    /// Refuses a budget above what its project may send, read as it is now, not as the ingest
    /// keeps it (`assertTeamLabelBudgetsWithinProject`).
    async fn refuse_above_project(
        &self,
        project_id: &str,
        budgets: &[(BudgetSignal, f64)],
    ) -> Result<(), DbError> {
        let Some(pool) = self.pool.as_ref().filter(|_| !budgets.is_empty()) else {
            return Ok(());
        };
        let project = PgValkeyBudgetGate::new(pool.clone(), server_cache());
        for (signal, gb) in budgets {
            let limit = project.daily_limit_of_project(project_id, *signal).await;
            let (Some(bytes), Some(limit)) = (gb_to_bytes(*gb), limit) else {
                continue;
            };
            if bytes > limit {
                let (words, budget, limit) = (
                    signal.words(),
                    format_budget_gb(bytes),
                    format_budget_gb(limit),
                );
                return Err(bad(format!("This daily {words} budget ({budget}) is more than the project's ({limit}). A team's or a label's budget can only subdivide its project's: set {limit} or less, or leave it empty to use the project's.")));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for TeamLabelBudgetHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &mut create_by.data;
        let project_id = create_by
            .props
            .tenant_id
            .clone()
            .or_else(|| data.get("projectId").and_then(relation_id::read))
            .ok_or_else(|| bad("A team or label budget needs the project it is in."))?;
        let names = |keys: [&str; 2]| {
            keys.iter()
                .any(|key| data.get(*key).is_some_and(|value| !is_blank(value)))
        };
        if names(TEAM) == names(LABEL) {
            return Err(bad(NEEDS_ONE_TARGET));
        }
        let budgets = normalise_budgets(data)?;
        if budgets.is_empty() {
            return Err(bad(NEEDS_A_BUDGET));
        }
        self.refuse_above_project(&project_id, &budgets).await?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if TEAM
            .iter()
            .chain(&LABEL)
            .any(|column| update_by.data.contains_key(*column))
        {
            return Err(bad(TARGET_CANNOT_CHANGE));
        }
        let budgets = normalise_budgets(&mut update_by.data)?;
        let clears_every_one = SIGNALS
            .iter()
            .all(|(_, column, _)| update_by.data.get(*column) == Some(&Value::Null));
        if clears_every_one {
            return Err(bad(NEEDS_A_BUDGET));
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &project_column())
            .await?;
        let projects = BudgetProjects::of(&rows);
        for project_id in &projects.0 {
            self.refuse_above_project(project_id, &budgets).await?;
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(projects),
        ))
    }

    /// The ingest of this server reads the project's budgets again for its next batch
    /// (`onCreateSuccess`: `forgetProject`).
    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = created.get("projectId").and_then(relation_id::read) {
            forget(&[project_id]);
        }
        Ok(created)
    }

    /// The same for the projects of the budgets it changed (`onUpdateSuccess`).
    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        forget(BudgetProjects::carried(&on_update.carry_forward));
        Ok(())
    }

    /// Holds the delete to the budgets it finds, so the projects told once it is done are
    /// exactly those whose budgets went (`onBeforeDelete`).
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &project_column())
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(BudgetProjects::of(&rows)),
        ))
    }

    /// The ingest of this server reads their projects' budgets again for its next batch
    /// (`onDeleteSuccess`).
    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        forget(BudgetProjects::carried(&on_delete.carry_forward));
        Ok(())
    }
}

/// A read of the budgets' projects.
fn project_column() -> Map<String, Value> {
    [("projectId".to_string(), json!(true))]
        .into_iter()
        .collect()
}

/// The projects of the budgets an update or a delete is held to, carried forward to its
/// success hook (`carryForward`).
#[derive(Debug, Default)]
struct BudgetProjects(Vec<String>);

impl BudgetProjects {
    /// The projects of `rows`, each once.
    fn of(rows: &[PgRow]) -> Self {
        let mut projects: Vec<String> = rows
            .iter()
            .filter_map(|row| row.get("projectId").and_then(relation_id::read))
            .collect();
        projects.sort();
        projects.dedup();
        Self(projects)
    }

    /// Those carried forward in `carried`.
    fn carried(carried: &CarryForward) -> &[String] {
        carried
            .get::<Self>()
            .map_or(&[][..], |projects| projects.0.as_slice())
    }
}

/// The ingest of this server reads each of `projects`' budgets again for its next batch
/// (`forgetProject`).
fn forget(projects: &[String]) {
    for project_id in projects {
        forget_project_attribution(project_id);
    }
}

/// Whether a relation's value names nothing.
fn is_blank(value: &Value) -> bool {
    value.is_null() || value.as_str() == Some("")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_budget_is_a_number_of_gb_above_0() {
        let read = |value: Value| read_daily_gb(&value, "Logs daily budget");
        assert_eq!(read(json!("10.5")), Ok(Some(10.5)));
        assert_eq!(read(json!(3)), Ok(Some(3.0)));
        assert_eq!(read(json!("")), Ok(None));
        assert_eq!(read(Value::Null), Ok(None));
        for (sent, problem) in [
            (
                json!(0),
                "A daily budget must be more than 0\u{a0}GB per day. Leave it empty for no limit.",
            ),
            (
                json!("a lot"),
                "A daily budget must be a number of GB per day.",
            ),
            (
                json!(1_000_001),
                "A daily budget can be at most 1,000,000\u{a0}GB per day.",
            ),
            (json!(1e-12), "A daily budget must be at least one byte."),
        ] {
            assert_eq!(
                read(sent),
                Err(bad(format!("Logs daily budget is invalid. {problem}")))
            );
        }
    }
}
