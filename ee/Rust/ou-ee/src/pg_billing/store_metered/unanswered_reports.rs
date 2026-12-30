//! Usage reports the payment provider never answered, sent again.
//!
//! A report claims its usage rows before it is sent, and dates them once the provider has
//! answered. Rows that are claimed and not dated are of a report whose server died meanwhile, or
//! whose answer never came: nobody knows whether it was counted. The next run sends it again
//! under its own id, which the provider counts once, so it is charged exactly once.
//!
//! The provider forgets an id after a while and would count it again. A report that old stays
//! claimed, and the log names it for somebody to look up.

use super::report_pass::ReportRun;
use super::telemetry_usage::UsageReport;
use super::*;
use futures::stream::{self, StreamExt};

/// How long a report is sent again for: Stripe keeps an idempotency key for 24 hours at least.
const SENT_AGAIN_FOR_HOURS: i64 = 23;

/// A report whose rows are claimed and not dated: its id, project and product, when it was
/// claimed, and its rows with what each of them costs.
type UnansweredReport = (Uuid, Uuid, String, DateTime<Utc>, Vec<Uuid>, Vec<f64>);

const UNANSWERED_REPORTS_SQL: &str = r#"SELECT "billingReportId", "projectId", "productType",
        MIN("updatedAt") AS claimed_at,
        ARRAY_AGG(_id ORDER BY _id), ARRAY_AGG("totalCostInUSD"::float8 ORDER BY _id)
    FROM "TelemetryUsageBilling"
    WHERE "isReportedToBillingProvider" = true AND "reportedToBillingProviderAt" IS NULL
      AND "billingReportId" IS NOT NULL AND "deletedAt" IS NULL
    GROUP BY "billingReportId", "projectId", "productType"
    ORDER BY claimed_at, "billingReportId""#;

impl PgBillingStore {
    /// Sends the reports the payment provider never answered again, before the run claims any
    /// usage of its own. The run remembers when one is left for a later run.
    pub(super) async fn send_unanswered_reports(&self, run: &ReportRun<'_>) {
        let unanswered: Vec<UnansweredReport> = match sqlx::query_as(UNANSWERED_REPORTS_SQL)
            .fetch_all(&self.pool)
            .await
        {
            Ok(unanswered) => unanswered,
            Err(err) => {
                run.leave_unanswered();
                log_billing_error(&format!(
                    "{METERED_REPORT_LOCK_KEY}: could not read which usage reports the payment provider never answered; the next run looks again: {err}"
                ));
                return;
            }
        };
        stream::iter(unanswered)
            .for_each_concurrent(run.concurrency(), |report| async move {
                if run.may_start_project() {
                    self.send_unanswered_report(run, report).await;
                } else {
                    run.leave_unanswered();
                }
            })
            .await;
    }

    /// Sends one report again under its id, for the amount it was first sent for. Only the
    /// provider's refusal of the usage itself gives its rows back: whatever else keeps it from
    /// being sent does not say what became of it the first time.
    async fn send_unanswered_report(&self, run: &ReportRun<'_>, unanswered: UnansweredReport) {
        let (id, project_id, product, claimed_at, row_ids, costs) = unanswered;
        let sent_again_until = claimed_at + ChronoDuration::hours(SENT_AGAIN_FOR_HOURS);
        let Some(product) = ProductType::parse(&product).filter(|_| run.now() < sent_again_until)
        else {
            log_billing_error(&format!(
                "{METERED_REPORT_LOCK_KEY}: the payment provider never answered report {id} of {product} usage of project {project_id}, claimed at {claimed_at}, and it may have forgotten that id by now, so the report is not sent again. Look up the usage record with this idempotency key there. If it was counted, set \"reportedToBillingProviderAt\" of the report's TelemetryUsageBilling rows (\"billingReportId\"); if not, set their \"isReportedToBillingProvider\" to false."
            ));
            return;
        };
        let report = UsageReport::new(id, project_id, product, row_ids, &costs);
        let sent = match self.charged_subscription(project_id).await {
            Ok(Some(subscription)) => self.send_report(run, &subscription, &report, None).await,
            Ok(None) => Err(BillingError::BadData(
                "the project has no subscription to charge".to_string(),
            )),
            Err(err) => Err(pg_billing_err(err)),
        };
        let err = match sent {
            Ok(()) => return,
            Err(err) => err,
        };
        let not_counted = matches!(err, BillingError::UsageWriteRefused { .. });
        let mut why = err.to_string();
        if not_counted {
            let released = self.release_claimed_telemetry_usage(&report).await.err();
            if released.is_none() {
                tracing::warn!(
                    "{METERED_REPORT_LOCK_KEY}: the payment provider refused report {id} of project {project_id}, which was sent again; its usage is reported anew: {why}"
                );
                return;
            }
            why = format_claim_release_outcome(&why, released, project_id, id);
        }
        run.leave_unanswered();
        tracing::warn!(
            "{METERED_REPORT_LOCK_KEY}: report {id} of {} usage of project {project_id}, which the payment provider never answered, could not be sent again; the next run tries until {sent_again_until}: {why}",
            product.as_str()
        );
    }
}
