//! What the reports of investigations conclude. An investigation keeps a short summary of its
//! own only when the model gave one; the report it posted says it in any case.

use std::collections::HashMap;

use sqlx::PgPool;
use uuid::Uuid;

use crate::report_text::{first_next_step, report_summary};

/// The reports that investigations posted to the feed of the incident or alert they are about,
/// the newest first.
const REPORTS: &str = r#"SELECT run."_id", item."feedInfoInMarkdown", item."createdAt"
  FROM "AIRun" run
  JOIN "IncidentFeed" item
    ON item."incidentId" = run."triggeredByIncidentId" AND item."aiRunId" = run."_id"
 WHERE run."projectId" = $1 AND run."_id" = ANY($2)
   AND item."incidentFeedEventType" = 'RootCause' AND item."deletedAt" IS NULL
UNION ALL
SELECT run."_id", item."feedInfoInMarkdown", item."createdAt"
  FROM "AIRun" run
  JOIN "AlertFeed" item
    ON item."alertId" = run."triggeredByAlertId" AND item."aiRunId" = run."_id"
 WHERE run."projectId" = $1 AND run."_id" = ANY($2) AND run."triggeredByIncidentId" IS NULL
   AND item."alertFeedEventType" = 'RootCause' AND item."deletedAt" IS NULL
 ORDER BY "createdAt" DESC"#;

/// What the report of an investigation concludes, each in a sentence or two.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conclusion {
    /// The summary it opens with.
    pub summary: Option<String>,
    /// The first of the next steps it suggests.
    pub next_step: Option<String>,
}

/// What the reports of these investigations of a project conclude, by run. A run without a report
/// is not among them.
pub async fn report_conclusions(
    pool: &PgPool,
    project_id: Uuid,
    runs: &[Uuid],
) -> Result<HashMap<Uuid, Conclusion>, sqlx::Error> {
    let mut conclusions: HashMap<Uuid, Conclusion> = HashMap::new();
    if runs.is_empty() {
        return Ok(conclusions);
    }
    let reports: Vec<(Uuid, String)> = sqlx::query_as(REPORTS)
        .bind(project_id)
        .bind(runs)
        .fetch_all(pool)
        .await?;
    for (run, report) in reports {
        let conclusion = conclusions.entry(run).or_default();
        if conclusion.summary.is_none() {
            conclusion.summary = report_summary(&report);
        }
        if conclusion.next_step.is_none() {
            conclusion.next_step = first_next_step(&report);
        }
    }
    Ok(conclusions)
}
