//! Which projects the daily usage report visits (Node's `MeteredReportVisits`, #12340).
//!
//! Most projects - sign-ups that never set anything up - have nothing to report on a given day,
//! and a visit costs reads of the payment provider and of ClickHouse. So each page of projects is
//! asked first which of them have something, and the others are passed over. A project has
//! something to report when it has:
//!
//! - telemetry in the week staging looks back over: usage staged for one of its days, or rows a
//!   telemetry product bills in ClickHouse;
//! - active monitors, while it may be billed for them: a paid plan, a cloud marketplace purchase,
//!   a reseller agreement, or a payment method on file or not read lately;
//! - an active monitor count the payment provider still holds, to be taken back;
//! - usage that costs something and was never reported;
//! - no telemetry billing start kept yet, while it may pay as it goes.
//!
//! A project wrongly visited costs a visit; one wrongly passed over would not be billed. So each
//! read leans towards visiting, and the pass visits the whole page when a read fails.

use super::*;
use ou_db_ch::client::ClickHouseClient;
use ou_db_ch::{
    format_clickhouse_datetime64, to_array_text, ChParamType, ClickHouseError, QuerySettings,
    Statement, TimeoutOverflowMode,
};
use ou_telemetry_jobs::telemetry_usage::billed::{
    UsageTable, EXCEPTION_TABLE, LOG_TABLE, METRIC_TABLE, PROFILE_SAMPLE_TABLE, PROFILE_TABLE,
    RUM_SESSION_TABLE, SECURITY_EVENT_TABLE, SPAN_TABLE, TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES,
    TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES,
};
use ou_telemetry_jobs::telemetry_usage::staging::{
    start_of_day, FIRST_ROW_READS_PER_STATEMENT, TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS,
    USAGE_SCAN_MAX_EXECUTION_TIME_SECONDS,
};
use std::collections::HashSet;

/// How old a Free project's kept "no payment method" answer may be before its monitors lead to a
/// visit again (`NO_PAYMENT_METHOD_RECHECK_IN_DAYS`): the visit reads the answer again, so a card
/// added where OneUptime did not see it is found within a week.
const NO_PAYMENT_METHOD_RECHECK_DAYS: i64 = 7;

/// The most rows the one read of a page takes (`PROJECT_IDS_WITH_ROWS_MAX_ROWS_TO_READ`): a page
/// that holds more is asked project by project, each read stopping at the project's first row.
const PAGE_READ_MAX_ROWS: u64 = 100_000_000;

/// Of a page of projects, those PostgreSQL knows have something to report
/// (`SOMETHING_TO_REPORT_STATEMENT`): the project's own columns first, then the reads of its
/// rows, each stopping at the first it finds.
const SOMETHING_TO_REPORT_SQL: &str = r#"SELECT p."_id" FROM "Project" p WHERE p."_id" = ANY($1::uuid[]) AND (
    p."paymentProviderActiveMonitorsCount" > 0
    OR (p."meteredBillingStartsAt" IS NULL AND p."paymentProviderCustomerId" IS NOT NULL
        AND (p."paymentProviderPlanId" = ANY($5::text[]) OR p."paymentProviderHasPaymentMethod" IS DISTINCT FROM false))
    OR ((p."paymentProviderPlanId" = ANY($5::text[])
         OR p."billingMarketplace" IS NOT NULL
         OR (p."resellerId" IS NOT NULL AND p."resellerPlanId" IS NOT NULL)
         OR (p."paymentProviderCustomerId" IS NOT NULL
             AND (p."paymentProviderHasPaymentMethod" IS DISTINCT FROM false
                  OR p."paymentProviderPaymentMethodReadAt" IS NULL
                  OR p."paymentProviderPaymentMethodReadAt" < $6)))
        AND (p."currentActiveMonitorsCount" > 0
             OR EXISTS (SELECT 1 FROM "Monitor" m WHERE m."projectId" = p."_id" AND m."monitorType" <> $4 AND m."deletedAt" IS NULL)))
    OR EXISTS (SELECT 1 FROM "TelemetryUsageBilling" u WHERE u."projectId" = p."_id" AND u."createdAt" >= $2 AND u."createdAt" <= $3 AND u."deletedAt" IS NULL)
    OR EXISTS (SELECT 1 FROM "TelemetryUsageBilling" u WHERE u."projectId" = p."_id" AND u."isReportedToBillingProvider" = false AND u."totalCostInUSD" > 0 AND u."deletedAt" IS NULL))"#;

/// The tables telemetry is billed from, with the metric names in them that never are: logs first,
/// where most projects with telemetry have it (`getBilledTelemetryTableReads`).
const BILLED_TABLES: [(UsageTable, &[&str]); 8] = [
    (LOG_TABLE, &[]),
    (SPAN_TABLE, &[]),
    (METRIC_TABLE, TELEMETRY_BILLING_EXCLUDED_METRIC_NAMES),
    (EXCEPTION_TABLE, &[]),
    (SECURITY_EVENT_TABLE, &[]),
    (RUM_SESSION_TABLE, &[]),
    (PROFILE_TABLE, &[]),
    (PROFILE_SAMPLE_TABLE, &[]),
];

/// The week staging looks back over, as one span of time: from the first moment of its first day
/// to the last of yesterday, UTC (`getStagingWindow`).
#[derive(Debug, Clone, Copy)]
struct StagingWindow {
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

impl StagingWindow {
    fn at(now: DateTime<Utc>) -> Self {
        let today = start_of_day(now.date_naive());
        Self {
            start: today - ChronoDuration::days(TELEMETRY_USAGE_STAGING_LOOKBACK_IN_DAYS),
            end: today - ChronoDuration::milliseconds(1),
        }
    }
}

fn array_param(values: impl IntoIterator<Item = String>) -> String {
    to_array_text(&values.into_iter().collect::<Vec<_>>())
}

/// A read of the ids of the projects with a billed row of `table` in `window`, up to which
/// projects it is of (`projects`, a condition on `projectId`).
fn projects_with_rows(
    database: &str,
    (table, never_billed_names): (UsageTable, &[&str]),
    select: &str,
    projects: impl FnOnce(&mut Statement),
    window: StagingWindow,
) -> Statement {
    let mut read = Statement::from_sql(select);
    read.push_sql(" FROM ");
    read.push_identifier(database);
    read.push_sql(".");
    read.push_identifier(table.table);
    read.push_sql(" WHERE projectId ");
    projects(&mut read);
    for (comparison, at) in [(">=", window.start), ("<=", window.end)] {
        read.push_sql(&format!(" AND {} {comparison} ", table.timestamp_column));
        read.push_param(ChParamType::DateTime64, format_clickhouse_datetime64(at));
    }
    if !never_billed_names.is_empty() {
        read.push_sql(" AND name NOT IN ");
        read.push_param(
            ChParamType::ArrayString,
            array_param(never_billed_names.iter().map(ToString::to_string)),
        );
    }
    // A row of no type is a real Service's: compared as '', it is always kept.
    read.push_sql(" AND ifNull(primaryEntityType, '') NOT IN ");
    read.push_param(
        ChParamType::ArrayString,
        array_param(
            TELEMETRY_BILLING_EXCLUDED_ENTITY_TYPES
                .iter()
                .map(ToString::to_string),
        ),
    );
    read
}

/// Whether ClickHouse stopped a read because it ran into the rows, the bytes or the answer one
/// may take (`ClickhouseReadResult.getReadLimit`).
fn is_read_too_large(error: &ClickHouseError) -> bool {
    let message = error.to_string();
    ["TOO_MANY_ROWS", "TOO_MANY_BYTES"]
        .iter()
        .any(|name| message.contains(name))
}

impl PgBillingStore {
    /// Of a page of projects, those the report visits (`readProjectsToVisit`): the ones
    /// PostgreSQL knows have something to report, then, of the others, the ones with telemetry in
    /// the staging window. Fails when a read fails, and the pass then visits the whole page.
    pub(super) async fn projects_to_visit(
        &self,
        page: &[Uuid],
        paid_plan_ids: &[String],
        now: DateTime<Utc>,
    ) -> Result<HashSet<Uuid>, String> {
        let window = StagingWindow::at(now);
        let found: Vec<Uuid> = sqlx::query_scalar(SOMETHING_TO_REPORT_SQL)
            .bind(page)
            .bind(window.start)
            .bind(window.end)
            .bind("Manual")
            .bind(paid_plan_ids)
            .bind(now - ChronoDuration::days(NO_PAYMENT_METHOD_RECHECK_DAYS))
            .fetch_all(&self.pool)
            .await
            .map_err(billing_err_str)?;
        let mut to_visit: HashSet<Uuid> = found.into_iter().collect();

        let Some(clickhouse) = self.clickhouse.as_ref() else {
            return Ok(to_visit);
        };
        for table in BILLED_TABLES {
            let left: Vec<Uuid> = page
                .iter()
                .copied()
                .filter(|project_id| !to_visit.contains(project_id))
                .collect();
            if left.is_empty() {
                break;
            }
            let with_rows = projects_with_billed_rows(clickhouse, table, &left, window)
                .await
                .map_err(billing_err_str)?;
            to_visit.extend(with_rows);
        }
        Ok(to_visit)
    }
}

/// Of `projects`, those with a billed row of `table` in `window` (`getProjectIdsWithRows`): one
/// read of them all, or one for each, stopping at its first row, when they hold more rows than a
/// read may take. A read that fails is never taken for no telemetry.
async fn projects_with_billed_rows(
    clickhouse: &ClickHouseClient,
    table: (UsageTable, &[&str]),
    projects: &[Uuid],
    window: StagingWindow,
) -> Result<Vec<Uuid>, ClickHouseError> {
    let time_limit = QuerySettings {
        max_execution_time_secs: Some(USAGE_SCAN_MAX_EXECUTION_TIME_SECONDS),
        ..QuerySettings::default()
    };
    let at_once = projects_with_rows(
        clickhouse.database(),
        table,
        "SELECT DISTINCT projectId AS projectId",
        |read| {
            read.push_sql("IN ");
            read.push_param(
                ChParamType::ArrayString,
                array_param(projects.iter().map(Uuid::to_string)),
            );
        },
        window,
    );
    let settings = QuerySettings {
        max_rows_to_read: Some(PAGE_READ_MAX_ROWS),
        read_overflow_mode: Some(TimeoutOverflowMode::Throw),
        ..time_limit.clone()
    };
    let rows = match clickhouse
        .query_statement_json_values(&at_once, &settings)
        .await
    {
        Err(error) if is_read_too_large(&error) => {
            first_row_of_each_project(clickhouse, table, projects, window, &time_limit).await?
        }
        answer => answer?,
    };
    Ok(rows
        .iter()
        .filter_map(|row| Uuid::parse_str(row.get("projectId")?.as_str()?).ok())
        .collect())
}

/// The ids of the projects with a row, each project asked on its own (`readFirstRows`).
async fn first_row_of_each_project(
    clickhouse: &ClickHouseClient,
    table: (UsageTable, &[&str]),
    projects: &[Uuid],
    window: StagingWindow,
    settings: &QuerySettings,
) -> Result<Vec<Value>, ClickHouseError> {
    let mut rows = Vec::new();
    for batch in projects.chunks(FIRST_ROW_READS_PER_STATEMENT) {
        let mut statement = Statement::from_sql("SELECT projectId FROM (");
        for (index, project_id) in batch.iter().enumerate() {
            statement.push_sql(if index == 0 { "(" } else { " UNION ALL (" });
            statement.append(&projects_with_rows(
                clickhouse.database(),
                table,
                "SELECT projectId AS projectId",
                |read| {
                    read.push_sql("= ");
                    read.push_param(ChParamType::String, project_id.to_string());
                },
                window,
            ));
            statement.push_sql(" LIMIT 1)");
        }
        statement.push_sql(")");
        rows.extend(
            clickhouse
                .query_statement_json_values(&statement, settings)
                .await?,
        );
    }
    Ok(rows)
}
