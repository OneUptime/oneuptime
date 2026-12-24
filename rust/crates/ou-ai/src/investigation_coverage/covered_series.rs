//! How the alerts of an investigation are named (Node's `InvestigationCoveredSeries`, #12573).
//!
//! An alert that joined an investigation is about another series of the monitor, or about another
//! monitor of the episode. The run's prompt names each of them and asks the report to say which
//! findings hold for which series; the report each of them gets opens with a line of OneUptime's
//! own about that alert, which says so when it joined too late for the report to look at it.
//!
//! A series is named by its labels as people read them ("Host: web-7"). Telemetry chose those, so
//! the prompt holds each one quoted, on one line and no longer than it may be.

use std::collections::HashMap;

use ou_markdown::escape::{FeedMarkdown, MarkdownText};
use ou_markdown::series_labels::build_inline_summary;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::governance::quoted_untrusted_line;

/// The most alerts the model is told of at once; it is told of the rest before its next step.
pub(super) const MAX_ALERTS_NAMED_AT_ONCE: usize = 50;
/// The longest a series or a monitor's name is in the prompt.
const MAX_NAME_LENGTH: usize = 200;

/// What to do with several series, said once: when the run starts, or with the first that joins.
const INSTRUCTIONS: &str = "## Several series
This investigation covers more than one series: its alert's own, and the alerts of other series (or other monitors of the same alert episode) that joined it instead of starting investigations of their own. Its report is posted on each of them too. Check whether what you find holds for each series, and say in the report which findings hold for which series, naming each series by its labels, so the report each alert gets is about that alert. More alerts may join while you work; you will be told which.";

/// An alert of an investigation, as the prompt and the report name it.
#[derive(Debug, Clone, Default)]
pub(super) struct CoveredAlert {
    pub(super) id: Uuid,
    /// As the Dashboard numbers alerts: `ALT-42`, or `#42`.
    number: Option<String>,
    monitor_id: Option<Uuid>,
    monitor_name: Option<String>,
    /// The criteria that opened it.
    criteria_id: Option<String>,
    /// The series it is about.
    series_fingerprint: Option<String>,
    /// That series as people read it, `Host: web-7`; empty when it has none.
    series: String,
    pub(super) is_private: bool,
}

/// What the prompt of a run that covers other series starts with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Opening {
    /// Follows what the run is told of its own alert.
    pub(crate) context: String,
    /// Follows the run's instructions.
    pub(crate) instructions: &'static str,
}

/// An alert's number as the Dashboard shows it.
pub(super) fn alert_number(with_prefix: Option<String>, number: Option<i32>) -> Option<String> {
    with_prefix
        .filter(|number| !number.trim().is_empty())
        .or_else(|| number.map(|number| format!("#{number}")))
}

/// The alerts `ids` of the project, by id: those that are still there.
pub(super) async fn read_alerts(
    pool: &PgPool,
    project_id: Uuid,
    ids: &[Uuid],
) -> Result<HashMap<Uuid, CoveredAlert>, sqlx::Error> {
    sqlx::query(
        r#"SELECT a."_id", a."alertNumber", a."alertNumberWithPrefix", a."monitorId",
                  m."name" AS "monitorName", a."seriesLabels",
                  NULLIF(a."createdCriteriaId", '') AS "criteriaId",
                  NULLIF(a."seriesFingerprint", '') AS "seriesFingerprint",
                  COALESCE(a."isPrivate", FALSE) AS "isPrivate"
             FROM "Alert" a
             LEFT JOIN "Monitor" m ON m."_id" = a."monitorId"
            WHERE a."projectId" = $1 AND a."_id" = ANY($2) AND a."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(ids)
    .fetch_all(pool)
    .await?
    .iter()
    .map(|row| {
        let labels: Option<Value> = row.try_get("seriesLabels")?;
        let alert = CoveredAlert {
            id: row.try_get("_id")?,
            number: alert_number(
                row.try_get("alertNumberWithPrefix")?,
                row.try_get("alertNumber")?,
            ),
            monitor_id: row.try_get("monitorId")?,
            monitor_name: row.try_get("monitorName")?,
            criteria_id: row.try_get("criteriaId")?,
            series_fingerprint: row.try_get("seriesFingerprint")?,
            series: build_inline_summary(labels.as_ref().and_then(Value::as_object)),
            is_private: row.try_get("isPrivate")?,
        };
        Ok((alert.id, alert))
    })
    .collect()
}

impl CoveredAlert {
    /// Whether both are one signal - the same monitor, criteria and series - so that a report
    /// about one is about the other.
    pub(super) fn is_same_signal(&self, other: &Self) -> bool {
        self.monitor_id == other.monitor_id
            && self.criteria_id == other.criteria_id
            && self.series_fingerprint == other.series_fingerprint
    }

    /// The name of its monitor when that is not the monitor of `own`.
    fn other_monitor(&self, own: &Self) -> Option<&str> {
        self.monitor_name
            .as_deref()
            .filter(|name| !name.is_empty() && self.monitor_id != own.monitor_id)
    }

    /// Its line in the prompt of an investigation of `own`.
    fn prompt_line(&self, own: &Self) -> String {
        let mut line = match &self.number {
            Some(number) => format!("- Alert {number}"),
            None => "- Alert".to_string(),
        };
        if let Some(monitor) = self.other_monitor(own) {
            let monitor = quoted_untrusted_line(monitor, MAX_NAME_LENGTH);
            line.push_str(&format!(" of monitor {monitor}"));
        }
        if self.series.is_empty() {
            line.push_str(": no series labels");
        } else {
            let series = quoted_untrusted_line(&self.series, MAX_NAME_LENGTH);
            line.push_str(&format!(": series {series}"));
        }
        line
    }
}

/// What the prompt of an investigation of `own` starts with when the alerts `joined` are there
/// already; nothing when none is.
pub(super) fn opening(own: &CoveredAlert, joined: &[CoveredAlert]) -> Option<Opening> {
    if joined.is_empty() {
        return None;
    }
    let mut lines = vec!["# Other series this investigation covers".to_string()];
    lines.push(if own.series.is_empty() {
        "These alerts joined this investigation before it started:".to_string()
    } else {
        format!(
            "This alert's own series is {}. These alerts joined this investigation before it started:",
            quoted_untrusted_line(&own.series, MAX_NAME_LENGTH)
        )
    });
    lines.extend(joined.iter().map(|alert| alert.prompt_line(own)));
    Some(Opening {
        context: format!("\n\n{}", lines.join("\n")),
        instructions: INSTRUCTIONS,
    })
}

/// What the model is told before its next step of the alerts that joined while it worked; what
/// to do with several series too, unless it `knows_what_to_do`.
pub(super) fn note(own: &CoveredAlert, joined: &[CoveredAlert], knows_what_to_do: bool) -> String {
    let mut lines = vec!["More alerts joined this investigation while you worked, instead of starting investigations of their own. Its report is posted on each of them too:".to_string()];
    lines.extend(joined.iter().map(|alert| alert.prompt_line(own)));
    if knows_what_to_do {
        lines.push("Check whether what you found holds for these series as well, and say in the report which findings hold for which series.".to_string());
    } else {
        lines.push(format!("\n{INSTRUCTIONS}"));
    }
    lines.join("\n")
}

/// The line that opens the report of an investigation of `own` on the timeline of `covered`: what
/// the report is about, for that alert. `is_named` says whether the model was told of its series
/// before it wrote the report. None for an alert of the same signal without a series to name.
pub(super) fn report_lead(
    own: &CoveredAlert,
    covered: &CoveredAlert,
    is_named: bool,
) -> Option<MarkdownText> {
    let investigation = match &own.number {
        Some(number) => FeedMarkdown::builder()
            .lit("the investigation of alert ")
            .text(number)
            .build(),
        None => FeedMarkdown::as_markdown("the investigation of another alert"),
    };
    let series = (!covered.series.is_empty()).then(|| FeedMarkdown::code(&covered.series));
    let lead = FeedMarkdown::builder()
        .lit("**Covered** by ")
        .markdown(&investigation);
    if own.is_same_signal(covered) {
        return Some(
            lead.lit(", which is about this alert's series too: ")
                .markdown(&series?)
                .lit(".")
                .build(),
        );
    }
    let subject = match (&series, covered.other_monitor(own)) {
        (Some(series), _) => FeedMarkdown::builder()
            .lit("this alert's series ")
            .markdown(series)
            .build(),
        (None, Some(monitor)) => FeedMarkdown::builder()
            .lit("this alert of the monitor ")
            .text(monitor)
            .build(),
        (None, None) => FeedMarkdown::as_markdown("this alert"),
    };
    let lead = if is_named {
        lead.lit(", which looked at ").markdown(&subject).lit(" along with the other series it covers. The report below says which findings hold for which series.")
    } else {
        lead.lit(", which was writing its report when ").markdown(&subject).lit(" joined it: the findings below are about the other series it covers. To look into this alert on its own, ask OneUptime AI.")
    };
    Some(lead.build())
}

#[cfg(test)]
#[path = "covered_series_tests.rs"]
mod tests;
