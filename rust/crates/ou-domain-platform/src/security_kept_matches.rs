//! What a detection rule or a threat intel feed matched is kept until it is written: its cases,
//! alerts, incidents, Detection Findings and risk (#18740).
//!
//! A run tries each of its writes, whatever became of the others, so a case opens also when its
//! alert cannot. One that could not be made fails the run, which judges the same events again: a
//! firing that was written is known by its name, so nothing opens twice.
//!
//! Most failures pass: a database that is started again, or a project whose cases are being
//! written by its other detections for longer than a run waits. A write that is refused is
//! refused again, so after [`MOST_TRIES`] tries the run goes on without it, as it does after an
//! hour of any other failure, and the rule's row says so for a day. What a rule judges in real
//! time is a job, which its queue tries for as long.

use crate::security_event_alerting::SecurityRecordKind;
use crate::PlatformError;
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_ch::{ClickHouseError, CLICKHOUSE_AWAY_MESSAGE};
use ou_db_pg::DbError;
use ou_wire::{storable_text, ExceptionCode};
use sqlx::PgPool;
use std::collections::BTreeMap;
use uuid::Uuid;

/// How often a write that is refused is tried.
pub(crate) const MOST_TRIES: u32 = 3;
/// How long one that failed for another reason is tried. A database that is started again, or
/// whose standby takes over, is back in minutes.
const TRIED_FOR: TimeDelta = TimeDelta::hours(1);
/// How long a rule's or a feed's row says that a run gave up on something.
const SAID_FOR: TimeDelta = TimeDelta::days(1);

const DATABASE_FAILED: &str =
    "The database of OneUptime failed. The server's own log says what went wrong.";

/// Why something could not be read or written. Its words are the server's log's.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{for_the_log}")]
pub struct Failure {
    for_the_log: String,
    /// As the people of the project read it.
    in_words: String,
    /// Whether it says no to what was asked, as it would to another try.
    is_refusal: bool,
    /// The answer to a request that asked for it, where that says what to do about it.
    answer: Option<(ExceptionCode, String)>,
}

impl Failure {
    /// A write of `what` through its table's hooks.
    pub(crate) fn of_write(what: &str, error: &DbError) -> Self {
        let is_refusal = error.is_refusal();
        Self {
            for_the_log: format!("{what}: {error}"),
            in_words: if is_refusal && !matches!(error, DbError::DatabaseRefusal(_)) {
                error.to_string()
            } else {
                DATABASE_FAILED.to_string()
            },
            is_refusal,
            answer: None,
        }
    }

    /// A statement of the server's own.
    pub(crate) fn of_statement(what: &str, error: &sqlx::Error) -> Self {
        Self {
            is_refusal: !ou_jobs::may_pass(error),
            ..Self::from(format!("{what}: {error}"))
        }
    }

    /// The lock under which `what` of a project is written was not to be had.
    pub(crate) fn of_busy(what: &str, for_the_log: String) -> Self {
        Self {
            in_words: format!(
                "The project's other detections were writing its {what} for longer than this waits."
            ),
            ..Self::from(for_the_log)
        }
    }

    /// A read of ClickHouse: its words are a person's too, who can change the rule.
    pub(crate) fn of_read(what_failed: &str, error: &ClickHouseError) -> Self {
        let is_refusal = matches!(
            error,
            ClickHouseError::TooLarge { .. }
                | ClickHouseError::BadQuery(_)
                | ClickHouseError::Protocol(_)
        );
        let said = format!("{what_failed}: {error}");
        let answer = match error {
            ClickHouseError::TooLarge { .. } | ClickHouseError::BadQuery(_) => {
                Some((ExceptionCode::BadDataException, said.clone()))
            }
            ClickHouseError::Timeout(_) => {
                Some((ExceptionCode::QueryTimeoutException, said.clone()))
            }
            ClickHouseError::Away(_) => Some((
                ExceptionCode::ServiceUnavailableException,
                CLICKHOUSE_AWAY_MESSAGE.to_string(),
            )),
            _ => None,
        };
        Self {
            for_the_log: said.clone(),
            in_words: said,
            is_refusal,
            answer,
        }
    }

    /// Something that is wrong, and will be for as long as nobody changes it.
    pub(crate) fn of_what_is_wrong(why: String) -> Self {
        Self {
            for_the_log: why.clone(),
            answer: Some((ExceptionCode::BadDataException, why.clone())),
            in_words: why,
            is_refusal: true,
        }
    }

    pub(crate) const fn is_refusal(&self) -> bool {
        self.is_refusal
    }

    pub(crate) fn in_words(&self) -> &str {
        &self.in_words
    }
}

/// What a read says of its failure, which may pass.
impl From<String> for Failure {
    fn from(for_the_log: String) -> Self {
        Self {
            for_the_log,
            in_words: DATABASE_FAILED.to_string(),
            is_refusal: false,
            answer: None,
        }
    }
}

/// The answer to a request that asked for it.
impl From<Failure> for PlatformError {
    fn from(failure: Failure) -> Self {
        let Some((code, message)) = failure.answer else {
            return Self::ThrownInternal(failure.for_the_log);
        };
        if code == ExceptionCode::ServiceUnavailableException {
            tracing::warn!(error = %failure.for_the_log, "ClickHouse did not answer a read");
        }
        Self::Thrown { code, message }
    }
}

/// The log's words of it, for what tells a failure in one text.
impl From<Failure> for String {
    fn from(failure: Failure) -> Self {
        failure.for_the_log
    }
}

/// What a match opens, or leaves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Written {
    Case,
    Alert,
    Incident,
    Finding,
    Risk,
}

impl From<SecurityRecordKind> for Written {
    fn from(kind: SecurityRecordKind) -> Self {
        match kind {
            SecurityRecordKind::Alert => Self::Alert,
            SecurityRecordKind::Incident => Self::Incident,
        }
    }
}

impl Written {
    const ALL: [Self; 5] = [
        Self::Case,
        Self::Alert,
        Self::Incident,
        Self::Finding,
        Self::Risk,
    ];

    const fn name(self) -> &'static str {
        match self {
            Self::Case => "case",
            Self::Alert => "alert",
            Self::Incident => "incident",
            Self::Finding => "Detection Finding",
            Self::Risk => "risk score",
        }
    }
}

/// What a run matched and could not write: how many of what, and why.
#[derive(Debug, Clone, Default)]
pub(crate) struct Unwritten(Vec<(Written, usize, Failure)>);

impl Unwritten {
    pub(crate) fn add(&mut self, what: Written, count: usize, failure: Failure) {
        if count > 0 {
            self.0.push((what, count, failure));
        }
    }

    pub(crate) fn add_each(&mut self, what: Written, failures: impl IntoIterator<Item = Failure>) {
        (self.0).extend(failures.into_iter().map(|failure| (what, 1, failure)));
    }

    pub(crate) fn append(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Whether each of them is refused, as it would be again.
    pub(crate) fn is_refused(&self) -> bool {
        self.0.iter().all(|(_, _, failure)| failure.is_refusal)
    }

    /// "2 cases, 1 alert and 1 incident".
    fn counted(&self) -> String {
        let mut parts: Vec<String> = Written::ALL
            .into_iter()
            .filter_map(|what| {
                let of_it = self.0.iter().filter(|(of, _, _)| *of == what);
                let count: usize = of_it.map(|(_, count, _)| count).sum();
                let plural = if count == 1 { "" } else { "s" };
                (count > 0).then(|| format!("{count} {}{plural}", what.name()))
            })
            .collect();
        match parts.pop() {
            Some(last) if !parts.is_empty() => format!("{} and {last}", parts.join(", ")),
            last => last.unwrap_or_default(),
        }
    }

    /// Why, of the first that is refused, or else of the first: a sentence.
    fn why(&self) -> String {
        let refused = self.0.iter().find(|(_, _, failure)| failure.is_refusal);
        let why = refused
            .or_else(|| self.0.first())
            .map_or("", |(_, _, failure)| failure.in_words());
        format!("{}.", why.trim_end_matches('.'))
    }

    /// "Not written of what matched: 1 alert.", and why.
    pub(crate) fn in_words(&self) -> String {
        format!(
            "Not written of what matched: {}. {}",
            self.counted(),
            self.why()
        )
    }

    /// What the row of a rule or a feed says while the same events are judged again.
    pub(crate) fn as_failure(&self) -> String {
        format!(
            "{} The same events are judged again, and nothing opens twice.",
            self.in_words()
        )
    }

    /// What it says once the run went on without them.
    pub(crate) fn as_given_up(&self, by: Judge, tries: u32) -> String {
        by.gave_up(&self.counted(), tries, &self.why())
    }

    /// What the row says when a run goes on without them after its last try at `events`; none when
    /// it has all it matched.
    ///
    /// # Errors
    ///
    /// When the same events are to be judged again: what the row says until then.
    pub(crate) async fn give_up_or_keep(
        &self,
        pool: &PgPool,
        events: &JudgedEvents,
        by: Judge,
    ) -> Result<Option<String>, String> {
        if self.is_empty() {
            return Ok(None);
        }
        match keep(pool, events).await {
            Ok(kept) if kept.is_given_up(self.is_refused()) => {
                let said = self.as_given_up(by, kept.tries);
                note_given_up(pool, events.source_id, events.project_id, &said).await;
                Ok(Some(said))
            }
            Ok(_) => Err(self.as_failure()),
            Err(error) => {
                tracing::warn!(source_id = %events.source_id, %error, "SecurityKeptMatches: a try could not be counted");
                Err(self.as_failure())
            }
        }
    }
}

/// What judges events: a rule's run or a feed's check. The Dashboard tells a run that has
/// something to say from one that failed by how it begins (`DetectionOverflow.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Judge {
    Rule,
    Feed,
}

impl Judge {
    pub(crate) fn gave_up(self, on: &str, tries: u32, why: &str) -> String {
        let who = match self {
            Self::Rule => "This run",
            Self::Feed => "This check",
        };
        let times = if tries == 1 { "try" } else { "tries" };
        format!("{who} gave up on {on} after {tries} {times}. {why}")
    }
}

/// Whether something that failed `tries` times since `first_tried_at` is given up: a refusal
/// would be refused again so it is given up at once; anything else is tried for an hour and at
/// least [`MOST_TRIES`] times.
fn is_given_up(
    tries: u32,
    is_refused: bool,
    first_tried_at: DateTime<Utc>,
    now: DateTime<Utc>,
) -> bool {
    is_refused || (tries >= MOST_TRIES && now - first_tried_at >= TRIED_FOR)
}

/// The events a run of a rule or a check of a feed judged, and when it began to.
#[derive(Debug, Clone, Copy)]
pub(crate) struct JudgedEvents {
    pub(crate) source_id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) from: DateTime<Utc>,
    pub(crate) until: DateTime<Utc>,
    pub(crate) began_at: DateTime<Utc>,
}

/// The last run of a rule or a feed that could not write all it matched.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeptRun {
    pub(crate) judged_from: DateTime<Utc>,
    pub(crate) judged_until: DateTime<Utc>,
    pub(crate) first_tried_at: DateTime<Utc>,
    pub(crate) last_tried_at: DateTime<Utc>,
    pub(crate) tries: u32,
}

type KeptRow = (
    Uuid,
    DateTime<Utc>,
    DateTime<Utc>,
    DateTime<Utc>,
    DateTime<Utc>,
    i32,
);

impl KeptRun {
    fn of((_, judged_from, judged_until, first_tried_at, last_tried_at, tries): KeptRow) -> Self {
        Self {
            judged_from,
            judged_until,
            first_tried_at,
            last_tried_at,
            tries: u32::try_from(tries).unwrap_or(0),
        }
    }

    pub(crate) fn is_given_up(&self, is_refused: bool) -> bool {
        is_given_up(
            self.tries,
            is_refused,
            self.first_tried_at,
            self.last_tried_at,
        )
    }
}

/// Those of `source_ids` whose last run could not write all it matched.
///
/// # Errors
///
/// When PostgreSQL cannot be read.
pub(crate) async fn kept_runs(
    pool: &PgPool,
    source_ids: &[Uuid],
) -> Result<BTreeMap<Uuid, KeptRun>, String> {
    let kept: Vec<KeptRow> = sqlx::query_as(
        r#"SELECT "source_id", "judged_from", "judged_until", "first_tried_at", "last_tried_at",
                  "tries"
           FROM "ou_matches_to_write_again"
           WHERE "source_id" = ANY($1) AND "tries" > 0"#,
    )
    .bind(source_ids)
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The events to judge again could not be read: {error}"))?;
    Ok(kept
        .into_iter()
        .map(|run| (run.0, KeptRun::of(run)))
        .collect())
}

/// Notes a try at `events`, which are judged again unless the run comes to its end.
///
/// # Errors
///
/// When PostgreSQL cannot be written.
pub(crate) async fn keep(pool: &PgPool, events: &JudgedEvents) -> Result<KeptRun, sqlx::Error> {
    let kept: KeptRow = sqlx::query_as(
        r#"INSERT INTO "ou_matches_to_write_again" AS kept
               ("source_id", "project_id", "judged_from", "judged_until", "first_tried_at",
                "last_tried_at", "tries")
           VALUES ($1, $2, $3, $4, $5, $5, 1)
           ON CONFLICT ("source_id") DO UPDATE SET
               "first_tried_at" = CASE
                   WHEN kept."tries" > 0
                        AND kept."judged_from" = EXCLUDED."judged_from"
                        AND kept."judged_until" = EXCLUDED."judged_until"
                   THEN kept."first_tried_at" ELSE EXCLUDED."first_tried_at" END,
               "tries" = CASE
                   WHEN kept."tries" > 0
                        AND kept."judged_from" = EXCLUDED."judged_from"
                        AND kept."judged_until" = EXCLUDED."judged_until"
                   THEN kept."tries" + 1 ELSE 1 END,
               "judged_from" = EXCLUDED."judged_from",
               "judged_until" = EXCLUDED."judged_until",
               "last_tried_at" = EXCLUDED."last_tried_at"
           RETURNING "source_id", "judged_from", "judged_until", "first_tried_at",
                     "last_tried_at", "tries""#,
    )
    .bind(events.source_id)
    .bind(events.project_id)
    .bind(events.from)
    .bind(events.until)
    .bind(events.began_at)
    .fetch_one(pool)
    .await?;
    Ok(KeptRun::of(kept))
}

/// Notes what a run of the source gave up on just now: `said`, for its row to say.
pub(crate) async fn note_given_up(pool: &PgPool, source_id: Uuid, project_id: Uuid, said: &str) {
    let noted = sqlx::query(
        r#"INSERT INTO "ou_matches_to_write_again"
               ("source_id", "project_id", "judged_from", "judged_until", "first_tried_at",
                "last_tried_at", "tries", "gave_up_at", "gave_up_on")
           VALUES ($1, $2, now(), now(), now(), now(), 0, now(), $3)
           ON CONFLICT ("source_id") DO UPDATE SET
               "tries" = 0,
               "gave_up_at" = EXCLUDED."gave_up_at",
               "gave_up_on" = EXCLUDED."gave_up_on""#,
    )
    .bind(source_id)
    .bind(project_id)
    .bind(&*storable_text(said))
    .execute(pool)
    .await;
    if let Err(error) = noted {
        tracing::warn!(%source_id, %error, "SecurityKeptMatches: what a run gave up on could not be noted; its row says so until the next one is through");
    }
}

/// Forgets the last run of a source, which wrote all it matched. What stays here for longer does
/// no harm: only the events its rule or feed stands at are judged again.
pub(crate) async fn forget(pool: &PgPool, source_id: Uuid) {
    let forgotten = sqlx::query(
        r#"WITH gone AS (
               DELETE FROM "ou_matches_to_write_again"
               WHERE "source_id" = $1 AND "gave_up_at" IS NULL
           )
           UPDATE "ou_matches_to_write_again"
           SET "tries" = 0
           WHERE "source_id" = $1 AND "gave_up_at" IS NOT NULL"#,
    )
    .bind(source_id)
    .execute(pool)
    .await;
    if let Err(error) = forgotten {
        tracing::warn!(%source_id, %error, "SecurityKeptMatches: a run that is through could not be forgotten");
    }
}

/// What the row of a source says after a run that has nothing to say itself: what one of the last
/// day gave up on.
pub(crate) async fn still_said(
    pool: &PgPool,
    source_id: Uuid,
    now: DateTime<Utc>,
) -> Option<String> {
    let said: Result<Option<String>, sqlx::Error> = sqlx::query_scalar(
        r#"WITH over AS (DELETE FROM "ou_matches_to_write_again"
                         WHERE "source_id" = $1 AND "gave_up_at" <= $2 AND "tries" = 0)
           SELECT "gave_up_on" FROM "ou_matches_to_write_again"
           WHERE "source_id" = $1 AND "gave_up_at" > $2"#,
    )
    .bind(source_id)
    .bind(now - SAID_FOR)
    .fetch_optional(pool)
    .await
    .map(Option::flatten);
    said.unwrap_or_else(|error| {
        tracing::warn!(%source_id, %error, "SecurityKeptMatches: what a run gave up on could not be read; the next one's row says so again");
        None
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_ch::ReadLimit;

    fn refused(why: &str) -> Failure {
        Failure::of_write("The alert", &DbError::BadData(why.to_string()))
    }

    #[test]
    fn what_a_database_says_is_for_the_log_and_what_a_refusal_says_for_people() {
        let failed = Failure::of_write(
            "The case could not be opened",
            &DbError::Database("terminating connection".to_string()),
        );
        assert!(!failed.is_refusal());
        assert_eq!(failed.in_words(), DATABASE_FAILED);
        assert_eq!(
            failed.to_string(),
            "The case could not be opened: terminating connection"
        );
        let refused = refused("Title is too long.");
        assert!(refused.is_refusal());
        assert_eq!(refused.in_words(), "Title is too long.");
        let db_refused = Failure::of_write(
            "The alert",
            &DbError::DatabaseRefusal("invalid byte sequence for encoding \"UTF8\"".to_string()),
        );
        assert!(db_refused.is_refusal());
        assert_eq!(db_refused.in_words(), DATABASE_FAILED);
        assert!(!Failure::from("a read".to_string()).is_refusal());
        let lost = Failure::of_statement("The count", &sqlx::Error::PoolTimedOut);
        assert!(!lost.is_refusal());
        let missing = Failure::of_statement("The count", &sqlx::Error::RowNotFound);
        assert!(missing.is_refusal());
    }

    #[test]
    fn a_request_is_told_what_kept_its_events_from_being_read() {
        let read =
            |error: ClickHouseError| Failure::of_read("The events could not be read", &error);
        for (failure, code, said) in [
            (
                read(ClickHouseError::Timeout("It took too long.".to_string())),
                ExceptionCode::QueryTimeoutException,
                "The events could not be read: ClickHouse query timeout: It took too long.",
            ),
            (
                read(ClickHouseError::TooLarge {
                    limit: ReadLimit::Rows,
                    message: "Try a shorter time range.".to_string(),
                }),
                ExceptionCode::BadDataException,
                "The events could not be read: Try a shorter time range.",
            ),
            (
                read(ClickHouseError::Away("clickhouse:8123 refused".to_string())),
                ExceptionCode::ServiceUnavailableException,
                CLICKHOUSE_AWAY_MESSAGE,
            ),
            (
                Failure::of_what_is_wrong("The rule names no events.".to_string()),
                ExceptionCode::BadDataException,
                "The rule names no events.",
            ),
        ] {
            let answer = PlatformError::from(failure);
            assert!(
                matches!(&answer, PlatformError::Thrown { code: answered, message }
                    if *answered == code && message == said),
                "{answer:?}"
            );
        }
        // What nobody who asks can do anything about is for the log.
        let broken = read(ClickHouseError::Http("no such table".to_string()));
        assert!(matches!(
            PlatformError::from(broken),
            PlatformError::ThrownInternal(why) if why.contains("no such table")
        ));
    }

    #[test]
    fn a_row_says_what_is_not_written_and_why() {
        let mut unwritten = Unwritten::default();
        unwritten.add(Written::Alert, 0, Failure::from("log".to_string()));
        assert!(unwritten.is_empty());
        unwritten.add(Written::Alert, 1, Failure::from("log".to_string()));
        assert!(!unwritten.is_refused());
        assert_eq!(
            unwritten.as_failure(),
            format!("Not written of what matched: 1 alert. {DATABASE_FAILED} The same events are judged again, and nothing opens twice.")
        );
        unwritten.add_each(
            Written::Case,
            [refused("It has no title"), refused("It has no title")],
        );
        unwritten.add(Written::Risk, 1, refused("No"));
        assert_eq!(
            unwritten.as_given_up(Judge::Rule, 3),
            "This run gave up on 2 cases, 1 alert and 1 risk score after 3 tries. It has no title."
        );
        assert!(unwritten
            .as_given_up(Judge::Feed, 3)
            .starts_with("This check "));
    }

    /// Minutes and not seconds: a managed PostgreSQL takes one to two for a standby to take over,
    /// and longer for a new version. A refusal will only be refused again and is given up at once.
    #[test]
    fn a_run_is_tried_for_an_hour_and_one_that_is_refused_is_given_up_at_once() {
        let began = DateTime::<Utc>::UNIX_EPOCH;
        let after = |minutes| began + TimeDelta::minutes(minutes);
        assert!(is_given_up(1, true, began, after(0)));
        assert!(is_given_up(3, true, began, after(2)));
        assert!(!is_given_up(50, false, began, after(59)));
        assert!(is_given_up(3, false, began, after(60)));
        // A rule that runs once an hour, or a server that was off, is not given up any sooner.
        assert!(!is_given_up(2, false, began, after(600)));
    }
}
