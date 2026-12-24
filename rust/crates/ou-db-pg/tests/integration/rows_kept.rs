//! What a delete by query leaves of a state timeline, over PostgreSQL: each record's current row
//! and, of a status timeline, every row a page of the last 90 days draws (Node's
//! `StateTimelineRowsKeptPostgres`).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::rows_kept::{RowsKept, KEPT_STATUS_HISTORY_DAYS, ROWS_KEPT};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, DeleteBy, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::TestPgDatabase;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: Uuid = Uuid::from_u128(0x5b4d_1f00_0000_4000_8000_0000_0000_0001);

struct Timelines {
    _database: TestPgDatabase,
    pool: PgPool,
    service: PgService,
}

async fn start() -> Fallible<Option<Timelines>> {
    let Some((database, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor, PgServiceConfig::default());
    Ok(Some(Timelines {
        _database: database,
        pool,
        service,
    }))
}

fn table_of(kept: &RowsKept) -> Fallible<&'static PgTableDescriptor> {
    find_table(kept.table).ok_or_else(|| format!("no table {}", kept.table).into())
}

/// The column that names the state a row of `kept` is of.
fn state_column(kept: &RowsKept) -> &'static str {
    match kept.table {
        "IncidentStateTimeline" | "IncidentEpisodeStateTimeline" => "incidentStateId",
        "AlertStateTimeline" | "AlertEpisodeStateTimeline" => "alertStateId",
        "ScheduledMaintenanceStateTimeline" => "scheduledMaintenanceStateId",
        _ => "monitorStatusId",
    }
}

fn days_ago(days: i64) -> DateTime<Utc> {
    Utc::now() - Duration::days(days)
}

fn query(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn older_than(days: i64) -> Value {
    json!({ "_type": "LessThan", "value": days_ago(days).to_rfc3339() })
}

impl Timelines {
    /// Adds a row of `record` that lasts from `from` to `to`, without the rows it links to: a
    /// delete reads none of them.
    async fn add(
        &self,
        kept: &RowsKept,
        record: Uuid,
        (from, to): (Option<DateTime<Utc>>, Option<DateTime<Utc>>),
    ) -> Fallible<Uuid> {
        let mut connection = self.pool.acquire().await?;
        sqlx::query("SET session_replication_role = replica")
            .execute(&mut *connection)
            .await?;
        let insert = format!(
            r#"INSERT INTO "{}" (version, "projectId", "{}", "{}", "startsAt", "endsAt", "createdAt")
               VALUES (1, $1, $2, $3, $4, $5, COALESCE($4, now())) RETURNING _id"#,
            kept.table,
            kept.parent_column,
            state_column(kept)
        );
        let id = sqlx::query_scalar(sqlx::AssertSqlSafe(insert))
            .bind(PROJECT)
            .bind(record)
            .bind(Uuid::new_v4())
            .bind(from)
            .bind(to)
            .fetch_one(&mut *connection)
            .await?;
        sqlx::query("SET session_replication_role = DEFAULT")
            .execute(&mut *connection)
            .await?;
        Ok(id)
    }

    /// Adds the rows of a record that changed `changes` days ago, from the first to the last,
    /// which is still in effect.
    async fn history(&self, kept: &RowsKept, record: Uuid, changes: &[i64]) -> Fallible<Vec<Uuid>> {
        let mut ids = Vec::new();
        for (index, &from) in changes.iter().enumerate() {
            let to = changes.get(index + 1).map(|&to| days_ago(to));
            let row = (Some(days_ago(from)), to);
            ids.push(self.add(kept, record, row).await?);
        }
        Ok(ids)
    }

    /// The rows left of `record`.
    async fn left(&self, kept: &RowsKept, record: Uuid) -> Fallible<BTreeSet<Uuid>> {
        let select = format!(
            r#"SELECT _id FROM "{}" WHERE "{}" = $1"#,
            kept.table, kept.parent_column
        );
        let ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(select))
            .bind(record)
            .fetch_all(&self.pool)
            .await?;
        Ok(ids.into_iter().collect())
    }
}

/// A delete by query of each of the seven timelines leaves what its pages draw, takes the rest,
/// and says how many it left; a row named by its id is the hooks' to judge, and OneUptime's own
/// write past every rule takes what it names.
#[tokio::test]
async fn a_delete_by_query_leaves_what_the_pages_of_a_record_draw() -> Fallible<()> {
    let Some(timelines) = start().await? else {
        return Ok(());
    };
    let service = &timelines.service;
    let root = InteractionProps::root();
    for kept in &ROWS_KEPT {
        let table = table_of(kept)?;
        let (one, other) = (Uuid::new_v4(), Uuid::new_v4());
        let of_one = timelines.history(kept, one, &[400, 300, 200, 20]).await?;
        let of_other = timelines.history(kept, other, &[400, 300]).await?;
        // What is left of a record: its current state, or its statuses since 200 days ago, the
        // one that was in effect 90 days ago first.
        let stays = if kept.keeps_history_in_effect { 2 } else { 1 };
        let of_the_record = |id: Uuid| query(json!({ kept.parent_column: id }));

        let count = |id: Uuid, props: InteractionProps| async move {
            service
                .count_rows_kept_on_delete(table, of_the_record(id), &props)
                .await
        };
        assert_eq!(count(one, root.clone()).await?, stays, "{}", kept.table);
        let deleted = service
            .delete_by(table, DeleteBy::new(of_the_record(one), root.clone()))
            .await?;
        assert_eq!(deleted, 4 - stays, "{}", kept.table);
        let newest = usize::try_from(4 - stays)?;
        assert_eq!(
            timelines.left(kept, one).await?,
            of_one[newest..].iter().copied().collect(),
            "{}",
            kept.table
        );
        assert_eq!(count(one, root.clone()).await?, stays, "{}", kept.table);
        assert_eq!(
            timelines.left(kept, other).await?.len(),
            2,
            "{}",
            kept.table
        );

        // A delete for good, as the retention job's, is held to the same rule.
        let for_good = DeleteBy::new(of_the_record(other), root.clone());
        assert_eq!(service.hard_delete_by(table, for_good).await?, 1);
        let current = of_other[1];
        assert_eq!(
            timelines.left(kept, other).await?,
            [current].into(),
            "{}",
            kept.table
        );

        // One row named by its id: nothing is left of it, and nothing is said to be.
        let by_id = query(json!({ "_id": current }));
        assert!(service.is_row_kept_on_delete(table, current).await?);
        let said = service
            .count_rows_kept_on_delete(table, by_id.clone(), &root)
            .await?;
        assert_eq!(said, 0, "{}", kept.table);
        assert_eq!(
            service
                .delete_by(table, DeleteBy::new(by_id, root.clone()))
                .await?,
            1,
            "{}",
            kept.table
        );
        // Nor from a write that passes every rule.
        let unheld = DeleteBy::new(of_the_record(one), InteractionProps::root_no_hooks());
        assert_eq!(service.delete_by(table, unheld).await?, stays);
        assert_eq!(timelines.left(kept, one).await?, BTreeSet::new());
    }

    // A table that keeps no rows is asked nothing.
    let label = find_table("Label").ok_or("the Label table")?;
    let said = service
        .count_rows_kept_on_delete(label, query(json!({ "name": "old" })), &root)
        .await?;
    assert_eq!(said, 0);
    Ok(())
}

/// The rows that stay take no place in a delete's window: one that takes 10 at a time reaches
/// every old row in the end, whatever the 30 monitors keep.
#[tokio::test]
async fn a_delete_of_ten_rows_at_a_time_reaches_every_old_row() -> Fallible<()> {
    let Some(timelines) = start().await? else {
        return Ok(());
    };
    let kept = &ROWS_KEPT[0];
    let table = table_of(kept)?;
    let mut monitors = Vec::new();
    for index in 0..30 {
        let monitor = Uuid::new_v4();
        // Three statuses long over, the one in effect 90 days ago, and the current one.
        let changes = [500 + index, 450, 400, 350, 80];
        let ids = timelines.history(kept, monitor, &changes).await?;
        monitors.push((monitor, ids));
    }
    let mut taken = Vec::new();
    while taken.last() != Some(&0) && taken.len() < 20 {
        let old = query(json!({ "startsAt": older_than(120) }));
        let mut delete = DeleteBy::new(old, InteractionProps::root());
        delete.limit = 10;
        taken.push(timelines.service.hard_delete_by(table, delete).await?);
    }
    assert_eq!(taken, [10, 10, 10, 10, 10, 10, 10, 10, 10, 0]);
    for (monitor, ids) in &monitors {
        assert_eq!(
            timelines.left(kept, *monitor).await?,
            ids[3..].iter().copied().collect()
        );
    }
    Ok(())
}

/// The rule at its boundaries, as PostgreSQL reads it.
#[tokio::test]
async fn what_stays_is_exactly_what_a_page_of_90_days_needs() -> Fallible<()> {
    let Some(timelines) = start().await? else {
        return Ok(());
    };
    // A minute, so that the oldest moment kept does not pass a row while the test runs.
    let oldest = days_ago(KEPT_STATUS_HISTORY_DAYS);
    let (before, after) = (oldest - Duration::minutes(1), oldest + Duration::minutes(1));
    let now = days_ago(0);
    let long_ago = Some(days_ago(300));
    let changed = Some(days_ago(10));
    let of_a_monitor = [
        ("over long ago", long_ago, Some(before), false),
        ("open, over since the next one", long_ago, None, false),
        (
            "in effect at the oldest moment",
            Some(before),
            Some(after),
            true,
        ),
        ("open, the next one started since", Some(after), None, true),
        ("no start", None, None, true),
        ("of no time at the last change", changed, changed, true),
        ("current", changed, None, true),
    ];
    let of_an_incident = [
        ("over", long_ago, Some(now), false),
        ("of no time at the last change", changed, changed, false),
        ("current", changed, None, true),
        ("no start", None, None, true),
    ];
    for (kept, rows) in [
        (&ROWS_KEPT[0], of_a_monitor.as_slice()),
        (&ROWS_KEPT[2], of_an_incident.as_slice()),
    ] {
        let record = Uuid::new_v4();
        let mut names = BTreeMap::new();
        for &(name, from, to, _) in rows {
            names.insert(timelines.add(kept, record, (from, to)).await?, name);
        }
        // The newest of all, and deleted before: it stays for nobody, and keeps no other.
        let gone = timelines.add(kept, record, (Some(now), None)).await?;
        let delete = format!(
            r#"UPDATE "{}" SET "deletedAt" = now() WHERE _id = $1"#,
            kept.table
        );
        sqlx::query(sqlx::AssertSqlSafe(delete))
            .bind(gone)
            .execute(&timelines.pool)
            .await?;

        let of_the_record = query(json!({ kept.parent_column: record }));
        let delete = DeleteBy::new(of_the_record, InteractionProps::root());
        let table = table_of(kept)?;
        timelines.service.hard_delete_by(table, delete).await?;
        let left = timelines.left(kept, record).await?;
        let left: BTreeSet<Option<&str>> = left.iter().map(|id| names.get(id).copied()).collect();
        let stay = rows.iter().filter(|(_, _, _, stays)| *stays);
        assert_eq!(
            left,
            stay.map(|&(name, ..)| Some(name)).collect(),
            "{}",
            kept.table
        );
    }
    Ok(())
}
