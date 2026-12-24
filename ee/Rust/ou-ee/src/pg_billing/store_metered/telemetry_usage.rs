//! A project's telemetry usage: staged as rows, charged to the payment provider, or waived.

use super::report_pass::ReportRun;
use super::*;
use std::sync::atomic::Ordering;

/// One telemetry plan of a project, as the daily report reports it.
#[derive(Clone, Copy)]
pub(super) struct TelemetryReport<'a> {
    pub(super) project_id: Uuid,
    pub(super) product: ProductType,
    /// The same product, as staging names it.
    pub(super) staged_product: UsageProduct,
    /// The live check that the project may be charged.
    pub(super) live: &'a LiveUsageAuthorization,
    /// When its telemetry starts to be billed, if that could be read.
    pub(super) billing_start: &'a Result<Option<DateTime<Utc>>, String>,
}

/// What costs come to in USD, counting only the ones above zero (`sumCostInUSD`).
fn sum_cost_usd(costs: impl Iterator<Item = f64>) -> f64 {
    costs.filter(|cost| cost.is_finite() && *cost > 0.0).sum()
}

/// What a usage report charges: the usage rows it claimed, as one usage record under its id.
pub(super) struct UsageReport {
    pub(super) id: Uuid,
    pub(super) project_id: Uuid,
    pub(super) product: ProductType,
    row_ids: Vec<Uuid>,
    /// In cents, rounded up to a whole one.
    cents: u64,
}

impl UsageReport {
    /// The report `id` that claimed `row_ids`, which cost `costs`, both in the order of the ids:
    /// the same rows always come to the same cents, whoever adds them up.
    pub(super) fn new(
        id: Uuid,
        project_id: Uuid,
        product: ProductType,
        row_ids: Vec<Uuid>,
        costs: &[f64],
    ) -> Self {
        Self {
            id,
            project_id,
            product,
            row_ids,
            cents: (sum_cost_usd(costs.iter().copied()) * 100.0).ceil() as u64,
        }
    }
}

impl PgBillingStore {
    /// Marks unreported `"TelemetryUsageBilling"` rows as reported and returns count processed
    /// (used when no Stripe provider is configured).
    /// Never marks `"TelemetryUsageBilling"` rows reported without a configured billing provider
    /// (`#14484` Finding 1); use [`Self::report_telemetry_metered_plan_with_alerts`] with a live
    /// provider so usage is reported to Stripe before being marked reported.
    pub async fn report_telemetry_metered_plan(
        &self,
        _now: DateTime<Utc>,
    ) -> Result<u64, sqlx::Error> {
        Ok(0)
    }

    /// Waives unreported `"TelemetryUsageBilling"` rows by setting `totalCostInUSD = 0`
    /// (`TelemetryUsageBillingService.waiveUnreportedUsageBilling`, `#14484` #1).
    pub async fn waive_unreported_telemetry_usage(
        &self,
        project_id: Uuid,
        product_type: Option<ProductType>,
        before: Option<DateTime<Utc>>,
    ) -> Result<u64, sqlx::Error> {
        let res = sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "totalCostInUSD" = 0, "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
                 AND ($2::text IS NULL OR "productType" = $2)
                 AND ($3::timestamptz IS NULL OR "createdAt" < $3)"#,
        )
        .bind(project_id)
        .bind(product_type.map(ProductType::as_str))
        .bind(before)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    /// Stages one daily `"TelemetryUsageBilling"` row with NOT NULL `primaryEntityId` and
    /// Node's canonical retention-prorated cost formula (`$0.10/GB * max(retention_days, 7) / 15.0`,
    /// `0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
    #[allow(clippy::too_many_arguments)]
    pub async fn stage_telemetry_usage_row(
        &self,
        project_id: Uuid,
        primary_entity_id: Uuid,
        primary_entity_type: Option<&str>,
        day_utc: &str,
        product_type: ProductType,
        retention_days: i32,
        data_ingested_in_gb: f64,
        is_billable: bool,
    ) -> Result<Uuid, sqlx::Error> {
        let effective_retention = retention_days.max(7);
        let cost_usd = calculate_telemetry_usage_cost_usd(
            data_ingested_in_gb,
            effective_retention,
            is_billable,
        );
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "TelemetryUsageBilling" (
                   _id, version, "projectId", "primaryEntityId", "primaryEntityType",
                   day, "productType", "retainTelemetryDataForDays",
                   "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider"
               )
               VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8, $9, false)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(primary_entity_id)
        .bind(primary_entity_type)
        .bind(day_utc)
        .bind(product_type.as_str())
        .bind(effective_retention)
        .bind(data_ingested_in_gb)
        .bind(cost_usd)
        .execute(&self.pool)
        .await?;
        Ok(id)
    }

    /// Stages one product's usage of a project, and charges what is unreported of it
    /// (`TelemetryMeteredPlan.reportQuantityToBillingProvider`). False when the run was made to
    /// stop before it charged it.
    pub(super) async fn report_telemetry_plan(
        &self,
        run: &ReportRun<'_>,
        report: TelemetryReport<'_>,
    ) -> Result<bool, String> {
        // Old usage is no debt of a customer who adds their first card: what was counted
        // before the project's telemetry starts to be billed is waived, and never staged.
        // Nothing is charged while it could not be waived.
        let starts_at = report.billing_start.as_ref().ok().copied().flatten();
        if let Some(starts_at) = starts_at {
            let (project_id, product) = (report.project_id, Some(report.product));
            self.waive_unreported_telemetry_usage(project_id, product, Some(starts_at))
                .await
                .map_err(billing_err_str)?;
        }
        let staged = self
            .stage_telemetry_usage(report, starts_at, run.now())
            .await;
        // The start could not be read: the days are staged, so the usage pages show them,
        // and nothing is charged until a later report reads it and waives what is before it.
        report.billing_start.as_ref().map_err(String::clone)?;
        let is_charged = self.charge_unreported_usage(run, report).await?;
        // A day that failed to stage kept none of the others from being billed.
        staged.map(|()| is_charged)
    }

    /// Stages the product's usage of every day of the past week the project sent telemetry on
    /// and has no usage row of yet, from `starts_at` on (`stageUnstagedTelemetryUsageForProject`).
    /// A day that fails is staged by the next report.
    async fn stage_telemetry_usage(
        &self,
        report: TelemetryReport<'_>,
        starts_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> Result<(), String> {
        let Some(clickhouse) = self.clickhouse.as_ref() else {
            return Ok(());
        };
        let staging = UsageStaging {
            pool: &self.pool,
            clickhouse,
        };
        let (project_id, product) = (report.project_id, report.staged_product);
        staging
            .stage_unstaged_days(project_id, product, starts_at, UsageCost::Billed, now)
            .await
            .map(|_| ())
            .map_err(billing_err_str)
    }

    /// Charges a project's unreported usage of one product, once it comes to a dollar
    /// (`reportUnreportedUsage`). False when the run was made to stop before it could.
    ///
    /// The rows are claimed first, in one statement and under a new report id. Only then is the
    /// usage written to the payment provider, with that id as its idempotency key, and only once
    /// it was answered are the rows dated. So two reports never charge the same row, and rows
    /// that are claimed and not dated tell that nobody knows whether they were charged: the
    /// next run sends their report again (`send_unanswered_reports`). A write the provider
    /// refused gives them back, for the next report to charge.
    async fn charge_unreported_usage(
        &self,
        run: &ReportRun<'_>,
        report: TelemetryReport<'_>,
    ) -> Result<bool, String> {
        let TelemetryReport {
            project_id,
            product,
            live,
            ..
        } = report;
        let unreported: Vec<(Uuid, f64)> = sqlx::query_as(
            r#"SELECT _id, "totalCostInUSD"::float8 FROM "TelemetryUsageBilling"
               WHERE "projectId" = $1 AND "productType" = $2
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(product.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(billing_err_str)?;
        // Less than a dollar waits for more, and the usage of a product with no price yet for one.
        let has_price = run.usage.billing_service.has_metered_plan_price_id(product);
        if !has_price || sum_cost_usd(unreported.iter().map(|(_, cost)| *cost)) < 1.0 {
            return Ok(true);
        }
        let subscription = self.charged_subscription(project_id).await;
        let Some(subscription_id) = subscription.map_err(billing_err_str)? else {
            return Ok(true);
        };
        // A run made to stop may be gone before it has charged what it claims.
        if run.must_stop() {
            return Ok(false);
        }
        let ids: Vec<Uuid> = unreported.iter().map(|(id, _)| *id).collect();
        let claimed = self
            .claim_telemetry_usage(project_id, &ids, run.now())
            .await;
        let (report_id, mut claimed) = claimed.map_err(billing_err_str)?;
        claimed.sort_unstable_by_key(|(id, _)| *id);
        // What this report holds: another may have claimed some of the rows meanwhile.
        let (row_ids, costs): (Vec<Uuid>, Vec<f64>) = claimed.into_iter().unzip();
        let report = UsageReport::new(report_id, project_id, product, row_ids, &costs);
        if sum_cost_usd(costs.into_iter()) < 1.0 {
            self.release_claimed_telemetry_usage(&report)
                .await
                .map_err(billing_err_str)?;
            return Ok(true);
        }

        match self
            .send_report(run, &subscription_id, &report, Some(live))
            .await
        {
            Ok(()) => Ok(true),
            Err(BillingError::UsageWriteOutcomeUnknown(message)) => {
                run.leave_unanswered();
                tracing::error!(
                    "{} usage of project {project_id} worth {} cents may or may not have been counted by the payment provider. Its {} usage row(s) stay claimed under report {report_id}, the usage record's idempotency key, and the next run sends them again under the same key, which counts them once.",
                    product.as_str(),
                    report.cents,
                    report.row_ids.len()
                );
                Err(message)
            }
            Err(err) => {
                let released = self.release_claimed_telemetry_usage(&report).await.err();
                if released.is_some() {
                    run.leave_unanswered();
                }
                Err(format_claim_release_outcome(
                    &err.to_string(),
                    released,
                    project_id,
                    report_id,
                ))
            }
        }
    }

    /// The subscription a project's usage is charged on. A cloud marketplace, or a reseller,
    /// bills the projects it brought: they have none to charge.
    pub(super) async fn charged_subscription(
        &self,
        project_id: Uuid,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT "paymentProviderMeteredSubscriptionId" FROM "Project"
               WHERE _id = $1 AND "deletedAt" IS NULL
                 AND "billingMarketplace" IS NULL
                 AND "paymentProviderPlanId" <> ''
                 AND "paymentProviderMeteredSubscriptionId" <> ''"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
    }

    /// Claims those of `ids` nobody has claimed yet for a new report: its id, and what each of
    /// its rows costs. They hold no date yet: when they were reported is known once the payment
    /// provider answers.
    async fn claim_telemetry_usage(
        &self,
        project_id: Uuid,
        ids: &[Uuid],
        now: DateTime<Utc>,
    ) -> Result<(Uuid, Vec<(Uuid, f64)>), sqlx::Error> {
        let report_id = Uuid::new_v4();
        let claimed = sqlx::query_as(
            r#"UPDATE "TelemetryUsageBilling"
               SET "isReportedToBillingProvider" = true,
                   "reportedToBillingProviderAt" = NULL,
                   "billingReportId" = $3,
                   "updatedAt" = $2
               WHERE "projectId" = $1
                 AND _id = ANY($4::uuid[])
                 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0
                 AND "deletedAt" IS NULL
               RETURNING _id, "totalCostInUSD"::float8"#,
        )
        .bind(project_id)
        .bind(now)
        .bind(report_id)
        .bind(ids)
        .fetch_all(&self.pool)
        .await?;
        Ok((report_id, claimed))
    }

    /// Writes a report's usage to the payment provider, and dates its rows once it answered. When
    /// that fails it was counted all the same, and the next run sends it again, which counts
    /// nothing twice.
    pub(super) async fn send_report(
        &self,
        run: &ReportRun<'_>,
        subscription_id: &str,
        report: &UsageReport,
        live: Option<&LiveUsageAuthorization>,
    ) -> Result<(), BillingError> {
        let idempotency_key = report.id.to_string();
        let usage = UsageWrite {
            subscription_id,
            product: report.product,
            quantity: report.cents,
            live,
            idempotency_key: Some(&idempotency_key),
        };
        run.usage.write(usage, run.now()).await?;
        let rows = report.row_ids.len() as u64;
        run.rows_charged.fetch_add(rows, Ordering::Relaxed);
        let dated = sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "reportedToBillingProviderAt" = $3, "updatedAt" = $3
               WHERE _id = ANY($1::uuid[]) AND "billingReportId" = $2"#,
        )
        .bind(&report.row_ids)
        .bind(report.id)
        .bind(run.now())
        .execute(&self.pool)
        .await;
        if let Err(err) = dated {
            run.leave_unanswered();
            tracing::warn!(
                "{METERED_REPORT_LOCK_KEY}: could not write down that the payment provider counted report {} of project {}; the next run sends it again under the same key, which counts nothing twice: {err}",
                report.id,
                report.project_id
            );
        }
        Ok(())
    }

    /// Gives back the rows of a report the payment provider did not count.
    pub(super) async fn release_claimed_telemetry_usage(
        &self,
        report: &UsageReport,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "TelemetryUsageBilling"
               SET "isReportedToBillingProvider" = false,
                   "reportedToBillingProviderAt" = NULL,
                   "billingReportId" = NULL,
                   "updatedAt" = NOW()
               WHERE "projectId" = $1
                 AND _id = ANY($2::uuid[])
                 AND "billingReportId" = $3"#,
        )
        .bind(report.project_id)
        .bind(&report.row_ids)
        .bind(report.id)
        .execute(&self.pool)
        .await
        .map(|_| ())
    }
}

/// Node's telemetry usage cost formula (`$0.10/GB` for 15-day retention, 7-day minimum,
/// `$0.0` when `is_billable` is `false`, `#14484` Findings 1 & 2).
pub fn calculate_telemetry_usage_cost_usd(
    data_ingested_in_gb: f64,
    retention_days: i32,
    is_billable: bool,
) -> f64 {
    if !is_billable || !data_ingested_in_gb.is_finite() || data_ingested_in_gb <= 0.0 {
        return 0.0;
    }
    let effective_days = f64::from(retention_days.max(7));
    data_ingested_in_gb * 0.10 * (effective_days / 15.0)
}
