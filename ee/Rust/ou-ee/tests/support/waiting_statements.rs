//! Holds a test until the database is where the test needs it.

use sqlx::PgPool;
use std::time::Duration;

/// Until `count` statements wait for what other transactions hold.
pub async fn until_statements_wait(
    pool: &PgPool,
    count: i64,
) -> Result<(), Box<dyn std::error::Error>> {
    let wait = r#"SELECT count(*) >= $1 FROM pg_stat_activity
        WHERE datname = current_database() AND wait_event_type = 'Lock'"#;
    for _ in 0..1000 {
        if sqlx::query_scalar(wait).bind(count).fetch_one(pool).await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err(format!("fewer than {count} statements wait").into())
}
