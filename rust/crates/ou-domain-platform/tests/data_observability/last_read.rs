//! When a table was last read, as its page and **Unused Tables** say it. Data Security samples the
//! rows of the same tables, and the database counts that like a read by anybody else.

use crate::last_collected::{hour, shop, snapshot, Shop};
use crate::support::{run, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::data_security::content_scan::claim::claim_due_stores;
use ou_domain_platform::data_security::content_scan::findings::{
    record_failed_scan, ScanOf, FAILED,
};

impl Shop {
    /// When `orders` was last read and since when it has had no read, once a collection found
    /// that the database has counted `reads` of it.
    async fn after_reads(
        &self,
        time: u32,
        reads: u64,
    ) -> TestResult<(Option<DateTime<Utc>>, Option<DateTime<Utc>>)> {
        let mut found = snapshot(time, &["orders"], true);
        for table in &mut found.tables {
            table.read_count = Some(reads);
        }
        self.collect(found).await?;
        Ok(
            sqlx::query_as(r#"SELECT "lastReadAt", "unreadSince" FROM "DataAsset""#)
                .fetch_one(&self.pool)
                .await?,
        )
    }
}

#[tokio::test]
async fn a_scan_of_data_security_is_no_read_of_a_table() -> TestResult {
    let Some(shop) = shop().await? else {
        return Ok(());
    };
    let kind = r#"UPDATE "DataStore" SET "kind" = 'PostgreSQL'"#;
    run(&shop.pool, kind).await?;
    let unread = (None, Some(hour(10)));
    assert_eq!(shop.after_reads(10, 7).await?, unread);

    let started_at = hour(10) + Duration::minutes(30);
    let claimed = claim_due_stores(&shop.pool, 10, started_at).await?;
    assert_eq!(claimed.len(), 1);
    // The scan has read `orders`, and still reads other tables.
    assert_eq!(shop.after_reads(11, 8).await?, unread);
    let scan = ScanOf {
        project_id: shop.project,
        data_store_id: shop.store,
        started_at,
        probe_id: None,
    };
    let why = "The database closed the connection.";
    let ended_at = hour(11) + Duration::minutes(10);
    record_failed_scan(&shop.service, &shop.pool, scan, FAILED, why, None, ended_at).await;
    assert_eq!(shop.after_reads(12, 9).await?, unread);

    // No scan ran since: somebody uses it.
    let read = (Some(hour(13)), Some(hour(13)));
    assert_eq!(shop.after_reads(13, 10).await?, read);
    Ok(())
}
