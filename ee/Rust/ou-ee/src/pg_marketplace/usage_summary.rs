//! What a project's marketplace bill was made of, month by month, for the project's own billing
//! page (Node's `MarketplaceUsageSummarizer`). The marketplace's bill says only how many usage
//! units it charged; the reports themselves stay with the people who run the server.

use super::PgMarketplaceStore;
use crate::marketplace::CloudMarketplaceKind;
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

/// What one usage unit costs (`MARKETPLACE_USAGE_UNIT_IN_USD`).
const USAGE_UNIT_IN_USD: f64 = 0.01;

/// The month of `$2` and the two before it (`MARKETPLACE_USAGE_MONTHS`), newest first, with the
/// units that the marketplace has taken for `$1`, those still to be taken, and what they were made
/// of. A report belongs to the UTC month its period starts in: the last hour of September is
/// September's, though it ends in October. One that failed was never billed. Without `$3` nothing
/// is counted.
const MONTHS: &str = r#"
    SELECT to_char("start", 'YYYY-MM'),
           COALESCE(SUM("quantity") FILTER (WHERE "status" = 'Reported'), 0)::int8,
           COALESCE(SUM("quantity") FILTER (WHERE "status" = 'Pending'), 0)::int8,
           ROUND(COALESCE(SUM(("breakdown"->>'seatsInUSD')::numeric), 0), 6)::float8,
           ROUND(COALESCE(SUM(("breakdown"->>'activeMonitorsInUSD')::numeric), 0), 6)::float8,
           ROUND(COALESCE(SUM(("breakdown"->>'telemetryInUSD')::numeric), 0), 6)::float8,
           ROUND(COALESCE(SUM(("breakdown"->>'smsOrCallBalanceInUSD')::numeric), 0), 6)::float8,
           ROUND(COALESCE(SUM(("breakdown"->>'aiBalanceInUSD')::numeric), 0), 6)::float8
    FROM generate_series(0, 2) AS "back"
    CROSS JOIN LATERAL (
        SELECT date_trunc('month', $2::timestamptz AT TIME ZONE 'UTC')
               - make_interval(months => "back") AS "start"
    ) AS "month"
    LEFT JOIN "MarketplaceUsageReport" AS "report"
        ON $3 AND "report"."projectId" = $1 AND "report"."deletedAt" IS NULL
        AND "report"."status" IN ('Reported', 'Pending')
        AND "report"."periodStart" >= "start" AT TIME ZONE 'UTC'
        AND "report"."periodStart" < ("start" + interval '1 month') AT TIME ZONE 'UTC'
    GROUP BY "start"
    ORDER BY "start" DESC"#;

/// A row of [`MONTHS`].
type Month = (String, i64, i64, f64, f64, f64, f64, f64);

impl PgMarketplaceStore {
    /// What the marketplace that pays for `project_id` has billed, or is about to, in the month of
    /// `now` and the two before it (`MarketplaceUsageSummary`).
    pub(super) async fn project_usage(
        &self,
        project_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Value, sqlx::Error> {
        let billed_through: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "billingMarketplace" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        let marketplace = billed_through.flatten();
        let marketplace = marketplace
            .as_deref()
            .and_then(CloudMarketplaceKind::from_db_str);
        let months: Vec<Month> = sqlx::query_as(MONTHS)
            .bind(project_id)
            .bind(now)
            .bind(marketplace.is_some())
            .fetch_all(&self.pool)
            .await?;
        let months: Vec<Value> = months.into_iter().map(month_of).collect();
        Ok(json!({
            "marketplace": marketplace.map(CloudMarketplaceKind::as_db_str),
            "usageUnitInUSD": USAGE_UNIT_IN_USD,
            "months": months,
        }))
    }
}

/// A month as the page reads it (`MarketplaceUsageMonth`).
fn month_of((month, billed, pending, users, monitors, telemetry, sms_or_call, ai): Month) -> Value {
    json!({
        "month": month,
        "billedUnits": billed,
        "pendingUnits": pending,
        "usersInUSD": users,
        "activeMonitorsInUSD": monitors,
        "telemetryInUSD": telemetry,
        "smsOrCallBalanceInUSD": sms_or_call,
        "aiBalanceInUSD": ai,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// The types that the page reads the answer with.
    const PAGE_TYPES: &str =
        include_str!("../../../../../packages/Common/Types/Marketplace/MarketplaceUsageSummary.ts");

    /// The fields of the page's type `name`, by name.
    fn fields_of(name: &str) -> Vec<&'static str> {
        let start = format!("export interface {name} {{\n");
        let body = PAGE_TYPES.split_once(&start).map_or("", |(_, rest)| rest);
        let body = body.split_once("\n}").map_or("", |(body, _)| body);
        let lines = body.lines().map(str::trim);
        let fields = lines.filter(|line| !line.starts_with("//"));
        let mut fields: Vec<&str> = fields
            .filter_map(|line| Some(line.split_once(": ")?.0))
            .collect();
        fields.sort_unstable();
        fields
    }

    fn keys_of(value: &Value) -> Vec<&str> {
        value
            .as_object()
            .into_iter()
            .flat_map(|fields| fields.keys())
            .map(String::as_str)
            .collect()
    }

    async fn project_billed_through(
        pool: &PgPool,
        marketplace: Option<&str>,
    ) -> Result<(Uuid, Uuid), sqlx::Error> {
        let (project, purchase) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "billingMarketplace")
               VALUES ($1, 1, 'Acme', $1::text, $2)"#,
        )
        .bind(project)
        .bind(marketplace)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "MarketplaceSubscription"
                   ("_id", "version", "marketplace", "externalSubscriptionId", "status", "projectId")
               VALUES ($1, 1, 'AWS', $1::text, 'Active', $2)"#,
        )
        .bind(purchase)
        .bind(project)
        .execute(pool)
        .await?;
        Ok((project, purchase))
    }

    /// `count` hourly reports, one after the other, the last one's hour starting at `last`.
    async fn report(
        pool: &PgPool,
        (project, purchase): (Uuid, Uuid),
        (count, last, status): (i32, &str, &str),
        quantity: i32,
        breakdown: Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"INSERT INTO "MarketplaceUsageReport"
                   ("version", "marketplaceSubscriptionId", "projectId", "marketplace",
                    "periodStart", "periodEnd", "quantity", "status", "breakdown")
               SELECT 1, $1, $2, 'AWS', "hour", "hour" + interval '1 hour', $6, $5, $7
               FROM (SELECT $4::timestamptz - make_interval(hours => "back") AS "hour"
                     FROM generate_series(0, $3 - 1) AS "back") AS "hours""#,
        )
        .bind(purchase)
        .bind(project)
        .bind(count)
        .bind(last)
        .bind(status)
        .bind(quantity)
        .bind(breakdown)
        .execute(pool)
        .await?;
        Ok(())
    }

    /// The answer is the one that the page's own test shows as a table
    /// (`MarketplaceUsageCard.test.tsx`): every hour of the three months, what is still to be
    /// billed apart, nothing that failed, and nothing of another project or an older month.
    #[tokio::test]
    async fn a_marketplace_bill_is_shown_by_month_and_by_what_it_was_made_of() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let store = PgMarketplaceStore::new(pool.clone());
        let now: DateTime<Utc> = "2026-10-16T10:05:00Z".parse()?;
        let acme = project_billed_through(&pool, Some("AWS")).await?;
        let other = project_billed_through(&pool, Some("AWS")).await?;
        let taken = json!({
            "seatsInUSD": 20.2, "activeMonitorsInUSD": 1.5, "telemetryInUSD": 0.01,
            "smsOrCallBalanceInUSD": 20, "aiBalanceInUSD": 30, "totalInUSD": 71.71,
        });
        let waiting = json!({
            "seatsInUSD": 0.3, "activeMonitorsInUSD": 0.25, "telemetryInUSD": 0.03,
        });
        let users = json!({ "seatsInUSD": 0.11 });
        for (project, reports, quantity, breakdown) in [
            (acme, (1, "2026-10-16T08:00:00Z", "Reported"), 7_000, &taken),
            (acme, (1, "2026-10-16T09:00:00Z", "Pending"), 230, &waiting),
            (acme, (1, "2026-10-15T09:00:00Z", "Failed"), 999, &taken),
            (acme, (200, "2026-09-30T23:00:00Z", "Reported"), 11, &users),
            (acme, (1, "2026-07-31T23:00:00Z", "Reported"), 500, &taken),
            (other, (1, "2026-10-16T08:00:00Z", "Reported"), 500, &taken),
        ] {
            report(&pool, project, reports, quantity, breakdown.clone()).await?;
        }

        let shown = store.project_usage(acme.0, now).await?;
        let nothing = |month: &str| {
            json!({
                "month": month, "billedUnits": 0, "pendingUnits": 0, "usersInUSD": 0.0,
                "activeMonitorsInUSD": 0.0, "telemetryInUSD": 0.0, "smsOrCallBalanceInUSD": 0.0,
                "aiBalanceInUSD": 0.0,
            })
        };
        let mut september = nothing("2026-09");
        september["billedUnits"] = json!(2_200);
        september["usersInUSD"] = json!(22.0);
        let october = json!({
            "month": "2026-10", "billedUnits": 7_000, "pendingUnits": 230, "usersInUSD": 20.5,
            "activeMonitorsInUSD": 1.75, "telemetryInUSD": 0.04, "smsOrCallBalanceInUSD": 20.0,
            "aiBalanceInUSD": 30.0,
        });
        assert_eq!(
            shown,
            json!({
                "marketplace": "AWS",
                "usageUnitInUSD": 0.01,
                "months": [october, september, nothing("2026-08")],
            })
        );
        assert_eq!(keys_of(&shown), fields_of("MarketplaceUsageSummary"));
        assert_eq!(
            keys_of(&shown["months"][0]),
            fields_of("MarketplaceUsageMonth")
        );

        // The months go on over the turn of a year, and a project that pays another way has none
        // of it, also where a marketplace paid for it before.
        let paid_otherwise = project_billed_through(&pool, None).await?;
        let reports = (1, "2026-12-31T23:00:00Z", "Reported");
        report(&pool, paid_otherwise, reports, 40, users).await?;
        let january: DateTime<Utc> = "2027-01-31T23:59:59Z".parse()?;
        assert_eq!(
            store.project_usage(paid_otherwise.0, january).await?,
            json!({
                "marketplace": null,
                "usageUnitInUSD": 0.01,
                "months": [nothing("2027-01"), nothing("2026-12"), nothing("2026-11")],
            })
        );
        Ok(())
    }
}
