//! Which replay sessions wait to be finished: those nothing arrived of for a while by this
//! server's clock, whatever the visitor's clock says. The oldest go first, and every project has
//! its turn.

use super::{
    FinalizeMode, SESSION_REPLAY_ENDED_GRACE_SECS, SESSION_REPLAY_MAX_CHUNKS_PER_TAB,
    SESSION_REPLAY_MAX_SESSION_MS,
};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use serde::Deserialize;

/// How long nothing may arrive of a session before it is over (`SESSION_REPLAY_IDLE_FINALIZE_MS`).
const QUIET_MINUTES: i64 = 10;
/// How long ago the last chunk of a session may have arrived for the run that looks every minute
/// for sessions that said they ended. What is older is the quiet sessions' run's.
const ENDED_WITHIN_MINUTES: i64 = 20;
/// How long after the piece that closed a tab another one may have begun and the tab still be
/// closed (`SESSION_REPLAY_ENDED_TRAILING_CHUNK_TOLERANCE_MS`), as the list and the player have it
/// (`has_tab_recording_ended` in ou-analytics-api).
const TRAILING_CHUNK_TOLERANCE_MS: i64 = 25 * 1000;
/// How long ago a waiting session may have started: a recorder sends what it kept for three days
/// (`SESSION_REPLAY_MAX_OFFLINE_DELAY_MS`). What is older is the hourly sweep's.
const WAITING_LOOKBACK_DAYS: i64 = 4;
/// How old a never-finalized session must be to be swept: past the longest a session records, and
/// half an hour more (`SWEEP_MIN_SESSION_AGE_MS`).
const SWEEP_MIN_SESSION_AGE_MS: i64 = SESSION_REPLAY_MAX_SESSION_MS + 30 * 60 * 1000;
/// How far back one sweep looks (`SWEEP_LOOKBACK_MS`).
const SWEEP_LOOKBACK_DAYS: i64 = 35;
/// How much older the creation date of a finished header is than its version when an earlier
/// version of the server wrote it: it left in the header when the last chunk came, a minute or
/// more before. Node.js and this version write both at once.
const EARLIER_HEADER_AGE_MS: i64 = 30 * 1000;

/// A session to finish, and between which starts its header's versions are.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct WaitingSession {
    pub(super) project_id: String,
    pub(super) rum_application_id: String,
    pub(super) session_id: String,
    pub(super) first_start: String,
    pub(super) last_start: String,
}

impl FinalizeMode {
    /// The sessions one run finishes at most (`MAX_ENDED_SESSIONS_PER_RUN`,
    /// `MAX_SESSIONS_PER_RUN`, `MAX_SWEEP_SESSIONS_PER_RUN`).
    pub(super) fn most_per_run(self) -> usize {
        match self {
            FinalizeMode::Ended => 2_000,
            FinalizeMode::IdleTimeout | FinalizeMode::CountAgain => 10_000,
            FinalizeMode::OrphanSweep => 500,
        }
    }
}

/// The first `most` sessions that wait at `now`.
pub(super) async fn waiting_sessions(
    ch: &ClickHouseClient,
    mode: FinalizeMode,
    now: DateTime<Utc>,
    most: usize,
) -> Result<Vec<WaitingSession>, ClickHouseError> {
    let db = ch.database();
    let ended = Duration::minutes(ENDED_WITHIN_MINUTES);
    let lookback = Duration::days(WAITING_LOOKBACK_DAYS);
    let sql = match mode {
        FinalizeMode::Ended => {
            let grace = Duration::seconds(SESSION_REPLAY_ENDED_GRACE_SECS);
            quiet_sessions_sql(db, now - ended, now - grace, now - lookback, true, most)
        }
        FinalizeMode::IdleTimeout => {
            let quiet = Duration::minutes(QUIET_MINUTES);
            quiet_sessions_sql(db, now - lookback, now - quiet, now - lookback, false, most)
        }
        FinalizeMode::OrphanSweep => never_finalized_sql(db, now, most),
        FinalizeMode::CountAgain => counted_before_sql(db, most),
    };
    ch.query_readonly_json_rows::<WaitingSession>(&sql, 30)
        .await
}

fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S%.3f").to_string()
}

/// Sessions nobody finished whose newest chunk arrived between `since` and `until` - all their
/// tabs ended, when `is_ended` - and which started after `started_after`. The version of a header
/// and of a chunk is when the server took it. A session without chunks is the sweep's.
///
/// A tab ended when one of its chunks closed it and none began well after that one, or when it has
/// as many as it may. One that somebody left and opened again with the Back button may go on after
/// the chunk that closed it: recorders of older releases do.
fn quiet_sessions_sql(
    db: &str,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
    started_after: DateTime<Utc>,
    is_ended: bool,
    most: usize,
) -> String {
    let since = since.timestamp_millis();
    let until = until.timestamp_millis();
    let started_after = clickhouse_time(started_after);
    let last_index = SESSION_REPLAY_MAX_CHUNKS_PER_TAB - 1;
    let ended = if is_ended {
        " AND min(hasTabEnded) = 1"
    } else {
        ""
    };
    let unfinished = format!(
        "SELECT projectId, rumApplicationId, sessionId, \
                min(startTime) AS firstStart, max(startTime) AS lastStart \
         FROM {db}.RumSessionV1 \
         WHERE startTime >= '{started_after}' AND version >= {since} AND retentionDate >= now() \
         GROUP BY projectId, rumApplicationId, sessionId \
         HAVING argMax(toUInt8(isFinalized), version) = 0 AND max(version) <= {until}"
    );
    format!(
        "SELECT s.projectId AS projectId, s.rumApplicationId AS rumApplicationId, \
                s.sessionId AS sessionId, s.firstStart AS firstStart, s.lastStart AS lastStart, \
                row_number() OVER (PARTITION BY s.projectId ORDER BY c.heardAt) AS place \
         FROM ({unfinished}) AS s \
         INNER JOIN ( \
           SELECT projectId, rumApplicationId, sessionId, max(tabHeardAt) AS heardAt \
           FROM ( \
             SELECT projectId, rumApplicationId, sessionId, tabId, max(version) AS tabHeardAt, \
                    toUInt8(max(chunkIndex) >= {last_index} OR (max(isFinal) = true \
                      AND toUnixTimestamp64Milli(max(chunkStartTime)) \
                        <= toUnixTimestamp64Milli(maxIf(chunkEndTime, isFinal)) \
                          + {TRAILING_CHUNK_TOLERANCE_MS})) AS hasTabEnded \
             FROM {db}.RumSessionChunkV1 \
             WHERE (projectId, sessionId) GLOBAL IN (SELECT projectId, sessionId FROM ({unfinished})) \
               AND retentionDate >= now() \
             GROUP BY projectId, rumApplicationId, sessionId, tabId \
           ) \
           GROUP BY projectId, rumApplicationId, sessionId \
           HAVING heardAt <= {until}{ended} \
         ) AS c \
         ON s.projectId = c.projectId AND s.rumApplicationId = c.rumApplicationId \
            AND s.sessionId = c.sessionId \
         ORDER BY place, c.heardAt \
         LIMIT {most}"
    )
}

/// Sessions with a provisional row in the last 35 days, past the longest a session records;
/// re-checked from a session length before the floor, so a finalized row at an earlier start is
/// seen (`buildNeverFinalizedStatement`).
fn never_finalized_sql(db: &str, now: DateTime<Utc>, most: usize) -> String {
    let cutoff = clickhouse_time(now - Duration::milliseconds(SWEEP_MIN_SESSION_AGE_MS));
    let floor = now - Duration::days(SWEEP_LOOKBACK_DAYS);
    let recheck_floor =
        clickhouse_time(floor - Duration::milliseconds(SESSION_REPLAY_MAX_SESSION_MS));
    let floor = clickhouse_time(floor);
    format!(
        "SELECT projectId, rumApplicationId, sessionId, \
                min(startTime) AS firstStart, max(startTime) AS lastStart \
         FROM {db}.RumSessionV1 \
         WHERE startTime >= '{recheck_floor}' AND startTime < '{cutoff}' \
           AND retentionDate >= now() \
           AND (projectId, rumApplicationId, sessionId) GLOBAL IN ( \
             SELECT projectId, rumApplicationId, sessionId FROM {db}.RumSessionV1 \
             WHERE startTime >= '{floor}' AND startTime < '{cutoff}' \
               AND retentionDate >= now() AND isFinalized = false \
           ) \
         GROUP BY projectId, rumApplicationId, sessionId \
         HAVING argMax(toUInt8(isFinalized), version) = 0 \
         ORDER BY lastStart DESC \
         LIMIT {most}"
    )
}

/// Finished sessions whose newest header an earlier version of the server wrote, and which had
/// chunks then. A copy made for a pin has the creation date of its original too: it is counted
/// once more, to the same numbers. Can go when no such header can be left, which is the longest
/// retention of a recording after the first release of this version.
fn counted_before_sql(db: &str, most: usize) -> String {
    format!(
        "SELECT projectId, rumApplicationId, sessionId, \
                min(startTime) AS firstStart, max(startTime) AS lastStart \
         FROM {db}.RumSessionV1 \
         WHERE retentionDate >= now() \
           AND (projectId, rumApplicationId, sessionId) GLOBAL IN ( \
             SELECT projectId, rumApplicationId, sessionId FROM {db}.RumSessionV1 \
             WHERE isFinalized = true AND chunkCount > 0 AND retentionDate >= now() \
               AND toUnixTimestamp(createdAt) * 1000 + {EARLIER_HEADER_AGE_MS} < version \
           ) \
         GROUP BY projectId, rumApplicationId, sessionId \
         HAVING argMax(toUInt8(isFinalized), version) = 1 AND argMax(chunkCount, version) > 0 \
            AND argMax(toUnixTimestamp(createdAt), version) * 1000 + {EARLIER_HEADER_AGE_MS} \
                < max(version) \
         ORDER BY lastStart DESC \
         LIMIT {most}"
    )
}
