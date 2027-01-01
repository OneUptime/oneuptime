//! Lists of things that are worked one after the other, in the order they came.
//!
//! Each thing waits in its list (`ou_job_list_items`) until it is done, and each list has a job
//! on its queue that works through it. Of a list's jobs one runs at a time, on whichever server
//! ([`EnqueueJob::waiting_dedup_key`]), and no list waits for another. What a worker took and did
//! not finish, because it failed or its server stopped, is still the first of its list.

use crate::{EnqueueJob, JobError, PgJobQueue, JOBS_NOTIFY_CHANNEL};
use chrono::{DateTime, Utc};
use ou_runtime::app_metrics::worker::{count_enqueue, Enqueued};
use ou_runtime::own_telemetry::with_queueing_trace;
use ou_wire::read_stored_json;
use serde_json::{json, Value};
use sqlx::Row;
use std::borrow::Cow;
use std::time::Duration;

/// How often a list's job is tried before it is given up. The list outlives it: it gets another
/// job with its next item, and from [`PgJobQueue::queue_lists_left`].
const LIST_JOB_ATTEMPTS: i32 = 5;

/// What to put at the end of a list.
#[derive(Debug, Clone, PartialEq)]
pub struct ListItems {
    /// Which list: at most 200 characters.
    pub list: String,
    /// Oldest first.
    pub items: Vec<Value>,
}

/// An item a worker took: the first of its list until it is removed.
#[derive(Debug, Clone, PartialEq)]
pub struct ListItem {
    /// Its id in `ou_job_list_items`.
    pub id: i64,
    /// What was put in the list.
    pub payload: Value,
    /// How many times it was taken, this time included.
    pub attempts: i32,
    /// When it was put in the list.
    pub created_at: DateTime<Utc>,
}

/// What is first in a list.
#[derive(Debug, Clone, PartialEq)]
pub enum FirstInList {
    /// Nothing: the list is worked off.
    Nothing,
    /// An item that is tried again, but not for this long.
    NotYet(Duration),
    /// An item, taken.
    Taken(ListItem),
}

/// The job that works through `list` of `queue`, due in `delay`.
pub fn list_job(queue: &str, list: &str, delay: Duration) -> EnqueueJob {
    EnqueueJob {
        max_attempts: LIST_JOB_ATTEMPTS,
        delay,
        waiting_dedup_key: Some(list.to_string()),
        ..EnqueueJob::new(queue, json!({ "list": list }))
    }
}

/// The list a job of [`list_job`] works through.
pub fn list_of_job(payload: &Value) -> Option<&str> {
    payload.get("list").and_then(Value::as_str)
}

/// The lists' table and the statement that makes it. The payload is kept as text: `jsonb` refuses
/// a text with a zero character in it.
pub(crate) const TABLE: (&str, &str) = (
    "ou_job_list_items",
    r#"CREATE TABLE IF NOT EXISTS "ou_job_list_items" (
        "id" BIGSERIAL PRIMARY KEY NOT NULL,
        "queue" VARCHAR(100) NOT NULL,
        "list" VARCHAR(200) NOT NULL,
        "payload" TEXT NOT NULL,
        "attempts" INT4 NOT NULL DEFAULT 0,
        "not_before" TIMESTAMPTZ NULL,
        "created_at" TIMESTAMPTZ NOT NULL DEFAULT NOW()
    )"#,
);

/// Its index, by which a list is read in order.
pub(crate) const INDEX: (&str, &str) = (
    "idx_ou_job_list_items_in_order",
    r#"CREATE INDEX IF NOT EXISTS idx_ou_job_list_items_in_order
        ON "ou_job_list_items" ("queue", "list", "id")"#,
);

impl PgJobQueue {
    /// Puts items at the end of their lists of `queue` and queues each list's job, all of it or
    /// nothing. A list keeps its newest `most` items: answers how many of the oldest each list
    /// lost, for those that lost any.
    pub async fn push_to_lists(
        &self,
        queue: &str,
        lists: &[ListItems],
        most: u32,
    ) -> Result<Vec<(String, u64)>, JobError> {
        let mut lists: Vec<&ListItems> =
            lists.iter().filter(|list| !list.items.is_empty()).collect();
        if lists.is_empty() {
            return Ok(Vec::new());
        }
        // Always in the same order, so that two servers that push to the same lists at the same
        // time wait for each other, and not each for the other.
        lists.sort_by(|a, b| a.list.cmp(&b.list));
        let pushed = self.push_sorted(queue, &lists, most).await;
        match &pushed {
            Ok((queued, _)) => queued.iter().for_each(|is_new| {
                count_enqueue(
                    queue,
                    if *is_new {
                        Enqueued::Enqueued
                    } else {
                        Enqueued::Deduplicated
                    },
                );
            }),
            Err(_) => count_enqueue(queue, Enqueued::Error),
        }
        Ok(pushed?.1)
    }

    /// Which of the lists' jobs are new, and what each list lost.
    async fn push_sorted(
        &self,
        queue: &str,
        lists: &[&ListItems],
        most: u32,
    ) -> Result<(Vec<bool>, Vec<(String, u64)>), sqlx::Error> {
        let mut names: Vec<&str> = lists.iter().map(|list| list.list.as_str()).collect();
        names.dedup();
        let (mut item_lists, mut payloads) = (Vec::new(), Vec::new());
        for list in lists {
            for item in &list.items {
                item_lists.push(list.list.as_str());
                payloads.push(item.to_string());
            }
        }

        let mut tx = self.pool.begin().await?;
        // The jobs come first: whoever pushes to the same list waits for this row until the items
        // below are stored, so a list's ids are in the order in which its items can be read.
        let queued: Vec<bool> = sqlx::query_scalar(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "max_attempts", "waiting_dedup_key")
               SELECT $1, $4 || jsonb_build_object('list', "list"), $3, "list"
               FROM unnest($2::text[]) WITH ORDINALITY AS "lists"("list", "at")
               ORDER BY "at"
               ON CONFLICT ("queue", "waiting_dedup_key")
               WHERE "waiting_dedup_key" IS NOT NULL AND "status" = 'queued'
               DO UPDATE SET
                   "available_at" = LEAST("ou_jobs"."available_at", EXCLUDED."available_at"),
                   "updated_at" = NOW()
               RETURNING (xmax = 0)"#,
        )
        .bind(queue)
        .bind(&names)
        .bind(LIST_JOB_ATTEMPTS)
        // Which trace queued the list's job: the first of those whose items it holds.
        .bind(&*with_queueing_trace(Cow::Owned(json!({}))))
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query(
            r#"INSERT INTO "ou_job_list_items" ("queue", "list", "payload")
               SELECT $1, "list", "payload"
               FROM unnest($2::text[], $3::text[]) WITH ORDINALITY AS "items"("list", "payload", "at")
               ORDER BY "at""#,
        )
        .bind(queue)
        .bind(&item_lists)
        .bind(&payloads)
        .execute(&mut *tx)
        .await?;
        let lost: Vec<(String, i64)> = sqlx::query_as(
            r#"WITH "too_old" AS (
                   SELECT "lists"."list", "last"."id"
                   FROM unnest($2::text[]) AS "lists"("list")
                   CROSS JOIN LATERAL (
                       SELECT i."id" FROM "ou_job_list_items" i
                       WHERE i."queue" = $1 AND i."list" = "lists"."list"
                       ORDER BY i."id" DESC
                       OFFSET $3 LIMIT 1
                   ) "last"
               ),
               "lost" AS (
                   DELETE FROM "ou_job_list_items" i
                   USING "too_old" t
                   WHERE i."queue" = $1 AND i."list" = t."list" AND i."id" <= t."id"
                   RETURNING i."list"
               )
               SELECT "list", COUNT(*) FROM "lost" GROUP BY "list" ORDER BY "list""#,
        )
        .bind(queue)
        .bind(&names)
        .bind(i64::from(most))
        .fetch_all(&mut *tx)
        .await?;
        sqlx::query("SELECT pg_notify($1, $2)")
            .bind(JOBS_NOTIFY_CHANNEL)
            .bind(queue)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        let lost = lost
            .into_iter()
            .map(|(list, count)| (list, u64::try_from(count).unwrap_or(0)))
            .collect();
        Ok((queued, lost))
    }

    /// Of the item that [`Self::take_first_in_list`] would take now, how many bytes it has and the
    /// first `letters` of its text: a worker that needs memory for a large one waits for it first.
    /// None when it would take none.
    pub async fn look_at_first_in_list(
        &self,
        queue: &str,
        list: &str,
        letters: i32,
    ) -> Result<Option<(usize, String)>, JobError> {
        let first: Option<(i32, String)> = sqlx::query_as(
            r#"SELECT octet_length("payload"), left("payload", $3)
               FROM (
                   SELECT "payload", "not_before" FROM "ou_job_list_items"
                   WHERE "queue" = $1 AND "list" = $2
                   ORDER BY "id"
                   LIMIT 1
               ) AS "first"
               WHERE "not_before" IS NULL OR "not_before" <= NOW()"#,
        )
        .bind(queue)
        .bind(list)
        .bind(letters)
        .fetch_optional(&self.pool)
        .await?;
        Ok(first.map(|(length, start)| (usize::try_from(length).unwrap_or(0), start)))
    }

    /// Takes the first item of `list`, counting the attempt before it is made, so that an item
    /// that ends its server is not tried for ever.
    pub async fn take_first_in_list(
        &self,
        queue: &str,
        list: &str,
    ) -> Result<FirstInList, JobError> {
        let row = sqlx::query(
            r#"WITH "first" AS (
                   SELECT "id",
                          GREATEST(EXTRACT(EPOCH FROM "not_before" - NOW()), 0)::float8 AS "wait"
                   FROM "ou_job_list_items"
                   WHERE "queue" = $1 AND "list" = $2
                   ORDER BY "id"
                   LIMIT 1
               ),
               "taken" AS (
                   UPDATE "ou_job_list_items" i
                   SET "attempts" = i."attempts" + 1
                   FROM "first" f
                   WHERE i."id" = f."id" AND COALESCE(f."wait", 0) = 0
                   RETURNING i."id", i."payload", i."attempts", i."created_at"
               )
               SELECT f."id", COALESCE(f."wait", 0) AS "wait",
                      t."payload", t."attempts", t."created_at"
               FROM "first" f LEFT JOIN "taken" t ON t."id" = f."id""#,
        )
        .bind(queue)
        .bind(list)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(FirstInList::Nothing);
        };
        let id: i64 = row.try_get("id")?;
        let Some(payload) = row.try_get::<Option<String>, _>("payload")? else {
            let wait: f64 = row.try_get("wait")?;
            return Ok(FirstInList::NotYet(
                Duration::try_from_secs_f64(wait).unwrap_or_default(),
            ));
        };
        Ok(FirstInList::Taken(ListItem {
            id,
            payload: read_stored_json(&payload)
                .map_err(|source| JobError::Payload { job_id: id, source })?,
            attempts: row.try_get("attempts")?,
            created_at: row.try_get("created_at")?,
        }))
    }

    /// All items of `list`, the oldest first, none of them taken, each with how long it is not to
    /// be tried yet: for a list whose items do not wait for each other. An item that is no JSON is
    /// there as `Null`.
    pub async fn items_of_list(
        &self,
        queue: &str,
        list: &str,
    ) -> Result<Vec<(ListItem, Duration)>, JobError> {
        let rows = sqlx::query(
            r#"SELECT "id", "payload", "attempts", "created_at",
                      COALESCE(GREATEST(EXTRACT(EPOCH FROM "not_before" - NOW()), 0), 0)::float8
                          AS "wait"
               FROM "ou_job_list_items"
               WHERE "queue" = $1 AND "list" = $2
               ORDER BY "id""#,
        )
        .bind(queue)
        .bind(list)
        .fetch_all(&self.pool)
        .await?;
        let mut items = Vec::with_capacity(rows.len());
        for row in &rows {
            let (id, payload): (i64, String) = (row.try_get("id")?, row.try_get("payload")?);
            let payload = read_stored_json(&payload).unwrap_or_else(|error| {
                tracing::error!(%error, "The item {id} of the list {list} of {queue} is no JSON");
                Value::Null
            });
            let wait: f64 = row.try_get("wait")?;
            let item = ListItem {
                id,
                payload,
                attempts: row.try_get("attempts")?,
                created_at: row.try_get("created_at")?,
            };
            items.push((item, Duration::try_from_secs_f64(wait).unwrap_or_default()));
        }
        Ok(items)
    }

    /// Whether anything is in `list`.
    pub async fn has_items_in_list(&self, queue: &str, list: &str) -> Result<bool, JobError> {
        let has_items = sqlx::query_scalar(
            r#"SELECT EXISTS (
                   SELECT 1 FROM "ou_job_list_items" WHERE "queue" = $1 AND "list" = $2
               )"#,
        )
        .bind(queue)
        .bind(list)
        .fetch_one(&self.pool)
        .await?;
        Ok(has_items)
    }

    /// Counts a try of an item that [`Self::items_of_list`] found, before it is made, as
    /// [`Self::take_first_in_list`] does: how many times it was tried now. None when it is gone.
    pub async fn count_try_in_list(&self, item_id: i64) -> Result<Option<i32>, JobError> {
        let attempts = sqlx::query_scalar(
            r#"UPDATE "ou_job_list_items" SET "attempts" = "attempts" + 1 WHERE "id" = $1
               RETURNING "attempts""#,
        )
        .bind(item_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(attempts)
    }

    /// Removes an item that is done, or given up, from its list.
    pub async fn remove_from_list(&self, item_id: i64) -> Result<(), JobError> {
        sqlx::query(r#"DELETE FROM "ou_job_list_items" WHERE "id" = $1"#)
            .bind(item_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Leaves an item first in its list, to be taken again after `wait`: what is left to do of it
    /// is `payload`, and it was taken `attempts` times.
    pub async fn try_again_in_list(
        &self,
        item_id: i64,
        payload: &Value,
        attempts: i32,
        wait: Duration,
    ) -> Result<(), JobError> {
        sqlx::query(
            r#"UPDATE "ou_job_list_items"
               SET "payload" = $2, "attempts" = $3,
                   "not_before" = NOW() + make_interval(secs => $4)
               WHERE "id" = $1"#,
        )
        .bind(item_id)
        .bind(payload.to_string())
        .bind(attempts)
        .bind(wait.as_secs_f64())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Queues the job of each list of `queue` that has items and no job any more: the job ran out
    /// of attempts, or somebody removed it. Answers how many.
    pub async fn queue_lists_left(&self, queue: &str) -> Result<u64, JobError> {
        let queued = sqlx::query(
            r#"INSERT INTO "ou_jobs" ("queue", "payload", "max_attempts", "waiting_dedup_key")
               SELECT $1, jsonb_build_object('list', l."list"), $2, l."list"
               FROM (SELECT DISTINCT "list" FROM "ou_job_list_items" WHERE "queue" = $1) l
               WHERE NOT EXISTS (
                         SELECT 1 FROM "ou_jobs" j
                         WHERE j."queue" = $1 AND j."waiting_dedup_key" = l."list"
                           AND j."status" = 'queued'
                     )
                 AND NOT EXISTS (
                         SELECT 1 FROM "ou_jobs" j
                         WHERE j."queue" = $1 AND j."waiting_dedup_key" = l."list"
                           AND j."status" = 'running'
                     )
               ON CONFLICT DO NOTHING"#,
        )
        .bind(queue)
        .bind(LIST_JOB_ATTEMPTS)
        .execute(&self.pool)
        .await?
        .rows_affected();
        if queued > 0 {
            sqlx::query("SELECT pg_notify($1, $2)")
                .bind(JOBS_NOTIFY_CHANNEL)
                .bind(queue)
                .execute(&self.pool)
                .await?;
        }
        Ok(queued)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

    const QUEUE: &str = "ordered";
    const LEASE: Duration = Duration::from_secs(30);

    fn items(list: &str, items: &[&str]) -> ListItems {
        ListItems {
            list: list.to_string(),
            items: items.iter().map(|item| json!(item)).collect(),
        }
    }

    async fn queue() -> TestResult<Option<(ou_testkit::TestPgDatabase, PgJobQueue)>> {
        let Some(db) = ou_testkit::TestPgDatabase::create_empty().await? else {
            return Ok(None);
        };
        let queue = PgJobQueue::new(db.connect().await?);
        queue.ensure_schema().await?;
        Ok(Some((db, queue)))
    }

    /// The next item of `list`, removed as done.
    async fn next(queue: &PgJobQueue, list: &str) -> TestResult<Option<Value>> {
        match queue.take_first_in_list(QUEUE, list).await? {
            FirstInList::Taken(item) => {
                queue.remove_from_list(item.id).await?;
                Ok(Some(item.payload))
            }
            FirstInList::Nothing => Ok(None),
            FirstInList::NotYet(wait) => Err(format!("due in {wait:?}").into()),
        }
    }

    /// A list is worked by one job at a time, in the order its items came, and what came while
    /// the job ran is worked by the job after it; the other list's job does not wait for either.
    #[tokio::test]
    async fn a_list_is_worked_in_order_by_one_job_at_a_time() -> TestResult {
        let (_db, queue) = ou_testkit::or_skip!(queue().await?);
        let lost = queue
            .push_to_lists(
                QUEUE,
                &[items("b", &["b1"]), items("a", &["a1", "a2 \u{0} zero"])],
                100,
            )
            .await?;
        assert_eq!(lost, []);
        let first = queue
            .claim_next(QUEUE, "one", LEASE)
            .await?
            .ok_or("a job")?;
        let second = queue
            .claim_next(QUEUE, "two", LEASE)
            .await?
            .ok_or("a job")?;
        assert_eq!(list_of_job(&first.payload), Some("a"));
        assert_eq!(list_of_job(&second.payload), Some("b"));

        queue
            .push_to_lists(QUEUE, &[items("a", &["a3"])], 100)
            .await?;
        queue
            .push_to_lists(QUEUE, &[items("a", &["a4"])], 100)
            .await?;
        assert_eq!(
            queue.claim_next(QUEUE, "two", LEASE).await?,
            None,
            "the job of a list waits for the one that runs"
        );
        assert_eq!(next(&queue, "a").await?, Some(json!("a1")));
        assert!(queue.ack(first.id, "one").await?);

        let after = queue
            .claim_next(QUEUE, "two", LEASE)
            .await?
            .ok_or("a job")?;
        assert_eq!(list_of_job(&after.payload), Some("a"));
        for expected in ["a2 \u{0} zero", "a3", "a4"] {
            assert_eq!(next(&queue, "a").await?, Some(json!(expected)));
        }
        assert_eq!(next(&queue, "a").await?, None);
        assert!(queue.ack(after.id, "two").await?);
        assert_eq!(queue.claim_next(QUEUE, "one", LEASE).await?, None);
        Ok(())
    }

    /// An item that is tried again stays first and counts what it was tried; nothing after it is
    /// taken before it is due. The next one can be looked at without taking it.
    #[tokio::test]
    async fn an_item_tried_again_keeps_its_place() -> TestResult {
        let (_db, queue) = ou_testkit::or_skip!(queue().await?);
        let looked_at = || queue.look_at_first_in_list(QUEUE, "a", 3);
        assert_eq!(looked_at().await?, None);
        queue
            .push_to_lists(QUEUE, &[items("a", &["one", "two"])], 100)
            .await?;
        assert_eq!(looked_at().await?, Some((5, r#""on"#.to_string())));
        let FirstInList::Taken(item) = queue.take_first_in_list(QUEUE, "a").await? else {
            return Err("the first item was not taken".into());
        };
        assert_eq!((item.attempts, &item.payload), (1, &json!("one")));
        queue
            .try_again_in_list(
                item.id,
                &json!("the rest of one"),
                1,
                Duration::from_secs(60),
            )
            .await?;
        match queue.take_first_in_list(QUEUE, "a").await? {
            FirstInList::NotYet(wait) => {
                assert!(wait > Duration::from_secs(50) && wait <= Duration::from_secs(60));
            }
            other => return Err(format!("{other:?}").into()),
        }
        assert_eq!(looked_at().await?, None);
        queue
            .try_again_in_list(item.id, &json!("the rest of one"), 1, Duration::ZERO)
            .await?;
        assert_eq!(looked_at().await?, Some((17, r#""th"#.to_string())));
        // A server that stops while it works on an item leaves it first, counted.
        for attempts in [2, 3] {
            match queue.take_first_in_list(QUEUE, "a").await? {
                FirstInList::Taken(again) => assert_eq!(
                    (again.id, again.attempts, again.payload),
                    (item.id, attempts, json!("the rest of one"))
                ),
                other => return Err(format!("{other:?}").into()),
            }
        }
        queue.remove_from_list(item.id).await?;
        assert_eq!(next(&queue, "a").await?, Some(json!("two")));
        Ok(())
    }

    /// Where the items of a list do not wait for each other, one that is not to be tried yet holds
    /// up none behind it.
    #[tokio::test]
    async fn items_that_do_not_wait_for_each_other_are_read_all_at_once() -> TestResult {
        let (_db, queue) = ou_testkit::or_skip!(queue().await?);
        queue
            .push_to_lists(
                QUEUE,
                &[items("a", &["one", "two"]), items("b", &["x"])],
                100,
            )
            .await?;
        let read = queue.items_of_list(QUEUE, "a").await?;
        let seen: Vec<(&Value, i32, Duration)> = read
            .iter()
            .map(|(item, wait)| (&item.payload, item.attempts, *wait))
            .collect();
        assert_eq!(
            seen,
            [
                (&json!("one"), 0, Duration::ZERO),
                (&json!("two"), 0, Duration::ZERO)
            ]
        );

        let first = read[0].0.id;
        assert_eq!(queue.count_try_in_list(first).await?, Some(1));
        assert_eq!(queue.count_try_in_list(first).await?, Some(2));
        queue
            .try_again_in_list(first, &json!("one again"), 2, Duration::from_secs(60))
            .await?;
        let read = queue.items_of_list(QUEUE, "a").await?;
        let (again, wait) = &read[0];
        assert_eq!((&again.payload, again.attempts), (&json!("one again"), 2));
        assert!(*wait > Duration::from_secs(50) && *wait <= Duration::from_secs(60));
        assert_eq!(read[1].1, Duration::ZERO, "the second waits for nothing");

        queue.remove_from_list(first).await?;
        assert_eq!(queue.count_try_in_list(first).await?, None);
        assert_eq!(queue.items_of_list(QUEUE, "a").await?.len(), 1);
        assert!(queue.has_items_in_list(QUEUE, "a").await?);
        queue.remove_from_list(read[1].0.id).await?;
        assert!(!queue.has_items_in_list(QUEUE, "a").await?);
        assert!(queue.has_items_in_list(QUEUE, "b").await?);
        Ok(())
    }

    /// A list keeps its newest items, and says how many it lost; another list keeps all of its own.
    #[tokio::test]
    async fn a_list_too_long_loses_its_oldest() -> TestResult {
        let (_db, queue) = ou_testkit::or_skip!(queue().await?);
        queue
            .push_to_lists(QUEUE, &[items("a", &["1", "2"]), items("b", &["x"])], 3)
            .await?;
        let lost = queue
            .push_to_lists(
                QUEUE,
                &[items("a", &["3", "4", "5"]), items("b", &["y", "z"])],
                3,
            )
            .await?;
        assert_eq!(lost, [("a".to_string(), 2)]);
        for (list, expected) in [("a", ["3", "4", "5"]), ("b", ["x", "y", "z"])] {
            for item in expected {
                assert_eq!(next(&queue, list).await?, Some(json!(item)));
            }
        }
        Ok(())
    }

    /// Servers that push to the same lists at the same time do not block each other, and what
    /// one pushed after another is behind it.
    #[tokio::test]
    async fn pushes_at_the_same_time_all_arrive() -> TestResult {
        let (_db, queue) = ou_testkit::or_skip!(queue().await?);
        let mut pushes = tokio::task::JoinSet::new();
        for server in 0..8 {
            let queue = queue.clone();
            pushes.spawn(async move {
                for round in 0..10 {
                    let of = |list: &str| ListItems {
                        list: list.to_string(),
                        items: vec![json!({ "server": server, "round": round })],
                    };
                    let mut lists = [of("a"), of("b"), of("c")];
                    if server % 2 == 0 {
                        lists.reverse();
                    }
                    queue.push_to_lists(QUEUE, &lists, 1000).await?;
                }
                Ok::<_, JobError>(())
            });
        }
        while let Some(pushed) = pushes.join_next().await {
            pushed??;
        }
        for list in ["a", "b", "c"] {
            let mut rounds = [0; 8];
            while let Some(item) = next(&queue, list).await? {
                let server = usize::try_from(item["server"].as_u64().ok_or("a server")?)?;
                assert_eq!(item["round"], rounds[server], "{list}: {item}");
                rounds[server] += 1;
            }
            assert_eq!(rounds, [10; 8], "{list}");
        }
        Ok(())
    }

    /// A list whose job was given up gets another; one with a job, or with nothing in it, does not.
    #[tokio::test]
    async fn a_list_left_without_a_job_gets_one() -> TestResult {
        let (_db, queue) = ou_testkit::or_skip!(queue().await?);
        queue
            .push_to_lists(
                QUEUE,
                &[
                    items("given up", &["1"]),
                    items("queued", &["1"]),
                    items("running", &["1"]),
                ],
                100,
            )
            .await?;
        for list in ["given up", "queued", "running"] {
            let job = queue
                .claim_next(QUEUE, "one", LEASE)
                .await?
                .ok_or("a job")?;
            assert_eq!(list_of_job(&job.payload), Some(list));
            match list {
                "given up" => {
                    sqlx::query(
                        r#"UPDATE "ou_jobs" SET "attempts" = "max_attempts" WHERE "id" = $1"#,
                    )
                    .bind(job.id)
                    .execute(&queue.pool)
                    .await?;
                    queue
                        .nack(job.id, "one", "broken", Duration::ZERO, Duration::ZERO)
                        .await?;
                }
                "queued" => {
                    queue
                        .enqueue(&list_job(QUEUE, list, Duration::ZERO))
                        .await?;
                    queue.ack(job.id, "one").await?;
                }
                _ => {}
            }
        }
        assert_eq!(queue.queue_lists_left(QUEUE).await?, 1);
        assert_eq!(queue.queue_lists_left(QUEUE).await?, 0);
        assert_eq!(queue.queue_lists_left("another queue").await?, 0);
        let waiting: Vec<String> = sqlx::query_scalar(
            r#"SELECT "payload"->>'list' FROM "ou_jobs" WHERE "status" = 'queued' ORDER BY 1"#,
        )
        .fetch_all(&queue.pool)
        .await?;
        assert_eq!(waiting, ["given up", "queued"]);
        Ok(())
    }
}
