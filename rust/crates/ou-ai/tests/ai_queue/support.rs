//! A project with its incidents, alerts, rules and runs, and an AI service that says what the
//! test asks it to.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::service::{AiLogRequest, AiLogResponse, ProjectLlm};
use ou_ai::{InvestigationStarter, QueueingSkip};
use ou_db_pg::DbError;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub(crate) type Failure = Box<dyn std::error::Error>;
pub(crate) type TestResult = Result<(), Failure>;

/// The project's AI service: what it says holds automatic work back, and nothing else.
#[derive(Debug, Default)]
pub(crate) struct AiSays {
    /// What stops automatic work altogether.
    pub(crate) blocker: Mutex<Option<&'static str>>,
    /// What stops it on an LLM provider that a rule picked, when that is something else.
    pub(crate) blocker_of_a_pick: Mutex<Option<Option<&'static str>>>,
    /// What stops one more run from being queued.
    pub(crate) skip: Mutex<Option<QueueingSkip>>,
}

#[async_trait]
impl ProjectLlm for AiSays {
    async fn assert_project_ai_enabled(&self, _project_id: Uuid) -> Result<(), DbError> {
        Ok(())
    }

    async fn execute_with_logging(&self, _request: AiLogRequest) -> Result<AiLogResponse, DbError> {
        Err(DbError::BadData("No model is asked here.".to_string()))
    }

    async fn automatic_work_blocker(
        &self,
        _project_id: Uuid,
        llm_provider_id: Option<Uuid>,
    ) -> Result<Option<&'static str>, DbError> {
        let of_the_pick = *self.blocker_of_a_pick.lock();
        Ok(match of_the_pick.filter(|_| llm_provider_id.is_some()) {
            Some(blocker) => blocker,
            None => *self.blocker.lock(),
        })
    }

    async fn queueing_must_skip(
        &self,
        _project_id: Uuid,
        _incident_id: Option<Uuid>,
        _alert_id: Option<Uuid>,
    ) -> Option<QueueingSkip> {
        self.skip.lock().clone()
    }
}

pub(crate) struct Fixture {
    _database: TestPgDatabase,
    pub(crate) pool: PgPool,
    pub(crate) project: Uuid,
    pub(crate) open: Uuid,
    pub(crate) resolved: Uuid,
    severity: Uuid,
    pub(crate) ai: AiSays,
}

pub(crate) async fn fixture() -> Result<Option<Fixture>, Failure> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    let project = seed_project(&pool).await?;
    let state = |name: &'static str, order: i32, is_resolved: bool| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, Uuid>(
                r#"INSERT INTO "IncidentState" (version, "projectId", name, slug, color, "order", "isCreatedState", "isResolvedState")
                   VALUES (1, $1, $2, $2, '#ef4444', $3, NOT $4, $4) RETURNING "_id""#,
            )
            .bind(project)
            .bind(name)
            .bind(order)
            .bind(is_resolved)
            .fetch_one(&pool)
            .await
        }
    };
    let open = state("open", 1, false).await?;
    let resolved = state("resolved", 2, true).await?;
    let severity = sqlx::query_scalar(
        r#"INSERT INTO "IncidentSeverity" (version, "projectId", name, slug, color, "order")
           VALUES (1, $1, 'Sev1', 'sev1', '#ef4444', 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    Ok(Some(Fixture {
        _database: database,
        pool,
        project,
        open,
        resolved,
        severity,
        ai: AiSays::default(),
    }))
}

/// A project that investigates and fixes its incidents by itself.
pub(crate) async fn seed_project(pool: &PgPool) -> Result<Uuid, Failure> {
    Ok(sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug, "enableAi", "enableAutomaticIncidentInvestigation", "enableAutomaticIncidentRemediation")
           VALUES (1, 'Queue', $1, TRUE, TRUE, TRUE) RETURNING "_id""#,
    )
    .bind(format!("queue-{}", Uuid::new_v4().simple()))
    .fetch_one(pool)
    .await?)
}

/// A run, as it was left.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SeedRun<'a> {
    pub(crate) run_type: &'a str,
    pub(crate) status: &'a str,
    pub(crate) incident: Option<Uuid>,
    pub(crate) attempts: i32,
    /// When it was created, and last heard of.
    pub(crate) at: DateTime<Utc>,
}

impl Fixture {
    pub(crate) fn starter(&self) -> InvestigationStarter<'_> {
        InvestigationStarter {
            pool: &self.pool,
            project_llm: Some(&self.ai),
            server_products: None,
        }
    }

    pub(crate) async fn incident(&self, title: &str) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Incident" (version, "projectId", title, slug, "currentIncidentStateId", "incidentSeverityId")
               VALUES (1, $1, $2, $3, $4, $5) RETURNING "_id""#,
        )
        .bind(self.project)
        .bind(title)
        .bind(format!("incident-{}", Uuid::new_v4().simple()))
        .bind(self.open)
        .bind(self.severity)
        .fetch_one(&self.pool)
        .await?)
    }

    pub(crate) async fn run(&self, seed: SeedRun<'_>) -> Result<Uuid, Failure> {
        self.run_of(self.project, seed).await
    }

    pub(crate) async fn run_of(&self, project: Uuid, seed: SeedRun<'_>) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AIRun" (version, "projectId", "runType", status, "triggeredByIncidentId", "attemptCount", "createdAt", "lastHeartbeatAt")
               VALUES (1, $1, $2, $3, $4, $5, $6, $6) RETURNING "_id""#,
        )
        .bind(project)
        .bind(seed.run_type)
        .bind(seed.status)
        .bind(seed.incident)
        .bind(seed.attempts)
        .bind(seed.at)
        .fetch_one(&self.pool)
        .await?)
    }

    /// A run's status and error.
    pub(crate) async fn status(&self, run: Uuid) -> Result<(String, String), Failure> {
        let row = sqlx::query(
            r#"SELECT status, COALESCE("errorMessage", '') AS error FROM "AIRun" WHERE "_id" = $1"#,
        )
        .bind(run)
        .fetch_one(&self.pool)
        .await?;
        Ok((row.try_get("status")?, row.try_get("error")?))
    }

    /// How a run's attempts ended, in order: the activity's type and its `attemptEnd`.
    pub(crate) async fn attempt_ends(&self, run: Uuid) -> Result<Vec<(String, Value)>, Failure> {
        Ok(sqlx::query(
            r#"SELECT "eventType", "resultSummary"->'attemptEnd' AS "end" FROM "AIRunEvent"
                WHERE "aiRunId" = $1 AND "eventType" IN ('AttemptEnded', 'RunFailed') ORDER BY sequence"#,
        )
        .bind(run)
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|row| Ok((row.try_get("eventType")?, row.try_get("end")?)))
        .collect::<Result<_, sqlx::Error>>()?)
    }

    /// The runs sent to the workers, by the job queue.
    pub(crate) async fn sent(&self) -> Result<Vec<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT payload->>'runId' FROM "ou_jobs" WHERE queue = 'AIInvestigation' ORDER BY id"#,
        )
        .fetch_all(&self.pool)
        .await?)
    }

    /// What was decided about an incident's fixes: the stage, and the reasons in order.
    pub(crate) async fn decisions(
        &self,
        incident: Uuid,
    ) -> Result<Vec<(String, Vec<String>)>, Failure> {
        Ok(sqlx::query(
            r#"SELECT stage, ARRAY(SELECT entry->>'reason' FROM jsonb_array_elements(entries) AS entry) AS reasons
                 FROM "AutoRemediationDecision" WHERE "incidentId" = $1 ORDER BY "createdAt", "_id""#,
        )
        .bind(incident)
        .fetch_all(&self.pool)
        .await?
        .iter()
        .map(|row| Ok((row.try_get("stage")?, row.try_get("reasons")?)))
        .collect::<Result<_, sqlx::Error>>()?)
    }
}

pub(crate) fn minutes_ago(minutes: i64) -> DateTime<Utc> {
    Utc::now() - Duration::minutes(minutes)
}
