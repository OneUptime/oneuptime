//! New and rising exceptions (Node's `NewExceptionDetector` and `ExceptionSpikeDetector`).

use std::collections::{BTreeSet, HashMap};

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_db_ch::{ChParamType, QuerySettings, Statement};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sqlx::postgres::{PgArguments, PgRow};
use sqlx::query::Query;
use sqlx::{PgPool, Postgres, Row};
use uuid::Uuid;

use super::about::{places, Place};
use super::exception_text::{
    build_exception_failure_mode_key, build_exception_label, build_exception_spike_detail,
    build_new_exception_detail, read_own_code, sanitize_exception_message, ExceptionOwnCodeReading,
    ExceptionSpikeDetail, NewExceptionDetail, EXCEPTION_LABEL_MESSAGE_MAX_LENGTH,
};
use super::over::OVER_AFTER_DAYS;
use super::store::STATUS_DISMISSED;
use super::{
    clickhouse_time, to_fixed, DetectorContext, InsightCandidate, InsightDetector, EXCEPTION_SPIKE,
    NEW_EXCEPTION, SEVERITY_HIGH, SEVERITY_MEDIUM,
};

/// The error classes that never file an insight: a user's error and an expected denial are
/// not defects of the code (`NON_ACTIONABLE_ERROR_CLASSES`).
pub const NON_ACTIONABLE_ERROR_CLASSES: [&str; 2] = ["user-error", "expected-denial"];

/// Only exceptions first seen this recently are new: over two days, so that what fails once a
/// night is found again in its second night. An older one is looked at for spikes.
pub const NEW_EXCEPTION_LOOKBACK_HOURS: i64 = 48;
/// An exception is found while it goes on: it was raised this recently.
pub const NEW_EXCEPTION_ONGOING_HOURS: i64 = 1;
/// For this long after a service, a host or another resource became known, nobody can tell which
/// of its exceptions are new and which it always had: only one that is loud is filed.
pub const NEW_EXCEPTION_FIRST_DAY_HOURS: i64 = 24;
/// A group must have been raised this often to count.
pub const NEW_EXCEPTION_MIN_OCCURRENCE_COUNT: i64 = 3;
/// A new failure mode this loud is High.
pub const NEW_EXCEPTION_HIGH_SEVERITY_OCCURRENCE_COUNT: i64 = 50;
/// How many exception groups one scan reads.
pub const NEW_EXCEPTION_GROUP_SCAN_LIMIT: i64 = 100;
/// How many new failure modes one scan files.
pub const NEW_EXCEPTION_CANDIDATE_LIMIT: usize = 25;
/// How many groups one scan reads of the exceptions that an insight told of before.
const TOLD_EXCEPTION_GROUP_SCAN_LIMIT: i64 = 1000;

/// The spike window.
pub const EXCEPTION_SPIKE_RECENT_WINDOW_HOURS: i64 = 1;
/// The baseline before it.
pub const EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS: i64 = 24;
/// The fewest occurrences in the spike window that count.
pub const EXCEPTION_SPIKE_MIN_RECENT_COUNT: u64 = 10;
/// Recent against usual that counts as a spike.
pub const EXCEPTION_SPIKE_MIN_MULTIPLIER: f64 = 5.0;
/// A spike this steep is High.
pub const EXCEPTION_SPIKE_HIGH_SEVERITY_MULTIPLIER: f64 = 10.0;
/// How many exceptions one scan checks.
pub const EXCEPTION_SPIKE_CANDIDATE_LIMIT: i64 = 25;

/// The most exceptions merged into one whose occurrences count with it
/// (`MAX_MERGED_FINGERPRINTS_PER_EXCEPTION`).
pub const MAX_MERGED_FINGERPRINTS_PER_EXCEPTION: i64 = 100;

/// One `TelemetryException` group as the detectors read it.
#[derive(Debug, Clone, PartialEq)]
pub struct ExceptionGroupRow {
    /// `_id`.
    pub id: Uuid,
    /// `message`.
    pub message: Option<String>,
    /// `exceptionType`.
    pub exception_type: Option<String>,
    /// `fingerprint`: what its occurrences carry.
    pub fingerprint: Option<String>,
    /// `occuranceCount` (sic).
    pub occurrence_count: i64,
    /// `firstSeenAt`.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// `lastSeenAt`.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// `primaryEntityId`: the service (or host, cluster ...) it was raised in.
    pub primary_entity_id: Option<Uuid>,
}

impl ExceptionGroupRow {
    /// What it was raised in, when `places` knows it.
    fn place<'a>(&self, places: &'a HashMap<Uuid, Place>) -> Option<&'a Place> {
        places.get(&self.primary_entity_id?)
    }
}

fn exception_group_of_row(row: &PgRow) -> Result<ExceptionGroupRow, sqlx::Error> {
    Ok(ExceptionGroupRow {
        id: row.try_get("_id")?,
        message: row.try_get("message")?,
        exception_type: row.try_get("exceptionType")?,
        fingerprint: row.try_get("fingerprint")?,
        occurrence_count: i64::from(
            row.try_get::<Option<i32>, _>("occuranceCount")?
                .unwrap_or(0),
        ),
        first_seen_at: row.try_get("firstSeenAt")?,
        last_seen_at: row.try_get("lastSeenAt")?,
        primary_entity_id: row.try_get("primaryEntityId")?,
    })
}

/// The groups `e` of the project `$1` that a finding may be about, as `which` says: none that
/// somebody closed, none of the classes `$2` ([`NON_ACTIONABLE_ERROR_CLASSES`]), and none that was
/// merged into another one, on which it counts already.
fn open_groups(which: &str) -> String {
    format!(
        r#"SELECT e."_id", e."message", e."exceptionType", e."fingerprint", e."occuranceCount",
                  e."firstSeenAt", e."lastSeenAt", e."primaryEntityId"
             FROM "TelemetryException" e
            WHERE e."projectId" = $1 AND e."deletedAt" IS NULL
              AND e."mergedIntoTelemetryExceptionId" IS NULL
              AND e."formerFingerprintOfTelemetryExceptionId" IS NULL
              AND e."isResolved" = FALSE AND e."isArchived" = FALSE
              AND NOT (e."errorClass" = ANY($2))
              AND {which}"#
    )
}

async fn read_groups(
    pool: &PgPool,
    query: Query<'_, Postgres, PgArguments>,
) -> Result<Vec<ExceptionGroupRow>, String> {
    let rows = query
        .fetch_all(pool)
        .await
        .map_err(|error| error.to_string())?;
    rows.iter()
        .map(exception_group_of_row)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| error.to_string())
}

/// Whether a new failure mode is filed, and how urgent it is. Where `place` became known less than
/// a day before it was first seen, it may be an old one that is only seen for the first time: it
/// is filed when it is loud.
pub fn evaluate_new_exception(
    occurrence_count: i64,
    first_seen_at: Option<DateTime<Utc>>,
    place: Option<&Place>,
) -> Option<&'static str> {
    if occurrence_count >= NEW_EXCEPTION_HIGH_SEVERITY_OCCURRENCE_COUNT {
        return Some(SEVERITY_HIGH);
    }
    let is_known_for_a_day = |place: &Place| {
        let first_day = ChronoDuration::hours(NEW_EXCEPTION_FIRST_DAY_HOURS);
        first_seen_at.is_none_or(|first_seen| first_seen >= place.known_since + first_day)
    };
    (occurrence_count >= NEW_EXCEPTION_MIN_OCCURRENCE_COUNT && place.is_none_or(is_known_for_a_day))
        .then_some(SEVERITY_MEDIUM)
}

/// One failure mode: the groups sharing a service, a type and a normalized message.
#[derive(Debug, Clone, PartialEq)]
pub struct NewExceptionFailureMode {
    /// Its identity.
    pub failure_mode_key: String,
    /// Its loudest group: what the insight links to and is named by.
    pub representative: ExceptionGroupRow,
    /// Every group's occurrences, summed.
    pub total_occurrence_count: i64,
    /// How many groups it has.
    pub group_count: usize,
    /// Its earliest group's first occurrence.
    pub first_seen_at: Option<DateTime<Utc>>,
    /// The last occurrence of any of its groups.
    pub last_seen_at: Option<DateTime<Utc>>,
    /// The representative's message, sanitized.
    pub safe_message: String,
}

fn is_better_representative(candidate: &ExceptionGroupRow, current: &ExceptionGroupRow) -> bool {
    if candidate.occurrence_count != current.occurrence_count {
        return candidate.occurrence_count > current.occurrence_count;
    }
    if let (Some(candidate_at), Some(current_at)) = (candidate.first_seen_at, current.first_seen_at)
    {
        if candidate_at != current_at {
            return candidate_at < current_at;
        }
    }
    candidate.id.to_string() < current.id.to_string()
}

/// The groups rolled up into failure modes, loudest first (Node's `bucketIntoFailureModes`).
pub fn bucket_into_failure_modes(groups: &[ExceptionGroupRow]) -> Vec<NewExceptionFailureMode> {
    let mut order: Vec<String> = Vec::new();
    let mut buckets: HashMap<String, NewExceptionFailureMode> = HashMap::new();

    for group in groups {
        let entity = group.primary_entity_id.map(|id| id.to_string());
        let key = build_exception_failure_mode_key(
            entity.as_deref(),
            group.exception_type.as_deref(),
            group.message.as_deref(),
        );
        match buckets.get_mut(&key) {
            None => {
                order.push(key.clone());
                buckets.insert(
                    key.clone(),
                    NewExceptionFailureMode {
                        failure_mode_key: key,
                        representative: group.clone(),
                        total_occurrence_count: group.occurrence_count,
                        group_count: 1,
                        first_seen_at: group.first_seen_at,
                        last_seen_at: group.last_seen_at,
                        safe_message: sanitize_exception_message(
                            group.message.as_deref().unwrap_or_default(),
                        ),
                    },
                );
            }
            Some(existing) => {
                existing.total_occurrence_count += group.occurrence_count;
                existing.group_count += 1;
                existing.last_seen_at = existing.last_seen_at.max(group.last_seen_at);
                if let Some(first_seen) = group.first_seen_at {
                    if existing.first_seen_at.is_none_or(|at| first_seen < at) {
                        existing.first_seen_at = Some(first_seen);
                    }
                }
                if is_better_representative(group, &existing.representative) {
                    existing.representative = group.clone();
                    existing.safe_message =
                        sanitize_exception_message(group.message.as_deref().unwrap_or_default());
                }
            }
        }
    }

    let mut modes: Vec<NewExceptionFailureMode> = order
        .into_iter()
        .filter_map(|key| buckets.remove(&key))
        .collect();
    modes.sort_by(|a, b| {
        b.total_occurrence_count
            .cmp(&a.total_occurrence_count)
            .then_with(|| a.failure_mode_key.cmp(&b.failure_mode_key))
    });
    modes
}

/// Where in their own code the given exceptions were raised: one read of their stack
/// traces (Node's `ExceptionOwnCode.readMany`). A failed read files them without it.
async fn read_own_code_of(
    pool: &PgPool,
    project_id: Uuid,
    exception_ids: &[Uuid],
) -> HashMap<Uuid, ExceptionOwnCodeReading> {
    let mut readings = HashMap::new();
    if exception_ids.is_empty() {
        return readings;
    }
    let rows = sqlx::query(
        r#"SELECT "_id", "stackTrace" FROM "TelemetryException"
           WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(exception_ids)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for row in rows {
                let (Ok(id), Ok(stack_trace)) = (
                    row.try_get::<Uuid, _>("_id"),
                    row.try_get::<Option<String>, _>("stackTrace"),
                ) else {
                    continue;
                };
                readings.insert(id, read_own_code(stack_trace.as_deref()));
            }
        }
        Err(error) => tracing::debug!(
            project_id = %project_id,
            error = %error,
            "AI Insights: could not read the stack traces of exception findings; filing them without where their code is"
        ),
    }
    readings
}

/// The evidence of an exception finding (`evidence.exception`).
fn exception_evidence(
    mut fields: Map<String, Value>,
    service_id: Option<Uuid>,
    own_code: Option<&ExceptionOwnCodeReading>,
) -> Value {
    if let Some(service_id) = service_id {
        fields.insert("serviceId".to_string(), json!(service_id.to_string()));
    }
    if let Some(reading) = own_code {
        fields.insert(
            "stackFrameCount".to_string(),
            json!(reading.stack_frame_count),
        );
        fields.insert("ownCodeFrames".to_string(), json!(reading.own_code_frames));
    }
    json!({ "exception": Value::Object(fields) })
}

/// Where an exception was raised, as its finding's title ends: ` in payments`.
fn in_place(place: Option<&Place>) -> String {
    place.map_or_else(String::new, |place| format!(" in {}", place.name))
}

fn iso(at: Option<DateTime<Utc>>) -> Option<String> {
    at.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

/// A failure mode that is told of, or was before and goes on.
struct Told {
    mode: NewExceptionFailureMode,
    severity: &'static str,
    /// Whether an insight about it was closed before: it is back.
    is_back: bool,
}

impl Told {
    fn fingerprint(&self) -> String {
        fingerprint_of(&self.mode)
    }
}

/// What the insight about a new exception is known by.
fn fingerprint_of(mode: &NewExceptionFailureMode) -> String {
    format!("new-exception:{}", mode.failure_mode_key)
}

/// The failure modes first seen since `new_since` that went on since `ongoing_since`.
async fn new_failure_modes(
    ctx: &DetectorContext<'_>,
    new_since: DateTime<Utc>,
    ongoing_since: DateTime<Utc>,
) -> Result<Vec<NewExceptionFailureMode>, String> {
    // Those that go on come first: the others only add to the count of their failure mode.
    let sql = open_groups(
        r#"e."firstSeenAt" >= $3 AND e."occuranceCount" >= $4
            ORDER BY (e."lastSeenAt" >= $5) IS TRUE DESC, e."occuranceCount" DESC,
                     e."firstSeenAt" ASC
            LIMIT $6"#,
    );
    let groups = read_groups(
        ctx.pool,
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ctx.project_id)
            .bind(&NON_ACTIONABLE_ERROR_CLASSES[..])
            .bind(new_since)
            .bind(i32::try_from(NEW_EXCEPTION_MIN_OCCURRENCE_COUNT).unwrap_or(i32::MAX))
            .bind(ongoing_since)
            .bind(NEW_EXCEPTION_GROUP_SCAN_LIMIT),
    )
    .await?;
    let mut ongoing = bucket_into_failure_modes(&groups);
    ongoing.retain(|mode| mode.last_seen_at.is_some_and(|at| at >= ongoing_since));
    Ok(ongoing)
}

/// The failure modes that are new no more, went on since `ongoing_since`, and were told of. They
/// are found as long as their insight is open, as severe as that says, and when it was resolved
/// they are back. Of what a person resolved more than [`OVER_AFTER_DAYS`] ago nobody knows whether
/// it was gone in between: only a rise of it is told ([`ExceptionSpikeDetector`]), as of what was
/// dismissed.
async fn told_failure_modes(
    ctx: &DetectorContext<'_>,
    new_since: DateTime<Utc>,
    ongoing_since: DateTime<Utc>,
) -> Result<Vec<Told>, String> {
    let sql = open_groups(
        r#"e."firstSeenAt" < $3 AND e."lastSeenAt" >= $4
              AND EXISTS (
                SELECT 1 FROM "AIInsight" i
                  JOIN "TelemetryException" told ON told."_id" = i."telemetryExceptionId"
                 WHERE i."projectId" = $1 AND i."insightType" = $5 AND i."status" <> $6
                   AND i."deletedAt" IS NULL
                   AND told."primaryEntityId" = e."primaryEntityId"
                   AND told."exceptionType" IS NOT DISTINCT FROM e."exceptionType")
            ORDER BY e."occuranceCount" DESC
            LIMIT $7"#,
    );
    let groups = read_groups(
        ctx.pool,
        sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(ctx.project_id)
            .bind(&NON_ACTIONABLE_ERROR_CLASSES[..])
            .bind(new_since)
            .bind(ongoing_since)
            .bind(NEW_EXCEPTION)
            .bind(STATUS_DISMISSED)
            .bind(TOLD_EXCEPTION_GROUP_SCAN_LIMIT),
    )
    .await?;
    let modes = bucket_into_failure_modes(&groups);
    // By the last insight of each.
    let told_of: Vec<(String, bool, bool)> = sqlx::query_as(
        r#"SELECT "fingerprint", "isOpen" AND "severity" = 'High', "insights" > 1 OR NOT "isOpen"
             FROM (SELECT DISTINCT ON ("fingerprint") "fingerprint", "severity", "status",
                          "humanVerdictAt", "lastSeenAt",
                          "status" NOT IN ('Resolved', 'Dismissed') AS "isOpen",
                          COUNT(*) OVER (PARTITION BY "fingerprint") AS "insights"
                     FROM "AIInsight"
                    WHERE "projectId" = $1 AND "fingerprint" = ANY($2) AND "deletedAt" IS NULL
                    ORDER BY "fingerprint", "createdAt" DESC) told
            WHERE "isOpen" OR ("status" = 'Resolved'
                               AND ("humanVerdictAt" IS NULL
                                    OR GREATEST("humanVerdictAt", "lastSeenAt") >= $3))"#,
    )
    .bind(ctx.project_id)
    .bind(modes.iter().map(fingerprint_of).collect::<Vec<_>>())
    .bind(ctx.now - ChronoDuration::days(OVER_AFTER_DAYS))
    .fetch_all(ctx.pool)
    .await
    .map_err(|error| error.to_string())?;
    let told_of: HashMap<String, (bool, bool)> = told_of
        .into_iter()
        .map(|(fingerprint, is_severe, is_back)| (fingerprint, (is_severe, is_back)))
        .collect();
    Ok(modes
        .into_iter()
        .filter_map(|mode| {
            let (is_severe, is_back) = *told_of.get(&fingerprint_of(&mode))?;
            Some(Told {
                mode,
                severity: if is_severe {
                    SEVERITY_HIGH
                } else {
                    SEVERITY_MEDIUM
                },
                is_back,
            })
        })
        .collect())
}

/// A brand-new failure mode that is already recurring (Node's `NewExceptionDetector`), found as
/// long as it goes on and its insight is open, and again when it is back. Postgres only.
#[derive(Debug, Clone, Copy, Default)]
pub struct NewExceptionDetector;

#[async_trait]
impl InsightDetector for NewExceptionDetector {
    fn insight_type(&self) -> &'static str {
        NEW_EXCEPTION
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let new_since = ctx.now - ChronoDuration::hours(NEW_EXCEPTION_LOOKBACK_HOURS);
        let ongoing_since = ctx.now - ChronoDuration::hours(NEW_EXCEPTION_ONGOING_HOURS);
        let new = new_failure_modes(ctx, new_since, ongoing_since).await?;
        let mut told = told_failure_modes(ctx, new_since, ongoing_since).await?;
        let raised_in: Vec<Uuid> = new
            .iter()
            .chain(told.iter().map(|told| &told.mode))
            .filter_map(|mode| mode.representative.primary_entity_id)
            .collect();
        let places = places(ctx.pool, ctx.project_id, &raised_in).await;
        let mut found: Vec<Told> = new
            .into_iter()
            .filter_map(|mode| {
                let place = mode.representative.place(&places);
                let severity =
                    evaluate_new_exception(mode.total_occurrence_count, mode.first_seen_at, place)?;
                Some(Told {
                    mode,
                    severity,
                    is_back: false,
                })
            })
            .collect();
        if found.len() > NEW_EXCEPTION_CANDIDATE_LIMIT {
            tracing::debug!(
                project_id = %ctx.project_id,
                left = found.len() - NEW_EXCEPTION_CANDIDATE_LIMIT,
                "AI Insights: NewException capped; the rest come back on later scans"
            );
            found.truncate(NEW_EXCEPTION_CANDIDATE_LIMIT);
        }
        let new: BTreeSet<String> = found.iter().map(Told::fingerprint).collect();
        told.retain(|told| !new.contains(&told.fingerprint()));
        found.append(&mut told);
        let ids: Vec<Uuid> = found
            .iter()
            .map(|told| told.mode.representative.id)
            .collect();
        let own_code = read_own_code_of(ctx.pool, ctx.project_id, &ids).await;
        Ok(found
            .iter()
            .map(|told| {
                let representative = &told.mode.representative;
                told_candidate(
                    told,
                    representative.place(&places),
                    own_code.get(&representative.id),
                )
            })
            .collect())
    }
}

/// The finding about a failure mode, raised in `place`.
fn told_candidate(
    told: &Told,
    place: Option<&Place>,
    own_code: Option<&ExceptionOwnCodeReading>,
) -> InsightCandidate {
    let mode = &told.mode;
    let service_id = place.and_then(Place::service_id);
    let label = build_exception_label(
        mode.representative.exception_type.as_deref(),
        Some(&mode.safe_message),
        EXCEPTION_LABEL_MESSAGE_MAX_LENGTH,
    );

    let mut fields = Map::new();
    fields.insert("exceptionMessage".to_string(), json!(mode.safe_message));
    if let Some(kind) = &mode.representative.exception_type {
        fields.insert("exceptionType".to_string(), json!(kind));
    }
    fields.insert(
        "totalOccurrenceCount".to_string(),
        json!(mode.total_occurrence_count),
    );
    fields.insert(
        "distinctExceptionGroupCount".to_string(),
        json!(mode.group_count),
    );
    // What is back began again as it was found, not when it was first seen.
    if let Some(first_seen) = iso(mode.first_seen_at).filter(|_| !told.is_back) {
        fields.insert("firstSeenAt".to_string(), json!(first_seen));
    }

    let what = if told.is_back {
        "Exception is back"
    } else {
        "New exception"
    };
    InsightCandidate {
        insight_type: NEW_EXCEPTION,
        fingerprint: told.fingerprint(),
        title: format!("{what}: {label}{}", in_place(place)),
        detail_markdown: build_new_exception_detail(&NewExceptionDetail {
            label: &label,
            message: &mode.safe_message,
            place,
            is_back: told.is_back,
            first_seen_at: mode.first_seen_at,
            total_occurrence_count: mode.total_occurrence_count,
            group_count: mode.group_count,
            own_code,
        }),
        severity: told.severity,
        evidence: exception_evidence(fields, service_id, own_code),
        service_name: place.map(|place| place.name.clone()),
        resource_id: mode.representative.primary_entity_id,
        telemetry_service_id: service_id,
        telemetry_exception_id: Some(mode.representative.id),
        trace_id: None,
        metric_name: None,
    }
}

/// Whether an exception's last hour is a spike against its usual rate.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ExceptionSpikeDecision {
    /// Recent at least [`EXCEPTION_SPIKE_MIN_RECENT_COUNT`] and at least
    /// [`EXCEPTION_SPIKE_MIN_MULTIPLIER`] times usual, that times the detector's tuning.
    pub is_spike: bool,
    /// Recent against `max(usual, 1)` an hour.
    pub multiplier: f64,
    /// `High` from [`EXCEPTION_SPIKE_HIGH_SEVERITY_MULTIPLIER`].
    pub severity: &'static str,
    /// The baseline window's count an hour.
    pub baseline_hourly_average: f64,
    /// None in the whole baseline, then a burst.
    pub is_dormant_awakening: bool,
}

/// Node's `ExceptionSpikeDetector.evaluateSpike`: the multiplier to reach is raised by
/// `sensitivity_multiplier` (the detector's tuning), when that is above 1.
pub fn evaluate_exception_spike(
    recent_count: u64,
    prior_window_count: u64,
    sensitivity_multiplier: f64,
) -> ExceptionSpikeDecision {
    let sensitivity = if sensitivity_multiplier.is_finite() && sensitivity_multiplier > 1.0 {
        sensitivity_multiplier
    } else {
        1.0
    };
    let baseline_hourly_average =
        prior_window_count as f64 / EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS as f64;
    let multiplier = recent_count as f64 / baseline_hourly_average.max(1.0);
    ExceptionSpikeDecision {
        is_spike: recent_count >= EXCEPTION_SPIKE_MIN_RECENT_COUNT
            && multiplier >= EXCEPTION_SPIKE_MIN_MULTIPLIER * sensitivity,
        multiplier,
        severity: if multiplier >= EXCEPTION_SPIKE_HIGH_SEVERITY_MULTIPLIER {
            SEVERITY_HIGH
        } else {
            SEVERITY_MEDIUM
        },
        baseline_hourly_average,
        is_dormant_awakening: prior_window_count == 0
            && recent_count >= EXCEPTION_SPIKE_MIN_RECENT_COUNT,
    }
}

/// Each exception's group fingerprints: its own, then those of the exceptions merged into
/// it, the most recently seen first (Node's `TelemetryExceptionService.getGroupFingerprints`).
/// A failed read counts each by its own.
pub(crate) async fn group_fingerprints(
    pool: &PgPool,
    project_id: Uuid,
    exceptions: &[(Uuid, String)],
) -> HashMap<Uuid, Vec<String>> {
    let mut groups: HashMap<Uuid, Vec<String>> = exceptions
        .iter()
        .map(|(id, fingerprint)| (*id, vec![fingerprint.clone()]))
        .collect();
    if exceptions.is_empty() {
        return groups;
    }
    let ids: Vec<Uuid> = exceptions.iter().map(|(id, _)| *id).collect();
    let rows = sqlx::query(
        r#"SELECT "survivorId", "fingerprint"
           FROM (
             SELECT "mergedIntoTelemetryExceptionId" AS "survivorId", "fingerprint", "lastSeenAt",
                    ROW_NUMBER() OVER (
                      PARTITION BY "mergedIntoTelemetryExceptionId"
                      ORDER BY "lastSeenAt" DESC NULLS LAST, "fingerprint" ASC
                    ) AS "rank"
             FROM "TelemetryException"
             WHERE "projectId" = $1
               AND "mergedIntoTelemetryExceptionId" = ANY($2)
               AND "deletedAt" IS NULL
           ) AS "merged"
           WHERE "rank" <= $3
           ORDER BY "lastSeenAt" DESC NULLS LAST, "fingerprint" ASC"#,
    )
    .bind(project_id)
    .bind(&ids)
    .bind(MAX_MERGED_FINGERPRINTS_PER_EXCEPTION)
    .fetch_all(pool)
    .await;
    match rows {
        Ok(rows) => {
            for row in rows {
                let (Ok(survivor), Ok(Some(fingerprint))) = (
                    row.try_get::<Uuid, _>("survivorId"),
                    row.try_get::<Option<String>, _>("fingerprint"),
                ) else {
                    continue;
                };
                if let Some(fingerprints) = groups.get_mut(&survivor) {
                    if !fingerprint.is_empty() && !fingerprints.contains(&fingerprint) {
                        fingerprints.push(fingerprint);
                    }
                }
            }
        }
        Err(error) => tracing::error!(
            project_id = %project_id,
            error = %error,
            "AI Insights: could not read the exceptions merged into the spike candidates; their occurrences are read by their own fingerprints"
        ),
    }
    groups
}

#[derive(Debug, Deserialize)]
struct WindowCountsRow {
    value: String,
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    recent: u64,
    #[serde(deserialize_with = "ou_db_ch::de_u64_from_str_or_num")]
    prior: u64,
}

/// Occurrences per fingerprint in the recent and the prior window, both ends inclusive
/// (Node's `ExceptionInstanceService.countPerValueInWindows`).
async fn count_occurrences_in_windows(
    ctx: &DetectorContext<'_>,
    fingerprints: &[String],
    prior_start: DateTime<Utc>,
    recent_start: DateTime<Utc>,
) -> Result<HashMap<String, (u64, u64)>, String> {
    let clickhouse = ctx.telemetry_database()?;
    let (prior_start, recent_start, now) = (
        clickhouse_time(prior_start),
        clickhouse_time(recent_start),
        clickhouse_time(ctx.now),
    );
    let mut statement = Statement::new();
    statement
        .push_sql("SELECT fingerprint AS value, countIf(time >= ")
        .push_param(ChParamType::DateTime64, recent_start.clone())
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, now.clone())
        .push_sql(") AS recent, countIf(time >= ")
        .push_param(ChParamType::DateTime64, prior_start.clone())
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, recent_start)
        .push_sql(") AS prior FROM ExceptionItemV3 WHERE projectId = ")
        .push_param(ChParamType::String, ctx.project_id.to_string())
        .push_sql(" AND fingerprint IN ")
        .push_hex_set_param(fingerprints)
        .push_sql(" AND time >= ")
        .push_param(ChParamType::DateTime64, prior_start)
        .push_sql(" AND time <= ")
        .push_param(ChParamType::DateTime64, now)
        .push_sql(" AND retentionDate >= now() GROUP BY fingerprint");
    let rows: Vec<WindowCountsRow> = clickhouse
        .query_statement_rows(&statement, &QuerySettings::default())
        .await
        .map_err(|error| error.to_string())?;
    Ok(rows
        .into_iter()
        .map(|row| (row.value, (row.recent, row.prior)))
        .collect())
}

/// An exception that is no longer new whose last hour is well above its usual rate (Node's
/// `ExceptionSpikeDetector`). Counts its occurrences in ClickHouse, with those of the
/// exceptions merged into it, which are no findings of their own.
#[derive(Debug, Clone, Copy, Default)]
pub struct ExceptionSpikeDetector;

#[async_trait]
impl InsightDetector for ExceptionSpikeDetector {
    fn insight_type(&self) -> &'static str {
        EXCEPTION_SPIKE
    }

    async fn detect(&self, ctx: &DetectorContext<'_>) -> Result<Vec<InsightCandidate>, String> {
        let recent_start = ctx.now - ChronoDuration::hours(EXCEPTION_SPIKE_RECENT_WINDOW_HOURS);
        let prior_start =
            recent_start - ChronoDuration::hours(EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS);
        let new_since = ctx.now - ChronoDuration::hours(NEW_EXCEPTION_LOOKBACK_HOURS);

        let sql = open_groups(
            r#"e."lastSeenAt" >= $3 AND e."firstSeenAt" < $4
                ORDER BY e."occuranceCount" DESC
                LIMIT $5"#,
        );
        let exceptions = read_groups(
            ctx.pool,
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(ctx.project_id)
                .bind(&NON_ACTIONABLE_ERROR_CLASSES[..])
                .bind(recent_start)
                .bind(new_since)
                .bind(EXCEPTION_SPIKE_CANDIDATE_LIMIT),
        )
        .await?;

        let counted: Vec<(ExceptionGroupRow, String)> = exceptions
            .into_iter()
            .filter_map(|exception| {
                let fingerprint = exception.fingerprint.clone().filter(|fp| !fp.is_empty())?;
                Some((exception, fingerprint))
            })
            .collect();
        if counted.is_empty() {
            return Ok(Vec::new());
        }

        let own_fingerprints: Vec<(Uuid, String)> = counted
            .iter()
            .map(|(exception, fingerprint)| (exception.id, fingerprint.clone()))
            .collect();
        let fingerprints_by_exception =
            group_fingerprints(ctx.pool, ctx.project_id, &own_fingerprints).await;
        let all_fingerprints: Vec<String> = fingerprints_by_exception
            .values()
            .flatten()
            .cloned()
            .collect::<BTreeSet<String>>()
            .into_iter()
            .collect();
        let counts =
            count_occurrences_in_windows(ctx, &all_fingerprints, prior_start, recent_start).await?;

        let mut spikes = Vec::new();
        for (exception, own_fingerprint) in counted {
            let fingerprints = fingerprints_by_exception
                .get(&exception.id)
                .cloned()
                .unwrap_or_else(|| vec![own_fingerprint]);
            let (mut recent, mut prior) = (0u64, 0u64);
            for fingerprint in &fingerprints {
                if let Some((recent_count, prior_count)) = counts.get(fingerprint) {
                    recent += recent_count;
                    prior += prior_count;
                }
            }
            let decision = evaluate_exception_spike(recent, prior, ctx.sensitivity_multiplier);
            if decision.is_spike {
                spikes.push((exception, recent, prior, decision));
            }
        }

        let ids: Vec<Uuid> = spikes.iter().map(|(exception, ..)| exception.id).collect();
        let own_code = read_own_code_of(ctx.pool, ctx.project_id, &ids).await;
        let raised_in: Vec<Uuid> = spikes
            .iter()
            .filter_map(|(exception, ..)| exception.primary_entity_id)
            .collect();
        let places = places(ctx.pool, ctx.project_id, &raised_in).await;

        let mut candidates = Vec::with_capacity(spikes.len());
        for (exception, recent, prior, decision) in spikes {
            let place = exception.place(&places);
            let service_id = place.and_then(Place::service_id);
            let safe_message =
                sanitize_exception_message(exception.message.as_deref().unwrap_or_default());
            let label = build_exception_label(
                exception.exception_type.as_deref(),
                Some(&safe_message),
                EXCEPTION_LABEL_MESSAGE_MAX_LENGTH,
            );
            let code = own_code.get(&exception.id);

            let mut fields = Map::new();
            fields.insert("exceptionMessage".to_string(), json!(safe_message));
            if let Some(kind) = &exception.exception_type {
                fields.insert("exceptionType".to_string(), json!(kind));
            }
            fields.insert("recentOccurrenceCount".to_string(), json!(recent));
            fields.insert(
                "baselineHourlyAverage".to_string(),
                json!(decision.baseline_hourly_average),
            );
            fields.insert("spikeMultiplier".to_string(), json!(decision.multiplier));
            fields.insert(
                "totalOccurrenceCount".to_string(),
                json!(exception.occurrence_count),
            );
            if let Some(first_seen) = iso(exception.first_seen_at) {
                fields.insert("firstSeenAt".to_string(), json!(first_seen));
            }

            candidates.push(InsightCandidate {
                insight_type: EXCEPTION_SPIKE,
                fingerprint: format!("exception-spike:{}", exception.id),
                title: format!(
                    "Exception spike: {label} at {}x normal rate{}",
                    to_fixed(decision.multiplier, 1),
                    in_place(place)
                ),
                detail_markdown: build_exception_spike_detail(&ExceptionSpikeDetail {
                    label: &label,
                    message: &safe_message,
                    place,
                    is_dormant_awakening: decision.is_dormant_awakening,
                    recent_window_hours: EXCEPTION_SPIKE_RECENT_WINDOW_HOURS,
                    recent_occurrence_count: recent,
                    baseline_window_hours: EXCEPTION_SPIKE_BASELINE_WINDOW_HOURS,
                    baseline_hourly_average: decision.baseline_hourly_average,
                    prior_window_count: prior,
                    multiplier: decision.multiplier,
                    first_seen_at: exception.first_seen_at,
                    total_occurrence_count: exception.occurrence_count,
                    own_code: code,
                }),
                severity: decision.severity,
                evidence: exception_evidence(fields, service_id, code),
                service_name: place.map(|place| place.name.clone()),
                resource_id: exception.primary_entity_id,
                telemetry_service_id: service_id,
                telemetry_exception_id: Some(exception.id),
                trace_id: None,
                metric_name: None,
            });
        }
        Ok(candidates)
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;

    use super::*;

    fn group(id: u128, entity: u128, message: &str, count: i64) -> ExceptionGroupRow {
        ExceptionGroupRow {
            id: Uuid::from_u128(id),
            message: Some(message.to_string()),
            exception_type: Some("TypeError".to_string()),
            fingerprint: Some(format!("fp-{id}")),
            occurrence_count: count,
            first_seen_at: None,
            last_seen_at: None,
            primary_entity_id: Some(Uuid::from_u128(entity)),
        }
    }

    fn at(hour: u32, minute: u32) -> Option<DateTime<Utc>> {
        Utc.with_ymd_and_hms(2026, 12, 12, hour, minute, 0).single()
    }

    #[test]
    fn groups_of_one_failure_mode_are_one_finding_named_by_the_loudest() {
        // Ids of seven digits and more fold into one message; shorter numbers do not.
        let modes = bucket_into_failure_modes(&[
            group(1, 9, "user 1234567 not found", 2),
            group(2, 9, "user 7654321 not found", 7),
            group(3, 8, "user 1111111 not found", 4),
            group(4, 9, "user 12 not found", 1),
        ]);
        assert_eq!(modes.len(), 3);
        assert_eq!(modes[0].total_occurrence_count, 9);
        assert_eq!(modes[0].group_count, 2);
        assert_eq!(modes[0].representative.id, Uuid::from_u128(2));
        assert_eq!(modes[0].safe_message, "user <NUMBER> not found");
        assert_eq!(modes[1].total_occurrence_count, 4);
        assert_eq!(modes[2].representative.id, Uuid::from_u128(4));
    }

    #[test]
    fn a_failure_mode_goes_on_while_one_of_its_groups_does() {
        let seen = |id, first_seen_at, last_seen_at| ExceptionGroupRow {
            first_seen_at,
            last_seen_at,
            ..group(id, 9, "no such order", 3)
        };
        let modes = bucket_into_failure_modes(&[
            seen(1, at(9, 0), at(9, 5)),
            seen(2, at(8, 0), at(11, 30)),
            seen(3, None, None),
        ]);
        assert_eq!(modes.len(), 1);
        assert_eq!(modes[0].first_seen_at, at(8, 0));
        assert_eq!(modes[0].last_seen_at, at(11, 30));
    }

    #[test]
    fn a_new_failure_mode_needs_a_service_that_is_known_for_a_day_or_fifty_occurrences() {
        let (medium, high) = (Some(SEVERITY_MEDIUM), Some(SEVERITY_HIGH));
        let checkout = Place {
            id: Uuid::from_u128(9),
            kind: "Service".to_string(),
            name: "checkout".to_string(),
            known_since: Utc.with_ymd_and_hms(2026, 12, 11, 10, 0, 0).unwrap(),
        };
        for (occurrences, first_seen_at, place, filed) in [
            // Known for a day, to the minute, as it was first seen.
            (2, at(10, 0), Some(&checkout), None),
            (3, at(10, 0), Some(&checkout), medium),
            (49, at(10, 0), Some(&checkout), medium),
            (50, at(10, 0), Some(&checkout), high),
            // First seen on its first day, however long it goes on after that.
            (3, at(9, 59), Some(&checkout), None),
            (49, at(9, 59), Some(&checkout), None),
            (50, at(9, 59), Some(&checkout), high),
            // Of what nobody knows since when it is there, it is told.
            (2, at(9, 59), None, None),
            (3, at(9, 59), None, medium),
            (3, None, Some(&checkout), medium),
        ] {
            assert_eq!(
                evaluate_new_exception(occurrences, first_seen_at, place),
                filed,
                "{occurrences} times, first at {first_seen_at:?}"
            );
        }
    }

    #[test]
    fn a_spike_is_ten_occurrences_five_times_the_usual_rate() {
        // 24 a day is 1 an hour: 9 recent is too few, 10 is a 10x spike.
        assert!(!evaluate_exception_spike(9, 24, 1.0).is_spike);
        let spike = evaluate_exception_spike(10, 24, 1.0);
        assert!(spike.is_spike);
        assert_eq!(spike.severity, SEVERITY_HIGH);
        // 48 a day is 2 an hour: 10 recent is 5x, Medium.
        let medium = evaluate_exception_spike(10, 48, 1.0);
        assert!(medium.is_spike);
        assert_eq!(medium.severity, SEVERITY_MEDIUM);
        assert!(!evaluate_exception_spike(10, 49, 1.0).is_spike);
        assert!(evaluate_exception_spike(12, 0, 1.0).is_dormant_awakening);
    }

    #[test]
    fn a_detector_held_to_a_higher_bar_needs_a_bigger_spike() {
        // 10 against 1 an hour is 10x: a spike up to twice the baseline bar of 5x, not past it.
        assert!(evaluate_exception_spike(10, 24, 2.0).is_spike);
        assert!(!evaluate_exception_spike(10, 24, 2.5).is_spike);
        // A bar that is no number is the baseline's.
        assert!(evaluate_exception_spike(10, 24, f64::INFINITY).is_spike);
    }
}
