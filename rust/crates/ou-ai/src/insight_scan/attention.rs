//! What asks for a person's attention (`ActionRequired`), and what is only noted (`Detected`).
//!
//! What asks is a problem that hurts somebody and lasts. A finding is filed as noted. At the end
//! of every scan each insight that is still noted is asked whether it may ask for attention, by
//! one rule for all of them ([`Noted::asks`]): a detector only says how severe its finding is.
//! What is held back stays in the list of what was noted, which says why, and is asked again on
//! the next scan. What its triage found to be expected is noted again ([`set_aside`]).

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::store::{STATUS_ACTION_REQUIRED, STATUS_DETECTED, STATUS_FIX_OPENED};
use super::{DEPLOY_REGRESSION, FEATURE_FLAG_REGRESSION, SEVERITY_HIGH, SEVERITY_LOW};
use crate::telemetry_ai::lanes::TELEMETRY_AI_LANES;

/// The statuses of an insight that is in front of people: it asks for attention, or its fix is on
/// its way.
pub(crate) const IN_FRONT_OF_PEOPLE: [&str; 2] = [STATUS_ACTION_REQUIRED, STATUS_FIX_OPENED];

/// How long after it was first found a problem has to be found again before it asks for attention.
/// A scan comes every 15 minutes and the looks read the last hour, so what was over within a
/// quarter of an hour is not found for as long as this.
const LASTS_AFTER_MINUTES: i64 = 75;

/// What broke with a change that somebody just made asks at once: they can still take it back.
const BROKE_WITH_A_CHANGE: [&str; 2] = [DEPLOY_REGRESSION, FEATURE_FLAG_REGRESSION];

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

/// An insight that is noted, as the rule reads it.
struct Noted {
    id: Uuid,
    insight_type: String,
    severity: String,
    /// What its triage judged it to be.
    judged: Option<String>,
    /// Whether a person said something about it.
    answered: bool,
    first_seen_at: DateTime<Utc>,
    last_seen_at: DateTime<Utc>,
}

impl Noted {
    fn of_row(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            id: row.try_get("_id")?,
            insight_type: row.try_get("insightType")?,
            severity: row.try_get("severity")?,
            judged: row.try_get("classification")?,
            answered: row.try_get("answered")?,
            first_seen_at: row.try_get("firstSeenAt")?,
            last_seen_at: row.try_get("lastSeenAt")?,
        })
    }

    /// Whether it may ask for attention now.
    fn asks(&self) -> bool {
        let lasted = self.last_seen_at - self.first_seen_at;
        !is_only_noted(&self.severity, self.judged.as_deref(), self.answered)
            && (BROKE_WITH_A_CHANGE.contains(&self.insight_type.as_str())
                || lasted >= ChronoDuration::minutes(LASTS_AFTER_MINUTES))
    }
}

/// The project's noted insights that may ask for attention now, the most severe first.
pub(super) async fn those_that_ask(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let rows = sqlx::query(
        r#"SELECT "_id", "insightType", "severity", "classification",
                  "humanVerdictAt" IS NOT NULL AS "answered", "firstSeenAt", "lastSeenAt"
             FROM "AIInsight"
            WHERE "projectId" = $1 AND "status" = $2 AND "deletedAt" IS NULL
            ORDER BY "severity" = 'High' DESC, "firstSeenAt", "_id""#,
    )
    .bind(project_id)
    .bind(STATUS_DETECTED)
    .fetch_all(pool)
    .await?;
    let noted: Vec<Noted> = rows.iter().map(Noted::of_row).collect::<Result<_, _>>()?;
    Ok(noted
        .iter()
        .filter(|insight| insight.asks())
        .map(|insight| insight.id)
        .collect())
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
mod tests {
    use super::*;
    use crate::insight_scan::{PORTED_INSIGHT_TYPES, SEVERITY_MEDIUM};
    use crate::insight_triage::keep_triage;

    fn noted(insight_type: &str, severity: &str, lasted: ChronoDuration) -> Noted {
        let first_seen_at = DateTime::UNIX_EPOCH;
        Noted {
            id: Uuid::nil(),
            insight_type: insight_type.to_string(),
            severity: severity.to_string(),
            judged: None,
            answered: false,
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
                let insight = Noted {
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
        assert!(those_that_ask(&pool, project).await?.is_empty());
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
        assert_eq!(those_that_ask(&pool, project).await?, [refused, mistaken]);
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

        assert_eq!(
            those_that_ask(&pool, project).await?,
            [ids[2], ids[1], ids[0]]
        );

        // Each asks once, and one that somebody closed meanwhile does not.
        assert!(let_ask(&pool, ids[0]).await?);
        assert!(!let_ask(&pool, ids[0]).await?);
        assert!(!let_ask(&pool, ids[5]).await?);
        assert_eq!(those_that_ask(&pool, project).await?, [ids[2], ids[1]]);
        Ok(())
    }
}
