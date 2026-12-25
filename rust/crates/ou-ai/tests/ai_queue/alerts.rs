//! A project whose monitors open alerts, for the tests of the investigations that cover them.

use std::sync::atomic::{AtomicI32, Ordering};

use ou_ai::ai_rules::RuleEntity;
use ou_ai::{apply_rules_to_new_record, InvestigationStarter, InvestigationTriggerOutcome};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use crate::support::{fixture, Failure, Fixture};

pub(crate) struct AlertProject {
    pub(crate) fixture: Fixture,
    state: Uuid,
    severity: Uuid,
    monitor_status: Uuid,
    pub(crate) monitor: Uuid,
    alerts_opened: AtomicI32,
}

/// What an alert is about.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Signal<'a> {
    pub(crate) monitor: Option<Uuid>,
    pub(crate) criteria: Option<&'a str>,
    /// The host whose series it is about.
    pub(crate) host: Option<&'a str>,
    pub(crate) episode: Option<Uuid>,
}

/// An alert's investigation, as the queue has it.
#[derive(Debug)]
pub(crate) struct Run {
    pub(crate) id: Uuid,
    pub(crate) alert: Uuid,
    pub(crate) covered: Vec<Uuid>,
}

impl AlertProject {
    pub(crate) async fn new() -> Result<Option<Self>, Failure> {
        let Some(fixture) = fixture().await? else {
            return Ok(None);
        };
        sqlx::query(
            r#"UPDATE "Project"
                  SET "enableAutomaticAlertInvestigation" = TRUE,
                      "enableAutomaticAlertRemediation" = TRUE
                WHERE "_id" = $1"#,
        )
        .bind(fixture.project)
        .execute(&fixture.pool)
        .await?;
        let seeded = |sql: &'static str| {
            sqlx::query_scalar::<_, Uuid>(sql)
                .bind(fixture.project)
                .fetch_one(&fixture.pool)
        };
        let state = seeded(
            r#"INSERT INTO "AlertState" (version, "projectId", name, color, "order", "isCreatedState")
               VALUES (1, $1, 'Firing', '#ef4444', 1, TRUE) RETURNING "_id""#,
        )
        .await?;
        let severity = seeded(
            r#"INSERT INTO "AlertSeverity" (version, "projectId", name, slug, color, "order")
               VALUES (1, $1, 'Critical', 'critical', '#ef4444', 1) RETURNING "_id""#,
        )
        .await?;
        let monitor_status = seeded(
            r#"INSERT INTO "MonitorStatus" (version, "projectId", name, slug, color, "isOperationalState", priority)
               VALUES (1, $1, 'Operational', 'operational', '#22c55e', TRUE, 1) RETURNING "_id""#,
        )
        .await?;
        let mut project = Self {
            fixture,
            state,
            severity,
            monitor_status,
            monitor: Uuid::nil(),
            alerts_opened: AtomicI32::new(0),
        };
        project.monitor = project.monitor("Hosts").await?;
        Ok(Some(project))
    }

    pub(crate) async fn monitor(&self, name: &str) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Monitor" (version, "projectId", name, slug, "monitorType", "currentMonitorStatusId")
               VALUES (1, $1, $2, $3, 'Metrics', $4) RETURNING "_id""#,
        )
        .bind(self.fixture.project)
        .bind(name)
        .bind(format!("monitor-{}", Uuid::new_v4().simple()))
        .bind(self.monitor_status)
        .fetch_one(&self.fixture.pool)
        .await?)
    }

    pub(crate) async fn episode(&self) -> Result<Uuid, Failure> {
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "AlertEpisode" (version, "projectId", title, "currentAlertStateId")
               VALUES (1, $1, 'Hosts are slow', $2) RETURNING "_id""#,
        )
        .bind(self.fixture.project)
        .bind(self.state)
        .fetch_one(&self.fixture.pool)
        .await?)
    }

    /// Opens an alert: `ALT-1`, `ALT-2` and so on.
    pub(crate) async fn alert(&self, about: Signal<'_>) -> Result<Uuid, Failure> {
        let number = self.alerts_opened.fetch_add(1, Ordering::Relaxed) + 1;
        Ok(sqlx::query_scalar(
            r#"INSERT INTO "Alert" (
                   version, "projectId", title, "currentAlertStateId", "alertSeverityId",
                   "alertNumber", "alertNumberWithPrefix", "monitorId", "createdCriteriaId",
                   "seriesFingerprint", "seriesLabels", "alertEpisodeId")
               VALUES (1, $1, 'CPU is high', $2, $3, $4, $5, $6, $7, $8, $9, $10)
               RETURNING "_id""#,
        )
        .bind(self.fixture.project)
        .bind(self.state)
        .bind(self.severity)
        .bind(number)
        .bind(format!("ALT-{number}"))
        .bind(about.monitor.unwrap_or(self.monitor))
        .bind(about.criteria)
        .bind(about.host.map(|host| format!("series-{host}")))
        .bind(about.host.map(|host| json!({ "host.name": host })))
        .bind(about.episode)
        .fetch_one(&self.fixture.pool)
        .await?)
    }

    pub(crate) async fn change_alert(
        &self,
        alert: Uuid,
        change: &'static str,
    ) -> Result<(), Failure> {
        sqlx::query(change)
            .bind(alert)
            .execute(&self.fixture.pool)
            .await?;
        Ok(())
    }

    /// What becomes of a new alert that is up for investigation, on the server that `pool` is of.
    pub(crate) async fn investigate_on(
        &self,
        pool: &PgPool,
        alert: Uuid,
    ) -> Result<InvestigationTriggerOutcome, Failure> {
        let starter = InvestigationStarter {
            pool,
            project_llm: Some(&self.fixture.ai),
            server_products: None,
        };
        let project = self.fixture.project;
        let outcome = starter
            .investigate_new(project, RuleEntity::Alert, alert, None)
            .await?;
        // The rules that fix it wait for its investigation, or go on.
        apply_rules_to_new_record(pool, project, RuleEntity::Alert, alert, outcome.is_queued())
            .await?;
        Ok(outcome)
    }

    pub(crate) async fn investigate(
        &self,
        alert: Uuid,
    ) -> Result<InvestigationTriggerOutcome, Failure> {
        self.investigate_on(&self.fixture.pool, alert).await
    }

    /// The project's investigations, the oldest first.
    pub(crate) async fn runs(&self) -> Result<Vec<Run>, Failure> {
        let runs: Vec<(Uuid, Uuid, Vec<Uuid>)> = sqlx::query_as(
            r#"SELECT "_id", "triggeredByAlertId",
                      ARRAY(SELECT jsonb_array_elements_text("coveredAlertIds"))::uuid[]
                 FROM "AIRun" WHERE "projectId" = $1 AND "runType" = 'Investigation'
                ORDER BY "createdAt", "_id""#,
        )
        .bind(self.fixture.project)
        .fetch_all(&self.fixture.pool)
        .await?;
        let run = |(id, alert, covered)| Run { id, alert, covered };
        Ok(runs.into_iter().map(run).collect())
    }

    /// The alert's only investigation, and the alerts that joined it.
    pub(crate) async fn run_of(&self, alert: Uuid) -> Result<Run, Failure> {
        let mut runs = self.runs().await?;
        runs.retain(|run| run.alert == alert);
        match <[Run; 1]>::try_from(runs) {
            Ok([run]) => Ok(run),
            Err(runs) => Err(format!("not one run: {runs:?}").into()),
        }
    }

    pub(crate) async fn set_run_status(&self, run: Uuid, status: &str) -> Result<(), Failure> {
        sqlx::query(r#"UPDATE "AIRun" SET status = $2 WHERE "_id" = $1"#)
            .bind(run)
            .bind(status)
            .execute(&self.fixture.pool)
            .await?;
        Ok(())
    }

    /// Why the alert has no investigation of its own, as its card reads it.
    pub(crate) async fn decision(&self, alert: Uuid) -> Result<Option<Value>, Failure> {
        Ok(
            sqlx::query_scalar(r#"SELECT "aiInvestigationDecision" FROM "Alert" WHERE "_id" = $1"#)
                .bind(alert)
                .fetch_one(&self.fixture.pool)
                .await?,
        )
    }

    /// How far the rules that fix the alert are.
    pub(crate) async fn fix_stage(&self, alert: Uuid) -> Result<Option<String>, Failure> {
        Ok(sqlx::query_scalar(
            r#"SELECT stage FROM "AutoRemediationDecision" WHERE "alertId" = $1"#,
        )
        .bind(alert)
        .fetch_optional(&self.fixture.pool)
        .await?)
    }
}
