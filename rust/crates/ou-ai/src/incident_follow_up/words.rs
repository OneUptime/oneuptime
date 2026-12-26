//! What an incident's second investigation is told, and says, of why it checks again (Node's
//! `IncidentFollowUpCheck.readContext` and what is built from it): the alert that opened on the
//! incident's infrastructure after the first one had read what there was.

use std::fmt::Write as _;

use chrono::{DateTime, Utc};
use ou_db_pg::DbError;
use ou_markdown::escape::{FeedMarkdown, MarkdownText};
use ou_markdown::{cut_to_length, utf16_len};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

use super::{is_read_by_all_readers, readers_of, service, LinkedRecord};
use crate::ai_memory::{text_at, MemorySubjectKind};
use crate::investigation_context::linked_infrastructure::LinkedResource;
use crate::investigation_context::{iso, time_beside};
use crate::prompt_text::field;

/// The most of the alert's title and of its root cause that the model reads.
const MAX_TITLE_LENGTH: usize = 300;
const MAX_CAUSE_LENGTH: usize = 500;
/// The most of the alert's title that the report's first line repeats.
const MAX_LEAD_TITLE_LENGTH: usize = 200;

/// What to do with the alert, said to the model.
const TASK: &str = "Check whether this alert explains the incident: read the alert and the resource's telemetry around it (for a Docker or Podman host, its containers too), then write your report as usual. Begin the Summary by saying whether this alert changes the earlier analysis, and how.";

/// Why an incident is checked again: the alert that opened on its infrastructure.
#[derive(Debug, Clone)]
pub(crate) struct WhyAgain {
    pub(super) incident_created_at: DateTime<Utc>,
    pub(super) alert_number: Option<i64>,
    pub(super) alert_number_with_prefix: Option<String>,
    pub(super) title: String,
    pub(super) opened_at: DateTime<Utc>,
    pub(super) severity: Option<String>,
    pub(super) root_cause: Option<String>,
    /// The incident's resources that the alert is on.
    pub(super) on: Vec<LinkedResource>,
    /// When the analysis before this one was finished.
    pub(super) analyzed_at: Option<DateTime<Utc>>,
}

impl WhyAgain {
    /// Why the run `run_id` checks its incident again. None for a first investigation; nor for
    /// one whose alert is gone, or is not one that everyone who may see the incident may read
    /// any more: that run checks the incident as a first one does.
    pub(crate) async fn of_run(
        pool: &PgPool,
        project_id: Uuid,
        incident_id: Uuid,
        run_id: Uuid,
    ) -> Result<Option<Self>, DbError> {
        let read_failed =
            |error: sqlx::Error| DbError::Database(format!("Reading the run failed: {error}"));
        let alert_id: Option<Uuid> =
            sqlx::query_scalar(r#"SELECT "followUpForAlertId" FROM "AIRun" WHERE "_id" = $1"#)
                .bind(run_id)
                .fetch_one(pool)
                .await
                .map_err(read_failed)?;
        let Some(alert_id) = alert_id else {
            return Ok(None);
        };
        let db = service(pool);
        let (incident, alert) = tokio::try_join!(
            LinkedRecord::read(&db, MemorySubjectKind::Incident, project_id, incident_id),
            LinkedRecord::read(&db, MemorySubjectKind::Alert, project_id, alert_id),
        )?;
        let (Some(incident), Some(alert)) = (incident, alert) else {
            return Ok(None);
        };
        let readers = readers_of(pool, project_id, incident_id).await?;
        if alert.is_private() || !is_read_by_all_readers(&db, alert_id, &readers).await? {
            return Ok(None);
        }
        let analyzed_at: Option<DateTime<Utc>> = sqlx::query_scalar(
            r#"SELECT MAX("completedAt") FROM "AIRun"
                WHERE "triggeredByIncidentId" = $1 AND "runType" = 'Investigation'
                  AND "status" = 'Completed' AND "followUpForAlertId" IS NULL
                  AND "deletedAt" IS NULL"#,
        )
        .bind(incident_id)
        .fetch_one(pool)
        .await
        .map_err(read_failed)?;

        let text = |key: &str| {
            text_at(&alert.row, key)
                .filter(|text| !text.is_empty())
                .map(str::to_string)
        };
        let severity = alert.row.get("alertSeverity").and_then(Value::as_object);
        Ok(Some(Self {
            incident_created_at: incident.created_at,
            alert_number: alert.row.get("alertNumber").and_then(Value::as_i64),
            alert_number_with_prefix: text("alertNumberWithPrefix"),
            title: text("title").unwrap_or_default(),
            opened_at: alert.created_at,
            severity: severity
                .and_then(|severity| text_at(severity, "name"))
                .filter(|name| !name.is_empty())
                .map(str::to_string),
            root_cause: text("rootCause"),
            on: incident
                .resources
                .into_iter()
                .filter(|resource| alert.is_on(resource))
                .collect(),
            analyzed_at,
        }))
    }

    /// `alert #12`, or `alert ALT-12`: the alert in the middle of a sentence.
    fn alert(&self) -> String {
        match (&self.alert_number_with_prefix, self.alert_number) {
            (Some(number), _) => format!("alert {number}"),
            (None, Some(number)) => format!("alert #{number}"),
            (None, None) => "an alert".to_string(),
        }
    }

    /// How many minutes after the incident the alert opened, to the nearest.
    fn minutes_after(&self) -> i64 {
        let since = (self.opened_at - self.incident_created_at).num_milliseconds();
        (since.max(0) + 30_000) / 60_000
    }

    /// Leads what the run is told of its incident (`buildContextSection`).
    pub(crate) fn context(&self) -> String {
        let mut text =
            "# Why you are checking again\nOneUptime AI already investigated this incident"
                .to_string();
        if let Some(at) = self.analyzed_at {
            let _ = write!(
                text,
                " (its analysis finished {} and is in the internal notes below)",
                iso(at)
            );
        }
        let title = field(Some(&self.title), MAX_TITLE_LENGTH, None);
        let _ = write!(
            text,
            ". Since then, {} {} opened",
            self.alert(),
            json!(title)
        );
        let on: Vec<String> = self.on.iter().map(LinkedResource::describe).collect();
        if !on.is_empty() {
            let _ = write!(text, " on {}", on.join(", "));
        }
        let when = time_beside(
            self.opened_at,
            self.incident_created_at,
            MemorySubjectKind::Incident,
        );
        let _ = write!(text, " at {}, {when}.", iso(self.opened_at));
        if let Some(severity) = &self.severity {
            let _ = write!(text, " Its severity is {severity}.");
        }
        if let Some(cause) = &self.root_cause {
            let cause = field(Some(cause), MAX_CAUSE_LENGTH, None);
            let _ = write!(text, " Root cause recorded on the alert: {cause}");
        }
        let _ = writeln!(text, "\n{TASK}");
        text
    }

    /// The first line of the run's activity (`buildActivityNote`): the dashboard words it in the
    /// reader's language, `message` is the English.
    pub(crate) fn activity(&self) -> Value {
        let resource = self.on.first();
        let place = resource.map_or_else(
            || "this incident's infrastructure".to_string(),
            LinkedResource::in_sentence,
        );
        let mut check = json!({
            "resourceKind": resource.map_or("", |resource| resource.kind.activity),
            "resourceName": resource.map_or("", |resource| resource.name.as_str()),
            "minutesAfterIncident": self.minutes_after(),
        });
        if let Some(number) = self.alert_number {
            check["alertNumber"] = json!(number);
        }
        if let Some(number) = &self.alert_number_with_prefix {
            check["alertNumberWithPrefix"] = json!(number);
        }
        json!({
            "message": format!("Checking again: {} opened on {place} after the first analysis", self.alert()),
            "severity": "Info",
            "followUpCheck": check,
        })
    }

    /// The report's first line, under its heading (`buildReportLead`): what opened, where and
    /// when, then the alert's title.
    pub(crate) fn report_lead(&self) -> MarkdownText {
        let alert = self.alert();
        let place = match self.on.first() {
            Some(resource) => FeedMarkdown::builder()
                .text(&resource.in_sentence())
                .build(),
            None => FeedMarkdown::as_markdown("infrastructure linked to this incident"),
        };
        let when = match self.minutes_after() {
            0 => "within a minute of this incident being declared".to_string(),
            1 => "1 minute after this incident was declared".to_string(),
            minutes => format!("{minutes} minutes after this incident was declared"),
        };
        let title = lead_title(&self.title);
        let lead = FeedMarkdown::builder()
            .lit("**Checked again** after ")
            .text(&alert)
            .lit(" opened on ")
            .markdown(&place)
            .lit(", ")
            .text(&when);
        if title.is_empty() {
            return lead.lit(".").build();
        }
        lead.lit(": ").text(&title).lit(".").build()
    }
}

/// How the report of a second investigation starts, under its heading
/// (`FOLLOW_UP_REPORT_LEAD_PREFIX`): the report's readers, the Dashboard's among them, know the
/// line of [`WhyAgain::report_lead`] by it.
pub(crate) const CHECKED_AGAIN: &str = "**Checked again**";

/// The alert's title at the end of a sentence (`describeLeadTitle`): not too long, and without
/// full stops of its own.
fn lead_title(title: &str) -> String {
    let title = title.trim();
    let title = if utf16_len(title) > MAX_LEAD_TITLE_LENGTH {
        let kept = cut_to_length(title, MAX_LEAD_TITLE_LENGTH - 1).trim_end();
        format!("{kept}…")
    } else {
        title.to_string()
    };
    title
        .trim_end_matches(|c: char| c == '.' || c.is_whitespace())
        .to_string()
}
