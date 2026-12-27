//! What asks for a person's attention (`ActionRequired`), and what is only noted (`Detected`).
//!
//! What asks is a problem that hurts somebody and lasts. A finding is filed as noted. At the end
//! of every scan each open insight is put in its place by one rule for all of them
//! ([`those_that_ask`]): a detector only says how severe its finding is. One cause takes one row:
//! a problem waits behind the one it belongs with ([`super::related`]), and ends with it. What is
//! held back stays in the list of what was noted, which says why, and is asked again on the next
//! scan. What its triage found to be expected is noted again ([`set_aside`]).

use std::collections::{BTreeSet, HashMap};

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::about::places;
use super::connected_services::{read_service_graph, ServiceGraph};
use super::related::{waiting, Problem, Says, BROKE_WITH_A_CHANGE};
use super::store::{
    STATUS_ACTION_REQUIRED, STATUS_DETECTED, STATUS_DISMISSED, STATUS_FIX_OPENED, STATUS_RESOLVED,
};
use super::{
    severity_rank, SetApart, DEPLOY_REGRESSION, NEW_EXCEPTION, SEVERITY_HIGH, SEVERITY_LOW,
};
use crate::telemetry_ai::lanes::TELEMETRY_AI_LANES;

/// The statuses of an insight that is in front of people: it asks for attention, or its fix is on
/// its way.
pub(crate) const IN_FRONT_OF_PEOPLE: [&str; 2] = [STATUS_ACTION_REQUIRED, STATUS_FIX_OPENED];

/// How long after it was first found a problem has to be found again before it asks for attention.
/// A scan comes every 15 minutes and the looks read the last hour, so what was over within a
/// quarter of an hour is not found for as long as this.
const LASTS_AFTER_MINUTES: i64 = 75;

/// What a triage says of an error that is meant to happen: a check doing its job, or a user's own
/// mistake.
const EXPECTED: [&str; 2] = ["expected-denial", "user-error"];

/// Whether an insight is only noted, however long it is found: it hurts nobody and says how
/// something could be watched better, or its triage judged it to be expected. A severe one is not
/// held back by a judgement, nor is one a person said something about (`answered`).
pub(crate) fn is_only_noted(severity: &str, judged: Option<&str>, answered: bool) -> bool {
    severity == SEVERITY_LOW
        || (severity != SEVERITY_HIGH
            && !answered
            && judged.is_some_and(|verdict| EXPECTED.contains(&verdict)))
}

/// Which of the insights `i` OneUptime AI works on: what asks for attention, and of what is only
/// noted what a product's own AI takes up as its rules say - the suggestions about the product, and
/// the expected errors whose handling it makes better.
pub(crate) fn is_worked_on() -> String {
    let listed = |names: &[&str]| -> String {
        let quoted: Vec<String> = names.iter().map(|name| format!("'{name}'")).collect();
        quoted.join(", ")
    };
    let of_products: Vec<String> = TELEMETRY_AI_LANES
        .iter()
        .map(|lane| {
            let mut taken_up = format!("i.severity = '{SEVERITY_LOW}'");
            if !lane.handling_fix_classifications.is_empty() {
                let handled = listed(lane.handling_fix_classifications);
                taken_up = format!("({taken_up} OR i.classification IN ({handled}))");
            }
            let types = listed(lane.insight_types);
            format!(r#"(i."insightType" IN ({types}) AND {taken_up})"#)
        })
        .collect();
    format!(
        r#"(i.status IN ('{STATUS_ACTION_REQUIRED}', '{STATUS_FIX_OPENED}')
              OR (i.status = '{STATUS_DETECTED}' AND ({})))"#,
        of_products.join(" OR ")
    )
}

/// An open insight, as the rule reads it.
struct Open {
    /// What it says of its cause.
    problem: Problem,
    status: String,
    /// What its triage judged it to be.
    judged: Option<String>,
    /// Whether a person said something about it.
    answered: bool,
    /// Whether its evidence names one that it waits behind.
    is_linked: bool,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
}

impl Open {
    fn of_row(row: &PgRow, set_apart: &SetApart) -> Result<Self, sqlx::Error> {
        let text = |column: &str| -> Result<Option<String>, sqlx::Error> {
            let text: Option<String> = row.try_get(column)?;
            Ok(text.filter(|text| !text.is_empty()))
        };
        let insight_type: String = row.try_get("insightType")?;
        let status: String = row.try_get("status")?;
        let answered: bool = row.try_get("answered")?;
        let first_seen_at: DateTime<Utc> = row.try_get("firstSeenAt")?;
        let place: Option<Uuid> = row.try_get("place")?;
        let related_to = text("relatedTo")?;
        let says = match (text("change")?, text("errorType")?, text("errorMessage")?) {
            (Some(change), _, _) => Says::Change(change),
            (None, None, None) => text("errorText")?.map_or(Says::Nothing, Says::Text),
            (None, kind, message) => Says::Error {
                kind: kind.unwrap_or_default(),
                message: message.unwrap_or_default(),
            },
        };
        let began = match insight_type.as_str() {
            DEPLOY_REGRESSION => text("deployedAt")?,
            NEW_EXCEPTION => text("raisedAt")?,
            _ => None,
        };
        let problem = Problem {
            id: row.try_get("_id")?,
            insight_type,
            severity: row.try_get("severity")?,
            place,
            is_set_apart: place.is_some_and(|place| set_apart.has(&place.to_string())),
            says,
            began: began
                .and_then(|at| DateTime::parse_from_rfc3339(&at).ok())
                .map_or(first_seen_at, |at| at.with_timezone(&Utc)),
            was_there_before: true,
            keeps_its_place: answered || status == STATUS_FIX_OPENED,
            behind: related_to.as_deref().and_then(|id| id.parse().ok()),
        };
        Ok(Self {
            problem,
            status,
            judged: row.try_get("classification")?,
            answered,
            is_linked: related_to.is_some(),
            first_seen_at,
            last_seen_at: row.try_get("lastSeenAt")?,
        })
    }

    fn is_only_noted(&self) -> bool {
        is_only_noted(
            &self.problem.severity,
            self.judged.as_deref(),
            self.answered,
        )
    }

    /// What changes of it when it waits behind `first`, or behind nobody, and when its severity was
    /// raised to that of one behind it.
    fn moves(&self, first: Option<Uuid>, is_raised: bool) -> Option<Move> {
        let steps_back = self.status == STATUS_ACTION_REQUIRED
            && !self.answered
            && (first.is_some() || self.is_only_noted());
        let is_linked_anew = first.map_or(self.is_linked, |_| self.problem.behind != first);
        (steps_back || is_linked_anew || is_raised).then(|| Move {
            id: self.problem.id,
            first,
            steps_back,
            severity: is_raised.then(|| self.problem.severity.clone()),
        })
    }

    /// Whether it may ask for attention now, when it waits behind no other.
    fn asks(&self) -> bool {
        let lasted = self.last_seen_at - self.first_seen_at;
        !self.is_only_noted()
            && (BROKE_WITH_A_CHANGE.contains(&self.problem.insight_type.as_str())
                || lasted >= ChronoDuration::minutes(LASTS_AFTER_MINUTES))
    }
}

/// Puts each open insight of the project in its place, and answers those that may ask for
/// attention now, the most severe first. What waits behind another one is noted with the id of
/// that one, which is as severe as the most severe behind it and as old as the oldest.
pub(super) async fn those_that_ask(
    pool: &PgPool,
    project_id: Uuid,
    set_apart: &SetApart,
) -> Result<Vec<Uuid>, sqlx::Error> {
    end_with_the_first(pool, project_id).await?;
    let mut open = open_insights(pool, project_id, set_apart).await?;
    let behind = those_that_wait(pool, project_id, &open).await?;
    let raised = stand_for_those_behind(&mut open, &behind);
    let moves: Vec<Move> = open
        .iter()
        .filter_map(|insight| {
            let id = insight.problem.id;
            insight.moves(behind.get(&id).copied(), raised.contains(&id))
        })
        .collect();
    make(pool, &moves).await?;

    let mut asking: Vec<&Open> = open
        .iter()
        .filter(|insight| insight.status == STATUS_DETECTED)
        .filter(|insight| !behind.contains_key(&insight.problem.id) && insight.asks())
        .collect();
    asking.sort_by_key(|insight| {
        (
            severity_rank(&insight.problem.severity),
            insight.first_seen_at,
            insight.problem.id,
        )
    });
    Ok(asking.iter().map(|insight| insight.problem.id).collect())
}

/// Those of the `open` insights that wait behind another one, each with that one. One that is only
/// noted for a reason of its own waits behind nobody, and nobody behind it.
async fn those_that_wait(
    pool: &PgPool,
    project_id: Uuid,
    open: &[Open],
) -> Result<HashMap<Uuid, Uuid>, sqlx::Error> {
    let problems: Vec<&Problem> = open
        .iter()
        .filter(|insight| insight.status == STATUS_FIX_OPENED || !insight.is_only_noted())
        .map(|insight| &insight.problem)
        .collect();
    let places: BTreeSet<Uuid> = problems.iter().filter_map(|it| it.place).collect();
    let services = if places.len() > 1 {
        read_service_graph(pool, project_id, places.iter().map(Uuid::to_string)).await?
    } else {
        ServiceGraph::default()
    };
    Ok(waiting(&problems, &|caller, called| {
        services.calls(caller, called)
    }))
}

/// Has each insight in front be as severe as the most severe behind it, found as early as the
/// first of them and as late as the last. Answers those that are more severe than they were.
fn stand_for_those_behind(open: &mut [Open], behind: &HashMap<Uuid, Uuid>) -> BTreeSet<Uuid> {
    let at: HashMap<Uuid, usize> = (0..open.len())
        .map(|index| (open[index].problem.id, index))
        .collect();
    let mut raised = BTreeSet::new();
    for (waits, first) in behind {
        let (Some(waits), Some(front)) = (at.get(waits), at.get(first)) else {
            continue;
        };
        let (since, until) = (open[*waits].first_seen_at, open[*waits].last_seen_at);
        let severity = open[*waits].problem.severity.clone();
        let front = &mut open[*front];
        front.first_seen_at = front.first_seen_at.min(since);
        front.last_seen_at = front.last_seen_at.max(until);
        if severity_rank(&severity) < severity_rank(&front.problem.severity) {
            front.problem.severity = severity;
            raised.insert(*first);
        }
    }
    raised
}

/// Ends what waits behind an insight that was closed. Nobody judged it: what goes on is found
/// anew a day later.
async fn end_with_the_first(pool: &PgPool, project_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AIInsight" waits
           SET "status" = $3, "updatedAt" = NOW()
           FROM "AIInsight" first
           WHERE waits."projectId" = $1 AND waits."status" = $2 AND waits."deletedAt" IS NULL
             AND waits."humanVerdictAt" IS NULL
             AND first."projectId" = $1 AND first."status" = ANY($4)
             AND first."_id"::text = waits."evidence" ->> 'relatedTo'"#,
    )
    .bind(project_id)
    .bind(STATUS_DETECTED)
    .bind(STATUS_RESOLVED)
    .bind(vec![STATUS_RESOLVED, STATUS_DISMISSED])
    .execute(pool)
    .await?;
    Ok(())
}

/// The project's open insights that ask for attention, or may: a suggestion never does.
async fn open_insights(
    pool: &PgPool,
    project_id: Uuid,
    set_apart: &SetApart,
) -> Result<Vec<Open>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "insightType", "status", "severity", "classification", "firstSeenAt",
                  "lastSeenAt", "humanVerdictAt" IS NOT NULL AS "answered",
                  COALESCE("telemetryServiceId", NULLIF("resourceId", "projectId")) AS "place",
                  "evidence" ->> 'relatedTo' AS "relatedTo",
                  COALESCE("evidence" #>> '{deployRegression,commitSha}',
                           "evidence" #>> '{featureFlagRegression,flagKey}') AS "change",
                  COALESCE("evidence" #>> '{exception,exceptionType}',
                           "evidence" #>> '{trace,error,exceptionType}') AS "errorType",
                  COALESCE("evidence" #>> '{exception,exceptionMessage}',
                           "evidence" #>> '{trace,error,exceptionMessage}') AS "errorMessage",
                  COALESCE("evidence" #>> '{trace,error,statusMessage}',
                           "evidence" #>> '{log,pattern}') AS "errorText",
                  "evidence" #>> '{deployRegression,changeTime}' AS "deployedAt",
                  "evidence" #>> '{exception,firstSeenAt}' AS "raisedAt"
             FROM "AIInsight"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL
              AND ("status" = ANY($2)
                   OR ("status" = $3 AND ("severity" <> $4 OR "evidence" ? 'relatedTo')))"#,
    )
    .bind(project_id)
    .bind(&IN_FRONT_OF_PEOPLE[..])
    .bind(STATUS_DETECTED)
    .bind(SEVERITY_LOW)
    .fetch_all(pool)
    .await?;
    let mut open: Vec<Open> = rows
        .iter()
        .map(|row| Open::of_row(row, set_apart))
        .collect::<Result<_, _>>()?;
    let named: BTreeSet<Uuid> = open.iter().filter_map(|it| it.problem.place).collect();
    let places = places(pool, project_id, &Vec::from_iter(named)).await;
    for insight in &mut open {
        let problem = &mut insight.problem;
        let place = problem.place.and_then(|place| places.get(&place));
        // A deploy says itself when it was, and a flag is compared with itself.
        problem.was_there_before = !BROKE_WITH_A_CHANGE.contains(&problem.insight_type.as_str())
            && place.is_none_or(|place| Problem::may_be_older(problem.began, place.known_since));
    }
    Ok(open)
}

/// What changes of an open insight.
struct Move {
    id: Uuid,
    /// The one it waits behind from now on.
    first: Option<Uuid>,
    /// Whether it asks for attention no more.
    steps_back: bool,
    /// Its severity from now on, when that changes.
    severity: Option<String>,
}

/// Makes the changes. One that a person closed, or said something about, meanwhile keeps its
/// status.
async fn make(pool: &PgPool, moves: &[Move]) -> Result<(), sqlx::Error> {
    if moves.is_empty() {
        return Ok(());
    }
    sqlx::query(
        r#"UPDATE "AIInsight" i
           SET "status" = CASE WHEN m."stepsBack" AND i."status" = $5 AND i."humanVerdictAt" IS NULL
                               THEN $6 ELSE i."status" END,
               "severity" = COALESCE(m."severity", i."severity"),
               "evidence" = CASE WHEN m."first" IS NOT NULL
                                 THEN COALESCE(i."evidence", '{}'::jsonb)
                                      || jsonb_build_object('relatedTo', m."first")
                                 WHEN i."evidence" ? 'relatedTo' THEN i."evidence" - 'relatedTo'
                                 ELSE i."evidence" END,
               "updatedAt" = NOW()
           FROM UNNEST($1::uuid[], $2::uuid[], $3::bool[], $4::text[])
                AS m("id", "first", "stepsBack", "severity")
           WHERE i."_id" = m."id" AND i."status" <> ALL($7) AND i."deletedAt" IS NULL"#,
    )
    .bind(moves.iter().map(|it| it.id).collect::<Vec<_>>())
    .bind(moves.iter().map(|it| it.first).collect::<Vec<_>>())
    .bind(moves.iter().map(|it| it.steps_back).collect::<Vec<_>>())
    .bind(
        moves
            .iter()
            .map(|it| it.severity.clone())
            .collect::<Vec<_>>(),
    )
    .bind(STATUS_ACTION_REQUIRED)
    .bind(STATUS_DETECTED)
    .bind(vec![STATUS_RESOLVED, STATUS_DISMISSED])
    .execute(pool)
    .await?;
    Ok(())
}

/// Has a noted insight ask for attention. One that somebody closed meanwhile stays as it is.
pub(super) async fn let_ask(pool: &PgPool, insight_id: Uuid) -> Result<bool, sqlx::Error> {
    let updated = sqlx::query(
        r#"UPDATE "AIInsight"
           SET "status" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $3 AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(STATUS_ACTION_REQUIRED)
    .bind(STATUS_DETECTED)
    .execute(pool)
    .await?;
    Ok(updated.rows_affected() > 0)
}

/// Has an insight that asked for attention noted again. One that a person closed, or said
/// something about, meanwhile stays as it is.
pub(crate) async fn set_aside(pool: &PgPool, insight_id: Uuid) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "AIInsight"
           SET "status" = $2, "updatedAt" = NOW()
           WHERE "_id" = $1 AND "status" = $3 AND "humanVerdictAt" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(insight_id)
    .bind(STATUS_DETECTED)
    .bind(STATUS_ACTION_REQUIRED)
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
#[path = "attention_related_tests.rs"]
mod related_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::insight_scan::{PORTED_INSIGHT_TYPES, SEVERITY_MEDIUM};
    use crate::insight_triage::keep_triage;

    fn noted(insight_type: &str, severity: &str, lasted: ChronoDuration) -> Open {
        let first_seen_at = DateTime::UNIX_EPOCH;
        Open {
            problem: Problem {
                id: Uuid::nil(),
                insight_type: insight_type.to_string(),
                severity: severity.to_string(),
                place: None,
                is_set_apart: false,
                says: Says::Nothing,
                began: first_seen_at,
                was_there_before: false,
                keeps_its_place: false,
                behind: None,
            },
            status: STATUS_DETECTED.to_string(),
            judged: None,
            answered: false,
            is_linked: false,
            first_seen_at,
            last_seen_at: first_seen_at + lasted,
        }
    }

    #[test]
    fn every_kind_of_insight_asks_by_the_same_rule() {
        let found_once = ChronoDuration::zero();
        let too_short = ChronoDuration::minutes(75) - ChronoDuration::seconds(1);
        let long_enough = ChronoDuration::minutes(75);
        let days = ChronoDuration::days(6);
        for insight_type in PORTED_INSIGHT_TYPES {
            let of_a_change = ["DeployRegression", "FeatureFlagRegression"].contains(&insight_type);
            for (severity, lasted, expected) in [
                (SEVERITY_LOW, found_once, false),
                (SEVERITY_LOW, long_enough, false),
                (SEVERITY_LOW, days, false),
                (SEVERITY_MEDIUM, found_once, of_a_change),
                (SEVERITY_MEDIUM, too_short, of_a_change),
                (SEVERITY_MEDIUM, long_enough, true),
                (SEVERITY_MEDIUM, days, true),
                (SEVERITY_HIGH, found_once, of_a_change),
                (SEVERITY_HIGH, too_short, of_a_change),
                (SEVERITY_HIGH, long_enough, true),
                (SEVERITY_HIGH, days, true),
            ] {
                assert_eq!(
                    noted(insight_type, severity, lasted).asks(),
                    expected,
                    "{insight_type}, {severity}, found for {lasted}"
                );
            }
        }
    }

    #[test]
    fn what_is_expected_asks_only_when_it_is_severe_or_a_person_said_something() {
        let long_enough = ChronoDuration::minutes(75);
        for insight_type in PORTED_INSIGHT_TYPES {
            for (severity, judged, answered, asks) in [
                (SEVERITY_MEDIUM, "code-fault", false, true),
                (SEVERITY_MEDIUM, "infrastructure", false, true),
                (SEVERITY_MEDIUM, "unknown", false, true),
                (SEVERITY_MEDIUM, "expected-denial", false, false),
                (SEVERITY_MEDIUM, "user-error", false, false),
                (SEVERITY_MEDIUM, "expected-denial", true, true),
                (SEVERITY_MEDIUM, "user-error", true, true),
                (SEVERITY_HIGH, "expected-denial", false, true),
                (SEVERITY_HIGH, "user-error", false, true),
                (SEVERITY_LOW, "code-fault", false, false),
                (SEVERITY_LOW, "user-error", true, false),
            ] {
                let insight = Open {
                    judged: Some(judged.to_string()),
                    answered,
                    ..noted(insight_type, severity, long_enough)
                };
                assert_eq!(
                    insight.asks(),
                    asks,
                    "{insight_type}, {severity}, {judged}, answered: {answered}"
                );
            }
        }
    }

    #[test]
    fn a_products_ai_works_on_what_is_noted_about_the_product_and_on_no_drift() {
        let worked_on = is_worked_on();
        for insight_type in PORTED_INSIGHT_TYPES {
            let has_a_product = TELEMETRY_AI_LANES
                .iter()
                .any(|lane| lane.insight_types.contains(&insight_type));
            assert_eq!(
                worked_on.contains(&format!("'{insight_type}'")),
                has_a_product,
                "{insight_type}"
            );
        }
        assert!(!worked_on.contains("Drift"));
        // Only Exceptions' AI makes the handling of an expected error better.
        assert_eq!(
            worked_on
                .matches("i.classification IN ('user-error', 'expected-denial')")
                .count(),
            1
        );
        assert_eq!(worked_on.matches("i.classification").count(), 1);
    }

    #[tokio::test]
    async fn a_list_sorted_by_severity_starts_with_the_most_severe(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let insight = ou_schema_ir::find_pg_table("AIInsight").ok_or("AIInsight")?;
        let sort = serde_json::json!({"severity": "DESC"});
        let (_, worst_first) = ou_db_pg::compile_sort(insight, "t0", sort.as_object())?;
        let sorted: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT t0."severity"
                 FROM (VALUES (1, '{SEVERITY_LOW}'), (2, '{SEVERITY_HIGH}'),
                              (3, '{SEVERITY_MEDIUM}')) AS t0 ("_id", "severity")
                ORDER BY {worst_first}"#
        )))
        .fetch_all(&pool)
        .await?;
        assert_eq!(sorted, [SEVERITY_HIGH, SEVERITY_MEDIUM, SEVERITY_LOW]);
        Ok(())
    }

    async fn project(pool: &PgPool) -> Result<Uuid, sqlx::Error> {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
        )
        .bind(id)
        .bind(id.to_string())
        .execute(pool)
        .await?;
        Ok(id)
    }

    /// Every verdict of a triage, on an insight nobody said anything about and on those a person
    /// answered while it ran.
    #[tokio::test]
    async fn a_triage_sets_aside_what_it_found_to_be_expected_and_nothing_else(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let project = project(&pool).await?;
        let mut set_aside = Vec::new();
        for verdict in [
            "code-fault",
            "infrastructure",
            "unknown",
            "expected-denial",
            "user-error",
        ] {
            let expected = ["expected-denial", "user-error"].contains(&verdict);
            for severity in [SEVERITY_MEDIUM, SEVERITY_HIGH] {
                for (status, human_verdict, answered) in [
                    ("ActionRequired", None, false),
                    ("ActionRequired", Some("Confirmed"), true),
                    // Closed and brought back.
                    ("ActionRequired", None, true),
                    ("FixOpened", None, false),
                    ("Resolved", Some("Confirmed"), true),
                    ("Dismissed", Some("Dismissed"), true),
                ] {
                    let id: Uuid = sqlx::query_scalar(
                        r#"INSERT INTO "AIInsight" ("version", "projectId", "insightType", "status",
                               "severity", "fingerprint", "title", "detailMarkdown", "humanVerdict",
                               "humanVerdictAt", "firstSeenAt", "lastSeenAt")
                           VALUES (1, $1, 'NewException', $2, $3, gen_random_uuid()::text, 'x', 'x',
                                   $4, CASE WHEN $5 THEN NOW() END, NOW() - INTERVAL '2 hours',
                                   NOW()) RETURNING "_id""#,
                    )
                    .bind(project)
                    .bind(status)
                    .bind(severity)
                    .bind(human_verdict)
                    .bind(answered)
                    .fetch_one(&pool)
                    .await?;
                    let report = format!("Why.\n\nClassification: {verdict}");
                    keep_triage(&pool, None, id, &report, "Why.", None).await?;

                    let is_set_aside = expected
                        && severity == SEVERITY_MEDIUM
                        && status == "ActionRequired"
                        && !answered;
                    let kept: (String, Option<String>, Option<String>) = sqlx::query_as(
                        r#"SELECT "status", "classification", "humanVerdict" FROM "AIInsight"
                            WHERE "_id" = $1"#,
                    )
                    .bind(id)
                    .fetch_one(&pool)
                    .await?;
                    let stands = if is_set_aside { "Detected" } else { status };
                    assert_eq!(
                        kept,
                        (
                            stands.to_string(),
                            Some(verdict.to_string()),
                            human_verdict.map(str::to_string)
                        ),
                        "{verdict}, {severity}, {status}, answered: {answered}"
                    );
                    if is_set_aside {
                        set_aside.push(id);
                    }
                }
            }
        }

        // It does not ask again at the end of the next scan, until it is severe, or a person says
        // that it was worth raising.
        let [refused, mistaken] = set_aside[..] else {
            return Err(format!("set aside: {set_aside:?}").into());
        };
        let nothing_set_apart = SetApart::default();
        assert!(those_that_ask(&pool, project, &nothing_set_apart)
            .await?
            .is_empty());
        for (id, change) in [
            (refused, r#""severity" = 'High'"#),
            (
                mistaken,
                r#""humanVerdict" = 'Confirmed', "humanVerdictAt" = NOW()"#,
            ),
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "AIInsight" SET {change} WHERE "_id" = $1"#
            )))
            .bind(id)
            .execute(&pool)
            .await?;
        }
        assert_eq!(
            those_that_ask(&pool, project, &nothing_set_apart).await?,
            [refused, mistaken]
        );
        Ok(())
    }

    #[tokio::test]
    async fn the_noted_insights_of_a_project_ask_the_most_severe_and_the_oldest_first(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let another = project(&pool).await?;
        let project = project(&pool).await?;
        let now = Utc::now();
        let mut ids = Vec::new();
        for (project_id, severity, status, hours, deleted) in [
            (project, "Medium", "Detected", 9, false),
            (project, "High", "Detected", 2, false),
            (project, "High", "Detected", 3, false),
            (project, "Low", "Detected", 9, false),
            (project, "High", "Detected", 1, false),
            (project, "High", "Dismissed", 9, false),
            (project, "High", "Detected", 9, true),
            (another, "High", "Detected", 9, false),
        ] {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "AIInsight" ("_id", "version", "projectId", "insightType", "status",
                       "severity", "fingerprint", "title", "detailMarkdown", "firstSeenAt",
                       "lastSeenAt", "deletedAt")
                   VALUES ($1, 1, $2, 'NewException', $3, $4, $5, 'x', 'x', $6, $7,
                           CASE WHEN $8 THEN NOW() END)"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(status)
            .bind(severity)
            .bind(id.to_string())
            .bind(now - ChronoDuration::hours(hours))
            .bind(now)
            .bind(deleted)
            .execute(&pool)
            .await?;
            ids.push(id);
        }

        let nothing_set_apart = SetApart::default();
        assert_eq!(
            those_that_ask(&pool, project, &nothing_set_apart).await?,
            [ids[2], ids[1], ids[0]]
        );

        // Each asks once, and one that somebody closed meanwhile does not.
        assert!(let_ask(&pool, ids[0]).await?);
        assert!(!let_ask(&pool, ids[0]).await?);
        assert!(!let_ask(&pool, ids[5]).await?);
        assert_eq!(
            those_that_ask(&pool, project, &nothing_set_apart).await?,
            [ids[2], ids[1]]
        );
        Ok(())
    }
}
