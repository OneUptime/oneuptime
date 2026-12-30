//! `MonitorIngest` waits in parts, one for each kind of report (`incoming-email`). Its workers
//! take them all, so whoever counts, lists or clears the jobs of a queue means its parts too.

/// The queue that waits in parts.
const QUEUE_IN_PARTS: &str = "MonitorIngest";

/// [`queue_of`] of the column `"queue"`, for a statement that counts or picks jobs by queue.
pub const QUEUE_OF_SQL: &str =
    r#"CASE WHEN ascii("queue") BETWEEN 97 AND 122 THEN 'MonitorIngest' ELSE "queue" END"#;

/// The queue whose workers take the jobs that are kept under `name`. A part's name begins with a
/// small letter, a queue's with a capital one.
pub fn queue_of(name: &str) -> &str {
    if name.starts_with(|first: char| first.is_ascii_lowercase()) {
        QUEUE_IN_PARTS
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAMES: [(&str, &str); 6] = [
        ("incoming-email", "MonitorIngest"),
        ("probe-offline-report", "MonitorIngest"),
        ("MonitorIngest", "MonitorIngest"),
        ("WorkerCritical", "WorkerCritical"),
        ("Zone", "Zone"),
        ("", ""),
    ];

    #[test]
    fn the_parts_of_monitor_ingest_are_that_queue() {
        for (name, queue) in NAMES {
            assert_eq!(queue_of(name), queue, "{name:?}");
        }
    }

    #[tokio::test]
    async fn the_database_says_the_same() -> Result<(), Box<dyn std::error::Error>> {
        let db = ou_testkit::or_skip!(ou_testkit::TestPgDatabase::create_empty().await?);
        let pool = db.connect().await?;
        let names: Vec<String> = NAMES.iter().map(|(name, _)| name.to_string()).collect();
        let said: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "queue", {QUEUE_OF_SQL} FROM unnest($1::text[]) AS kept("queue")"#
        )))
        .bind(&names)
        .fetch_all(&pool)
        .await?;
        assert_eq!(said.len(), NAMES.len());
        for (name, queue) in said {
            assert_eq!(queue_of(&name), queue, "{name:?}");
        }
        Ok(())
    }
}
