//! The waiting lists, in PostgreSQL (#17510): a request whose sender was told it was received is
//! judged also when the server is restarted, updated or killed before its turn, or a Valkey starts
//! empty (#18722). They keep the rules of the scripts with which Node's servers kept them there.
//!
//! A monitor's list is a row of `ou_incoming_request_lists`, which whoever changes the list locks
//! first. Its requests are rows of `ou_incoming_requests`, in the order of their `place`.

use super::{
    normalize_skipped, PendingRequestLimits, PushedIncomingRequest, SkippedIncomingRequests,
    PENDING_TTL_SECONDS,
};
use crate::ingest_jobs::{incoming_request_pending_dedup_key, QUEUE};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Postgres, Row, Transaction};

/// The server that takes over the requests of an older release holds this lock: "OUREQTAK".
const TAKE_OVER_LOCK: i64 = 0x4f55_5245_5154_414b;

/// One statement, so that a request has its `place` only once the list is locked: they wait in
/// the order they came. A list nobody added to for a day is left alone, and nothing is returned.
const PUSH_SQL: &str = r#"
    WITH kept AS (
        INSERT INTO "ou_incoming_request_lists" AS list
            ("secret_key_hash", "waiting", "bytes", "expires_at")
        VALUES ($1, 1, octet_length($3::text), now() + $4 * interval '1 second')
        ON CONFLICT ("secret_key_hash") DO UPDATE
        SET "waiting" = list."waiting" + 1,
            "bytes" = list."bytes" + excluded."bytes",
            "expires_at" = excluded."expires_at"
        WHERE list."expires_at" > now()
        RETURNING "secret_key_hash", "waiting", "bytes"
    ), request AS (
        INSERT INTO "ou_incoming_requests" ("secret_key_hash", "request_id", "payload")
        SELECT "secret_key_hash", $2, $3 FROM kept
    )
    SELECT "waiting", "bytes" FROM kept"#;

/// Locks a list, which is made where there is none.
const MAKE_LIST_SQL: &str = r#"
    INSERT INTO "ou_incoming_request_lists" AS list ("secret_key_hash", "expires_at")
    VALUES ($1, now() + $2 * interval '1 second')
    ON CONFLICT ("secret_key_hash") DO UPDATE SET "expires_at" = excluded."expires_at"
    RETURNING list.*"#;

const PUT_BEFORE_OTHERS_SQL: &str = r#"
    WITH put AS (
        INSERT INTO "ou_incoming_requests"
            ("secret_key_hash", "place", "request_id", "payload", "failures")
        OVERRIDING SYSTEM VALUE
        SELECT $1, others."first" - 1 - cardinality($2::text[]) + request."number",
               request."id", request."payload", request."failures"
        FROM unnest($2::text[], $3::text[], $4::bigint[]) WITH ORDINALITY
             AS request ("id", "payload", "failures", "number"),
             (SELECT coalesce(min("place"), 1) AS "first" FROM "ou_incoming_requests"
              WHERE "secret_key_hash" = $1) AS others
        ON CONFLICT ("secret_key_hash", "request_id") DO NOTHING
        RETURNING octet_length("payload") AS size
    )
    SELECT count(*), coalesce(sum(size), 0)::bigint FROM put"#;

const FORGET_EXPIRED_SQL: &str = r#"
    DELETE FROM "ou_incoming_request_lists"
    WHERE "expires_at" <= now() AND ($1::text IS NULL OR "secret_key_hash" = $1)
    RETURNING "waiting""#;

const LIST_SQL: &str = r#"
    SELECT * FROM "ou_incoming_request_lists" WHERE "secret_key_hash" = $1 AND "expires_at" > now()"#;

const LOCK_LIST_SQL: &str = r#"
    SELECT * FROM "ou_incoming_request_lists" WHERE "secret_key_hash" = $1 AND "expires_at" > now()
    FOR UPDATE"#;

const WRITE_LIST_SQL: &str = r#"
    UPDATE "ou_incoming_request_lists"
    SET "waiting" = $2, "bytes" = $3, "skipped_over_limit" = $4, "skipped_after_failures" = $5,
        "skipped_over_request_limit" = $6, "skipped_over_byte_limit" = $7, "request_limit" = $8,
        "byte_limit" = $9
    WHERE "secret_key_hash" = $1"#;

/// Without the request itself where it is longer than `$3` bytes.
const PEEK_SQL: &str = r#"
    SELECT list.*, request."request_id", request."failures",
           octet_length(request."payload") AS "length",
           CASE WHEN octet_length(request."payload") <= $3 THEN request."payload" END AS "payload"
    FROM "ou_incoming_request_lists" AS list
    JOIN "ou_incoming_requests" AS request
      ON request."secret_key_hash" = list."secret_key_hash"
     AND request."place" = CASE WHEN $2
         THEN (SELECT max("place") FROM "ou_incoming_requests" WHERE "secret_key_hash" = $1)
         ELSE (SELECT min("place") FROM "ou_incoming_requests" WHERE "secret_key_hash" = $1)
     END
    WHERE list."secret_key_hash" = $1 AND list."expires_at" > now()"#;

const NEWEST_SQL: &str = r#"
    SELECT "request_id" FROM "ou_incoming_requests" WHERE "secret_key_hash" = $1
    ORDER BY "place" DESC LIMIT 1"#;

const PAYLOAD_SQL: &str = r#"
    SELECT "payload" FROM "ou_incoming_requests"
    WHERE "secret_key_hash" = $1 AND "request_id" = $2"#;

const REMOVE_SQL: &str = r#"
    DELETE FROM "ou_incoming_requests" WHERE "secret_key_hash" = $1 AND "request_id" = $2
    RETURNING octet_length("payload")::bigint"#;

const REMOVE_SECOND_OLDEST_SQL: &str = r#"
    DELETE FROM "ou_incoming_requests"
    WHERE "secret_key_hash" = $1 AND "place" = (
        SELECT "place" FROM "ou_incoming_requests" WHERE "secret_key_hash" = $1
        ORDER BY "place" OFFSET 1 LIMIT 1
    )
    RETURNING octet_length("payload")::bigint"#;

const REMOVE_THROUGH_SQL: &str = r#"
    WITH removed AS (
        DELETE FROM "ou_incoming_requests"
        WHERE "secret_key_hash" = $1 AND "place" <= (
            SELECT "place" FROM "ou_incoming_requests"
            WHERE "secret_key_hash" = $1 AND "request_id" = $2
        )
        RETURNING octet_length("payload") AS size
    )
    SELECT count(*), coalesce(sum(size), 0)::bigint FROM removed"#;

const COUNT_FAILURE_SQL: &str = r#"
    UPDATE "ou_incoming_requests" SET "failures" = "failures" + 1
    WHERE "secret_key_hash" = $1 AND "request_id" = $2
    RETURNING "failures""#;

const WAITING_SQL: &str = r#"
    SELECT "secret_key_hash" FROM "ou_incoming_request_lists"
    WHERE "waiting" > 0 AND "expires_at" > now()"#;

const THAT_WAIT_SQL: &str = r#"
    SELECT "secret_key_hash" FROM "ou_incoming_request_lists"
    WHERE "secret_key_hash" = ANY($1) AND "waiting" > 0 AND "expires_at" > now()"#;

const WITHOUT_JOB_SQL: &str = r#"
    SELECT monitor."hash" FROM unnest($3::text[]) AS monitor ("hash")
    WHERE NOT EXISTS (
          SELECT 1 FROM "ou_jobs" AS job
          WHERE job."queue" = $1 AND job."status" = 'queued'
            AND job."waiting_dedup_key" = $2 || monitor."hash"
      )
      AND NOT EXISTS (
          SELECT 1 FROM "ou_jobs" AS job
          WHERE job."queue" = $1 AND job."status" = 'running'
            AND job."waiting_dedup_key" = $2 || monitor."hash"
      )"#;

/// What a monitor's list says: what waits, and what was skipped that the monitor's log has not
/// said yet.
#[derive(Debug, Clone, Copy, Default)]
struct List {
    waiting: u64,
    bytes: u64,
    over_limit: u64,
    after_failures: u64,
    over_request_limit: u64,
    over_byte_limit: u64,
    request_limit: u64,
    byte_limit: u64,
}

impl List {
    fn read(row: &PgRow) -> Result<Self, sqlx::Error> {
        Ok(Self {
            waiting: count_of(row, "waiting")?,
            bytes: count_of(row, "bytes")?,
            over_limit: count_of(row, "skipped_over_limit")?,
            after_failures: count_of(row, "skipped_after_failures")?,
            over_request_limit: count_of(row, "skipped_over_request_limit")?,
            over_byte_limit: count_of(row, "skipped_over_byte_limit")?,
            request_limit: count_of(row, "request_limit")?,
            byte_limit: count_of(row, "byte_limit")?,
        })
    }

    /// Whether requests are skipped: the oldest, which may be at work, and the newest stay.
    fn is_over(&self, limits: PendingRequestLimits) -> bool {
        self.waiting > 2
            && (self.waiting > limits.max_requests as u64 || self.bytes > limits.max_bytes as u64)
    }

    fn take_out(&mut self, requests: u64, bytes: i64) {
        self.waiting = self.waiting.saturating_sub(requests);
        self.bytes = self.bytes.saturating_sub(as_count(bytes));
    }

    fn note_skipped(&mut self, pushed: &PushedIncomingRequest, limits: PendingRequestLimits) {
        self.over_limit += pushed.skipped;
        if pushed.skipped_over_request_limit > 0 {
            self.over_request_limit += pushed.skipped_over_request_limit;
            self.request_limit = limits.max_requests as u64;
        }
        if pushed.skipped_over_byte_limit > 0 {
            self.over_byte_limit += pushed.skipped_over_byte_limit;
            self.byte_limit = limits.max_bytes as u64;
        }
    }

    /// Takes off what the monitor's log has said.
    fn acknowledge(&mut self, said: &SkippedIncomingRequests) {
        let less = |count: u64, said: Option<u64>| count.saturating_sub(said.unwrap_or(0));
        self.after_failures = less(self.after_failures, Some(said.after_failures));
        self.over_limit = less(self.over_limit, Some(said.over_limit));
        self.over_request_limit = less(self.over_request_limit, said.over_request_limit);
        self.over_byte_limit = less(self.over_byte_limit, said.over_byte_limit);
        if self.over_limit == 0 {
            self.over_request_limit = 0;
            self.over_byte_limit = 0;
        }
        if self.over_request_limit == 0 {
            self.request_limit = 0;
        }
        if self.over_byte_limit == 0 {
            self.byte_limit = 0;
        }
    }

    fn skipped(&self) -> SkippedIncomingRequests {
        normalize_skipped(
            self.over_limit,
            self.after_failures,
            self.over_request_limit,
            self.over_byte_limit,
            self.request_limit,
            self.byte_limit,
        )
    }
}

fn as_count(stored: i64) -> u64 {
    u64::try_from(stored).unwrap_or(0)
}

fn count_of(row: &PgRow, column: &str) -> Result<u64, sqlx::Error> {
    row.try_get(column).map(as_count)
}

/// A request at one end of a list, as it was kept.
pub(super) struct WaitingRequest {
    pub(super) request_id: String,
    /// How many bytes it has.
    pub(super) length: usize,
    /// None where it is longer than was asked for.
    pub(super) payload: Option<String>,
    pub(super) failures: u64,
    pub(super) waiting: u64,
    pub(super) skipped: SkippedIncomingRequests,
}

/// A request that an older release kept waiting.
pub(super) struct LeftRequest {
    pub(super) id: String,
    pub(super) payload: String,
    pub(super) failures: i64,
}

/// The lists of every monitor, by its key's hash.
#[derive(Debug, Clone)]
pub(super) struct WaitingLists {
    pool: PgPool,
}

impl WaitingLists {
    pub(super) fn new(pool: PgPool) -> Self {
        Self { pool }
    }

    pub(super) async fn push(
        &self,
        hash: &str,
        request_id: &str,
        payload: &str,
        limits: PendingRequestLimits,
    ) -> Result<PushedIncomingRequest, sqlx::Error> {
        let list = match self.keep(hash, request_id, payload).await? {
            Some(list) => list,
            None => {
                self.forget_expired(Some(hash)).await?;
                self.keep(hash, request_id, payload)
                    .await?
                    .ok_or(sqlx::Error::RowNotFound)?
            }
        };
        let pushed = PushedIncomingRequest {
            waiting: list.waiting,
            ..PushedIncomingRequest::default()
        };
        if !list.is_over(limits) {
            return Ok(pushed);
        }
        match self.skip_over(hash, limits).await {
            Ok(pushed) => Ok(pushed),
            Err(error) => {
                // The request is kept: a failure would have it queued a second time.
                tracing::warn!(
                    %error,
                    "A monitor's waiting incoming requests are over their limit, and none could be skipped. The next one tries again."
                );
                Ok(pushed)
            }
        }
    }

    /// The turn of the one server that takes requests over, for as long as it holds this.
    pub(super) async fn turn_to_take_over(
        &self,
    ) -> Result<Transaction<'static, Postgres>, sqlx::Error> {
        let mut turn = self.pool.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(TAKE_OVER_LOCK)
            .execute(&mut *turn)
            .await?;
        Ok(turn)
    }

    /// Puts requests of an older release in front of those that wait, which came later.
    pub(super) async fn put_before_others(
        &self,
        hash: &str,
        requests: &[LeftRequest],
    ) -> Result<(), sqlx::Error> {
        let ids: Vec<&str> = requests.iter().map(|left| left.id.as_str()).collect();
        let payloads: Vec<&str> = requests.iter().map(|left| left.payload.as_str()).collect();
        let failures: Vec<i64> = requests.iter().map(|left| left.failures).collect();
        self.forget_expired(Some(hash)).await?;
        let mut tx = self.pool.begin().await?;
        let row = sqlx::query(MAKE_LIST_SQL)
            .bind(hash)
            .bind(PENDING_TTL_SECONDS as i64)
            .fetch_one(&mut *tx)
            .await?;
        let mut list = List::read(&row)?;
        let (put, bytes): (i64, i64) = sqlx::query_as(PUT_BEFORE_OTHERS_SQL)
            .bind(hash)
            .bind(ids)
            .bind(payloads)
            .bind(failures)
            .fetch_one(&mut *tx)
            .await?;
        list.waiting += as_count(put);
        list.bytes += as_count(bytes);
        write(&mut tx, hash, &list).await?;
        tx.commit().await
    }

    async fn keep(
        &self,
        hash: &str,
        request_id: &str,
        payload: &str,
    ) -> Result<Option<List>, sqlx::Error> {
        let kept: Option<(i64, i64)> = sqlx::query_as(PUSH_SQL)
            .bind(hash)
            .bind(request_id)
            .bind(payload)
            .bind(PENDING_TTL_SECONDS as i64)
            .fetch_optional(&self.pool)
            .await?;
        Ok(kept.map(|(waiting, bytes)| List {
            waiting: as_count(waiting),
            bytes: as_count(bytes),
            ..List::default()
        }))
    }

    async fn skip_over(
        &self,
        hash: &str,
        limits: PendingRequestLimits,
    ) -> Result<PushedIncomingRequest, sqlx::Error> {
        let mut pushed = PushedIncomingRequest::default();
        let mut tx = self.pool.begin().await?;
        let Some(mut list) = lock(&mut tx, hash).await? else {
            return Ok(pushed);
        };
        while list.is_over(limits) {
            let Some(bytes) = sqlx::query_scalar::<_, i64>(REMOVE_SECOND_OLDEST_SQL)
                .bind(hash)
                .fetch_optional(&mut *tx)
                .await?
            else {
                break;
            };
            pushed.skipped += 1;
            if list.waiting > limits.max_requests as u64 {
                pushed.skipped_over_request_limit += 1;
            } else {
                pushed.skipped_over_byte_limit += 1;
            }
            list.take_out(1, bytes);
        }
        pushed.waiting = list.waiting;
        list.note_skipped(&pushed, limits);
        write(&mut tx, hash, &list).await?;
        tx.commit().await?;
        Ok(pushed)
    }

    /// The oldest or the newest request of a list, whole when it has `longest` bytes at most.
    pub(super) async fn peek(
        &self,
        hash: &str,
        newest: bool,
        longest: i32,
    ) -> Result<Option<WaitingRequest>, sqlx::Error> {
        let Some(row) = sqlx::query(PEEK_SQL)
            .bind(hash)
            .bind(newest)
            .bind(longest)
            .fetch_optional(&self.pool)
            .await?
        else {
            return Ok(None);
        };
        let list = List::read(&row)?;
        Ok(Some(WaitingRequest {
            request_id: row.try_get("request_id")?,
            length: usize::try_from(row.try_get::<i32, _>("length")?).unwrap_or(0),
            payload: row.try_get("payload")?,
            failures: count_of(&row, "failures")?,
            waiting: list.waiting,
            skipped: list.skipped(),
        }))
    }

    /// The name of the newest request of a list.
    pub(super) async fn newest(&self, hash: &str) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(NEWEST_SQL)
            .bind(hash)
            .fetch_optional(&self.pool)
            .await
    }

    /// A request of a list as it was kept, while it is there.
    pub(super) async fn payload(
        &self,
        hash: &str,
        request_id: &str,
    ) -> Result<Option<String>, sqlx::Error> {
        sqlx::query_scalar(PAYLOAD_SQL)
            .bind(hash)
            .bind(request_id)
            .fetch_optional(&self.pool)
            .await
    }

    pub(super) async fn has_waiting(&self, hash: &str) -> Result<bool, sqlx::Error> {
        Ok(self.list(hash).await?.waiting > 0)
    }

    #[cfg(test)]
    pub(super) async fn skipped(&self, hash: &str) -> Result<SkippedIncomingRequests, sqlx::Error> {
        Ok(self.list(hash).await?.skipped())
    }

    async fn list(&self, hash: &str) -> Result<List, sqlx::Error> {
        let row = sqlx::query(LIST_SQL)
            .bind(hash)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref().map_or(Ok(List::default()), List::read)
    }

    pub(super) async fn remove(
        &self,
        hash: &str,
        request_id: &str,
        count_as_skipped: bool,
    ) -> Result<bool, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let Some(mut list) = lock(&mut tx, hash).await? else {
            return Ok(false);
        };
        let Some(bytes) = sqlx::query_scalar::<_, i64>(REMOVE_SQL)
            .bind(hash)
            .bind(request_id)
            .fetch_optional(&mut *tx)
            .await?
        else {
            return Ok(false);
        };
        list.take_out(1, bytes);
        list.after_failures += u64::from(count_as_skipped);
        write(&mut tx, hash, &list).await?;
        tx.commit().await?;
        Ok(true)
    }

    pub(super) async fn remove_through(
        &self,
        hash: &str,
        request_id: &str,
    ) -> Result<u64, sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let Some(mut list) = lock(&mut tx, hash).await? else {
            return Ok(0);
        };
        let (requests, bytes): (i64, i64) = sqlx::query_as(REMOVE_THROUGH_SQL)
            .bind(hash)
            .bind(request_id)
            .fetch_one(&mut *tx)
            .await?;
        list.take_out(as_count(requests), bytes);
        write(&mut tx, hash, &list).await?;
        tx.commit().await?;
        Ok(as_count(requests))
    }

    pub(super) async fn count_failure(
        &self,
        hash: &str,
        request_id: &str,
    ) -> Result<u64, sqlx::Error> {
        let failures: Option<i64> = sqlx::query_scalar(COUNT_FAILURE_SQL)
            .bind(hash)
            .bind(request_id)
            .fetch_optional(&self.pool)
            .await?;
        Ok(failures.map_or(0, as_count))
    }

    pub(super) async fn acknowledge_skipped(
        &self,
        hash: &str,
        said: &SkippedIncomingRequests,
    ) -> Result<(), sqlx::Error> {
        let mut tx = self.pool.begin().await?;
        let Some(mut list) = lock(&mut tx, hash).await? else {
            return Ok(());
        };
        list.acknowledge(said);
        write(&mut tx, hash, &list).await?;
        tx.commit().await
    }

    /// Forgets the lists nobody added to for a day, as Valkey does, or that of `hash` alone.
    async fn forget_expired(&self, hash: Option<&str>) -> Result<(), sqlx::Error> {
        let forgotten: Vec<i64> = sqlx::query_scalar(FORGET_EXPIRED_SQL)
            .bind(hash)
            .fetch_all(&self.pool)
            .await?;
        let requests: i64 = forgotten.iter().sum();
        if requests > 0 {
            tracing::warn!(
                requests,
                "{requests} incoming request(s) waited for more than a day and are not evaluated any more."
            );
        }
        Ok(())
    }

    /// Of the monitors with the `hashes`, those that have requests waiting.
    pub(super) async fn that_wait(&self, hashes: &[String]) -> Result<Vec<String>, sqlx::Error> {
        sqlx::query_scalar(THAT_WAIT_SQL)
            .bind(hashes)
            .fetch_all(&self.pool)
            .await
    }

    /// The monitors that have requests waiting, by their key's hash.
    pub(super) async fn waiting(&self) -> Result<Vec<String>, sqlx::Error> {
        self.forget_expired(None).await?;
        sqlx::query_scalar(WAITING_SQL).fetch_all(&self.pool).await
    }
}

/// Of the monitors with the `hashes`, those that no job is queued for or at work on.
pub(super) async fn without_a_job(
    pool: &PgPool,
    hashes: Vec<String>,
) -> Result<Vec<String>, sqlx::Error> {
    if hashes.is_empty() {
        return Ok(hashes);
    }
    sqlx::query_scalar(WITHOUT_JOB_SQL)
        .bind(QUEUE.as_str())
        .bind(incoming_request_pending_dedup_key(""))
        .bind(hashes)
        .fetch_all(pool)
        .await
}

/// A monitor's list, which nobody else changes until the transaction ends.
async fn lock(conn: &mut PgConnection, hash: &str) -> Result<Option<List>, sqlx::Error> {
    let row = sqlx::query(LOCK_LIST_SQL)
        .bind(hash)
        .fetch_optional(conn)
        .await?;
    row.as_ref().map(List::read).transpose()
}

async fn write(conn: &mut PgConnection, hash: &str, list: &List) -> Result<(), sqlx::Error> {
    let mut query = sqlx::query(WRITE_LIST_SQL).bind(hash);
    for count in [
        list.waiting,
        list.bytes,
        list.over_limit,
        list.after_failures,
        list.over_request_limit,
        list.over_byte_limit,
        list.request_limit,
        list.byte_limit,
    ] {
        query = query.bind(i64::try_from(count).unwrap_or(i64::MAX));
    }
    query.execute(conn).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::task::JoinSet;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    const LIMITS: PendingRequestLimits = PendingRequestLimits {
        max_requests: 5,
        max_bytes: 200,
    };

    #[tokio::test]
    async fn a_list_says_what_waits_in_it_while_requests_come_and_go_at_once() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let lists = WaitingLists::new(pool.clone());
        let mut requests = JoinSet::new();
        for number in 0..60 {
            let lists = lists.clone();
            requests.spawn(async move {
                let request_id = format!("r{number}");
                let payload = "x".repeat(number);
                lists.push("monitor", &request_id, &payload, LIMITS).await?;
                match number % 3 {
                    0 => lists.remove("monitor", &request_id, true).await.map(|_| 0),
                    1 => lists.remove_through("monitor", &request_id).await,
                    _ => Ok(0),
                }
            });
        }
        let mut evaluated = 0;
        while let Some(done) = requests.join_next().await {
            evaluated += done??;
        }

        let list = lists.list("monitor").await?;
        assert!(!list.is_over(LIMITS), "{list:?}");
        assert_eq!(
            list.waiting + list.over_limit + list.after_failures + evaluated,
            60
        );
        let (waiting, bytes): (i64, i64) = sqlx::query_as(
            r#"SELECT count(*), coalesce(sum(octet_length("payload")), 0)::bigint
               FROM "ou_incoming_requests""#,
        )
        .fetch_one(&pool)
        .await?;
        assert_eq!(
            (list.waiting, list.bytes),
            (as_count(waiting), as_count(bytes))
        );
        Ok(())
    }

    #[tokio::test]
    async fn a_list_nobody_added_to_for_a_day_is_left_alone() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let lists = WaitingLists::new(pool.clone());
        let a_day_later =
            || sqlx::query(r#"UPDATE "ou_incoming_request_lists" SET "expires_at" = now()"#);
        lists.push("monitor", "r1", "{}", LIMITS).await?;
        assert_eq!(lists.waiting().await?, ["monitor"]);
        a_day_later().execute(&pool).await?;
        assert!(!lists.has_waiting("monitor").await?);
        assert!(lists.peek("monitor", false, 10).await?.is_none());

        let pushed = lists.push("monitor", "r2", "{}", LIMITS).await?;
        assert_eq!(pushed.waiting, 1);
        let oldest = lists.peek("monitor", false, 10).await?.ok_or("r2")?;
        assert_eq!(oldest.request_id, "r2");

        a_day_later().execute(&pool).await?;
        assert!(lists.waiting().await?.is_empty());
        let kept: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "ou_incoming_requests""#)
            .fetch_one(&pool)
            .await?;
        assert_eq!(kept, 0);
        Ok(())
    }
}
