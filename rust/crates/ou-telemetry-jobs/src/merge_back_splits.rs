//! `TelemetryException:MergeBackExceptionsSplitByFailedLookups`: the duplicates a failed lookup
//! made before #11027, merged back when their error never happens again (#11113), as Node's
//! `MergeBackExceptionsSplitByFailedLookups` data migration and the job that goes on with it
//! (`Workers/DataMigrations/MergeBackExceptionsSplitByFailedLookups.ts`,
//! `Workers/Jobs/TelemetryException/MergeBackExceptionsSplitByFailedLookups.ts`).
//!
//! Until #11027, an occurrence whose project's exceptions could not be read was filed under its
//! grouping v1 fingerprint. An exception made since grouping v2 (2026-10-30) has none there, so
//! the upsert made a duplicate: a second exception for an old error. One whose error happens
//! again is merged back by its next occurrence; one whose error never happens again kept two
//! rows in the exceptions list, the total split across them. This merges those back, once.
//!
//! What proves a duplicate. Only an occurrence carries the fingerprints it tried, so the
//! duplicate's are worked out from what it stored: its message, stack trace and type.
//! - Its fingerprint must be grouping v1's of that text: then the text is what the occurrence
//!   arrived with, as far as v1 reads it. A row whose fingerprint is anything else proves
//!   nothing, and is left as it is.
//! - Its text's fingerprints are then those an occurrence of it tries, in the order it tries
//!   them; which of them an exception exists under is read as ingest reads it, per project, a
//!   page at a time.
//! - It is a duplicate exactly when ingest's own rule says so
//!   ([`split_by_failed_lookup_of`]): the first exception under a fingerprint tried after v1
//!   was made before it.
//! - And every occurrence of it ClickHouse still keeps says the same: its earliest and latest
//!   ([`OCCURRENCES_READ`] each), each of whose text is grouping v1's of its fingerprint, must
//!   lead to that same exception. One that leads elsewhere, or to none, means the two may not be
//!   one error, and they are left. So is a pair whose occurrences could not be read.
//!
//! Never merged on a guess: a pair it cannot prove is left as two, which a person merges from
//! Similar exceptions. The merge is the one the next occurrence would make ([`heal`]): the older
//! exception survives, takes in the duplicate's count and seen times, both timelines say so,
//! nothing alerts, and Unmerge undoes it.
//!
//! Batched, resumable and bounded. The exceptions made since grouping v2, and before the sweep
//! started, are read in pages of [`PAGE_SIZE`] by id, after the last id read. Where it is is
//! kept in Valkey after each page, under Node's key, so a run cut short - Node's or this one's -
//! goes on where it stopped. Each run reads for [`MERGE_BACK_SPLITS_TIME_BUDGET`] at most; once
//! every exception is read it records [`SWEPT_MARKER_NAME`] and never sweeps again. A read of
//! PostgreSQL that fails stops the run where it is, for the next to go on from. Idempotent, and
//! safe twice at once: the merge locks both rows and merges nothing merged already.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_db_ch::{format_clickhouse_datetime64, ChParamType, QuerySettings, Statement};
use ou_telemetry::exception::{
    compute_occurrence_fingerprints, grouping_text_v1, sha256_hex, ExceptionContent,
};
use ou_telemetry::exception_split_heal::{
    heal, known_key, read_known_groups, split_by_failed_lookup_of, ExceptionSplitByFailedLookup,
    ExceptionSplitHealOutcome, FingerprintCandidate, KnownGroup,
};
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// The job's name, as Node's `RunCron` knows it.
pub const MERGE_BACK_SPLITS_JOB_NAME: &str =
    "TelemetryException:MergeBackExceptionsSplitByFailedLookups";

/// The data migration's name: recorded in `"DataMigrations"` once the upgrade's run of it ran.
pub const MERGE_BACK_SPLITS_MIGRATION_NAME: &str = "MergeBackExceptionsSplitByFailedLookups";

/// Recorded in `"DataMigrations"` once every exception has been read.
pub const SWEPT_MARKER_NAME: &str = "MergeBackExceptionsSplitByFailedLookups:Swept";

/// Exceptions read at once.
pub const PAGE_SIZE: i64 = 100;

/// The most an exception's message, stack trace and type are read, in bytes.
pub const MAX_TEXT_BYTES: i64 = 512 * 1024;

/// A duplicate's earliest occurrences ClickHouse keeps that are read, and its latest.
pub const OCCURRENCES_READ: u64 = 100;

/// How long ClickHouse may take over each of those reads, in seconds.
pub const OCCURRENCE_READ_TIME_LIMIT_SECONDS: u32 = 20;

/// Read before and after the duplicate's seen times, for a clock a little off, in milliseconds.
pub const OCCURRENCE_WINDOW_SLACK_MS: i64 = 60 * 1000;

/// How long a run reads, at most; what is left waits for the next one.
pub const MERGE_BACK_SPLITS_TIME_BUDGET: Duration = Duration::from_secs(10 * 60);

/// Where the sweep is kept in Valkey (Node's `GlobalCache` namespace), and for how long after
/// its last page.
pub const SWEEP_PROGRESS_NAMESPACE: &str = "data-migration-progress";
/// How long Valkey keeps where the sweep is after its last page: sixty days.
pub const SWEEP_PROGRESS_TTL: Duration = Duration::from_secs(60 * 24 * 60 * 60);

/// Below every id: the first page reads from the start.
pub const FIRST_ID: &str = "00000000-0000-0000-0000-000000000000";

/// When grouping v2 shipped (`dc059b0b1ed`, 2026-10-30 23:51 UTC), from the start of that day:
/// no failed lookup made a duplicate before it.
pub fn grouping_v2_since() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 10, 30, 0, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::MIN_UTC)
}

/// The Valkey key where the sweep is kept: Node's `GlobalCache` writes `namespace-key`.
pub fn sweep_progress_key() -> String {
    format!("{SWEEP_PROGRESS_NAMESPACE}-{MERGE_BACK_SPLITS_MIGRATION_NAME}")
}

/// A page of the exceptions made since grouping v2 (at or after `$2`) and before the sweep
/// started (at or before `$4`), after the id `$1`, in id order, `$5` at most: not deleted, not
/// merged, not a row that only keeps a former fingerprint (#10619). An exception's message,
/// stack trace and type are read only when they come to at most `$3` bytes; `textBytes` says
/// how much they come to (`octet_length` reads it from the stored value's header).
pub const SWEEP_PAGE_SQL: &str = r#"SELECT "page"."id", "page"."projectId", "page"."primaryEntityId", "page"."fingerprint", "page"."createdAt", "page"."firstSeenAt", "page"."lastSeenAt", "page"."textBytes", CASE WHEN "page"."textBytes" <= $3::bigint THEN "page"."message" END AS "message", CASE WHEN "page"."textBytes" <= $3::bigint THEN "page"."stackTrace" END AS "stackTrace", CASE WHEN "page"."textBytes" <= $3::bigint THEN "page"."exceptionType" END AS "exceptionType" FROM (SELECT "_id"::text AS "id", "projectId"::text AS "projectId", "primaryEntityId"::text AS "primaryEntityId", "fingerprint", "createdAt", "firstSeenAt", "lastSeenAt", "message", "stackTrace", "exceptionType", (COALESCE(octet_length("message"), 0) + COALESCE(octet_length("stackTrace"), 0) + COALESCE(octet_length("exceptionType"), 0))::bigint AS "textBytes" FROM "TelemetryException" WHERE "_id" > $1::uuid AND "createdAt" >= $2::timestamptz AND "createdAt" <= $4::timestamptz AND "deletedAt" IS NULL AND "mergedIntoTelemetryExceptionId" IS NULL AND "formerFingerprintOfTelemetryExceptionId" IS NULL ORDER BY "_id" ASC LIMIT $5::bigint) AS "page" ORDER BY "page"."id" ASC"#;

/// When a data migration was recorded as run (Node's `PresentedKeysAtRest.EXECUTED_AT_SQL`).
pub const EXECUTED_AT_SQL: &str = r#"SELECT MIN("executedAt") AS "executedAt" FROM "DataMigrations" WHERE "name" = $1 AND "executed" = true AND "deletedAt" IS NULL"#;

/// One exception the sweep reads, as [`SWEEP_PAGE_SQL`] hands it back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweptException {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// Its service (or other resource).
    pub primary_entity_id: Option<String>,
    /// The fingerprint it is under; empty when it has none, as one made through the API may.
    pub fingerprint: String,
    /// When it was made.
    pub created_at: Option<DateTime<Utc>>,
    /// When it was first seen.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// When it was last seen.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// How many bytes its message, stack trace and type come to.
    pub text_bytes: i64,
    /// Its message; `None` when it was not read (more than [`MAX_TEXT_BYTES`]) or none is stored.
    pub message: Option<String>,
    /// Its stack trace, as the message.
    pub stack_trace: Option<String>,
    /// Its type, as the message.
    pub exception_type: Option<String>,
}

/// Where the sweep is: when it started, and the last id it read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepProgress {
    /// When the sweep started: nothing made since can have been split.
    pub cutoff: DateTime<Utc>,
    /// The last id read.
    pub after: String,
}

/// What a page read asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageRequest {
    /// The last id read.
    pub after: String,
    /// Made at or after this.
    pub since: DateTime<Utc>,
    /// Made at or before this.
    pub cutoff: DateTime<Utc>,
    /// The most read.
    pub limit: i64,
    /// The most bytes of text read of one exception.
    pub max_text_bytes: i64,
}

/// What a read of a duplicate's occurrences asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OccurrenceQuery {
    /// The project.
    pub project_id: String,
    /// The service.
    pub primary_entity_id: String,
    /// The duplicate's fingerprint.
    pub fingerprint: String,
    /// From.
    pub from: DateTime<Utc>,
    /// To.
    pub to: DateTime<Utc>,
    /// The most read of the earliest, and of the latest.
    pub limit: u64,
}

/// What a pair's occurrences say of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OccurrenceVerdict {
    /// Every one whose text proves anything leads to the same exception.
    Agree,
    /// One leads to another exception, or to none: they may not be one error.
    Disagree,
    /// They could not be read.
    Unread,
}

/// Why a run stopped where it did: a read of PostgreSQL failed, or a page did not move on. It
/// names the table and the rows, as this is all a person has to go by. The next run goes on from
/// there, the upgrade's too: it leaves the rest to the job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SweepError(pub String);

impl fmt::Display for SweepError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SweepError {}

/// What a sweep reads and writes through: PostgreSQL, ClickHouse, Valkey and the merge
/// ([`DefaultMergeBackSplitsEnvironment`]). Tests hand in their own.
#[async_trait]
pub trait MergeBackSplitsEnvironment: Send + Sync {
    /// Now.
    fn now(&self) -> DateTime<Utc>;
    /// Exceptions read at once.
    fn page_size(&self) -> i64 {
        PAGE_SIZE
    }
    /// What the keyed fingerprints are keyed with: the server's `ENCRYPTION_SECRET`.
    fn encryption_secret(&self) -> &str;
    /// A page of exceptions.
    async fn read_page(&self, request: &PageRequest) -> Result<Vec<SweptException>, SweepError>;
    /// Which of `fingerprints` an exception of the project exists under, as ingest reads it.
    async fn read_known_groups(
        &self,
        project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, SweepError>;
    /// The texts of an exception's earliest and latest occurrences ClickHouse keeps.
    async fn read_occurrence_texts(
        &self,
        query: &OccurrenceQuery,
    ) -> Result<Vec<ExceptionContent>, SweepError>;
    /// Merges the duplicate back, as its next occurrence would.
    async fn heal(&self, pair: &ExceptionSplitByFailedLookup) -> ExceptionSplitHealOutcome;
    /// Where the sweep is; `None` before it started, and when it cannot be read.
    async fn read_progress(&self) -> Option<SweepProgress>;
    /// Keeps where the sweep is; one that cannot be kept is logged.
    async fn write_progress(&self, progress: &SweepProgress);
    /// When the upgrade's run of the data migration was recorded; `None` before.
    async fn read_migrated_at(&self) -> Result<Option<DateTime<Utc>>, SweepError>;
    /// Whether every exception has been read already.
    async fn is_swept(&self) -> Result<bool, SweepError>;
    /// Records that every exception has been read.
    async fn record_swept(&self, at: DateTime<Utc>) -> Result<(), SweepError>;
}

/// What one run of the sweep did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MergeBackSplitsResult {
    /// Every exception made since grouping v2 has been read, now or before.
    pub is_done: bool,
    /// Read and done before this run: nothing was read.
    pub was_swept_before: bool,
    /// The job's run before the upgrade's: nothing was read.
    pub is_waiting_for_upgrade: bool,
    /// Pages read.
    pub pages: u64,
    /// Exceptions read.
    pub read: u64,
    /// Duplicates merged back.
    pub merged: u64,
    /// Left as they are: their text was too long to read.
    pub too_long_to_read: u64,
    /// Left as they are: not grouped by their own text.
    pub not_of_their_own_text: u64,
    /// Left as they are: not a duplicate.
    pub not_a_duplicate: u64,
    /// Left as they are: their occurrences disagree.
    pub occurrences_disagree: u64,
    /// Left as they are: their occurrences could not be read.
    pub occurrences_unread: u64,
    /// Merged already.
    pub already_merged: u64,
    /// Left to a person: merged elsewhere or taken out of a merge by one.
    pub left_to_a_person: u64,
    /// One of the two is gone.
    pub not_found: u64,
    /// The merge failed.
    pub merge_failed: u64,
}

impl MergeBackSplitsResult {
    /// What the run did, in Node's words.
    pub fn summary(&self) -> String {
        if self.was_swept_before {
            return format!(
                "{MERGE_BACK_SPLITS_JOB_NAME}: every exception made since grouping v2 was read before; nothing to do."
            );
        }
        if self.is_waiting_for_upgrade {
            return format!(
                "{MERGE_BACK_SPLITS_JOB_NAME}: waits for the upgrade's run of {MERGE_BACK_SPLITS_MIGRATION_NAME}."
            );
        }
        let left = self.too_long_to_read
            + self.not_of_their_own_text
            + self.not_a_duplicate
            + self.occurrences_disagree
            + self.occurrences_unread
            + self.left_to_a_person
            + self.not_found
            + self.merge_failed;
        format!(
            "{MERGE_BACK_SPLITS_MIGRATION_NAME}: read {} exception(s) made since grouping v2 in {} page(s); merged {} duplicate(s) a failed lookup made before #11027 back into the exception each was split from ({} merged already); left {left} as they are ({} not grouped by their own text, {} not a duplicate, {} whose occurrences disagree, {} whose occurrences could not be read, {} too long to read, {} left to a person, {} gone, {} whose merge failed). {}",
            self.read,
            self.pages,
            self.merged,
            self.already_merged,
            self.not_of_their_own_text,
            self.not_a_duplicate,
            self.occurrences_disagree,
            self.occurrences_unread,
            self.too_long_to_read,
            self.left_to_a_person,
            self.not_found,
            self.merge_failed,
            if self.is_done {
                "Every exception has been read.".to_string()
            } else {
                format!("{MERGE_BACK_SPLITS_JOB_NAME} reads the rest.")
            }
        )
    }
}

/// What an exception stored, as its fingerprints read it: nothing for what it did not store.
pub fn stored_text_of(
    message: Option<&str>,
    stack_trace: Option<&str>,
    exception_type: Option<&str>,
) -> ExceptionContent {
    ExceptionContent {
        message: message.unwrap_or_default().to_string(),
        stack_trace: stack_trace.unwrap_or_default().to_string(),
        exception_type: exception_type.unwrap_or_default().to_string(),
    }
}

/// Whether its text was too long to read ([`SWEEP_PAGE_SQL`] left it out).
pub fn is_too_long_to_read(exception: &SweptException) -> bool {
    exception.text_bytes > MAX_TEXT_BYTES
}

/// The fingerprints an occurrence of `text` tries, as ingest makes them, when `fingerprint` is
/// grouping v1's of it - the text is then what the occurrence arrived with, as far as v1 reads
/// it. `None` otherwise: nothing proves which fingerprints the occurrence tried.
pub fn occurrence_of_text(
    project_id: &str,
    primary_entity_id: Option<&str>,
    fingerprint: &str,
    text: &ExceptionContent,
    encryption_secret: &str,
) -> Option<FingerprintCandidate> {
    let primary_entity_id = primary_entity_id.filter(|id| !id.is_empty())?;
    if project_id.is_empty() || fingerprint.is_empty() {
        return None;
    }
    if sha256_hex(&grouping_text_v1(project_id, primary_entity_id, text)) != fingerprint {
        return None;
    }
    // As it arrived and as it was stored: no rule changed it.
    let fingerprints = compute_occurrence_fingerprints(
        project_id,
        primary_entity_id,
        text,
        Some(text),
        encryption_secret,
    );
    Some(FingerprintCandidate {
        project_id: project_id.to_string(),
        primary_entity_id: Some(primary_entity_id.to_string()),
        v1: fingerprints.fingerprint_v1,
        v2: fingerprints.primary_fingerprint,
        candidates: Some(fingerprints.candidates),
    })
}

/// The exception a fingerprint stands for: where it moved, when it did (#10619).
fn exception_under(
    known: &HashMap<String, KnownGroup>,
    project_id: &str,
    fingerprint: &str,
) -> String {
    known
        .get(&known_key(project_id, fingerprint))
        .and_then(|group| group.moved_to.clone())
        .unwrap_or_else(|| fingerprint.to_string())
}

/// Where the sweep is, as Valkey keeps it; `None` for anything else.
pub fn read_sweep_progress(value: Option<&str>) -> Option<SweepProgress> {
    let parsed: Value = serde_json::from_str(value.filter(|v| !v.is_empty())?).ok()?;
    let object = parsed.as_object()?;
    let cutoff = match object.get("cutoff")? {
        Value::String(text) => DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc),
        _ => return None,
    };
    let after = match object.get("after") {
        Some(Value::String(text)) => text.clone(),
        _ => String::new(),
    };
    Uuid::parse_str(&after).ok()?;
    if after.len() != FIRST_ID.len() {
        return None;
    }
    Some(SweepProgress {
        cutoff,
        after: after.to_lowercase(),
    })
}

/// Where the sweep is, as Valkey keeps it.
pub fn write_sweep_progress(progress: &SweepProgress) -> String {
    json!({
        "cutoff": progress
            .cutoff
            .to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "after": progress.after,
    })
    .to_string()
}

/// The job's run (Node's `continueSweep`): nothing before the upgrade's run of the data
/// migration, so the two do not read the same pages at once, and nothing once every exception
/// has been read.
pub async fn continue_sweep(
    environment: &dyn MergeBackSplitsEnvironment,
    deadline: &JobDeadline,
    time_budget: Option<Duration>,
) -> Result<MergeBackSplitsResult, SweepError> {
    if environment.is_swept().await? {
        return Ok(MergeBackSplitsResult {
            is_done: true,
            was_swept_before: true,
            ..MergeBackSplitsResult::default()
        });
    }
    if environment.read_migrated_at().await?.is_none() {
        return Ok(MergeBackSplitsResult {
            is_waiting_for_upgrade: true,
            ..MergeBackSplitsResult::default()
        });
    }
    sweep(environment, deadline, time_budget).await
}

/// Reads on from where the sweep is, a page at a time, until every exception is read or the
/// time is up, and merges back each duplicate it can prove (Node's `sweep`). Fails when a read
/// of PostgreSQL fails: where it is is kept, page by page, for the next run.
pub async fn sweep(
    environment: &dyn MergeBackSplitsEnvironment,
    deadline: &JobDeadline,
    time_budget: Option<Duration>,
) -> Result<MergeBackSplitsResult, SweepError> {
    let mut result = MergeBackSplitsResult::default();
    if environment.is_swept().await? {
        result.is_done = true;
        result.was_swept_before = true;
        return Ok(result);
    }
    let outcome = sweep_pages(environment, deadline, time_budget, &mut result).await;
    log_result(&result);
    outcome.map(|()| result)
}

async fn sweep_pages(
    environment: &dyn MergeBackSplitsEnvironment,
    deadline: &JobDeadline,
    time_budget: Option<Duration>,
    result: &mut MergeBackSplitsResult,
) -> Result<(), SweepError> {
    let started_at = environment.now();
    let stops_at = time_budget
        .and_then(|budget| ChronoDuration::from_std(budget).ok())
        .map(|budget| started_at + budget);

    let progress = environment.read_progress().await;
    let cutoff = progress.as_ref().map_or(started_at, |kept| kept.cutoff);
    let had_progress = progress.is_some();
    let mut after = progress.map_or_else(|| FIRST_ID.to_string(), |kept| kept.after);

    if !had_progress {
        environment
            .write_progress(&SweepProgress {
                cutoff,
                after: after.clone(),
            })
            .await;
    }

    let page_size = environment.page_size().max(1);
    loop {
        if deadline.has_passed() || stops_at.is_some_and(|at| environment.now() >= at) {
            break;
        }

        let page = environment
            .read_page(&PageRequest {
                after: after.clone(),
                since: grouping_v2_since(),
                cutoff,
                limit: page_size,
                max_text_bytes: MAX_TEXT_BYTES,
            })
            .await?;

        let Some(last) = page.last() else {
            result.is_done = true;
            break;
        };
        let last_id = last.id.to_lowercase();

        // A page that does not move on would be read for ever.
        if last_id.is_empty() || last_id.as_str() <= after.as_str() {
            return Err(SweepError(format!(
                "{MERGE_BACK_SPLITS_MIGRATION_NAME}: a page of exceptions did not move on past {after}."
            )));
        }

        merge_back_page(environment, &page, result).await?;

        after = last_id;
        result.pages += 1;

        environment
            .write_progress(&SweepProgress {
                cutoff,
                after: after.clone(),
            })
            .await;

        if i64::try_from(page.len()).unwrap_or(i64::MAX) < page_size {
            result.is_done = true;
            break;
        }
    }

    if result.is_done {
        environment.record_swept(environment.now()).await?;
    }
    Ok(())
}

/// The duplicates of one page, each merged back once it is proven.
async fn merge_back_page(
    environment: &dyn MergeBackSplitsEnvironment,
    page: &[SweptException],
    result: &mut MergeBackSplitsResult,
) -> Result<(), SweepError> {
    let mut candidates: Vec<(&SweptException, FingerprintCandidate)> = Vec::new();

    for exception in page {
        result.read += 1;

        if is_too_long_to_read(exception) {
            result.too_long_to_read += 1;
            continue;
        }

        let text = stored_text_of(
            exception.message.as_deref(),
            exception.stack_trace.as_deref(),
            exception.exception_type.as_deref(),
        );
        let Some(occurrence) = occurrence_of_text(
            &exception.project_id,
            exception.primary_entity_id.as_deref(),
            &exception.fingerprint,
            &text,
            environment.encryption_secret(),
        ) else {
            result.not_of_their_own_text += 1;
            continue;
        };

        candidates.push((exception, occurrence));
    }

    if candidates.is_empty() {
        return Ok(());
    }

    // Which of their fingerprints an exception exists under, per project, in the order the
    // projects first appear.
    let mut fingerprints_of: BTreeMap<usize, (String, Vec<String>)> = BTreeMap::new();
    let mut project_order: HashMap<String, usize> = HashMap::new();
    for (_, occurrence) in &candidates {
        let next = project_order.len();
        let index = *project_order
            .entry(occurrence.project_id.clone())
            .or_insert(next);
        let entry = fingerprints_of
            .entry(index)
            .or_insert_with(|| (occurrence.project_id.clone(), Vec::new()));
        for fingerprint in occurrence.candidates.iter().flatten() {
            if !entry.1.contains(fingerprint) {
                entry.1.push(fingerprint.clone());
            }
        }
    }

    let mut known: HashMap<String, KnownGroup> = HashMap::new();
    for (project_id, fingerprints) in fingerprints_of.values() {
        look_up(environment, &mut known, project_id, fingerprints).await?;
    }

    for (exception, occurrence) in &candidates {
        let Some(pair) = split_by_failed_lookup_of(occurrence, &occurrence.v1, &known) else {
            result.not_a_duplicate += 1;
            continue;
        };

        match occurrences_agree(environment, exception, &pair, &mut known).await? {
            OccurrenceVerdict::Unread => {
                result.occurrences_unread += 1;
                continue;
            }
            OccurrenceVerdict::Disagree => {
                result.occurrences_disagree += 1;
                continue;
            }
            OccurrenceVerdict::Agree => {}
        }

        match environment.heal(&pair).await {
            ExceptionSplitHealOutcome::Merged => result.merged += 1,
            ExceptionSplitHealOutcome::AlreadyMerged => result.already_merged += 1,
            ExceptionSplitHealOutcome::NotADuplicate => result.not_a_duplicate += 1,
            ExceptionSplitHealOutcome::LeftToAPerson => result.left_to_a_person += 1,
            ExceptionSplitHealOutcome::NotFound => result.not_found += 1,
            ExceptionSplitHealOutcome::Failed => {
                result.merge_failed += 1;
                tracing::warn!(
                    "{MERGE_BACK_SPLITS_MIGRATION_NAME}: could not merge exception {} of project {} back into the exception a failed lookup split it from; it is left as it is, and Merge Exceptions can merge the two.",
                    exception.id,
                    exception.project_id
                );
            }
        }
    }

    Ok(())
}

/// What the project's exceptions say of `fingerprints`, into `known`.
async fn look_up(
    environment: &dyn MergeBackSplitsEnvironment,
    known: &mut HashMap<String, KnownGroup>,
    project_id: &str,
    fingerprints: &[String],
) -> Result<(), SweepError> {
    if fingerprints.is_empty() {
        return Ok(());
    }
    let groups = environment
        .read_known_groups(project_id, fingerprints)
        .await?;
    for fingerprint in fingerprints {
        known.insert(
            known_key(project_id, fingerprint),
            groups.get(fingerprint).cloned().unwrap_or_default(),
        );
    }
    Ok(())
}

/// Whether every occurrence of the duplicate ClickHouse still keeps leads to the exception its
/// stored text does. Each whose text is grouping v1's of its fingerprint is an occurrence
/// ingest's rule can be run for again; one that leads to another exception, or to none,
/// disagrees. One whose text a rule changed proves nothing either way. None kept: the stored
/// text stands alone, as it is the latest of them.
async fn occurrences_agree(
    environment: &dyn MergeBackSplitsEnvironment,
    exception: &SweptException,
    pair: &ExceptionSplitByFailedLookup,
    known: &mut HashMap<String, KnownGroup>,
) -> Result<OccurrenceVerdict, SweepError> {
    let project_id = pair.project_id.as_str();
    let made_at = exception.created_at.map(|at| at.timestamp_millis());
    let first_seen_at = exception.first_seen_at.map(|at| at.timestamp_millis());
    let last_seen_at = exception.last_seen_at.map(|at| at.timestamp_millis());
    // From its first occurrence (or when it was made) to its last (or now).
    let from = match (first_seen_at, made_at) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (one, other) => one.or(other),
    };
    let to = last_seen_at
        .unwrap_or_else(|| environment.now().timestamp_millis())
        .max(made_at.unwrap_or(0));
    let from = from.unwrap_or(to) - OCCURRENCE_WINDOW_SLACK_MS;
    let to = to + OCCURRENCE_WINDOW_SLACK_MS;

    let texts = match environment
        .read_occurrence_texts(&OccurrenceQuery {
            project_id: project_id.to_string(),
            primary_entity_id: pair.primary_entity_id.clone(),
            fingerprint: pair.duplicate.clone(),
            from: DateTime::from_timestamp_millis(from).unwrap_or(DateTime::<Utc>::MIN_UTC),
            to: DateTime::from_timestamp_millis(to).unwrap_or(DateTime::<Utc>::MAX_UTC),
            limit: OCCURRENCES_READ,
        })
        .await
    {
        Ok(texts) => texts,
        Err(err) => {
            tracing::warn!(
                "{MERGE_BACK_SPLITS_MIGRATION_NAME}: could not read the occurrences of exception {} of project {project_id}; it is left as it is: {err}",
                exception.id
            );
            return Ok(OccurrenceVerdict::Unread);
        }
    };

    let mut seen: HashSet<(String, String, String)> = HashSet::new();
    let mut occurrences: Vec<FingerprintCandidate> = Vec::new();
    for text in texts {
        let key = (
            text.message.clone(),
            text.stack_trace.clone(),
            text.exception_type.clone(),
        );
        if !seen.insert(key) {
            continue;
        }
        if let Some(occurrence) = occurrence_of_text(
            project_id,
            Some(&pair.primary_entity_id),
            &pair.duplicate,
            &text,
            environment.encryption_secret(),
        ) {
            occurrences.push(occurrence);
        }
    }

    let mut unread: Vec<String> = Vec::new();
    for occurrence in &occurrences {
        for fingerprint in occurrence.candidates.iter().flatten() {
            if !known.contains_key(&known_key(project_id, fingerprint))
                && !unread.contains(fingerprint)
            {
                unread.push(fingerprint.clone());
            }
        }
    }
    look_up(environment, known, project_id, &unread).await?;

    let original = exception_under(known, project_id, &pair.original);
    for occurrence in &occurrences {
        let agrees = split_by_failed_lookup_of(occurrence, &pair.duplicate, known)
            .is_some_and(|other| exception_under(known, project_id, &other.original) == original);
        if !agrees {
            return Ok(OccurrenceVerdict::Disagree);
        }
    }
    Ok(OccurrenceVerdict::Agree)
}

fn log_result(result: &MergeBackSplitsResult) {
    tracing::info!("{}", result.summary());
}

/// The sweep on the worker's stores: PostgreSQL, ClickHouse, Valkey and the merge.
#[derive(Debug, Clone)]
pub struct DefaultMergeBackSplitsEnvironment {
    deps: ExecutorDeps,
}

impl DefaultMergeBackSplitsEnvironment {
    /// The sweep on `deps`.
    pub fn new(deps: &ExecutorDeps) -> Self {
        Self { deps: deps.clone() }
    }

    async fn executed_at(&self, name: &str) -> Result<Option<DateTime<Utc>>, SweepError> {
        sqlx::query_scalar(EXECUTED_AT_SQL)
            .bind(name)
            .fetch_one(&self.deps.pool)
            .await
            .map_err(|err| {
                SweepError(format!(
                    r#"could not read when "{name}" ran from the table "DataMigrations": {err}"#
                ))
            })
    }
}

/// A row of [`SWEEP_PAGE_SQL`], column by column: an exception made through the API may have no
/// fingerprint, message, stack trace, type and seen times.
type SweptRow = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<i64>,
    Option<String>,
    Option<String>,
    Option<String>,
);

#[async_trait]
impl MergeBackSplitsEnvironment for DefaultMergeBackSplitsEnvironment {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }

    fn encryption_secret(&self) -> &str {
        self.deps.service.encryption_secret()
    }

    async fn read_page(&self, request: &PageRequest) -> Result<Vec<SweptException>, SweepError> {
        let rows: Vec<SweptRow> = sqlx::query_as(SWEEP_PAGE_SQL)
            .bind(&request.after)
            .bind(request.since)
            .bind(request.max_text_bytes)
            .bind(request.cutoff)
            .bind(request.limit)
            .fetch_all(&self.deps.pool)
            .await
            .map_err(|err| {
                SweepError(format!(
                    r#"could not read the {} exceptions after {} from the table "TelemetryException": {err}"#,
                    request.limit, request.after
                ))
            })?;
        Ok(rows
            .into_iter()
            .map(
                |(
                    id,
                    project_id,
                    primary_entity_id,
                    fingerprint,
                    created_at,
                    first_seen_at,
                    last_seen_at,
                    text_bytes,
                    message,
                    stack_trace,
                    exception_type,
                )| SweptException {
                    id,
                    project_id,
                    primary_entity_id,
                    fingerprint: fingerprint.unwrap_or_default(),
                    created_at,
                    first_seen_at,
                    last_seen_at,
                    text_bytes: text_bytes.unwrap_or(0),
                    message,
                    stack_trace,
                    exception_type,
                },
            )
            .collect())
    }

    async fn read_known_groups(
        &self,
        project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, SweepError> {
        read_known_groups(&self.deps.pool, project_id, fingerprints)
            .await
            .map_err(|err| {
                SweepError(format!(
                    r#"could not look up {} fingerprints of project {project_id} in the table "TelemetryException": {err}"#,
                    fingerprints.len()
                ))
            })
    }

    /// The texts of an exception's earliest and latest occurrences ClickHouse still keeps -
    /// [`OCCURRENCES_READ`] of each, originals only (a crash another reporter repeated is
    /// counted nowhere, #9923) - between `from` and `to`, each read bounded by the table's order
    /// (project, time), the fingerprint's skip index, the limit and
    /// [`OCCURRENCE_READ_TIME_LIMIT_SECONDS`].
    async fn read_occurrence_texts(
        &self,
        query: &OccurrenceQuery,
    ) -> Result<Vec<ExceptionContent>, SweepError> {
        let Some(clickhouse) = &self.deps.clickhouse else {
            return Err(SweepError(
                "ClickHouse is not configured, so the occurrences cannot be read".to_string(),
            ));
        };
        let settings = QuerySettings {
            max_execution_time_secs: Some(OCCURRENCE_READ_TIME_LIMIT_SECONDS),
            ..QuerySettings::default()
        };
        let mut texts = Vec::new();
        for order in ["ASC", "DESC"] {
            let mut statement = Statement::new();
            statement.push_sql(
                "SELECT message, stackTrace, exceptionType FROM ExceptionItemV3 WHERE projectId = ",
            );
            statement.push_param(ChParamType::String, query.project_id.clone());
            statement.push_sql(" AND primaryEntityId = ");
            statement.push_param(ChParamType::String, query.primary_entity_id.clone());
            statement.push_sql(" AND fingerprint = ");
            statement.push_param(ChParamType::String, query.fingerprint.clone());
            statement.push_sql(" AND time >= ");
            statement.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(query.from),
            );
            statement.push_sql(" AND time <= ");
            statement.push_param(
                ChParamType::DateTime64,
                format_clickhouse_datetime64(query.to),
            );
            // One crash, counted once (`EXCEPTION_ORIGINALS_SQL`); the order is a word of this
            // file's, never data.
            statement.push_sql(" AND retentionDate >= now() AND duplicateOf = '' ORDER BY time ");
            statement.push_sql(order);
            statement.push_sql(" LIMIT ");
            statement.push_param(ChParamType::UInt64, query.limit.max(1).to_string());
            let rows = clickhouse
                .query_statement_json_values(&statement, &settings)
                .await
                .map_err(|err| SweepError(err.to_string()))?;
            for row in rows {
                let text_of = |key: &str| {
                    row.get(key)
                        .and_then(Value::as_str)
                        .filter(|v| !v.is_empty())
                };
                texts.push(stored_text_of(
                    text_of("message"),
                    text_of("stackTrace"),
                    text_of("exceptionType"),
                ));
            }
        }
        Ok(texts)
    }

    async fn heal(&self, pair: &ExceptionSplitByFailedLookup) -> ExceptionSplitHealOutcome {
        heal(&self.deps.pool, pair).await
    }

    async fn read_progress(&self) -> Option<SweepProgress> {
        match self.deps.cache.get(&sweep_progress_key()).await {
            Ok(value) => read_sweep_progress(value.as_deref()),
            Err(err) => {
                tracing::warn!(
                    "{MERGE_BACK_SPLITS_MIGRATION_NAME}: could not read where the sweep is from Valkey; it starts from the first exception, which merges nothing twice: {err}"
                );
                None
            }
        }
    }

    async fn write_progress(&self, progress: &SweepProgress) {
        if let Err(err) = self
            .deps
            .cache
            .set(
                &sweep_progress_key(),
                write_sweep_progress(progress),
                SWEEP_PROGRESS_TTL,
            )
            .await
        {
            tracing::warn!(
                "{MERGE_BACK_SPLITS_MIGRATION_NAME}: could not keep where the sweep is in Valkey; a run cut short starts again from the first exception: {err}"
            );
        }
    }

    async fn read_migrated_at(&self) -> Result<Option<DateTime<Utc>>, SweepError> {
        self.executed_at(MERGE_BACK_SPLITS_MIGRATION_NAME).await
    }

    async fn is_swept(&self) -> Result<bool, SweepError> {
        Ok(self.executed_at(SWEPT_MARKER_NAME).await?.is_some())
    }

    async fn record_swept(&self, at: DateTime<Utc>) -> Result<(), SweepError> {
        // Two runs at once record it once, or twice, which reads the same.
        if self.is_swept().await? {
            return Ok(());
        }
        sqlx::query(
            r#"INSERT INTO "DataMigrations"
               ("_id", "createdAt", "updatedAt", "version", "name", "executed", "executedAt", "createdByActorType")
               VALUES ($1, NOW(), NOW(), 1, $2, TRUE, $3, 'System')"#,
        )
        .bind(Uuid::new_v4())
        .bind(SWEPT_MARKER_NAME)
        .bind(at)
        .execute(&self.deps.pool)
        .await
        .map_err(|err| {
            SweepError(format!(
                r#"could not record "{SWEPT_MARKER_NAME}" in the table "DataMigrations": {err}"#
            ))
        })?;
        Ok(())
    }
}

/// Puts the job on `registry`, reading and writing through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        MERGE_BACK_SPLITS_JOB_NAME,
        Arc::new(MergeBackSplitsExecutor { deps: deps.clone() }),
    );
}

#[derive(Debug, Clone)]
struct MergeBackSplitsExecutor {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for MergeBackSplitsExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let environment = DefaultMergeBackSplitsEnvironment::new(&self.deps);
        match continue_sweep(
            &environment,
            &ctx.deadline,
            Some(MERGE_BACK_SPLITS_TIME_BUDGET),
        )
        .await
        {
            Ok(result) => Ok(JobExecutionResult {
                records_processed: result.merged,
                summary: result.summary(),
            }),
            Err(err) => {
                tracing::error!(
                    "{MERGE_BACK_SPLITS_JOB_NAME}: the sweep stopped; the next run goes on from where it did: {err}"
                );
                Err(HandlerError::failed_because(format!(
                    "{MERGE_BACK_SPLITS_JOB_NAME}: the sweep stopped; the next run goes on from where it did: {err}"
                ), &err))
            }
        }
    }
}
