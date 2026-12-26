//! A process that takes in data records that OneUptime is receiving, and
//! only while it can store what it is sent, until it begins to shut down
//! (#2825): the gaps in that record are what no monitor, probe or Runner is
//! marked down for.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use ou_db_pg::testing::fresh_pool;
use ou_monitor::receiving_coverage::{record_receiving_heartbeat_at, ReceivingCoverage};
use ou_monitor::receiving_heartbeat::keep_receiving_record;
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

async fn periods(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT COUNT(*) FROM "InstanceReceivingPeriod""#)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_process_records_that_it_receives_only_while_it_can_store() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    // OneUptime received until an hour and a half ago, then was down.
    let now = chrono::Utc::now();
    record_receiving_heartbeat_at(&pool, now - chrono::Duration::minutes(90)).await?;

    // ClickHouse does not answer: the process does not vouch.
    let asked = Arc::new(AtomicBool::new(false));
    let out_of_reach = {
        let (asked, pool) = (Arc::clone(&asked), pool.clone());
        tokio::spawn(keep_receiving_record(
            pool,
            move || {
                asked.store(true, Ordering::SeqCst);
                std::future::ready(false)
            },
            tokio::time::sleep(Duration::from_millis(500)),
        ))
    };
    out_of_reach.await?;
    assert!(asked.load(Ordering::SeqCst), "it asks before it vouches");
    assert_eq!(periods(&pool).await?, 1);

    // It can: a new stretch starts at once, and the time before is a gap.
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let receiving = tokio::spawn(keep_receiving_record(
        pool.clone(),
        || std::future::ready(true),
        async move {
            let _ = stopped.await;
        },
    ));
    for _ in 0..200 {
        if periods(&pool).await? == 2 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(periods(&pool).await?, 2);
    let gaps = ReceivingCoverage::new(pool.clone())
        .get_gaps(now - chrono::Duration::hours(2), now, chrono::Utc::now())
        .await?;
    let down: i64 = gaps
        .iter()
        .map(|gap| (gap.ends_at - gap.starts_at).num_minutes())
        .sum();
    assert!((89..=93).contains(&down), "{gaps:?}");

    // It begins to shut down: it stops vouching, and the task ends.
    stop.send(()).map_err(|()| "still receiving")?;
    tokio::time::timeout(Duration::from_secs(5), receiving).await??;
    Ok(())
}
