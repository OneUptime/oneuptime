//! How many code fixes of incidents and of alerts a day may start (Node's `FixRunBudget`): a
//! project sets no limit unless it wants one, and 0 pauses them. A fix of neither has none.

use sqlx::PgConnection;
use uuid::Uuid;

/// What a fix is of, as the limits tell them apart (`FixRunBudgetLane`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixLane {
    /// An incident's.
    Incident,
    /// An alert's.
    Alert,
}

impl FixLane {
    /// The lane of a fix of this incident or alert: none for a fix of neither. One that names
    /// both is the incident's.
    pub fn of(incident_id: Option<Uuid>, alert_id: Option<Uuid>) -> Option<Self> {
        match (incident_id, alert_id) {
            (Some(_), _) => Some(Self::Incident),
            (None, Some(_)) => Some(Self::Alert),
            (None, None) => None,
        }
    }
}

/// Why the project's limit lets no fix of `lane` start now, in words, or none when it does
/// (`assertWithinBudget`): every fix task of the lane created today counts, whatever came of
/// it.
pub async fn budget_refusal(
    connection: &mut PgConnection,
    project_id: Uuid,
    lane: Option<FixLane>,
) -> Result<Option<String>, sqlx::Error> {
    let Some(lane) = lane else {
        return Ok(None);
    };
    let is_incident = lane == FixLane::Incident;
    let (limit, today): (Option<i64>, i64) = sqlx::query_as(
        r#"SELECT (SELECT CASE WHEN $2 THEN "incidentAiDailyFixTaskLimit"
                               ELSE "alertAiDailyFixTaskLimit" END::bigint
                   FROM "Project" WHERE "_id" = $1),
                  (SELECT COUNT(*) FROM "AIRun"
                   WHERE "projectId" = $1 AND "runType" = 'CodeFix' AND "deletedAt" IS NULL
                     AND ("triggeredByIncidentId" IS NOT NULL) = $2
                     AND ("triggeredByAlertId" IS NOT NULL) = NOT $2
                     AND "createdAt" >= date_trunc('day', now() AT TIME ZONE 'UTC') AT TIME ZONE 'UTC')"#,
    )
    .bind(project_id)
    .bind(is_incident)
    .fetch_one(connection)
    .await?;
    Ok(limit.and_then(|limit| describe_refusal(lane, limit, today)))
}

/// Why a limit of `limit` fixes a day, `today` of them started, lets no other start
/// (`evaluate`, `describeRejection`).
fn describe_refusal(lane: FixLane, limit: i64, today: i64) -> Option<String> {
    let (lane, setting, location) = match lane {
        FixLane::Incident => (
            "incident",
            "Daily Incident AI Fix Task Limit",
            "Incidents > AI > Settings",
        ),
        FixLane::Alert => (
            "alert",
            "Daily Alert AI Fix Task Limit",
            "Alerts > AI > Settings",
        ),
    };
    if limit <= 0 {
        return Some(format!(
            "{lane} AI fix tasks are paused for this project — the \"{setting}\" is set to 0. Raise or unset it under {location} to resume."
        ));
    }
    (today >= limit).then(|| {
        format!(
            "The project's {lane} AI fix task limit has been reached ({today} of {limit} fix tasks created today, UTC). New fix tasks can be created tomorrow — or raise the \"{setting}\" under {location}, or clear it for no limit."
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_days_fixes_are_counted_against_their_own_lane() {
        let id = Some(Uuid::from_u128(1));
        assert_eq!(FixLane::of(id, id), Some(FixLane::Incident));
        assert_eq!(FixLane::of(None, id), Some(FixLane::Alert));
        assert_eq!(FixLane::of(None, None), None);
        assert_eq!(describe_refusal(FixLane::Alert, 3, 2), None);
        assert_eq!(
            describe_refusal(FixLane::Alert, 0, 0).as_deref(),
            Some("alert AI fix tasks are paused for this project — the \"Daily Alert AI Fix Task Limit\" is set to 0. Raise or unset it under Alerts > AI > Settings to resume.")
        );
        assert!(describe_refusal(FixLane::Incident, 2, 2)
            .is_some_and(|said| said.starts_with("The project's incident AI fix task limit has been reached (2 of 2 fix tasks created today, UTC).")));
    }
}
