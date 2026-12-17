//! How many databases discovery may create for a project on its own
//! (`DATABASE_SERVER_AUTO_CREATE_BUDGET`, Node's
//! `DatabaseServerService.getAutoCreateBudget`, #14400): a collector keyed on
//! pod addresses or host names would otherwise make rows without bound.
//! Databases added by hand never count and are never held back, nor are
//! archived ones counted, so the auto-archive sweep frees budget.

use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// The databases discovery may create for a project when
/// `DATABASE_SERVER_AUTO_CREATE_BUDGET` does not say.
pub const DEFAULT_DATABASE_SERVER_AUTO_CREATE_BUDGET: u64 = 500;

/// How long a project's count is gone by before it is read again.
const COUNT_FOR: Duration = Duration::from_secs(60);

/// At most one "budget reached" warning a project in this long.
const WARN_EVERY: Duration = Duration::from_secs(10 * 60);

/// The live, unarchived databases of a project that discovery made: every
/// row but those added by hand (`discoverySource` `manual`).
pub const COUNT_AUTO_CREATED_DATABASE_SERVERS_SQL: &str = r#"SELECT COUNT(*)::bigint FROM "DatabaseServer" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL AND "isArchived" = false AND COALESCE("discoverySource", '') <> 'manual'"#;

/// `DATABASE_SERVER_AUTO_CREATE_BUDGET`: a whole number of 0 or more (0 turns
/// creating databases on its own off), else
/// [`DEFAULT_DATABASE_SERVER_AUTO_CREATE_BUDGET`] with a warning.
pub fn database_server_auto_create_budget(
    env: &ou_config::EnvSource,
    warnings: &mut Vec<ou_config::ConfigWarning>,
) -> u64 {
    let default = DEFAULT_DATABASE_SERVER_AUTO_CREATE_BUDGET;
    let budget = env.parse_int(
        "DATABASE_SERVER_AUTO_CREATE_BUDGET",
        i64::try_from(default).unwrap_or(i64::MAX),
        Some(0),
        None,
        warnings,
    );
    u64::try_from(budget).unwrap_or(default)
}

/// The budget, and what this process knows of each project's count: read
/// at most once a minute, and every row it creates in between added, so a
/// burst of new endpoints stops at the budget, not a minute's worth past it.
#[derive(Debug)]
pub struct AutoCreateBudget {
    budget: u64,
    counts: Mutex<HashMap<String, (u64, Instant)>>,
    warned: Mutex<HashMap<String, Instant>>,
}

impl Default for AutoCreateBudget {
    fn default() -> Self {
        Self::new(DEFAULT_DATABASE_SERVER_AUTO_CREATE_BUDGET)
    }
}

impl AutoCreateBudget {
    /// A budget of `budget` databases a project.
    pub fn new(budget: u64) -> Self {
        Self {
            budget,
            counts: Mutex::new(HashMap::new()),
            warned: Mutex::new(HashMap::new()),
        }
    }

    /// The databases a project may have that discovery made.
    pub fn budget(&self) -> u64 {
        self.budget
    }

    /// Whether discovery may create another database for `project_id`.
    pub async fn allows(&self, pool: &PgPool, project_id: &str) -> Result<bool, sqlx::Error> {
        if self.budget == 0 {
            return Ok(false);
        }
        let now = Instant::now();
        let known = self
            .counts
            .lock()
            .get(project_id)
            .filter(|(_, read_at)| now.duration_since(*read_at) < COUNT_FOR)
            .map(|(count, _)| *count);
        let count = match known {
            Some(count) => count,
            None => {
                let count: i64 = sqlx::query_scalar(COUNT_AUTO_CREATED_DATABASE_SERVERS_SQL)
                    .bind(project_id)
                    .fetch_one(pool)
                    .await?;
                let count = u64::try_from(count).unwrap_or(0);
                self.counts
                    .lock()
                    .insert(project_id.to_string(), (count, now));
                count
            }
        };
        Ok(count < self.budget)
    }

    /// Discovery made a database for `project_id`: it counts at once.
    pub fn created(&self, project_id: &str) {
        if let Some((count, _)) = self.counts.lock().get_mut(project_id) {
            *count = count.saturating_add(1);
        }
    }

    /// Says, at most once in ten minutes a project, that `project_id` has
    /// as many databases as discovery may make, and that `endpoint` got none.
    pub fn say_reached(&self, project_id: &str, endpoint: &str) {
        let now = Instant::now();
        {
            let mut warned = self.warned.lock();
            if warned
                .get(project_id)
                .is_some_and(|at| now.duration_since(*at) < WARN_EVERY)
            {
                return;
            }
            warned.insert(project_id.to_string(), now);
        }
        tracing::warn!(
            project_id,
            "Project {project_id} reached its auto-create budget (DATABASE_SERVER_AUTO_CREATE_BUDGET={}); not creating a database for collector endpoint {endpoint} (and further new collector endpoints for the next ten minutes). Raise the budget, or add the database manually and link its agent with DATABASE_SERVER_ID.",
            self.budget
        );
    }
}
