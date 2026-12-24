//! `TelemetryException:MergeBackExceptionsSplitByFailedLookups`: the duplicates a failed lookup
//! made before #11027 are merged back into the exceptions they were split from, as Node's
//! `MergeBackExceptionsSplitByFailedLookups` merged them, from where the last run stopped.
//!
//! The sweep's mechanics run against a world of the test's own that answers every read as its
//! statement would; the job itself runs against real PostgreSQL and ClickHouse. Every
//! fingerprint is the real one, made as ingest makes it.

use crate::common::{
    clickhouse_with, deps, passed_deadline, run_job, write_unchecked, AnyError, TestResult,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use ou_db_ch::ClickHouseClient;
use ou_telemetry::exception::{compute_occurrence_fingerprints, ExceptionContent};
use ou_telemetry::exception_split_heal::{
    ExceptionSplitByFailedLookup, ExceptionSplitHealOutcome, KnownGroup,
};
use ou_telemetry_jobs::merge_back_splits::{
    continue_sweep, grouping_v2_since, read_sweep_progress, sweep, sweep_progress_key,
    write_sweep_progress, DefaultMergeBackSplitsEnvironment, MergeBackSplitsEnvironment,
    MergeBackSplitsResult, OccurrenceQuery, PageRequest, SweepError, SweepProgress, SweptException,
    FIRST_ID, MERGE_BACK_SPLITS_JOB_NAME, SWEPT_MARKER_NAME,
};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::execution::JobDeadline;
use ou_workers::not_ported::NOT_PORTED_JOBS;
use ou_workers::ExecutorDeps;
use serde_json::json;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;
use uuid::Uuid;

const PROJECT: &str = "11113000-0000-4000-8000-0000000000a1";
const SERVICE: &str = "11113000-0000-4000-8000-0000000000b1";
const SECRET: &str = "a-secret-of-the-tests";

fn day(offset: i64) -> DateTime<Utc> {
    grouping_v2_since() + ChronoDuration::days(offset)
}

/// An exception grouped by its frames: v3's and v4's fingerprints are v2's.
fn frames_text(name: &str) -> ExceptionContent {
    ExceptionContent {
        exception_type: "TypeError".to_string(),
        message: format!("Cannot read properties of undefined (reading '{name}')"),
        stack_trace: format!(
            "TypeError: Cannot read properties of undefined (reading '{name}')\n    at load{name} (/app/src/{name}.js:10:5)\n    at main (/app/src/index.js:3:1)"
        ),
    }
}

/// Two errors grouping v1 cannot tell apart: it runs the normalized message, the stack trace
/// and the type together with nothing between them, so "PaymentGateway" thrown as an Error and
/// "Payment" thrown as a GatewayError hash alike. Grouping v2 keeps them apart.
fn one_for_v1() -> ExceptionContent {
    ExceptionContent {
        exception_type: "Error".to_string(),
        message: "PaymentGateway".to_string(),
        stack_trace: String::new(),
    }
}

fn other_for_v1() -> ExceptionContent {
    ExceptionContent {
        exception_type: "GatewayError".to_string(),
        message: "Payment".to_string(),
        stack_trace: String::new(),
    }
}

// ============================================================================
// The sweep against a world of the test's own
// ============================================================================

#[derive(Debug, Clone)]
struct WorldRow {
    exception: SweptException,
}

#[derive(Debug, Default)]
struct WorldState {
    rows: Vec<WorldRow>,
    /// Who exists under which fingerprint, by fingerprint: when each was made.
    groups: HashMap<String, KnownGroup>,
    occurrences: HashMap<String, Vec<ExceptionContent>>,
    progress: Option<SweepProgress>,
    swept_at: Option<DateTime<Utc>>,
    migrated: bool,
    now: Option<DateTime<Utc>>,
    /// How far the clock moves at each page read.
    tick: ChronoDuration,
    page_reads: Vec<PageRequest>,
    heals: Vec<ExceptionSplitByFailedLookup>,
    occurrence_reads: Vec<OccurrenceQuery>,
    progress_writes: Vec<SweepProgress>,
    occurrences_fail: bool,
    lookup_fails: bool,
    stuck_page: bool,
}

#[derive(Debug, Default)]
struct World {
    state: Mutex<WorldState>,
    page_size: i64,
}

fn now_of(state: &WorldState) -> DateTime<Utc> {
    state.now.unwrap_or_else(|| day(28))
}

impl World {
    fn new(page_size: i64) -> Self {
        let world = Self {
            state: Mutex::new(WorldState::default()),
            page_size,
        };
        world.with(|state| state.migrated = true);
        world
    }

    fn with<T>(&self, change: impl FnOnce(&mut WorldState) -> T) -> T {
        let mut state = match self.state.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        change(&mut state)
    }

    /// An exception made at `made_at` under `fingerprint`, storing `text`.
    fn add(
        &self,
        id_number: u64,
        fingerprint: &str,
        text: &ExceptionContent,
        made_at: DateTime<Utc>,
    ) {
        let id = format!("11113000-0000-4000-8000-{id_number:012x}");
        self.with(|state| {
            state.rows.push(WorldRow {
                exception: SweptException {
                    id,
                    project_id: PROJECT.to_string(),
                    primary_entity_id: Some(SERVICE.to_string()),
                    fingerprint: fingerprint.to_string(),
                    created_at: Some(made_at),
                    first_seen_at: Some(made_at),
                    last_seen_at: Some(made_at + ChronoDuration::hours(1)),
                    text_bytes: i64::try_from(
                        text.message.len() + text.stack_trace.len() + text.exception_type.len(),
                    )
                    .unwrap_or(i64::MAX),
                    message: Some(text.message.clone()),
                    stack_trace: Some(text.stack_trace.clone()),
                    exception_type: Some(text.exception_type.clone()),
                },
            });
            state.groups.insert(
                fingerprint.to_string(),
                KnownGroup {
                    exists: true,
                    moved_to: None,
                    created_at_ms: Some(made_at.timestamp_millis()),
                    merged_into: None,
                },
            );
        });
    }
}

#[async_trait]
impl MergeBackSplitsEnvironment for World {
    fn now(&self) -> DateTime<Utc> {
        self.with(|state| now_of(state))
    }

    fn page_size(&self) -> i64 {
        self.page_size
    }

    fn encryption_secret(&self) -> &str {
        SECRET
    }

    async fn read_page(&self, request: &PageRequest) -> Result<Vec<SweptException>, SweepError> {
        self.with(|state| {
            state.page_reads.push(request.clone());
            let next = now_of(state) + state.tick;
            state.now = Some(next);
            let mut rows: Vec<SweptException> = state
                .rows
                .iter()
                .map(|row| row.exception.clone())
                .filter(|row| {
                    state.stuck_page
                        || (row.id.as_str() > request.after.as_str()
                            && row
                                .created_at
                                .is_some_and(|at| at >= request.since && at <= request.cutoff))
                })
                .collect();
            rows.sort_by(|a, b| a.id.cmp(&b.id));
            rows.truncate(usize::try_from(request.limit).unwrap_or(usize::MAX));
            Ok(rows)
        })
    }

    async fn read_known_groups(
        &self,
        _project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, SweepError> {
        self.with(|state| {
            if state.lookup_fails {
                return Err(SweepError("the lookup failed".to_string()));
            }
            Ok(fingerprints
                .iter()
                .filter_map(|fingerprint| {
                    state
                        .groups
                        .get(fingerprint)
                        .map(|group| (fingerprint.clone(), group.clone()))
                })
                .collect())
        })
    }

    async fn read_occurrence_texts(
        &self,
        query: &OccurrenceQuery,
    ) -> Result<Vec<ExceptionContent>, SweepError> {
        self.with(|state| {
            state.occurrence_reads.push(query.clone());
            if state.occurrences_fail {
                return Err(SweepError("ClickHouse is down".to_string()));
            }
            Ok(state
                .occurrences
                .get(&query.fingerprint)
                .cloned()
                .unwrap_or_default())
        })
    }

    async fn heal(&self, pair: &ExceptionSplitByFailedLookup) -> ExceptionSplitHealOutcome {
        self.with(|state| {
            state.heals.push(pair.clone());
            ExceptionSplitHealOutcome::Merged
        })
    }

    async fn read_progress(&self) -> Option<SweepProgress> {
        self.with(|state| state.progress.clone())
    }

    async fn write_progress(&self, progress: &SweepProgress) {
        self.with(|state| {
            state.progress = Some(progress.clone());
            state.progress_writes.push(progress.clone());
        });
    }

    async fn read_migrated_at(&self) -> Result<Option<DateTime<Utc>>, SweepError> {
        Ok(self.with(|state| state.migrated.then(|| day(1))))
    }

    async fn is_swept(&self) -> Result<bool, SweepError> {
        Ok(self.with(|state| state.swept_at.is_some()))
    }

    async fn record_swept(&self, at: DateTime<Utc>) -> Result<(), SweepError> {
        self.with(|state| state.swept_at = Some(at));
        Ok(())
    }
}

/// The fingerprints `text` has in the test's project and service.
fn fingerprints(text: &ExceptionContent) -> ou_telemetry::exception::OccurrenceFingerprints {
    compute_occurrence_fingerprints(PROJECT, SERVICE, text, None, SECRET)
}

#[tokio::test]
async fn a_duplicate_is_merged_into_the_exception_it_was_split_from() -> TestResult {
    let world = World::new(100);
    let text = frames_text("cart");
    let fps = fingerprints(&text);
    // The exception made under grouping v2's fingerprint, and the duplicate a failed lookup
    // made under v1's a week later.
    world.add(1, &fps.hashes.v2, &text, day(1));
    world.add(2, &fps.hashes.v1, &text, day(8));

    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;

    assert_eq!(result.merged, 1);
    assert_eq!(result.read, 2);
    // The original's own text is grouping v2's, not v1's: it proves nothing of itself.
    assert_eq!(result.not_of_their_own_text, 1);
    assert!(result.is_done);
    world.with(|state| {
        assert_eq!(
            state.heals,
            vec![ExceptionSplitByFailedLookup {
                project_id: PROJECT.to_string(),
                primary_entity_id: SERVICE.to_string(),
                duplicate: fps.hashes.v1.clone(),
                original: fps.hashes.v2.clone(),
            }]
        );
        // Read for the duplicate alone, over its seen times and a minute either side.
        assert_eq!(state.occurrence_reads.len(), 1);
        let read = &state.occurrence_reads[0];
        assert_eq!(read.fingerprint, fps.hashes.v1);
        assert_eq!(read.from, day(8) - ChronoDuration::minutes(1));
        assert_eq!(
            read.to,
            day(8) + ChronoDuration::hours(1) + ChronoDuration::minutes(1)
        );
        assert_eq!(read.limit, 100);
        assert!(state.swept_at.is_some());
    });
    Ok(())
}

#[tokio::test]
async fn a_lookalike_that_is_not_provably_a_duplicate_is_left() -> TestResult {
    let world = World::new(100);
    // Made before the exception its text finds: never one.
    let before = frames_text("before");
    let before_fps = fingerprints(&before);
    world.add(1, &before_fps.hashes.v2, &before, day(5));
    world.add(2, &before_fps.hashes.v1, &before, day(2));
    // No exception under any fingerprint its text tries later: its error is its own.
    let alone = frames_text("alone");
    world.add(3, &fingerprints(&alone).hashes.v1, &alone, day(3));
    // Its stored text is not what it arrived as: nothing proves which fingerprints it tried.
    let scrubbed = frames_text("scrubbed");
    let scrubbed_fps = fingerprints(&scrubbed);
    world.add(4, &scrubbed_fps.hashes.v2, &scrubbed, day(1));
    let mut hidden = scrubbed.clone();
    hidden.message = "Cannot read properties of undefined (reading '[REDACTED]')".to_string();
    world.add(5, &scrubbed_fps.hashes.v1, &hidden, day(6));

    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;

    assert_eq!(result.merged, 0);
    assert_eq!(result.not_a_duplicate, 2);
    assert_eq!(result.not_of_their_own_text, 3);
    world.with(|state| assert!(state.heals.is_empty()));
    Ok(())
}

#[tokio::test]
async fn every_occurrence_clickhouse_keeps_must_lead_to_the_same_exception() -> TestResult {
    let one = one_for_v1();
    let other = other_for_v1();
    let one_fps = fingerprints(&one);
    let other_fps = fingerprints(&other);
    // Grouping v1 cannot tell the two apart; v2 can.
    assert_eq!(one_fps.hashes.v1, other_fps.hashes.v1);
    assert_ne!(one_fps.hashes.v2, other_fps.hashes.v2);

    // One of them leads to no exception at all: left.
    let world = World::new(100);
    world.add(1, &one_fps.hashes.v2, &one, day(1));
    world.add(2, &one_fps.hashes.v1, &one, day(8));
    world.with(|state| {
        state
            .occurrences
            .insert(one_fps.hashes.v1.clone(), vec![one.clone(), other.clone()]);
    });
    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert_eq!(result.occurrences_disagree, 1);
    assert_eq!(result.merged, 0);

    // Every one leads to the same exception: merged.
    let world = World::new(100);
    world.add(1, &one_fps.hashes.v2, &one, day(1));
    world.add(2, &one_fps.hashes.v1, &one, day(8));
    world.with(|state| {
        state
            .occurrences
            .insert(one_fps.hashes.v1.clone(), vec![one.clone(), one.clone()]);
    });
    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert_eq!(result.merged, 1);

    // They could not be read: left, and the sweep goes on.
    let world = World::new(100);
    world.add(1, &one_fps.hashes.v2, &one, day(1));
    world.add(2, &one_fps.hashes.v1, &one, day(8));
    world.with(|state| state.occurrences_fail = true);
    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert_eq!(result.occurrences_unread, 1);
    assert_eq!(result.merged, 0);
    assert!(result.is_done);
    Ok(())
}

fn add_noise(world: &World, count: u64) {
    for number in 1..=count {
        // Texts whose fingerprints are not grouping v1's of them: read, and left.
        world.add(
            number,
            &format!("fingerprint-{number}"),
            &frames_text("noise"),
            day(2),
        );
    }
}

#[tokio::test]
async fn pages_are_read_in_id_order_and_where_the_sweep_is_is_kept_after_each() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 5);

    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;

    assert_eq!(result.pages, 3);
    assert_eq!(result.read, 5);
    assert!(result.is_done);
    world.with(|state| {
        let afters: Vec<&str> = state
            .page_reads
            .iter()
            .map(|read| read.after.as_str())
            .collect();
        assert_eq!(
            afters,
            vec![
                FIRST_ID,
                "11113000-0000-4000-8000-000000000002",
                "11113000-0000-4000-8000-000000000004",
            ]
        );
        // The cut-off is when the sweep started, the same for every page.
        assert!(state.page_reads.iter().all(|read| read.cutoff == day(28)));
        assert!(state
            .page_reads
            .iter()
            .all(|read| read.since == grouping_v2_since()));
        let kept: Vec<&str> = state
            .progress_writes
            .iter()
            .map(|progress| progress.after.as_str())
            .collect();
        assert_eq!(
            kept,
            vec![
                FIRST_ID,
                "11113000-0000-4000-8000-000000000002",
                "11113000-0000-4000-8000-000000000004",
                "11113000-0000-4000-8000-000000000005",
            ]
        );
    });
    Ok(())
}

#[tokio::test]
async fn a_full_last_page_reads_once_more_finds_nothing_and_is_done() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 4);
    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert_eq!(result.pages, 2);
    assert!(result.is_done);
    world.with(|state| assert_eq!(state.page_reads.len(), 3));
    Ok(())
}

#[tokio::test]
async fn it_goes_on_from_where_it_is_kept_with_the_first_runs_cutoff() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 5);
    let first_cutoff = day(20);
    world.with(|state| {
        state.progress = Some(SweepProgress {
            cutoff: first_cutoff,
            after: "11113000-0000-4000-8000-000000000003".to_string(),
        });
    });

    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;

    assert_eq!(result.read, 2);
    world.with(|state| {
        assert_eq!(
            state.page_reads[0].after,
            "11113000-0000-4000-8000-000000000003"
        );
        assert!(state
            .page_reads
            .iter()
            .all(|read| read.cutoff == first_cutoff));
    });
    Ok(())
}

#[tokio::test]
async fn it_stops_at_its_time_budget_between_pages_and_the_next_run_goes_on() -> TestResult {
    let world = World::new(1);
    add_noise(&world, 5);
    world.with(|state| state.tick = ChronoDuration::minutes(4));

    let first = continue_sweep(
        &world,
        &JobDeadline::none(),
        Some(Duration::from_secs(10 * 60)),
    )
    .await?;
    // Pages at minute 0 and 4 start within the budget; the one at 8 too; then it is up.
    assert_eq!(first.pages, 3);
    assert!(!first.is_done);
    world.with(|state| assert!(state.swept_at.is_none()));

    let second = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert_eq!(second.read, 2);
    assert!(second.is_done);
    Ok(())
}

#[tokio::test]
async fn it_stops_when_its_jobs_deadline_passes() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 3);
    let result = continue_sweep(&world, &passed_deadline(), None).await?;
    assert_eq!(result.pages, 0);
    assert!(!result.is_done);
    world.with(|state| {
        assert!(state.page_reads.is_empty());
        assert!(state.swept_at.is_none());
    });
    Ok(())
}

#[tokio::test]
async fn a_lookup_that_fails_stops_the_run_before_its_page_is_counted_done() -> TestResult {
    let world = World::new(100);
    let text = frames_text("cart");
    let fps = fingerprints(&text);
    world.add(1, &fps.hashes.v2, &text, day(1));
    world.add(2, &fps.hashes.v1, &text, day(8));
    world.with(|state| state.lookup_fails = true);

    let outcome = continue_sweep(&world, &JobDeadline::none(), None).await;

    assert!(outcome.is_err());
    world.with(|state| {
        // Where it is stays before the page, which the next run reads again.
        assert_eq!(
            state.progress.as_ref().map(|p| p.after.as_str()),
            Some(FIRST_ID)
        );
        assert!(state.swept_at.is_none());
    });
    Ok(())
}

#[tokio::test]
async fn a_page_that_does_not_move_on_is_refused_rather_than_read_for_ever() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 2);
    world.with(|state| {
        state.stuck_page = true;
        state.progress = Some(SweepProgress {
            cutoff: day(28),
            after: "11113000-0000-4000-8000-000000000002".to_string(),
        });
    });
    let outcome = continue_sweep(&world, &JobDeadline::none(), None).await;
    assert!(matches!(outcome, Err(SweepError(message)) if message.contains("did not move on")));
    Ok(())
}

#[tokio::test]
async fn once_every_exception_is_read_it_is_recorded_and_a_run_after_reads_nothing() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 1);
    let first = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert!(first.is_done);
    let reads = world.with(|state| state.page_reads.len());

    let second = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert_eq!(
        second,
        MergeBackSplitsResult {
            is_done: true,
            was_swept_before: true,
            ..MergeBackSplitsResult::default()
        }
    );
    let swept_again = sweep(&world, &JobDeadline::none(), None).await?;
    assert!(swept_again.was_swept_before);
    world.with(|state| assert_eq!(state.page_reads.len(), reads));
    Ok(())
}

#[tokio::test]
async fn the_job_waits_for_the_upgrades_run_of_the_data_migration() -> TestResult {
    let world = World::new(2);
    add_noise(&world, 1);
    world.with(|state| state.migrated = false);
    let result = continue_sweep(&world, &JobDeadline::none(), None).await?;
    assert!(result.is_waiting_for_upgrade);
    world.with(|state| assert!(state.page_reads.is_empty()));
    Ok(())
}

#[test]
fn where_the_sweep_is_reads_back_as_it_was_written_and_nothing_else_reads_as_anything() {
    let progress = SweepProgress {
        cutoff: Utc
            .with_ymd_and_hms(2026, 11, 27, 12, 0, 0)
            .single()
            .unwrap_or_default(),
        after: "11113000-0000-4000-8000-0000000000ff".to_string(),
    };
    let written = write_sweep_progress(&progress);
    assert_eq!(
        written,
        r#"{"after":"11113000-0000-4000-8000-0000000000ff","cutoff":"2026-11-27T12:00:00.000Z"}"#
    );
    assert_eq!(read_sweep_progress(Some(&written)), Some(progress.clone()));
    // As Node wrote it, with its keys the other way round and an id in capitals.
    assert_eq!(
        read_sweep_progress(Some(
            r#"{"cutoff":"2026-11-27T12:00:00.000Z","after":"11113000-0000-4000-8000-0000000000FF"}"#
        )),
        Some(progress)
    );
    for value in [
        None,
        Some(""),
        Some("not json"),
        Some("[]"),
        Some(r#"{"cutoff":"never","after":"11113000-0000-4000-8000-0000000000ff"}"#),
        Some(r#"{"cutoff":"2026-11-27T12:00:00.000Z","after":"not-an-id"}"#),
        Some(r#"{"cutoff":"2026-11-27T12:00:00.000Z"}"#),
    ] {
        assert_eq!(read_sweep_progress(value), None, "{value:?}");
    }
    assert_eq!(
        sweep_progress_key(),
        "data-migration-progress-MergeBackExceptionsSplitByFailedLookups"
    );
}

// ============================================================================
// The job against real PostgreSQL and ClickHouse
// ============================================================================

/// A project, as the exceptions' timelines need one.
async fn project_row(pool: &PgPool) -> Result<Uuid, AnyError> {
    let project = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "Project" ("_id", "createdAt", "updatedAt", "version", "name", "slug")
               VALUES ('{project}', NOW(), NOW(), 1, 'Exceptions', 'exceptions-{}')"#,
            &project.simple().to_string()[..8]
        ),
    )
    .await?;
    Ok(project)
}

/// A `TelemetryException` row as the ingest leaves it.
#[allow(clippy::too_many_arguments)]
async fn exception_row(
    pool: &PgPool,
    project: Uuid,
    service: Uuid,
    fingerprint: &str,
    text: &ExceptionContent,
    made_at: DateTime<Utc>,
    count: i32,
    last_seen_at: DateTime<Utc>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let data = json!({
        "_id": id,
        "version": 1,
        "projectId": project,
        "primaryEntityId": service,
        "primaryEntityType": "Service",
        "fingerprint": fingerprint,
        "message": text.message,
        "stackTrace": text.stack_trace,
        "exceptionType": text.exception_type,
        "occuranceCount": count,
        "createdAt": made_at,
        "updatedAt": made_at,
        "firstSeenAt": made_at,
        "lastSeenAt": last_seen_at,
        "isResolved": false,
        "isArchived": false,
    })
    .to_string()
    .replace('\'', "''");
    let columns = r#""_id", "version", "projectId", "primaryEntityId", "primaryEntityType", "fingerprint", "message", "stackTrace", "exceptionType", "occuranceCount", "createdAt", "updatedAt", "firstSeenAt", "lastSeenAt", "isResolved", "isArchived""#;
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "TelemetryException" ({columns})
               SELECT {columns} FROM jsonb_populate_record(NULL::"TelemetryException", '{data}')"#
        ),
    )
    .await?;
    Ok(id)
}

/// An exception with what the API requires and nothing else: no fingerprint, message, stack
/// trace, type and seen times.
async fn bare_exception_row(
    pool: &PgPool,
    project: Uuid,
    service: Uuid,
    made_at: DateTime<Utc>,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "TelemetryException" ("_id", "version", "projectId", "primaryEntityId", "createdAt")
               VALUES ('{id}', 1, '{project}', '{service}', '{}')"#,
            made_at.to_rfc3339()
        ),
    )
    .await?;
    Ok(id)
}

/// The first page of the sweep, after the id `after`.
fn page_after(after: &str) -> PageRequest {
    PageRequest {
        after: after.to_string(),
        since: grouping_v2_since(),
        cutoff: Utc::now(),
        limit: 100,
        max_text_bytes: 1024,
    }
}

/// Occurrences of an exception as the ingest writes them to ClickHouse.
async fn occurrences(
    clickhouse: &ClickHouseClient,
    project: Uuid,
    service: Uuid,
    fingerprint: &str,
    texts: &[(&ExceptionContent, DateTime<Utc>)],
) -> Result<(), AnyError> {
    let mut body = String::new();
    for (text, at) in texts {
        let row = json!({
            "projectId": project.to_string(),
            "primaryEntityId": service.to_string(),
            "primaryEntityType": "Service",
            "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": at.timestamp_nanos_opt().unwrap_or_default(),
            "exceptionType": text.exception_type,
            "stackTrace": text.stack_trace,
            "message": text.message,
            "fingerprint": fingerprint,
            "duplicateOf": "",
            "sessionId": "",
            "userId": "",
            "serviceEntityKey": "",
            "hostEntityKey": "",
            "k8sPodEntityKey": "",
            "k8sNodeEntityKey": "",
            "k8sClusterEntityKey": "",
            "containerEntityKey": "",
            "attributes": {},
            "entityKeys": [],
            "retentionDate": "2099-01-01 00:00:00",
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
        });
        body.push_str(&row.to_string());
        body.push('\n');
    }
    clickhouse
        .insert_json_each_row_bytes("ExceptionItemV3", body.as_bytes())
        .await?;
    Ok(())
}

async fn run(deps: &ExecutorDeps) -> Result<u64, AnyError> {
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_telemetry_jobs::register_executors(&mut registry, deps);
    let spec = find_job_spec(MERGE_BACK_SPLITS_JOB_NAME, false).ok_or("the job's spec")?;
    assert!(registry.runs(spec), "the job runs on the server");
    let executor = registry.resolve(spec);
    let outcome = run_job(
        executor.as_ref(),
        MERGE_BACK_SPLITS_JOB_NAME,
        JobDeadline::none(),
    )
    .await??;
    Ok(outcome.records_processed)
}

/// What became of an exception: what it is merged into, by whom, its count, its seen times.
async fn state_of(
    pool: &PgPool,
    id: Uuid,
) -> Result<
    (
        Option<Uuid>,
        Option<Uuid>,
        i32,
        Option<DateTime<Utc>>,
        Option<DateTime<Utc>>,
    ),
    AnyError,
> {
    Ok(sqlx::query_as(
        r#"SELECT "mergedIntoTelemetryExceptionId", "mergedByUserId", "occuranceCount", "firstSeenAt", "lastSeenAt"
           FROM "TelemetryException" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?)
}

/// An exception's timeline: each entry's type, related exception, person and actor.
async fn activity_of(
    pool: &PgPool,
    id: Uuid,
) -> Result<Vec<(String, Option<Uuid>, Option<Uuid>, Option<String>)>, AnyError> {
    Ok(sqlx::query_as(
        r#"SELECT "activityType", "relatedTelemetryExceptionId", "userId", "createdByActorType"
           FROM "TelemetryExceptionActivity" WHERE "telemetryExceptionId" = $1 ORDER BY "createdAt""#,
    )
    .bind(id)
    .fetch_all(pool)
    .await?)
}

/// A database as an install upgraded mid-sweep leaves it: the upgrade's run of the data
/// migration recorded, the sweep not done.
async fn mid_sweep(pool: &PgPool) -> TestResult {
    sqlx::query(r#"DELETE FROM "DataMigrations" WHERE "name" = $1"#)
        .bind(SWEPT_MARKER_NAME)
        .execute(pool)
        .await?;
    Ok(())
}

async fn is_swept(pool: &PgPool) -> Result<bool, AnyError> {
    Ok(sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "DataMigrations" WHERE "name" = $1 AND "executed" = true)"#,
    )
    .bind(SWEPT_MARKER_NAME)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn the_job_merges_back_a_duplicate_from_postgres_and_clickhouse_once() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse_with(&["ExceptionItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(clickhouse.clone());
    assert!(NOT_PORTED_JOBS
        .iter()
        .all(|entry| entry.job != MERGE_BACK_SPLITS_JOB_NAME));
    mid_sweep(&pool).await?;

    let project = project_row(&pool).await?;
    let service = Uuid::new_v4();
    let secret = deps.service.encryption_secret().to_string();
    let text = frames_text("cart");
    let fps = compute_occurrence_fingerprints(
        &project.to_string(),
        &service.to_string(),
        &text,
        None,
        &secret,
    );
    let original = exception_row(
        &pool,
        project,
        service,
        &fps.hashes.v2,
        &text,
        day(1),
        5,
        day(2),
    )
    .await?;
    let duplicate = exception_row(
        &pool,
        project,
        service,
        &fps.hashes.v1,
        &text,
        day(8),
        3,
        day(9),
    )
    .await?;
    // Its occurrences ClickHouse keeps say the same: each leads to the original.
    occurrences(
        &clickhouse,
        project,
        service,
        &fps.hashes.v1,
        &[
            (&text, day(8) + ChronoDuration::hours(2)),
            (&text, day(9) - ChronoDuration::hours(1)),
        ],
    )
    .await?;

    assert_eq!(run(&deps).await?, 1);

    // The older one survives, its first seen as it was, and takes in the duplicate's count
    // and seen times; the duplicate is merged into it, by no person.
    let (survivor_merged_into, _, survivor_count, survivor_first, survivor_last) =
        state_of(&pool, original).await?;
    assert_eq!(survivor_merged_into, None);
    assert_eq!(survivor_count, 8);
    assert_eq!(survivor_first, Some(day(1)));
    assert_eq!(survivor_last, Some(day(9)));
    let (merged_into, merged_by, duplicate_count, _, _) = state_of(&pool, duplicate).await?;
    assert_eq!(merged_into, Some(original));
    assert_eq!(merged_by, None);
    assert_eq!(duplicate_count, 3);
    // Both timelines say so, as OneUptime.
    assert_eq!(
        activity_of(&pool, original).await?,
        vec![(
            "Merged".to_string(),
            Some(duplicate),
            None,
            Some("System".to_string())
        )]
    );
    assert_eq!(
        activity_of(&pool, duplicate).await?,
        vec![(
            "MergedInto".to_string(),
            Some(original),
            None,
            Some("System".to_string())
        )]
    );
    // Every exception was read: recorded, and where it stopped is kept where Node kept it.
    assert!(is_swept(&pool).await?);
    let kept = deps.cache.get(&sweep_progress_key()).await?;
    let kept = read_sweep_progress(kept.as_deref()).ok_or("where the sweep is, kept")?;
    let last = original.max(duplicate).to_string();
    assert_eq!(kept.after, last);

    // A run after reads nothing and merges nothing again.
    assert_eq!(run(&deps).await?, 0);
    assert_eq!(activity_of(&pool, original).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn the_job_leaves_what_it_cannot_prove_and_what_a_person_decided() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse_with(&["ExceptionItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(clickhouse.clone());
    mid_sweep(&pool).await?;
    let secret = deps.service.encryption_secret().to_string();
    let project = project_row(&pool).await?;
    let service = Uuid::new_v4();
    let fingerprints_of = |text: &ExceptionContent| {
        compute_occurrence_fingerprints(
            &project.to_string(),
            &service.to_string(),
            text,
            None,
            &secret,
        )
    };

    // One of its occurrences ClickHouse keeps leads to no exception: the two may not be one
    // error.
    let one = one_for_v1();
    let other = other_for_v1();
    let one_fps = fingerprints_of(&one);
    exception_row(
        &pool,
        project,
        service,
        &one_fps.hashes.v2,
        &one,
        day(1),
        4,
        day(2),
    )
    .await?;
    let lookalike = exception_row(
        &pool,
        project,
        service,
        &one_fps.hashes.v1,
        &one,
        day(8),
        2,
        day(9),
    )
    .await?;
    occurrences(
        &clickhouse,
        project,
        service,
        &one_fps.hashes.v1,
        &[
            (&one, day(8) + ChronoDuration::hours(1)),
            (&other, day(8) + ChronoDuration::hours(3)),
        ],
    )
    .await?;

    // A person took this one out of a merge: their call stands.
    let unmerged_text = frames_text("checkout");
    let unmerged_fps = fingerprints_of(&unmerged_text);
    let kept_apart_from = exception_row(
        &pool,
        project,
        service,
        &unmerged_fps.hashes.v2,
        &unmerged_text,
        day(1),
        1,
        day(1),
    )
    .await?;
    let kept_apart = exception_row(
        &pool,
        project,
        service,
        &unmerged_fps.hashes.v1,
        &unmerged_text,
        day(10),
        1,
        day(10),
    )
    .await?;
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "TelemetryExceptionActivity" ("projectId", "telemetryExceptionId", "activityType", "relatedTelemetryExceptionId", "version", "isAssigneeNotified", "createdByActorType")
               VALUES ('{project}', '{kept_apart}', 'UnmergedFrom', '{kept_apart_from}', 1, true, 'User')"#
        ),
    )
    .await?;

    // Made before the exception its text finds: never one.
    let older_text = frames_text("search");
    let older_fps = fingerprints_of(&older_text);
    exception_row(
        &pool,
        project,
        service,
        &older_fps.hashes.v2,
        &older_text,
        day(6),
        1,
        day(6),
    )
    .await?;
    let older = exception_row(
        &pool,
        project,
        service,
        &older_fps.hashes.v1,
        &older_text,
        day(3),
        1,
        day(3),
    )
    .await?;

    assert_eq!(run(&deps).await?, 0);

    for id in [lookalike, kept_apart, older] {
        let (merged_into, _, _, _, _) = state_of(&pool, id).await?;
        assert_eq!(merged_into, None, "{id} is left as it is");
    }
    assert!(is_swept(&pool).await?);
    Ok(())
}

#[tokio::test]
async fn an_exception_without_a_fingerprint_is_left_as_it_is_and_the_sweep_goes_on() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse_with(&["ExceptionItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(clickhouse);
    mid_sweep(&pool).await?;
    let project = project_row(&pool).await?;
    let service = Uuid::new_v4();
    let bare = bare_exception_row(&pool, project, service, day(3)).await?;

    let page = DefaultMergeBackSplitsEnvironment::new(&deps)
        .read_page(&page_after(FIRST_ID))
        .await?;
    let read: Vec<_> = page
        .iter()
        .map(|row| (row.id.clone(), row.fingerprint.as_str(), row.text_bytes))
        .collect();
    assert_eq!(read, [(bare.to_string(), "", 0)]);

    let text = frames_text("basket");
    let fps = compute_occurrence_fingerprints(
        &project.to_string(),
        &service.to_string(),
        &text,
        None,
        deps.service.encryption_secret(),
    );
    let mut made = Vec::new();
    for (fingerprint, on) in [(&fps.hashes.v2, day(1)), (&fps.hashes.v1, day(8))] {
        made.push(exception_row(&pool, project, service, fingerprint, &text, on, 1, on).await?);
    }

    assert_eq!(run(&deps).await?, 1, "the duplicate beside it is merged");
    assert!(is_swept(&pool).await?);
    assert_eq!(state_of(&pool, made[1]).await?.0, Some(made[0]));
    let (merged_into, merged_by, count, first_seen, last_seen) = state_of(&pool, bare).await?;
    assert_eq!((merged_into, merged_by, count), (None, None, 1));
    assert_eq!((first_seen, last_seen), (None, None));
    Ok(())
}

#[tokio::test]
async fn a_page_that_cannot_be_read_is_named_with_its_table_and_its_place() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(r#"ALTER TABLE "TelemetryException" RENAME COLUMN "stackTrace" TO "trace""#)
        .execute(&pool)
        .await?;
    let after = "11113000-0000-4000-8000-0000000000ff";

    let read = DefaultMergeBackSplitsEnvironment::new(&deps(&pool))
        .read_page(&page_after(after))
        .await;

    let Err(SweepError(message)) = read else {
        return Err("a table without one of its columns was read".into());
    };
    let expected = format!(
        r#"could not read the 100 exceptions after {after} from the table "TelemetryException": "#
    );
    assert!(message.starts_with(&expected), "{message}");
    assert!(message.contains("stackTrace"), "{message}");
    Ok(())
}

#[tokio::test]
async fn the_job_merges_into_where_the_original_was_merged_since() -> TestResult {
    merged_into_where_the_original_was_merged(true).await
}

#[tokio::test]
async fn the_job_merges_into_an_exception_without_a_fingerprint_the_original_was_merged_into(
) -> TestResult {
    merged_into_where_the_original_was_merged(false).await
}

/// The duplicate of an exception a person merged into another one is merged into that one, which
/// has a fingerprint or, made through the API, none.
async fn merged_into_where_the_original_was_merged(survivor_has_one: bool) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(clickhouse_with(&["ExceptionItemV3"]).await?);
    let deps = deps(&pool).with_clickhouse(clickhouse.clone());
    mid_sweep(&pool).await?;
    let secret = deps.service.encryption_secret().to_string();
    let project = project_row(&pool).await?;
    let service = Uuid::new_v4();

    let text = frames_text("profile");
    let fps = compute_occurrence_fingerprints(
        &project.to_string(),
        &service.to_string(),
        &text,
        None,
        &secret,
    );
    let survivor = exception_row(
        &pool,
        project,
        service,
        "a-survivor-a-person-chose",
        &frames_text("other"),
        day(0),
        10,
        day(3),
    )
    .await?;
    if !survivor_has_one {
        sqlx::query(r#"UPDATE "TelemetryException" SET "fingerprint" = NULL WHERE "_id" = $1"#)
            .bind(survivor)
            .execute(&pool)
            .await?;
    }
    let original = exception_row(
        &pool,
        project,
        service,
        &fps.hashes.v2,
        &text,
        day(1),
        5,
        day(2),
    )
    .await?;
    sqlx::query(
        r#"UPDATE "TelemetryException" SET "mergedIntoTelemetryExceptionId" = $1, "mergedAt" = now(), "occuranceCount" = 5 WHERE "_id" = $2"#,
    )
    .bind(survivor)
    .bind(original)
    .execute(&pool)
    .await?;
    let duplicate = exception_row(
        &pool,
        project,
        service,
        &fps.hashes.v1,
        &text,
        day(8),
        2,
        day(8),
    )
    .await?;

    assert_eq!(run(&deps).await?, 1);

    let (merged_into, _, _, _, _) = state_of(&pool, duplicate).await?;
    assert_eq!(merged_into, Some(survivor));
    let (_, _, survivor_count, _, survivor_last) = state_of(&pool, survivor).await?;
    assert_eq!(survivor_count, 12);
    assert_eq!(survivor_last, Some(day(8)));
    Ok(())
}

#[tokio::test]
async fn the_job_does_nothing_on_an_install_that_was_swept() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);
    // A new install records the sweep done, as Node's did: there is nothing to merge back.
    assert!(is_swept(&pool).await?);
    let project = project_row(&pool).await?;
    let service = Uuid::new_v4();
    let text = frames_text("cart");
    let fps = compute_occurrence_fingerprints(
        &project.to_string(),
        &service.to_string(),
        &text,
        None,
        deps.service.encryption_secret(),
    );
    exception_row(
        &pool,
        project,
        service,
        &fps.hashes.v2,
        &text,
        day(1),
        1,
        day(1),
    )
    .await?;
    let duplicate = exception_row(
        &pool,
        project,
        service,
        &fps.hashes.v1,
        &text,
        day(8),
        1,
        day(8),
    )
    .await?;

    assert_eq!(run(&deps).await?, 0);

    let (merged_into, _, _, _, _) = state_of(&pool, duplicate).await?;
    assert_eq!(merged_into, None);
    assert_eq!(deps.cache.get(&sweep_progress_key()).await?, None);
    Ok(())
}

#[derive(Debug)]
struct OutcomeWorld {
    inner: World,
    outcomes: Mutex<std::collections::VecDeque<ExceptionSplitHealOutcome>>,
}

#[async_trait]
impl MergeBackSplitsEnvironment for OutcomeWorld {
    fn now(&self) -> DateTime<Utc> {
        self.inner.now()
    }
    fn page_size(&self) -> i64 {
        self.inner.page_size()
    }
    fn encryption_secret(&self) -> &str {
        self.inner.encryption_secret()
    }
    async fn read_page(&self, request: &PageRequest) -> Result<Vec<SweptException>, SweepError> {
        self.inner.read_page(request).await
    }
    async fn read_known_groups(
        &self,
        project_id: &str,
        fingerprints: &[String],
    ) -> Result<HashMap<String, KnownGroup>, SweepError> {
        self.inner.read_known_groups(project_id, fingerprints).await
    }
    async fn read_occurrence_texts(
        &self,
        query: &OccurrenceQuery,
    ) -> Result<Vec<ExceptionContent>, SweepError> {
        self.inner.read_occurrence_texts(query).await
    }
    async fn heal(&self, _pair: &ExceptionSplitByFailedLookup) -> ExceptionSplitHealOutcome {
        self.outcomes
            .lock()
            .ok()
            .and_then(|mut q| q.pop_front())
            .unwrap_or(ExceptionSplitHealOutcome::Merged)
    }
    async fn read_progress(&self) -> Option<SweepProgress> {
        self.inner.read_progress().await
    }
    async fn write_progress(&self, progress: &SweepProgress) {
        self.inner.write_progress(progress).await;
    }
    async fn read_migrated_at(&self) -> Result<Option<DateTime<Utc>>, SweepError> {
        self.inner.read_migrated_at().await
    }
    async fn is_swept(&self) -> Result<bool, SweepError> {
        self.inner.is_swept().await
    }
    async fn record_swept(&self, at: DateTime<Utc>) -> Result<(), SweepError> {
        self.inner.record_swept(at).await
    }
}

#[tokio::test]
async fn sweep_covers_error_display_summary_variants_too_long_and_all_heal_outcomes() -> TestResult
{
    // 1. SweepError Display + all MergeBackSplitsResult::summary() branches
    let e1 = SweepError("boom".to_string());
    assert_eq!(e1.to_string(), "boom");

    let swept_res = MergeBackSplitsResult {
        was_swept_before: true,
        ..MergeBackSplitsResult::default()
    };
    assert!(swept_res.summary().contains("was read before"));
    let waiting_res = MergeBackSplitsResult {
        is_waiting_for_upgrade: true,
        ..MergeBackSplitsResult::default()
    };
    assert!(waiting_res.summary().contains("waits for the upgrade"));
    assert!(MergeBackSplitsResult::default()
        .summary()
        .contains("read 0"));

    // 2. Too-long exception text, duplicate occurrence texts, and all 5 non-Merged heal outcomes
    let inner = World::new(50);
    let huge_text = ExceptionContent {
        exception_type: "HugeErr".to_string(),
        message: "x".repeat(600_000),
        stack_trace: String::new(),
    };
    inner.add(1, "fp-huge", &huge_text, day(5));

    let mut id_num = 10u64;
    let outcomes = [
        ExceptionSplitHealOutcome::AlreadyMerged,
        ExceptionSplitHealOutcome::NotADuplicate,
        ExceptionSplitHealOutcome::LeftToAPerson,
        ExceptionSplitHealOutcome::NotFound,
        ExceptionSplitHealOutcome::Failed,
    ];
    for (idx, _) in outcomes.iter().enumerate() {
        let text = frames_text(&format!("heal-case-{idx}"));
        let fps = fingerprints(&text);
        inner.add(id_num, &fps.hashes.v2, &text, day(1));
        inner.add(id_num + 1, &fps.hashes.v1, &text, day(8));
        // Duplicate occurrence texts exercise `seen.insert(key) == false` continue!
        inner.with(|s| {
            s.occurrences
                .insert(fps.hashes.v1.clone(), vec![text.clone(), text.clone()]);
        });
        id_num += 2;
    }

    let env = OutcomeWorld {
        inner,
        outcomes: Mutex::new(outcomes.into_iter().collect()),
    };
    let res = sweep(&env, &JobDeadline::none(), None).await?;
    assert_eq!(res.too_long_to_read, 1);
    assert_eq!(res.already_merged, 1);
    assert_eq!(res.left_to_a_person, 1);
    assert_eq!(res.not_found, 1);
    assert_eq!(res.merge_failed, 1);
    assert!(res.not_a_duplicate >= 1);
    assert!(res.is_done);
    Ok(())
}
