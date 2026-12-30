//! The Savings page's strip (Node's `CloudSavingsSummaryReader`): what the changes saved
//! this month as the bill shows it - realised, never estimated - what is still being read
//! against the bill, the hours schedules stopped resources for, and what waits for an
//! approval, and for the reader's; and what an off-hours schedule picks now
//! (`CloudOffHoursScheduler.preview`).

use super::actions::read_failed;
use super::hours::{is_within_working_hours, next_change};
use super::owners::{self, Owners};
use super::runner::{ORIGIN_SCHEDULE, STATUS_UNDONE};
use super::scheduler::{self, scheduled_hours_this_month, start_of_utc_month};
use crate::DomainError;
use chrono::{DateTime, Datelike, Duration, TimeZone, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use uuid::Uuid;

/// What a schedule that is not there answers, and one that whoever asks does not read.
pub(super) const SCHEDULE_NOT_FOUND: &str = "This schedule was not found.";

/// The rows read for one summary, at most.
const MAX_READ: i64 = 2000;
/// The proposals whose approvers are worked out for "waiting for you", at most.
const MAX_WAITING_JUDGED: i64 = 200;
/// The currency a figure is in when nothing says (`CLOUD_COST_DEFAULT_CURRENCY`).
const DEFAULT_CURRENCY: &str = "USD";
/// `CLOUD_DAYS_IN_AVERAGE_MONTH`.
const DAYS_IN_AVERAGE_MONTH: f64 = 365.25 / 12.0;

fn start_of_utc_day(at: DateTime<Utc>) -> DateTime<Utc> {
    Utc.with_ymd_and_hms(at.year(), at.month(), at.day(), 0, 0, 0)
        .single()
        .unwrap_or(at)
}

/// `roundCost`: to four places, nothing for what is no number.
fn round_cost(amount: f64) -> f64 {
    if amount.is_finite() {
        (amount * 10000.0).round() / 10000.0
    } else {
        0.0
    }
}

/// What the bill shows a change saved this month so far (`getCloudSavingsRealisedThisMonth`):
/// its realised saving a day, for each whole day since the day after it was made (or the
/// 1st), until today (or the day it was undone).
pub fn realised_this_month(
    realised_monthly_savings: f64,
    applied_at: DateTime<Utc>,
    undone_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> f64 {
    let month_start = start_of_utc_month(now);
    let from = (start_of_utc_day(applied_at) + Duration::days(1)).max(month_start);
    let today = start_of_utc_day(now);
    let to = undone_at.map_or(today, |undone| start_of_utc_day(undone).min(today));
    let days = ((to - from).num_milliseconds() as f64 / 86_400_000.0)
        .round()
        .max(0.0);
    let saved = realised_monthly_savings.max(0.0) / DAYS_IN_AVERAGE_MONTH * days;
    (saved * 100.0).round() / 100.0
}

/// The currency most of the changes are in; of two as common, the alphabetically first;
/// US dollars with none (`getMostCommonCloudCurrency`).
fn most_common_currency(counts: &BTreeMap<String, u64>) -> String {
    counts
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
        .map_or_else(
            || DEFAULT_CURRENCY.to_string(),
            |(currency, _)| currency.clone(),
        )
}

fn currency_of(currency: Option<String>) -> String {
    currency
        .filter(|currency| !currency.is_empty())
        .unwrap_or_else(|| DEFAULT_CURRENCY.to_string())
        .to_uppercase()
}

/// The strip, as the person reading it sees it.
pub async fn read(
    pool: &PgPool,
    props: &InteractionProps,
    project: &str,
    project_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, DomainError> {
    let month_start = start_of_utc_month(now);
    let in_effect = sqlx::query(
        r#"SELECT "measurement", "status", "monthlySavings"::float8 AS "monthlySavings",
                  "realisedMonthlySavings"::float8 AS "realisedMonthlySavings", "currency",
                  "appliedAt", "undoneAt"
           FROM "CloudSavingsAction"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "measurement" IN ('Realised', 'Measuring')
             AND "status" IN ('Applied', 'AppliedWithoutAsking', 'Undone')
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_READ)
    .fetch_all(pool)
    .await
    .map_err(read_failed)?;
    let mut by_currency: BTreeMap<String, u64> = BTreeMap::new();
    for row in &in_effect {
        let currency = currency_of(row.try_get("currency").map_err(read_failed)?);
        *by_currency.entry(currency).or_default() += 1;
    }
    let currency = most_common_currency(&by_currency);
    let mut saved_this_month = 0.0_f64;
    let mut promised_monthly = 0.0_f64;
    let mut realised_count = 0_u64;
    let mut measuring_count = 0_u64;
    for row in &in_effect {
        let applied_at: Option<DateTime<Utc>> = row.try_get("appliedAt").map_err(read_failed)?;
        let Some(applied_at) = applied_at else {
            continue;
        };
        if currency_of(row.try_get("currency").map_err(read_failed)?) != currency {
            continue;
        }
        let measurement: Option<String> = row.try_get("measurement").map_err(read_failed)?;
        let status: String = row.try_get("status").map_err(read_failed)?;
        let figure = |column: &str| -> Result<f64, DomainError> {
            Ok(row
                .try_get::<Option<f64>, _>(column)
                .map_err(read_failed)?
                .filter(|amount| amount.is_finite())
                .unwrap_or(0.0))
        };
        if measurement.as_deref() == Some("Realised") {
            realised_count += 1;
            saved_this_month += realised_this_month(
                figure("realisedMonthlySavings")?,
                applied_at,
                row.try_get("undoneAt").map_err(read_failed)?,
                now,
            );
        } else if status != STATUS_UNDONE {
            measuring_count += 1;
            promised_monthly += figure("monthlySavings")?;
        }
    }
    let stops = sqlx::query(
        r#"SELECT "appliedAt", "endedAt" FROM "CloudSavingsAction"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "origin" = $2
             AND "status" IN ('Applied', 'Undoing', 'Ended') AND "updatedAt" >= $3
           ORDER BY "createdAt" DESC
           LIMIT $4"#,
    )
    .bind(project_id)
    .bind(ORIGIN_SCHEDULE)
    .bind(month_start)
    .bind(MAX_READ)
    .fetch_all(pool)
    .await
    .map_err(read_failed)?;
    let mut scheduled_hours = 0.0_f64;
    for stop in &stops {
        let applied_at: Option<DateTime<Utc>> = stop.try_get("appliedAt").map_err(read_failed)?;
        if let Some(applied_at) = applied_at {
            scheduled_hours += scheduled_hours_this_month(
                applied_at,
                stop.try_get("endedAt").map_err(read_failed)?,
                now,
            );
        }
    }
    let changes_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "CloudSavingsAction"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL
             AND "status" <> 'Proposed' AND "origin" <> $2"#,
    )
    .bind(project_id)
    .bind(ORIGIN_SCHEDULE)
    .fetch_one(pool)
    .await
    .map_err(read_failed)?;
    let waiting: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "cloudResourceId" FROM "CloudSavingsAction"
           WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "status" = 'Proposed'
           ORDER BY "createdAt" DESC
           LIMIT $2"#,
    )
    .bind(project_id)
    .bind(MAX_WAITING_JUDGED)
    .fetch_all(pool)
    .await
    .map_err(read_failed)?;
    let mut owners_by_resource: HashMap<Option<Uuid>, Owners> = HashMap::new();
    let mut waiting_for_you = 0_u64;
    for resource in &waiting {
        if !owners_by_resource.contains_key(resource) {
            let owners = owners::owners_of(pool, project_id, *resource)
                .await
                .map_err(read_failed)?;
            owners_by_resource.insert(*resource, owners);
        }
        if owners_by_resource
            .get(resource)
            .is_some_and(|owners| owners::can_approve(props, owners, project))
        {
            waiting_for_you += 1;
        }
    }
    Ok(json!({
        "currency": currency,
        "savedThisMonth": round_cost(saved_this_month),
        "realisedCount": realised_count,
        "measuringCount": measuring_count,
        "promisedMonthly": round_cost(promised_monthly),
        "scheduledHoursThisMonth": (scheduled_hours * 10.0).round() / 10.0,
        "changesCount": changes_count,
        "waitingCount": waiting.len(),
        "waitingForYouCount": waiting_for_you,
    }))
}

/// What an off-hours schedule picks now, and what it leaves running and why: of the resources
/// that `reader` reads through `service`.
pub async fn preview(
    pool: &PgPool,
    (service, reader): (&PgService, &InteractionProps),
    project_id: Uuid,
    schedule_id: Uuid,
    now: DateTime<Utc>,
) -> Result<Value, DomainError> {
    let schedule = scheduler::load_schedule(pool, schedule_id, project_id)
        .await
        .map_err(read_failed)?
        .ok_or_else(|| DomainError::NotFound(SCHEDULE_NOT_FOUND.to_string()))?;
    let picks = scheduler::pick(pool, &schedule)
        .await
        .map_err(read_failed)?;
    let hours = schedule.hours();
    let picked: Vec<Uuid> = picks.picked.iter().map(|it| it.resource_id).collect();
    let resources = find_table("CloudResource")
        .ok_or_else(|| DomainError::Internal("CloudResource is not a known table.".into()))?;
    let read = service.ids_read_among(resources, &picked, reader).await?;
    let read: HashSet<Uuid> = read.into_iter().collect();
    let resources: Vec<Value> = picks
        .picked
        .iter()
        .filter(|picked| read.contains(&picked.resource_id))
        .map(|picked| {
            let mut resource = json!({
                "cloudResourceId": picked.resource_id.to_string(),
                "name": picked.name,
                "resourceType": picked.resource_type,
                "provider": picked.provider,
                "environment": picked.environment.as_str(),
            });
            if let (Some(reason), Some(resource)) = (picked.skip_reason, resource.as_object_mut()) {
                resource.insert("skipReason".into(), json!(reason.as_str()));
            }
            resource
        })
        .collect();
    let mut answer = json!({
        "resources": resources,
        "runningNow": is_within_working_hours(&hours, now),
    });
    if let (Some((at, _)), Some(answer)) = (next_change(&hours, now), answer.as_object_mut()) {
        answer.insert(
            "nextChangeAt".into(),
            json!(at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        );
    }
    if let Some(answer) = answer.as_object_mut() {
        answer.insert("isCapped".into(), json!(picks.is_capped));
    }
    Ok(answer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default()
    }

    #[test]
    fn a_realised_saving_counts_its_whole_days_this_month() {
        // Made on the 3rd: counted from the 4th, until the 16th - twelve days.
        let saved = realised_this_month(
            304.375,
            at("2026-12-03T15:00:00Z"),
            None,
            at("2026-12-16T09:00:00Z"),
        );
        assert!((saved - 120.0).abs() < 1e-9, "{saved}");
        // Made last month: counted from the 1st; undone on the 6th - five days.
        let saved = realised_this_month(
            304.375,
            at("2026-11-20T00:00:00Z"),
            Some(at("2026-12-06T10:00:00Z")),
            at("2026-12-16T09:00:00Z"),
        );
        assert!((saved - 50.0).abs() < 1e-9, "{saved}");
        // Made today: nothing yet.
        let saved = realised_this_month(
            304.375,
            at("2026-12-16T01:00:00Z"),
            None,
            at("2026-12-16T09:00:00Z"),
        );
        assert!(saved.abs() < 1e-9, "{saved}");
    }

    #[test]
    fn the_most_common_currency_wins_and_ties_go_alphabetically() {
        let mut counts = BTreeMap::new();
        assert_eq!(most_common_currency(&counts), "USD");
        counts.insert("USD".to_string(), 2);
        counts.insert("EUR".to_string(), 2);
        assert_eq!(most_common_currency(&counts), "EUR");
        counts.insert("USD".to_string(), 3);
        assert_eq!(most_common_currency(&counts), "USD");
    }
}
