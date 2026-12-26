//! A project whose marketplace purchase has ended, on its way to another purchase or to a card:
//! one change of how it is billed at a time, the purchase that ended lets go of it, and what that
//! one had not billed is charged to nobody.

use crate::cloud_marketplace_usage::report_unreleased;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::{LockRequest, Semaphore, SemaphoreError};
use sqlx::{PgConnection, PgPool};
use std::future::Future;
use std::time::Duration;
use uuid::Uuid;

/// Where the changes of how one project is billed wait for each other.
const PROJECT_LOCK_NAMESPACE: &str = "project-billing-change";

/// Does `work` while nobody else, on any of the server's pods, changes how `project_id` is billed,
/// or deletes it because its purchase ended.
pub(crate) async fn one_billing_change_at_a_time<T>(
    semaphore: &Semaphore,
    project_id: Uuid,
    work: impl Future<Output = T>,
) -> Result<T, SemaphoreError> {
    let lock = LockRequest {
        lock_timeout: Some(Duration::from_secs(60)),
        acquire_timeout: Some(Duration::from_secs(30)),
        ..LockRequest::new(PROJECT_LOCK_NAMESPACE, project_id.to_string())
    };
    let held = semaphore.lock(lock).await?;
    let done = work.await;
    report_unreleased("project billing", semaphore.release(&held).await.err());
    Ok(done)
}

/// Those of `projects` whose marketplace purchase has ended, so nobody pays for them. One that is
/// only suspended, or that another purchase pays for, is not among them.
pub(crate) async fn with_an_ended_purchase(
    pool: &PgPool,
    projects: &[Uuid],
) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "projectId" FROM "MarketplaceSubscription"
           WHERE "projectId" = ANY($1::uuid[]) AND "deletedAt" IS NULL
           GROUP BY "projectId"
           HAVING BOOL_AND(LOWER("status") IN ('cancelled', 'canceled'))"#,
    )
    .bind(projects)
    .fetch_all(pool)
    .await
}

/// A project that is to be billed in another way, held as it is until the transaction ends.
#[derive(Debug)]
pub(crate) struct ProjectToMove {
    id: Uuid,
    is_on_a_marketplace: bool,
    /// Its subscriptions at the payment provider: the plan's and the usage's.
    pub(crate) subscription_ids: Vec<String>,
    /// When its marketplace purchase ended, if no other pays for it.
    purchase_ended_at: Option<DateTime<Utc>>,
}

impl ProjectToMove {
    /// Holds the project `id`, `None` when it is gone. Its purchases first and the project second,
    /// as the news of a purchase is written, so neither waits for what the other holds.
    pub(crate) async fn hold(
        conn: &mut PgConnection,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query(
            r#"SELECT 1 FROM "MarketplaceSubscription" WHERE "projectId" = $1
               ORDER BY "_id" FOR UPDATE"#,
        )
        .bind(id)
        .execute(&mut *conn)
        .await?;
        let project: Option<(bool, Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "billingMarketplace" IS NOT NULL, "paymentProviderSubscriptionId",
                      "paymentProviderMeteredSubscriptionId"
               FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL
               FOR UPDATE"#,
        )
        .bind(id)
        .fetch_optional(&mut *conn)
        .await?;
        let Some((is_on_a_marketplace, plan, usage)) = project else {
            return Ok(None);
        };
        // Read with the project held: a purchase that was linked to it just before is among them.
        let (have_ended, last_news): (Option<bool>, Option<DateTime<Utc>>) = sqlx::query_as(
            r#"SELECT BOOL_AND(LOWER("status") IN ('cancelled', 'canceled')), MAX("updatedAt")
               FROM "MarketplaceSubscription" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_one(&mut *conn)
        .await?;
        Ok(Some(Self {
            id,
            is_on_a_marketplace,
            subscription_ids: [plan, usage].into_iter().flatten().collect(),
            purchase_ended_at: last_news
                .filter(|_| is_on_a_marketplace && have_ended == Some(true)),
        }))
    }

    /// Whether a marketplace bills it now, through a purchase that has not ended.
    pub(crate) fn is_billed_by_marketplace(&self) -> bool {
        self.is_on_a_marketplace && self.purchase_ended_at.is_none()
    }

    /// Whether the marketplace purchase that paid for it has ended, and no other pays for it.
    pub(crate) fn has_ended_purchase(&self) -> bool {
        self.purchase_ended_at.is_some()
    }

    /// The purchase that ended lets go of the project: what is still heard of it changes nothing
    /// there, and the telemetry it had not billed is charged to nobody. Whoever pays from `now` on
    /// is billed for what the project uses from then on.
    pub(crate) async fn leave_ended_purchase(
        &self,
        conn: &mut PgConnection,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "MarketplaceSubscription" SET "projectId" = NULL, "updatedAt" = NOW()
               WHERE "projectId" = $1 AND LOWER("status") IN ('cancelled', 'canceled')"#,
        )
        .bind(self.id)
        .execute(&mut *conn)
        .await?;
        let Some(ended_at) = self.purchase_ended_at else {
            return Ok(());
        };
        sqlx::query(
            r#"UPDATE "TelemetryUsageBilling" SET "totalCostInUSD" = 0, "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "isReportedToBillingProvider" = false
                 AND "totalCostInUSD" > 0 AND "deletedAt" IS NULL"#,
        )
        .bind(self.id)
        .execute(&mut *conn)
        .await?;
        // Telemetry is billed from the first whole day after this moment. None is taken once a
        // purchase has ended, so all of today's comes after `now`, unless it ended only today.
        let starts_at = ended_at.clamp(now - ChronoDuration::days(1), now);
        sqlx::query(r#"UPDATE "Project" SET "meteredBillingStartsAt" = $2 WHERE "_id" = $1"#)
            .bind(self.id)
            .bind(starts_at)
            .execute(&mut *conn)
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cloud_marketplace_adapters::PurchaseStatus;
    use crate::cloud_marketplace_usage::write_purchase;
    use crate::plan_change_notices::SubscriptionNotices;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A marketplace is asked about a purchase that pays for a project. Where the project has left
    /// the purchase by the time the answer is written down, the answer changes the purchase alone.
    #[tokio::test]
    async fn news_of_a_purchase_change_nothing_for_a_project_that_has_left_it() -> TestResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let [project, old, new] = [(); 3].map(|()| Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug, "billingMarketplace",
                   "paymentProviderSubscriptionStatus")
               VALUES ($1, 1, 'Acme', 'acme', 'AWS', 'canceled')"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        for (id, status, paid_for) in [(old, "Cancelled", Some(project)), (new, "Active", None)] {
            sqlx::query(
                r#"INSERT INTO "MarketplaceSubscription" (_id, version, marketplace,
                       "externalSubscriptionId", status, "projectId")
                   VALUES ($1, 1, 'AWS', $1::text, $2, $3)"#,
            )
            .bind(id)
            .bind(status)
            .bind(paid_for)
            .execute(&pool)
            .await?;
        }
        let mut tx = pool.begin().await?;
        let held = ProjectToMove::hold(&mut tx, project).await?.ok_or("held")?;
        assert!(held.has_ended_purchase() && !held.is_billed_by_marketplace());
        held.leave_ended_purchase(&mut tx, Utc::now()).await?;
        tx.commit().await?;
        let linked = r#"UPDATE "MarketplaceSubscription" SET "projectId" = $2 WHERE _id = $1"#;
        let linked = sqlx::query(linked).bind(new).bind(project);
        linked.execute(&pool).await?;

        let notices = SubscriptionNotices::default();
        for (purchase, news, status) in [
            (old, PurchaseStatus::Active, "canceled"),
            (new, PurchaseStatus::Active, "active"),
            (old, PurchaseStatus::Cancelled, "active"),
            (new, PurchaseStatus::Suspended, "unpaid"),
        ] {
            let said =
                r#"UPDATE "MarketplaceSubscription" SET "externalState" = $2 WHERE _id = $1"#;
            let said = sqlx::query(said).bind(purchase).bind(news.as_str());
            write_purchase(&pool, &notices, purchase, said, Some((project, news))).await?;
            let written: (String, String) = sqlx::query_as(
                r#"SELECT p."paymentProviderSubscriptionStatus", m."externalState"
                   FROM "Project" p, "MarketplaceSubscription" m WHERE m._id = $1"#,
            )
            .bind(purchase)
            .fetch_one(&pool)
            .await?;
            assert_eq!(written, (status.to_string(), news.as_str().to_string()));
        }
        Ok(())
    }
}
