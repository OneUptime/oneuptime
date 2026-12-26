//! What an alert's investigation does with the alerts that joined it (Node's
//! `CoveredSeriesBriefing` and `InvestigationCoverage.postReportToCoveredAlerts`, #12573): it
//! names them to its model, and posts its report on each of them.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{WorkspaceEventType, WorkspaceRecord};
use sqlx::PgPool;
use tokio::sync::Mutex;
use uuid::Uuid;

use super::covered_series::{
    note, opening, read_alerts, report_lead, CoveredAlert, Opening, MAX_ALERTS_NAMED_AT_ONCE,
};
use super::{is_every_alert_read_alike, read_covered_alert_ids};
use crate::agentic::NewContextSource;
use crate::investigation_report::with_lead;
use crate::root_cause_post::{post_root_cause, RootCauseNews};

/// The alerts that one attempt at an alert's investigation covers.
///
/// Its model is told of each one once: of those that joined before it starts in its prompt, of
/// those that join while it works before its next step. Not of an alert of the run's own series,
/// since the report is about that series anyway, nor of one that became private since it joined:
/// its readers are not the report's. What cannot be read now is asked for again before the next
/// step.
#[derive(Debug)]
pub(crate) struct CoveredAlerts {
    pool: PgPool,
    project_id: Uuid,
    run_id: Uuid,
    /// The run's own alert.
    alert_id: Uuid,
    told: Mutex<Told>,
    /// Whether the model was told of any while it worked.
    has_told_while_it_worked: AtomicBool,
}

/// What the model knows so far.
#[derive(Debug, Default)]
struct Told {
    /// The run's own alert, read with the first that joined it.
    own: Option<CoveredAlert>,
    /// The alerts of other series it was told of.
    named: HashSet<Uuid>,
    /// Those it is never told of: of the run's own series, private, or gone.
    left_out: HashSet<Uuid>,
    /// Whether it knows what to do with several series.
    knows_what_to_do: bool,
}

impl Told {
    fn now_knows(&mut self, joined: &[CoveredAlert]) {
        self.named.extend(joined.iter().map(|alert| alert.id));
        self.knows_what_to_do = true;
    }
}

impl CoveredAlerts {
    /// Those of an attempt at the investigation `run_id` of `alert_id`.
    pub(crate) fn new(pool: PgPool, project_id: Uuid, run_id: Uuid, alert_id: Uuid) -> Self {
        Self {
            pool,
            project_id,
            run_id,
            alert_id,
            told: Mutex::default(),
            has_told_while_it_worked: AtomicBool::new(false),
        }
    }

    /// What the run's prompt says of the alerts of other series that joined it already.
    pub(crate) async fn opening(&self) -> Option<Opening> {
        let told = &mut *self.told.lock().await;
        let joined = self.not_told_of(told).await;
        let opening = opening(told.own.as_ref()?, &joined)?;
        told.now_knows(&joined);
        Some(opening)
    }

    /// Whether the model was told of any while it worked.
    pub(crate) fn has_told_while_it_worked(&self) -> bool {
        self.has_told_while_it_worked.load(Ordering::Relaxed)
    }

    /// The next alerts to tell the model of, in the order they joined; none when they cannot be
    /// read now.
    async fn not_told_of(&self, told: &mut Told) -> Vec<CoveredAlert> {
        self.read_not_told_of(told).await.unwrap_or_else(|error| {
            tracing::error!(run_id = %self.run_id, "AI: could not read the alerts that joined an investigation; its model is told of them before its next step: {error}");
            Vec::new()
        })
    }

    async fn read_not_told_of(&self, told: &mut Told) -> Result<Vec<CoveredAlert>, sqlx::Error> {
        let mut ids = read_covered_alert_ids(&self.pool, self.run_id).await?;
        ids.retain(|id| !told.named.contains(id) && !told.left_out.contains(id));
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let own_id = told.own.is_none().then_some(self.alert_id);
        let to_read: Vec<Uuid> = ids.iter().copied().chain(own_id).collect();
        let mut alerts = read_alerts(&self.pool, self.project_id, &to_read).await?;
        if told.own.is_none() {
            told.own = alerts.remove(&self.alert_id);
        }
        let Some(own) = &told.own else {
            return Ok(Vec::new());
        };
        let mut joined = Vec::new();
        for id in ids {
            let alert = alerts
                .remove(&id)
                .filter(|alert| !alert.is_private && !own.is_same_signal(alert));
            match alert {
                Some(alert) => joined.push(alert),
                None => {
                    told.left_out.insert(id);
                }
            }
        }
        joined.truncate(MAX_ALERTS_NAMED_AT_ONCE);
        Ok(joined)
    }

    /// Posts the report of the completed run on the timeline of every alert it covers, each
    /// under a line that says what the report is about, for that alert. Not to their chat
    /// channels: it went there once, with the run's own alert.
    pub(crate) async fn post_report(&self, report: &str, at: DateTime<Utc>) {
        let (own, covered) = match self.to_post_on().await {
            Ok(Some(alerts)) => alerts,
            Ok(None) => return,
            Err(error) => {
                tracing::error!(run_id = %self.run_id, "AI: could not read the alerts that an investigation covers; its report is not posted on them: {error}");
                return;
            }
        };
        let told = self.told.lock().await;
        for alert in covered {
            let report = match report_lead(&own, &alert, told.named.contains(&alert.id)) {
                Some(lead) => with_lead(report, &lead),
                None => report.to_string(),
            };
            let record = WorkspaceRecord::new(
                self.project_id.to_string(),
                WorkspaceEventType::Alert,
                alert.id.to_string(),
            );
            let quietly = RootCauseNews::default();
            post_root_cause(&self.pool, &record, self.run_id, &report, at, quietly).await;
        }
    }

    /// The run's own alert and those that get its report, in the order they joined. Only alerts
    /// that the same people read now as well: not one that became private, and none when the
    /// run's own did, or when somebody in the project reads only by owner or by label.
    async fn to_post_on(&self) -> Result<Option<(CoveredAlert, Vec<CoveredAlert>)>, sqlx::Error> {
        let ids = read_covered_alert_ids(&self.pool, self.run_id).await?;
        if ids.is_empty() || !is_every_alert_read_alike(&self.pool, self.project_id).await? {
            return Ok(None);
        }
        let to_read: Vec<Uuid> = ids.iter().copied().chain([self.alert_id]).collect();
        let mut alerts = read_alerts(&self.pool, self.project_id, &to_read).await?;
        alerts.retain(|_, alert| !alert.is_private);
        let own = alerts.remove(&self.alert_id);
        Ok(own.map(|own| (own, ids.iter().filter_map(|id| alerts.remove(id)).collect())))
    }
}

#[async_trait]
impl NewContextSource for CoveredAlerts {
    async fn new_context(&self) -> Option<String> {
        let told = &mut *self.told.lock().await;
        let joined = self.not_told_of(told).await;
        if joined.is_empty() {
            return None;
        }
        let note = note(told.own.as_ref()?, &joined, told.knows_what_to_do);
        told.now_knows(&joined);
        self.has_told_while_it_worked.store(true, Ordering::Relaxed);
        Some(note)
    }
}
