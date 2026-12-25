//! One investigation for a storm of alerts (Node's `InvestigationCoverage`, #12350, #12573).
//!
//! A monitor that flaps, or one that fires for 50 hosts, opens alert after alert. A new alert
//! whose investigation would start now joins one that waits or runs instead: that run covers it.
//! It looks at the series of those alerts too, and posts its report on the timeline of each of
//! them ([`CoveredAlerts`]). Once it is over, however it ended, the rules that fix go on for all
//! of them (`crate::run_queue::hand_off_settled_investigation`).
//!
//! Only what reads the same to the same people joins:
//!
//! - an alert of the same monitor and criteria, whatever its series, or of the same episode. One
//!   that no criteria opened joins only an alert of its own series, one without a monitor none;
//! - for another series, or another alert of the episode, one that the same AI rules investigate:
//!   a run works with the MCP servers, the repositories and the notes of its own alert's rules;
//! - a run that uses the same LLM provider;
//! - neither alert private, in a project where nobody reads only by owner or by label;
//! - one that is investigated at once. After an AI rule's wait it has a run of its own, since the
//!   rules that fix it did not wait for one.
//!
//! The alerts of a storm arrive together, and on several servers. So the run of an alert that
//! found none to join is added under a lock that the others wait for, and then they find it.

mod covered_alerts;
mod covered_series;

use std::collections::{BTreeSet, HashSet};
use std::future::Future;

use serde_json::Value;
use sqlx::{PgExecutor, PgPool, Postgres, Row, Transaction};
use uuid::Uuid;

pub(crate) use self::covered_alerts::CoveredAlerts;
use self::covered_series::alert_number;
pub(crate) use self::covered_series::Opening;
use crate::ai_rules::{investigation_rules, InvestigationRule, RuleEntity, RuleSubject};
use crate::auto_remediation::read_audience::FixAudience;
use crate::investigation_start::{add_run, enqueue_investigation, InvestigationToQueue};
use crate::run_queue::QueueingSkip;

/// The most alerts one run covers: what its end posts to and hands off.
const MAX_ALERTS_COVERED_PER_RUN: i32 = 200;
/// The most runs looked at for one to join.
const MAX_COVERING_RUNS_READ: i64 = 10;
/// Why a covered alert has no investigation of its own, as its AI card's reason.
pub(crate) const COVERED_BY_INVESTIGATION: &str = "covered_by_investigation";

/// What became of an alert whose investigation would start now.
#[derive(Debug)]
pub(crate) enum Coverage {
    /// It joined this run.
    By(CoveringRun),
    /// It has a run of its own; `None` when it had one already.
    Own(Option<Uuid>),
    /// It joined none, and the queue takes no run of its own now.
    Refused(QueueingSkip),
}

/// A run that covers an alert, or may.
#[derive(Debug, Clone)]
pub(crate) struct CoveringRun {
    pub(crate) run_id: Uuid,
    /// The alert it investigates.
    pub(crate) alert_id: Uuid,
    /// That alert's number, as the Dashboard shows it.
    pub(crate) alert_number: Option<String>,
    /// Whether that alert is of the same series too.
    is_same_signal: bool,
    /// Whether the new alert is on the run's list already.
    covers_it: bool,
}

/// What makes two alerts one signal, or one storm.
#[derive(Debug, Clone)]
struct AlertSignal {
    monitor_id: Uuid,
    /// The criteria that opened it.
    criteria_id: Option<String>,
    /// The series it is about.
    series_fingerprint: Option<String>,
    episode_id: Option<Uuid>,
}

impl AlertSignal {
    /// The signal of an alert; none of one that joins nothing: private, or without a monitor.
    async fn read(
        pool: &PgPool,
        project_id: Uuid,
        alert_id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query(
            r#"SELECT "monitorId", NULLIF("createdCriteriaId", '') AS "criteriaId",
                      NULLIF("seriesFingerprint", '') AS "seriesFingerprint", "alertEpisodeId"
                 FROM "Alert"
                WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
                  AND "monitorId" IS NOT NULL AND COALESCE("isPrivate", FALSE) = FALSE"#,
        )
        .bind(alert_id)
        .bind(project_id)
        .fetch_optional(pool)
        .await?
        .map(|row| {
            Ok(Self {
                monitor_id: row.try_get("monitorId")?,
                criteria_id: row.try_get("criteriaId")?,
                series_fingerprint: row.try_get("seriesFingerprint")?,
                episode_id: row.try_get("alertEpisodeId")?,
            })
        })
        .transpose()
    }

    /// The locks its run is added under: that of its monitor's criteria, whatever the series (of
    /// its series, when no criteria opened it), then that of its episode. Every alert takes them
    /// in this order, so no two wait for each other.
    fn locks(&self, project_id: Uuid) -> Vec<String> {
        let monitor = format!("{project_id}:{}", self.monitor_id);
        let of_monitor = match (&self.criteria_id, &self.series_fingerprint) {
            (Some(criteria), _) => format!("{monitor}:criteria:{criteria}"),
            (None, Some(series)) => format!("{monitor}:series:{series}"),
            (None, None) => monitor,
        };
        let of_episode = self
            .episode_id
            .map(|episode| format!("{project_id}:episode:{episode}"));
        [of_monitor].into_iter().chain(of_episode).collect()
    }
}

/// A new alert that may join a run.
#[derive(Debug)]
struct Newcomer<'p> {
    pool: &'p PgPool,
    run: InvestigationToQueue,
    signal: AlertSignal,
    /// The runs it could not join: they are full, or over, or other rules investigate them.
    passed_over: HashSet<Uuid>,
}

/// What came of a look for a run to join.
enum Look {
    Joined(CoveringRun),
    NoneYet,
    /// Its project's alerts are not all read by the same people.
    Never,
}

/// How a newcomer that joined no run at first goes on.
enum Next {
    Joined(CoveringRun),
    /// Its own run is added in this transaction, which holds the locks that the other alerts of
    /// its storm wait for.
    Alone(Transaction<'static, Postgres>),
}

/// Lets the alert of `run`, which would be investigated now, join an investigation of its signal
/// or its storm, or queues `run` itself, unless the queue's `gate` refuses it: joining costs
/// nothing, so it is asked only then. Whatever fails in the search leaves the alert to its own
/// run.
pub(crate) async fn cover_or_enqueue(
    pool: &PgPool,
    run: InvestigationToQueue,
    gate: impl Future<Output = Option<QueueingSkip>>,
) -> Result<Coverage, String> {
    let failed = |error: sqlx::Error| {
        tracing::error!(alert_id = %run.subject_id, "AI: could not look for an investigation that a new alert may join; it starts its own: {error}");
    };
    // Without the locks first: once there is a run, a storm joins it without waiting in line.
    let mut newcomer = Newcomer::read(pool, run).await.unwrap_or_else(|error| {
        failed(error);
        None
    });
    if let Some(alert) = &mut newcomer {
        match alert.look().await {
            Ok(Look::Joined(by)) => return Ok(Coverage::By(by)),
            Ok(Look::NoneYet) => {}
            Ok(Look::Never) => newcomer = None,
            Err(error) => {
                failed(error);
                newcomer = None;
            }
        }
    }
    if let Some(skip) = gate.await {
        return Ok(Coverage::Refused(skip));
    }
    if let Some(mut alert) = newcomer {
        match alert.join_or_lock().await {
            Ok(Next::Joined(by)) => return Ok(Coverage::By(by)),
            Ok(Next::Alone(tx)) => return add_run(tx, pool, run).await.map(Coverage::Own),
            Err(error) => failed(error),
        }
    }
    enqueue_investigation(pool, run).await.map(Coverage::Own)
}

impl<'p> Newcomer<'p> {
    /// The alert of `run`; none when it joins nothing.
    async fn read(
        pool: &'p PgPool,
        run: InvestigationToQueue,
    ) -> Result<Option<Self>, sqlx::Error> {
        let signal = AlertSignal::read(pool, run.project_id, run.subject_id).await?;
        Ok(signal.map(|signal| Self {
            pool,
            run,
            signal,
            passed_over: HashSet::new(),
        }))
    }

    /// Joins the first run that may cover it.
    async fn look(&mut self) -> Result<Look, sqlx::Error> {
        let runs = self.covering_runs(self.pool).await?;
        if !runs.is_empty() && !is_every_alert_read_alike(self.pool, self.run.project_id).await? {
            return Ok(Look::Never);
        }
        for by in runs {
            if self.passed_over.contains(&by.run_id) {
                continue;
            }
            if by.covers_it || (self.is_investigated_alike(&by).await && self.join(&by).await?) {
                tracing::debug!(alert_id = %self.run.subject_id, run_id = %by.run_id, "AI: an alert joined an investigation instead of starting its own.");
                return Ok(Look::Joined(by));
            }
            self.passed_over.insert(by.run_id);
        }
        Ok(Look::NoneYet)
    }

    /// Waits for the locks its run is added under, or joins a run that another alert of its storm
    /// had added meanwhile.
    async fn join_or_lock(&mut self) -> Result<Next, sqlx::Error> {
        loop {
            let mut tx = self.pool.begin().await?;
            self.lock(&mut tx).await?;
            let runs = self.covering_runs(&mut *tx).await?;
            if runs.iter().all(|by| self.passed_over.contains(&by.run_id)) {
                return Ok(Next::Alone(tx));
            }
            // It joins without the locks: the next alert of the storm need not wait for that.
            tx.rollback().await?;
            match self.look().await? {
                Look::Joined(by) => return Ok(Next::Joined(by)),
                Look::NoneYet => {}
                Look::Never => return Ok(Next::Alone(self.pool.begin().await?)),
            }
        }
    }

    /// Takes the locks its run is added under, until `tx` is over. One that is not free in time
    /// is an error, and the alert starts its own run without it.
    async fn lock(&self, tx: &mut Transaction<'static, Postgres>) -> Result<(), sqlx::Error> {
        sqlx::query("SET LOCAL lock_timeout = '10s'")
            .execute(&mut **tx)
            .await?;
        for lock in self.signal.locks(self.run.project_id) {
            sqlx::query(
                "SELECT pg_advisory_xact_lock(hashtext('InvestigationCoverage'), hashtext($1))",
            )
            .bind(lock)
            .execute(&mut **tx)
            .await?;
        }
        Ok(())
    }

    /// The runs it may join that wait or run and are not full, those of its monitor first, then
    /// the oldest. None once it has a run of its own.
    async fn covering_runs(
        &self,
        executor: impl PgExecutor<'_>,
    ) -> Result<Vec<CoveringRun>, sqlx::Error> {
        sqlx::query(
            r#"SELECT r."_id" AS "runId", a."_id" AS "alertId", a."alertNumber",
                      a."alertNumberWithPrefix", signal."isOfMonitor", signal."isOfSeries",
                      covered."coversIt"
                 FROM "AIRun" r
                 JOIN "Alert" a
                   ON a."_id" = r."triggeredByAlertId" AND a."projectId" = r."projectId"
                CROSS JOIN LATERAL (
                      SELECT (a."monitorId" = $4
                              AND NULLIF(a."createdCriteriaId", '') IS NOT DISTINCT FROM $5
                             ) IS TRUE AS "isOfMonitor",
                             NULLIF(a."seriesFingerprint", '') IS NOT DISTINCT FROM $6
                             AS "isOfSeries") signal
                CROSS JOIN LATERAL (
                      SELECT COALESCE(r."coveredAlertIds", '[]'::jsonb) ? $2::text
                             AS "coversIt") covered
                WHERE r."projectId" = $1 AND r."runType" = 'Investigation'
                  AND r."status" IN ('Queued', 'Running') AND r."deletedAt" IS NULL
                  AND r."triggeredByIncidentId" IS NULL
                  AND r."llmProviderId" IS NOT DISTINCT FROM $3
                  AND a."_id" <> $2 AND a."deletedAt" IS NULL
                  AND COALESCE(a."isPrivate", FALSE) = FALSE
                  AND ((signal."isOfMonitor" AND ($5 IS NOT NULL OR signal."isOfSeries"))
                       OR a."alertEpisodeId" = $7)
                  AND (covered."coversIt"
                       OR COALESCE(jsonb_array_length(r."coveredAlertIds"), 0) < $8)
                  AND NOT EXISTS (SELECT 1 FROM "AIRun" own
                                   WHERE own."triggeredByAlertId" = $2
                                     AND own."runType" = 'Investigation'
                                     AND own."deletedAt" IS NULL)
                ORDER BY signal."isOfMonitor" DESC, r."createdAt", r."_id"
                LIMIT $9"#,
        )
        .bind(self.run.project_id)
        .bind(self.run.subject_id)
        .bind(self.run.llm_provider_id)
        .bind(self.signal.monitor_id)
        .bind(&self.signal.criteria_id)
        .bind(&self.signal.series_fingerprint)
        .bind(self.signal.episode_id)
        .bind(MAX_ALERTS_COVERED_PER_RUN)
        .bind(MAX_COVERING_RUNS_READ)
        .fetch_all(executor)
        .await?
        .iter()
        .map(|row| {
            let (is_of_monitor, is_of_series): (bool, bool) =
                (row.try_get("isOfMonitor")?, row.try_get("isOfSeries")?);
            Ok(CoveringRun {
                run_id: row.try_get("runId")?,
                alert_id: row.try_get("alertId")?,
                alert_number: alert_number(
                    row.try_get("alertNumberWithPrefix")?,
                    row.try_get("alertNumber")?,
                ),
                is_same_signal: is_of_monitor && is_of_series,
                covers_it: row.try_get("coversIt")?,
            })
        })
        .collect()
    }

    /// Puts it on the run's list, while the run is not over and not full. The end of a run is a
    /// conditional update of the same row: whoever ends the run reads the alert on its list, or
    /// the alert is not added.
    async fn join(&self, by: &CoveringRun) -> Result<bool, sqlx::Error> {
        sqlx::query(
            r#"UPDATE "AIRun"
                  SET "coveredAlertIds" =
                          COALESCE("coveredAlertIds", '[]'::jsonb) || to_jsonb($2::text),
                      "updatedAt" = now(), "version" = "version" + 1
                WHERE "_id" = $1 AND "status" IN ('Queued', 'Running') AND "deletedAt" IS NULL
                  AND COALESCE(jsonb_array_length("coveredAlertIds"), 0) < $3
                  AND NOT COALESCE("coveredAlertIds", '[]'::jsonb) ? $2::text"#,
        )
        .bind(by.run_id)
        .bind(self.run.subject_id)
        .bind(MAX_ALERTS_COVERED_PER_RUN)
        .execute(self.pool)
        .await
        .map(|joined| joined.rows_affected() > 0)
    }

    /// Whether the run works for this alert as a run of its own would: it is of the same signal,
    /// or the same AI rules investigate both. Rules that cannot be read say no.
    async fn is_investigated_alike(&self, by: &CoveringRun) -> bool {
        if by.is_same_signal {
            return true;
        }
        let read = async {
            let project_id = self.run.project_id;
            let rules = investigation_rules(self.pool, project_id, RuleEntity::Alert).await?;
            if rules.is_empty() {
                return Ok(true);
            }
            let own = self.rules_of(&rules, self.run.subject_id).await?;
            let other = self.rules_of(&rules, by.alert_id).await?;
            Ok::<_, sqlx::Error>(own.is_some() && own == other)
        };
        read.await.unwrap_or_else(|error| {
            tracing::error!(alert_id = %self.run.subject_id, "AI: could not read which AI rules investigate an alert; it does not join the investigation of another series: {error}");
            false
        })
    }

    /// Those of `rules` that the alert matches; `None` when it is gone.
    async fn rules_of(
        &self,
        rules: &[InvestigationRule],
        alert_id: Uuid,
    ) -> Result<Option<BTreeSet<Uuid>>, sqlx::Error> {
        let project_id = self.run.project_id;
        let alert = RuleSubject::load(self.pool, project_id, RuleEntity::Alert, alert_id).await?;
        Ok(alert.map(|alert| {
            rules
                .iter()
                .filter(|rule| rule.conditions.matches(&alert))
                .map(|rule| rule.id)
                .collect()
        }))
    }
}

/// Whether everyone who may read one of the project's alerts may read every other that is not
/// private.
async fn is_every_alert_read_alike(pool: &PgPool, project_id: Uuid) -> Result<bool, sqlx::Error> {
    let audience = FixAudience::read(pool, project_id, &[]).await?;
    Ok(audience.narrows_nobody())
}

/// The alerts on a run's list (`"AIRun"."coveredAlertIds"`), each once, in the order they joined.
pub(crate) fn parse_covered_alert_ids(value: Option<&Value>) -> Vec<Uuid> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| Uuid::parse_str(id.as_str()?.trim()).ok())
        .filter(|id| seen.insert(*id))
        .collect()
}

/// The alerts that joined the run, in the order they did.
pub(crate) async fn read_covered_alert_ids(
    pool: &PgPool,
    run_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let ids: Option<Option<Value>> = sqlx::query_scalar(
        r#"SELECT "coveredAlertIds" FROM "AIRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(run_id)
    .fetch_optional(pool)
    .await?;
    Ok(parse_covered_alert_ids(ids.flatten().as_ref()))
}
