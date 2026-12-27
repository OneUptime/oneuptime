//! The threats that wait to open their security case: those that security products write in a
//! project's logs, and the alerts of its connected products (#17771).
//!
//! A scan or a poll can bring thousands at once, and opens [`CASES_PER_RUN`] cases at most: it has
//! to end, and the project's other detections have to get their turn. So what a run brings goes
//! into the line of its source first (`ou_threats_waiting`), where what the runs before it left
//! stands already, and the most severe of the line open their cases. The others are for the job
//! [`OPEN_WAITING_CASES_JOB`], which opens as many a minute until the line is empty.
//!
//! A line holds [`MOST_IN_LINE`] threats. Once it is full, the least severe open no case. What a
//! source's page reads says how many wait, since when, and how many found no place
//! ([`WAITING_FOR_CASE_KEY`]).
//!
//! A threat is in the line before its event is stored (#18795): no later run brings the threat of
//! a stored event again, so whatever stops the server after that, the job opens the case. A line
//! that cannot be written fails the run, which then stores nothing of what it could not hand on,
//! and the next one brings it again. A threat that comes twice in this way is recorded once, by
//! the name of its firing ([`SecurityDetectionSignal::firing_key`]).

use crate::security_case_ingest::{record_kept_detections, SecurityDetectionSignal};
use crate::security_connections::crowdsec_own_address;
use crate::security_project_turns::{give_turns, Turn};
use crate::security_signals::imported_alerts::{case_minimum_severity, severity_rank};
use crate::security_user_erasure::unnaming::{
    unname_description, unname_group_value, unname_json, unname_title, unname_value, ErasedName,
};
use async_trait::async_trait;
use chrono::Utc;
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::ocsf::OcsfSeverity;
use ou_workers::catalog::{
    DomainExecutorRegistry, DomainJobExecutor, JobDomain, JobExecutionResult, JobKind, JobSpec,
};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::queues::QueueName;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::cmp::Reverse;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// The job that opens the cases of the threats that wait. Node had none: what a run did not come
/// to opened no case.
pub const OPEN_WAITING_CASES_JOB: &str = "SecurityCases:OpenWaitingCases";
/// What a source's result says of its line (`lastScanResult`, `lastPollResult`): the `count` of
/// threats in it, `since` when the first of them waits, and how many were `leftOut`.
pub const WAITING_FOR_CASE_KEY: &str = "waitingForCase";
/// The most cases a run opens, and the job in a minute, for one source
/// (`LOG_THREATS_PER_SCAN_LIMIT`, `IMPORTED_ALERTS_PER_POLL_LIMIT`).
pub const CASES_PER_RUN: usize = 200;
/// The most threats that wait for one source.
pub const MOST_IN_LINE: i64 = 10_000;
/// How long a run goes on opening cases before it leaves the others to the job.
pub(crate) const LONGEST_RUN: Duration = Duration::from_secs(30);

/// How many threats are recorded under the project's lock at a time: in between, its other
/// detections get theirs.
const RECORDED_AT_ONCE: usize = 50;
/// How often a threat that cannot be recorded is tried.
const MOST_TRIES: i32 = 10;
/// What a ban of one of the project's own addresses has in the line for a severity: it goes before
/// every threat, and opens its case whatever Open Cases From says.
const OWN_ADDRESS_BAN: i32 = 100;
/// The sources whose lines are worked off at the same time.
const SOURCES_AT_ONCE: usize = 4;
/// The time the job leaves of its own, to end in.
const JOB_ENDS_BEFORE: Duration = Duration::from_secs(60);

static JOBS_NODE_DID_NOT_HAVE: [JobSpec; 1] = [JobSpec {
    name: OPEN_WAITING_CASES_JOB,
    domain: JobDomain::SecurityCases,
    kind: JobKind::ScheduledCron {
        schedule: "* * * * *",
        dev_schedule: None,
        run_on_startup: false,
    },
    queue: QueueName::Worker,
    timeout_ms: 300_000,
    allow_overlap: false,
    is_enterprise: false,
}];

/// Registers the job on `registry`.
pub(crate) fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    let executor = OpenWaitingCases { deps: deps.clone() };
    registry.register_job(OPEN_WAITING_CASES_JOB, Arc::new(executor));
    registry.register_extra_jobs(&JOBS_NODE_DID_NOT_HAVE);
}

/// What threats come from. Each has a line of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ThreatSource {
    /// A project's logs (`SecurityLogSource`).
    Logs(Uuid),
    /// A connected product (`SecurityEventConnection`).
    Connection(Uuid),
}

impl ThreatSource {
    const fn id(self) -> Uuid {
        match self {
            Self::Logs(id) | Self::Connection(id) => id,
        }
    }

    /// Its table, and the column with the result that its page reads.
    const fn page(self) -> (&'static str, &'static str) {
        match self {
            Self::Logs(_) => ("SecurityLogSource", "lastScanResult"),
            Self::Connection(_) => ("SecurityEventConnection", "lastPollResult"),
        }
    }
}

/// A run's work on the line of one source.
#[derive(Debug)]
pub(crate) struct ThreatLine<'a> {
    deps: &'a ExecutorDeps,
    project_id: Uuid,
    source: ThreatSource,
    /// The threats the run brought: it opens as many cases, those of the most severe in the line.
    brought: usize,
    /// The threats that found no place in the line.
    left_out: usize,
    cases_opened: u64,
    /// The bans of own addresses that opened a case, which the project's security owners have to
    /// be told of. They stay in the line until then.
    to_tell: Vec<SecurityDetectionSignal>,
}

impl<'a> ThreatLine<'a> {
    pub(crate) const fn of(deps: &'a ExecutorDeps, project_id: Uuid, source: ThreatSource) -> Self {
        Self {
            deps,
            project_id,
            source,
            brought: 0,
            left_out: 0,
            cases_opened: 0,
            to_tell: Vec::new(),
        }
    }

    /// Puts `threats` in the line, before their events are stored.
    ///
    /// # Errors
    ///
    /// When the line cannot be written. Nobody keeps the threats then: the run must not store
    /// their events, so that they come again.
    pub(crate) async fn add(
        &mut self,
        threats: Vec<SecurityDetectionSignal>,
    ) -> Result<(), String> {
        let ranked = threats
            .into_iter()
            .map(|threat| (severity_rank(&threat.severity), threat));
        self.put(ranked.collect()).await
    }

    /// Puts bans of the project's own addresses in the line, before their events are stored. Each
    /// that opens a case is told to the project's security owners.
    ///
    /// # Errors
    ///
    /// As [`Self::add`].
    pub(crate) async fn add_own_address_bans(
        &mut self,
        bans: Vec<SecurityDetectionSignal>,
    ) -> Result<(), String> {
        let ranked = bans.into_iter().map(|ban| (OWN_ADDRESS_BAN, ban));
        self.put(ranked.collect()).await
    }

    async fn put(
        &mut self,
        mut threats: Vec<(i32, SecurityDetectionSignal)>,
    ) -> Result<(), String> {
        if threats.is_empty() {
            return Ok(());
        }
        // Those of one severity stay in the order they came in.
        threats.sort_by_key(|(severity, _)| Reverse(*severity));
        let (project_id, source_id) = (self.project_id, self.source.id());
        let left_out = put_in_line(&self.deps.pool, project_id, source_id, &threats)
            .await
            .map_err(|error| format!("The alerts could not be put in line for their security cases, so they were not stored: {error}"))?;
        if left_out > 0 {
            tracing::warn!(%project_id, %source_id, "SecurityCases: {left_out} threats open no case, since {MOST_IN_LINE} that are no less severe wait to open theirs");
        }
        self.brought += threats.len();
        self.left_out += left_out;
        Ok(())
    }

    /// Opens the cases of the most severe in the line, one for each threat the run brought and
    /// [`CASES_PER_RUN`] at most, as long as it is not `until`. Returns how many the run opened.
    pub(crate) async fn open_cases(&mut self, until: Instant) -> u64 {
        let brought = std::mem::take(&mut self.brought);
        if brought > 0 {
            self.work_off(brought.min(CASES_PER_RUN), until).await;
        }
        std::mem::take(&mut self.cases_opened)
    }

    /// Records the `most` most severe in the line, or those it comes to `until` then, and says on
    /// the source's page how many wait still.
    async fn work_off(&mut self, mut most: usize, until: Instant) {
        let (project_id, source_id) = (self.project_id, self.source.id());
        while most > 0 {
            match self.record_next(most.min(RECORDED_AT_ONCE)).await {
                Ok(0) => break,
                Ok(taken) => most = most.saturating_sub(taken),
                Err(error) => {
                    tracing::error!(%project_id, %source_id, "SecurityCases: the threats that wait open their cases later: {error}");
                    one_failed("threat sources", &error);
                    break;
                }
            }
            if Instant::now() >= until {
                break;
            }
        }
        // Once the others have their cases: a mail server may take its time.
        for ban in std::mem::take(&mut self.to_tell) {
            crowdsec_own_address::tell_owners(self.deps, project_id, &ban).await;
            if let Err(error) = take_off(&self.deps.pool, source_id, &[ban.fingerprint], &[]).await
            {
                tracing::warn!(%project_id, %source_id, "SecurityCases: the owners are told of a ban again, since it could not be taken off the line: {error}");
            }
        }
        let left_out = std::mem::take(&mut self.left_out);
        if let Err(error) = tell_page(&self.deps.pool, self.source, left_out).await {
            tracing::warn!(%project_id, %source_id, "SecurityCases: the page of the source could not be told how many threats wait: {error}");
        }
    }

    /// Records the `most` most severe that no other run has taken, and takes them off the line: a
    /// ban of one of the project's own addresses before all others, and alone. Returns how many
    /// they were.
    async fn record_next(&mut self, most: usize) -> Result<usize, String> {
        let (pool, source_id) = (&self.deps.pool, self.source.id());
        let unread = |error: sqlx::Error| format!("The line could not be read: {error}");
        let mut taken = take(pool, source_id, true, 1).await.map_err(unread)?;
        let is_ban = !taken.is_empty();
        if !is_ban {
            taken = take(pool, source_id, false, most).await.map_err(unread)?;
        }
        if taken.is_empty() {
            return Ok(0);
        }
        let was_taken = taken.iter().any(|one| one.was_taken);
        let mut threats: Vec<SecurityDetectionSignal> = Vec::with_capacity(taken.len());
        let mut not_recorded: Vec<String> = Vec::new();
        for one in &taken {
            match serde_json::from_str(&one.signal) {
                Ok(threat) => threats.push(SecurityDetectionSignal {
                    // A run that stopped may have recorded it, or did not come to store its event.
                    is_brought_again: true,
                    ..threat
                }),
                Err(error) => {
                    let fingerprint = &one.fingerprint;
                    tracing::error!(%source_id, fingerprint, "SecurityCases: a threat that waits could not be read: {error}");
                    one_failed("threats", &error);
                    not_recorded.push(fingerprint.clone());
                }
            }
        }
        let taken: Vec<String> = taken.into_iter().map(|one| one.fingerprint).collect();
        let ban = threats.first().filter(|_| is_ban).cloned();
        match record_kept_detections(self.deps, self.project_id, threats).await {
            Ok((recorded, failed)) => {
                self.cases_opened += recorded.cases_opened;
                // A run that took a ban before may have opened its case, and told nobody.
                let is_owed = recorded.cases_opened > 0
                    || (was_taken && recorded.detections_already_taken > 0);
                if let Some(ban) = ban.filter(|_| is_owed) {
                    self.to_tell.push(ban);
                    return Ok(1);
                }
                not_recorded.extend(failed);
                take_off(pool, source_id, &taken, &not_recorded)
                    .await
                    .map_err(|error| format!("The threats recorded stay in the line: {error}"))?;
                Ok(taken.len())
            }
            Err(error) => {
                give_back(pool, source_id, &taken, was_taken)
                    .await
                    .map_err(|problem| {
                        format!("{error} They are taken again in a few minutes: {problem}")
                    })?;
                Err(error)
            }
        }
    }
}

/// Puts `threats`, the most severe first, in the line of a source, each once however often a run
/// brings it. Returns how many found no place in it.
async fn put_in_line(
    pool: &PgPool,
    project_id: Uuid,
    source_id: Uuid,
    threats: &[(i32, SecurityDetectionSignal)],
) -> Result<usize, sqlx::Error> {
    let (waiting, least_severe): (i64, Option<i32>) = sqlx::query_as(
        r#"SELECT COUNT(*), MIN("severity") FROM "ou_threats_waiting" WHERE "source_id" = $1"#,
    )
    .bind(source_id)
    .fetch_one(pool)
    .await?;
    let places = usize::try_from(MOST_IN_LINE - waiting).unwrap_or(0);
    let (mut fingerprints, mut severities, mut signals) = (Vec::new(), Vec::new(), Vec::new());
    for (index, (severity, threat)) in threats.iter().enumerate() {
        // In a full line, a threat takes the place of a less severe one.
        if index >= places && least_severe.is_none_or(|least| *severity <= least) {
            break;
        }
        let mut signal = json!(threat);
        take_out_nul(&mut signal);
        fingerprints.push(threat.fingerprint.replace('\0', ""));
        severities.push(*severity);
        signals.push(signal.to_string());
    }
    let left_out = threats.len() - signals.len();
    if signals.is_empty() {
        return Ok(left_out);
    }
    let is_over = signals.len() > places;
    sqlx::query(
        r#"INSERT INTO "ou_threats_waiting"
               ("source_id", "project_id", "fingerprint", "severity", "signal")
           SELECT $1, $2, threat."fingerprint", threat."severity", threat."signal"
           FROM UNNEST($3::text[], $4::integer[], $5::text[]) WITH ORDINALITY
               AS threat("fingerprint", "severity", "signal", "nth")
           ORDER BY threat."nth"
           ON CONFLICT ("source_id", "fingerprint") DO NOTHING"#,
    )
    .bind(source_id)
    .bind(project_id)
    .bind(fingerprints)
    .bind(severities)
    .bind(signals)
    .execute(pool)
    .await?;
    if !is_over {
        return Ok(left_out);
    }
    let over = sqlx::query(
        r#"DELETE FROM "ou_threats_waiting" WHERE ("source_id", "fingerprint") IN (
               SELECT "source_id", "fingerprint" FROM "ou_threats_waiting" WHERE "source_id" = $1
               ORDER BY "severity" DESC, "place" OFFSET $2)"#,
    )
    .bind(source_id)
    .bind(MOST_IN_LINE)
    .execute(pool)
    .await?;
    Ok(left_out + usize::try_from(over.rows_affected()).unwrap_or(usize::MAX))
}

/// Takes the NUL characters out of every text in `value`: some devices end their lines with one,
/// and PostgreSQL keeps none.
fn take_out_nul(value: &mut Value) {
    match value {
        Value::String(text) => text.retain(|character| character != '\0'),
        Value::Array(items) => items.iter_mut().for_each(take_out_nul),
        Value::Object(members) => members.values_mut().for_each(take_out_nul),
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

/// A threat that a run took from a line.
struct Taken {
    fingerprint: String,
    signal: String,
    /// Whether a run took it before, and did not come to its end.
    was_taken: bool,
}

/// Takes the `most` most severe of a line, the first that came in first, for this run: of the bans
/// of own addresses, or of the threats. What a run took and did not record is another's to take
/// after five minutes.
async fn take(
    pool: &PgPool,
    source_id: Uuid,
    own_address_bans: bool,
    most: usize,
) -> Result<Vec<Taken>, sqlx::Error> {
    let mut taken: Vec<(i32, i64, String, String, bool)> = sqlx::query_as(
        r#"UPDATE "ou_threats_waiting" threat SET "taken_at" = now()
           FROM (SELECT "source_id", "fingerprint", "taken_at" IS NOT NULL AS "was_taken"
                 FROM "ou_threats_waiting"
                 WHERE "source_id" = $1 AND ("severity" >= $3) = $4
                   AND ("taken_at" IS NULL OR "taken_at" < now() - INTERVAL '5 minutes')
                 ORDER BY "severity" DESC, "place" LIMIT $2
                 FOR UPDATE SKIP LOCKED) next
           WHERE threat."source_id" = next."source_id"
             AND threat."fingerprint" = next."fingerprint"
           RETURNING threat."severity", threat."place", threat."fingerprint", threat."signal",
                     next."was_taken""#,
    )
    .bind(source_id)
    .bind(i64::try_from(most).unwrap_or(i64::MAX))
    .bind(OWN_ADDRESS_BAN)
    .bind(own_address_bans)
    .fetch_all(pool)
    .await?;
    taken.sort_by_key(|(severity, place, ..)| (Reverse(*severity), *place));
    Ok(taken
        .into_iter()
        .map(|(_, _, fingerprint, signal, was_taken)| Taken {
            fingerprint,
            signal,
            was_taken,
        })
        .collect())
}

/// Takes those of `taken` off a line that were recorded. One that could not be is tried again in
/// five minutes, [`MOST_TRIES`] times in all: it holds up nobody, and does not stay for good.
async fn take_off(
    pool: &PgPool,
    source_id: Uuid,
    taken: &[String],
    not_recorded: &[String],
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"DELETE FROM "ou_threats_waiting"
           WHERE "source_id" = $1 AND "fingerprint" = ANY($2) AND "fingerprint" <> ALL($3)"#,
    )
    .bind(source_id)
    .bind(taken)
    .bind(not_recorded)
    .execute(pool)
    .await?;
    if not_recorded.is_empty() {
        return Ok(());
    }
    let given_up: Vec<String> = sqlx::query_scalar(
        r#"DELETE FROM "ou_threats_waiting"
           WHERE "source_id" = $1 AND "fingerprint" = ANY($2) AND "tries" + 1 >= $3
           RETURNING "fingerprint""#,
    )
    .bind(source_id)
    .bind(not_recorded)
    .bind(MOST_TRIES)
    .fetch_all(pool)
    .await?;
    if !given_up.is_empty() {
        tracing::error!(%source_id, "SecurityCases: threats open no case, since none of {MOST_TRIES} tries could record them: {}", given_up.join(", "));
    }
    sqlx::query(
        r#"UPDATE "ou_threats_waiting" SET "tries" = "tries" + 1
           WHERE "source_id" = $1 AND "fingerprint" = ANY($2)"#,
    )
    .bind(source_id)
    .bind(not_recorded)
    .execute(pool)
    .await?;
    Ok(())
}

/// Leaves `taken` to the next run, and with them whether a run took them before (`was_taken`).
async fn give_back(
    pool: &PgPool,
    source_id: Uuid,
    taken: &[String],
    was_taken: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "ou_threats_waiting"
           SET "taken_at" = CASE WHEN $3 THEN now() - INTERVAL '5 minutes' END
           WHERE "source_id" = $1 AND "fingerprint" = ANY($2)"#,
    )
    .bind(source_id)
    .bind(taken)
    .bind(was_taken)
    .execute(pool)
    .await?;
    Ok(())
}

/// Writes how many wait into the result that the page of `source` reads, `left_out` more having
/// found no place since. A source for which none waits says nothing.
async fn tell_page(
    pool: &PgPool,
    source: ThreatSource,
    left_out: usize,
) -> Result<(), sqlx::Error> {
    let (table, result) = source.page();
    let sql = format!(
        r#"UPDATE "{table}" page
           SET "{result}" = (COALESCE("{result}", '{{}}') - '{WAITING_FOR_CASE_KEY}') || CASE
               WHEN line."count" = 0 THEN '{{}}'
               ELSE jsonb_build_object('{WAITING_FOR_CASE_KEY}', jsonb_build_object(
                   'count', line."count",
                   'since', to_char(line."since" AT TIME ZONE 'UTC',
                                    'YYYY-MM-DD"T"HH24:MI:SS.MS"Z"'),
                   'leftOut', $2 + COALESCE(
                       ("{result}"->'{WAITING_FOR_CASE_KEY}'->>'leftOut')::bigint, 0)))
               END
           FROM (SELECT COUNT(*) AS "count", MIN("arrived_at") AS "since"
                 FROM "ou_threats_waiting" WHERE "source_id" = $1) line
           WHERE page."_id" = $1
             AND (line."count" > 0 OR page."{result}" ? '{WAITING_FOR_CASE_KEY}')"#
    );
    sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(source.id())
        .bind(i64::try_from(left_out).unwrap_or(i64::MAX))
        .execute(pool)
        .await?;
    Ok(())
}

/// `SecurityCases:OpenWaitingCases`.
#[derive(Debug, Clone)]
struct OpenWaitingCases {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for OpenWaitingCases {
    async fn execute(
        &self,
        spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let budget = ctx.deadline.remaining_ms(Utc::now());
        let budget = Duration::from_millis(budget.unwrap_or(spec.timeout_ms));
        let until = Instant::now() + budget.saturating_sub(JOB_ENDS_BEFORE);
        let pool = &self.deps.pool;
        let turns = give_turns(
            spec.name,
            SOURCES_AT_ONCE,
            until,
            || sources_with_a_line(pool),
            |source_id, until| async move {
                let opened = open_waiting_cases(&self.deps, source_id, until).await;
                Turn {
                    done: opened.unwrap_or_else(|error| {
                        tracing::error!(%source_id, "SecurityCases: the threats that wait open their cases later: {error}"); one_failed("threat sources", &error);
                        0
                    }),
                    // A source has a turn a minute.
                    has_more: false,
                }
            },
        )
        .await
        .map_err(HandlerError::Failed)?;
        let opened: u64 = turns.iter().sum();
        Ok(JobExecutionResult {
            records_processed: opened,
            summary: format!(
                "Opened {opened} cases of threats that waited, from {} sources",
                turns.len()
            ),
        })
    }
}

/// The sources with threats to take, the one that has waited longest first.
async fn sources_with_a_line(pool: &PgPool) -> Result<Vec<Uuid>, String> {
    sqlx::query_scalar(
        r#"SELECT "source_id" FROM "ou_threats_waiting"
           WHERE "taken_at" IS NULL OR "taken_at" < now() - INTERVAL '5 minutes'
           GROUP BY "source_id" ORDER BY MIN("arrived_at"), "source_id""#,
    )
    .fetch_all(pool)
    .await
    .map_err(|error| format!("The threats that wait for their cases could not be read: {error}"))
}

/// A source's turn of the job, until `until`: how many cases it opened. The threats of one that is
/// turned off wait until it is on again, a week at most.
async fn open_waiting_cases(
    deps: &ExecutorDeps,
    source_id: Uuid,
    until: Instant,
) -> Result<u64, String> {
    let source: Option<(bool, Uuid, bool, Option<String>)> = sqlx::query_as(
        r#"SELECT TRUE, "projectId", "isEnabled", "caseMinimumSeverity"
           FROM "SecurityLogSource" WHERE "_id" = $1 AND "deletedAt" IS NULL
           UNION ALL
           SELECT FALSE, "projectId", "isEnabled", "caseMinimumSeverity"
           FROM "SecurityEventConnection" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(source_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(|error| format!("The source could not be read: {error}"))?;
    // While Open Cases From is off, only a ban of an own address opens a case.
    let least = source.as_ref().map_or(i32::MAX, |(_, _, _, minimum)| {
        case_minimum_severity(minimum.as_deref()).map_or(OWN_ADDRESS_BAN, OcsfSeverity::id)
    });
    // Those that open no case any more: their source is gone, its Open Cases From is higher now or
    // off, or it was turned off for a week.
    let dropped = sqlx::query(
        r#"DELETE FROM "ou_threats_waiting" WHERE "source_id" = $1
             AND ("severity" < $2 OR "arrived_at" < now() - INTERVAL '7 days')"#,
    )
    .bind(source_id)
    .bind(least)
    .execute(&deps.pool)
    .await
    .map_err(|error| format!("The line could not be written: {error}"))?
    .rows_affected();
    if dropped > 0 {
        tracing::info!(%source_id, "SecurityCases: {dropped} threats that waited open no case any more: their source is gone, its Open Cases From is higher now, or they waited for a week");
    }
    let Some((is_logs, project_id, is_enabled, _)) = source else {
        return Ok(0);
    };
    if !is_enabled && dropped == 0 {
        return Ok(0);
    }
    let source = if is_logs {
        ThreatSource::Logs(source_id)
    } else {
        ThreatSource::Connection(source_id)
    };
    let mut line = ThreatLine::of(deps, project_id, source);
    let most = if is_enabled { CASES_PER_RUN } else { 0 };
    line.work_off(most, until).await;
    Ok(line.cases_opened)
}

/// Takes `names` out of the threats of a project that wait, as the erasure of a person takes them
/// out of its detections.
///
/// # Errors
///
/// When the threats cannot be read or written.
pub(crate) async fn unname_waiting_threats(
    pool: &PgPool,
    project_id: Uuid,
    names: &[ErasedName],
) -> Result<(), String> {
    let db = |error: sqlx::Error| format!("The threats that wait could not be unnamed: {error}");
    let written: Vec<String> = names
        .iter()
        .map(|name| json!(name.named).to_string())
        // As JSON writes it, without the quotes around it.
        .filter_map(|name| Some(name.strip_prefix('"')?.strip_suffix('"')?.to_string()))
        .collect();
    let waiting: Vec<(Uuid, String)> = sqlx::query_as(
        r#"SELECT "source_id", "fingerprint" FROM "ou_threats_waiting"
           WHERE "project_id" = $1 AND EXISTS (
               SELECT 1 FROM UNNEST($2::text[]) AS erased(name)
               WHERE strpos("signal", erased.name) > 0)"#,
    )
    .bind(project_id)
    .bind(written)
    .fetch_all(pool)
    .await
    .map_err(db)?;
    for (source_id, fingerprint) in waiting {
        let signal: Option<String> = sqlx::query_scalar(
            r#"SELECT "signal" FROM "ou_threats_waiting"
               WHERE "source_id" = $1 AND "fingerprint" = $2"#,
        )
        .bind(source_id)
        .bind(&fingerprint)
        .fetch_optional(pool)
        .await
        .map_err(db)?;
        let Some(signal) = signal else {
            // It has its detection by now.
            continue;
        };
        let threat = serde_json::from_str(&signal)
            .map_err(|error| format!("A threat that waits could not be read: {error}"))?;
        sqlx::query(
            r#"UPDATE "ou_threats_waiting" SET "signal" = $3
               WHERE "source_id" = $1 AND "fingerprint" = $2"#,
        )
        .bind(source_id)
        .bind(fingerprint)
        .bind(json!(unnamed(threat, names)?).to_string())
        .execute(pool)
        .await
        .map_err(db)?;
    }
    Ok(())
}

/// `threat` with what the project's Hash rule had left in place of each of `names`.
fn unnamed(
    mut threat: SecurityDetectionSignal,
    names: &[ErasedName],
) -> Result<SecurityDetectionSignal, String> {
    threat.title = unname_title(&threat.title, names);
    threat.description = threat
        .description
        .map(|description| unname_description(&description, names));
    threat.group_value = threat
        .group_value
        .map(|value| unname_group_value(&value, names));
    for entity in &mut threat.entities {
        entity.value = unname_value(&entity.value, names);
    }
    if let Some(matched) = &mut threat.matched_events {
        let (events, _) = unname_json(&json!(matched.events), names);
        matched.events = serde_json::from_value(events)
            .map_err(|error| format!("The events of a threat could not be unnamed: {error}"))?;
    }
    Ok(threat)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::security_signals::entities::SecurityEntity;
    use crate::security_signals::matched_events::MatchedEvents;
    use serde_json::Map;
    use std::collections::BTreeMap;

    fn threat() -> SecurityDetectionSignal {
        SecurityDetectionSignal {
            title: "Credential dumping — alice".to_string(),
            description: Some("Rule: `Credential dumping`\n\n`alice`".to_string()),
            severity: "High".to_string(),
            group_value: Some("alice".to_string()),
            entities: vec![SecurityEntity::new("User", "alice")],
            matched_events: Some(MatchedEvents {
                events: vec![Map::from_iter([(
                    "principalUser".to_string(),
                    json!("alice"),
                )])],
                outcomes: BTreeMap::new(),
            }),
            seen_at: Utc::now(),
            ..SecurityDetectionSignal::default()
        }
    }

    /// Some devices end a line with a NUL, which PostgreSQL keeps in no text.
    #[test]
    fn a_threat_is_kept_without_the_nul_a_device_ends_its_line_with() {
        let mut signal = json!(SecurityDetectionSignal {
            sample_message: Some("blocked\0".to_string()),
            mitre_tactics: vec!["\0TA0006".to_string()],
            ..threat()
        });
        take_out_nul(&mut signal);
        assert_eq!(signal["sample_message"], "blocked");
        assert_eq!(signal["mitre_tactics"], json!(["TA0006"]));
        assert_eq!(signal["event_count"], 0);
    }

    /// A threat waits over an update of the server: the next release may know more of one.
    #[test]
    fn a_threat_that_an_older_server_kept_can_be_read() -> Result<(), serde_json::Error> {
        let kept: SecurityDetectionSignal =
            serde_json::from_value(json!({ "title": "Port scan", "severity": "Medium" }))?;
        assert_eq!((kept.title.as_str(), kept.event_count), ("Port scan", 0));
        assert!(kept.matched_events.is_none());
        Ok(())
    }

    #[test]
    fn an_erased_person_is_named_by_no_threat_that_waits() -> Result<(), String> {
        let names = [ErasedName {
            named: "alice".to_string(),
            hashed: "[HASHED:1f2e]".to_string(),
        }];
        let unnamed = unnamed(threat(), &names)?;
        let text = json!(unnamed).to_string();
        assert!(!text.contains("alice"), "{text}");
        assert_eq!(unnamed.group_value.as_deref(), Some("[HASHED:1f2e]"));
        assert_eq!(unnamed.severity, "High");
        Ok(())
    }
}
