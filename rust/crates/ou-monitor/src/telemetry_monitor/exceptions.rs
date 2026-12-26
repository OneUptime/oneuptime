//! What an Exceptions monitor counts (`MonitorTelemetryMonitor.monitorException`,
//! `ExceptionMonitorMeasures.ts`, `ExceptionMonitorExclusion.ts`).
//!
//! Whether an exception is resolved, archived, new or back is kept in PostgreSQL, and each time
//! it happened in ClickHouse; the fingerprint joins the two. Once an exception is merged into
//! another, what happens of it counts for that one, whose state alone decides. When it counts,
//! [`super::exception_arrivals`] says.

use super::count_baselines::CountedWindow;
use super::exception_arrivals::{
    of_window, reported_for_another_window, CountedBy, Selected, Window,
};
use super::{
    json_u64, share_with_exceptions_percent, typed_text, TelemetryMonitorEvaluator,
    STORED_APP_INSTALL_SQL,
};
use crate::anomaly::exception_reads::CountedExceptions;
use crate::anomaly::payload::{add_baselines, EXCEPTION_BASELINES};
use crate::criteria_types::extra_check_on as on;
use crate::evaluator::{EvaluationError, HashedAddresses, LookedFor, PgMonitorEvaluator};
use crate::infra_scoping::{
    ch_in_list, ch_quote, ch_ts, extract_lookback_seconds_with_default, string_list,
    DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
};
use crate::json::{items, truthy};
use crate::retry_hints::judged_conditions;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_analytics_api::hashed_address::HashedAddressSignal;
use ou_db_ch::{ClickHouseClient, ClickHouseError};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// What is usual is read from the day before the window.
const DAY_SECONDS: i64 = 86_400;

/// How many exceptions one statement names: ClickHouse reads statements of up to 256 KiB.
const MAX_NAMED: usize = 3_000;

/// How many exceptions the page of an alert is told by name.
const MAX_SHOWN: usize = 20;

/// The exceptions that are left out, and all that was merged into them.
const LEFT_OUT: &str = r#"
    WITH left_out AS (
        SELECT "_id", "fingerprint" FROM "TelemetryException"
        WHERE "projectId" = $1 AND "deletedAt" IS NULL
          AND "mergedIntoTelemetryExceptionId" IS NULL
          AND (($2 AND "isResolved") OR ($3 AND "isArchived"))
          AND ($4::uuid[] IS NULL OR "primaryEntityId" = ANY($4))
    )
    SELECT "fingerprint" FROM left_out WHERE "fingerprint" <> ''
    UNION
    SELECT merged."fingerprint" FROM "TelemetryException" merged
    JOIN left_out ON left_out."_id" = merged."mergedIntoTelemetryExceptionId"
    WHERE merged."deletedAt" IS NULL AND merged."fingerprint" <> ''"#;

/// An exception that was first seen in the window, or that a mobile app's crash which counts in
/// it was the first report of, whenever that happened.
pub(crate) const IS_NEW: &str = r#"("firstSeenAt" >= $2 AND "firstSeenAt" < $3
    OR "createdAt" >= $2 AND "fingerprint" = ANY($13))"#;

/// One that came back in it after it was resolved, and is still open.
pub(crate) const IS_BACK: &str =
    r#""regressedAt" >= $2 AND "regressedAt" < $3 AND NOT "isResolved""#;

/// The exceptions a monitor's filters let through. What was merged into another is part of that
/// one, and so is a former fingerprint of an exception.
const OF_THE_MONITOR: &str = r#"
    FROM "TelemetryException"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL
      AND "mergedIntoTelemetryExceptionId" IS NULL
      AND "formerFingerprintOfTelemetryExceptionId" IS NULL
      AND ($4 OR NOT "isResolved")
      AND ($5 OR NOT "isArchived")
      AND ($6::uuid[] IS NULL OR "primaryEntityId" = ANY($6))
      AND ($7::text[] IS NULL OR "exceptionType" = ANY($7))
      AND ("exceptionType" IS NULL OR NOT "exceptionType" = ANY($8::text[]))
      AND (cardinality($9::text[]) = 0 OR "environment" = ANY($9))
      AND (NOT $10 OR "unhandled")
      AND ($11::text[] IS NULL OR EXISTS (
          SELECT 1 FROM unnest($11::text[]) AS part
          WHERE strpos(lower("message"), lower(part)) > 0))
      AND ($12::text[] IS NULL OR "fingerprint" = ANY($12) OR "_id" IN (
          SELECT merged."mergedIntoTelemetryExceptionId" FROM "TelemetryException" merged
          WHERE merged."projectId" = $1 AND merged."fingerprint" = ANY($12)
            AND merged."mergedIntoTelemetryExceptionId" IS NOT NULL
            AND merged."deletedAt" IS NULL))"#;

/// What the criteria of a step judge beside the count (`getExceptionMonitorNeeds`). Nothing else
/// is read: a read takes its time, and one that fails fails the whole check.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Asked {
    new_or_regressed: bool,
    increase: bool,
    sessions: bool,
    installs: bool,
}

impl Asked {
    fn by(step: &Map<String, Value>) -> Self {
        let mut asked = Self::default();
        for condition in judged_conditions(step) {
            match condition.get("checkOn").and_then(Value::as_str) {
                Some(on::NEW_EXCEPTION_COUNT | on::REGRESSED_EXCEPTION_COUNT) => {
                    asked.new_or_regressed = true;
                }
                Some(on::EXCEPTION_INCREASE_PERCENT) => asked.increase = true,
                Some(on::SESSION_COUNT | on::SESSIONS_WITH_EXCEPTIONS_PERCENT) => {
                    asked.sessions = true;
                }
                Some(on::INSTALL_COUNT | on::INSTALLS_WITH_EXCEPTIONS_PERCENT) => {
                    asked.installs = true;
                }
                _ => {}
            }
        }
        asked
    }
}

/// The sessions, or the installs, a check counts: what names one in a row, and what the check
/// says of all of them, of those an exception happened in, and of their share.
#[derive(Debug, Clone, Copy)]
struct Reach {
    named: &'static str,
    all: &'static str,
    affected: &'static str,
    share: &'static str,
}

const SESSIONS: Reach = Reach {
    named: "sessionId",
    all: "sessionCount",
    affected: "sessionsWithExceptionsCount",
    share: "sessionsWithExceptionsPercent",
};

const INSTALLS: Reach = Reach {
    named: STORED_APP_INSTALL_SQL,
    all: "installCount",
    affected: "installsWithExceptionsCount",
    share: "installsWithExceptionsPercent",
};

/// Which exceptions a monitor is about (`MonitorStepExceptionMonitor`).
#[derive(Debug, Default)]
struct Filters {
    service_ids: Vec<String>,
    entity_keys: Vec<String>,
    environments: Vec<String>,
    /// None for every type but those that are left out.
    kept_types: Option<Vec<String>>,
    left_out_types: Vec<String>,
    is_unhandled_only: bool,
    message: Option<LookedFor>,
    counts_resolved: bool,
    counts_archived: bool,
}

impl Filters {
    fn of(config: Option<&Map<String, Value>>, hashed: &HashedAddresses) -> Self {
        let option = |name: &str| config.and_then(|config| config.get(name));
        let left_out_types = texts(option("excludedExceptionTypes"));
        let mut kept_types = texts(option("exceptionTypes"));
        let names_types = !kept_types.is_empty();
        kept_types.retain(|kept| !left_out_types.contains(kept));
        Self {
            service_ids: string_list(option("telemetryServiceIds")),
            entity_keys: texts(option("entityKeys")),
            environments: texts(option("environments")),
            kept_types: names_types.then_some(kept_types),
            left_out_types,
            is_unhandled_only: match option("unhandledOnly") {
                Some(Value::String(written)) => written.trim().eq_ignore_ascii_case("true"),
                only => only == Some(&Value::Bool(true)),
            },
            message: typed_text(option("message"))
                .map(|message| hashed.among(vec![message.to_string()])),
            counts_resolved: truthy(option("includeResolved")),
            counts_archived: truthy(option("includeArchived")),
        }
    }

    /// None for the whole project.
    fn services(&self) -> Option<Vec<Uuid>> {
        let ids = self.service_ids.iter();
        let ids = ids.filter_map(|id| Uuid::parse_str(id).ok());
        (!self.service_ids.is_empty()).then(|| ids.collect())
    }

    /// What ClickHouse asks of the spans of the monitor's services and resources.
    fn of_spans(&self, project_id: Uuid) -> Vec<String> {
        let mut asked = vec![format!("projectId = {}", ch_quote(&project_id.to_string()))];
        if !self.service_ids.is_empty() {
            let services = ch_in_list(&self.service_ids);
            asked.push(format!("primaryEntityId IN ({services})"));
        }
        if !self.entity_keys.is_empty() {
            let keys = ch_in_list(&self.entity_keys);
            asked.push(format!("hasAny(entityKeys, [{keys}])"));
        }
        asked
    }

    /// What it asks of each time a counted exception happened. A crash that two reporters sent
    /// happened once: the second report names the first.
    fn of_occurrences(&self, project_id: Uuid) -> String {
        let mut asked = self.of_spans(project_id);
        asked.push("duplicateOf = ''".to_string());
        if !self.environments.is_empty() {
            let environments = ch_in_list(&self.environments);
            asked.push(format!("environment IN ({environments})"));
        }
        match &self.kept_types {
            Some(kept) if kept.is_empty() => asked.push("1 = 0".to_string()),
            Some(kept) => asked.push(format!("exceptionType IN ({})", ch_in_list(kept))),
            None if self.left_out_types.is_empty() => {}
            None => asked.push(format!(
                "(isNull(exceptionType) OR exceptionType NOT IN ({}))",
                ch_in_list(&self.left_out_types)
            )),
        }
        if self.is_unhandled_only {
            asked.push("escaped = true".to_string());
        }
        if let Some(message) = &self.message {
            asked.push(message.held_in("message"));
        }
        asked.join(" AND ")
    }
}

/// The kinds of exceptions a step asks for, written as the query of a page.
pub(super) fn exceptions_asked_for(settings: Option<&Map<String, Value>>) -> Map<String, Value> {
    let filters = Filters::of(settings, &HashedAddresses::default());
    let mut query = Map::new();
    let mut ask = |column: &str, operator: &str, values: &[String]| {
        let filter = json!({ "_type": operator, "value": values });
        query.insert(column.to_string(), filter);
    };
    if !filters.environments.is_empty() {
        ask("environment", "Includes", &filters.environments);
    }
    match &filters.kept_types {
        Some(kept) => ask("exceptionType", "Includes", kept),
        None if filters.left_out_types.is_empty() => {}
        None => ask("exceptionType", "IncludesNone", &filters.left_out_types),
    }
    if filters.is_unhandled_only {
        query.insert("escaped".to_string(), json!(true));
    }
    query
}

/// A list of texts, or the one text that was written in its place.
fn texts(value: Option<&Value>) -> Vec<String> {
    let listed = items(value).iter().filter_map(Value::as_str);
    let mut texts: Vec<String> = Vec::new();
    for text in listed.chain(value.and_then(Value::as_str)) {
        let text = text.trim();
        if !text.is_empty() && !texts.iter().any(|known| known == text) {
            texts.push(text.to_string());
        }
    }
    texts
}

fn between(column: &str, from: DateTime<Utc>, until: DateTime<Utc>) -> String {
    format!(
        "{column} >= {} AND {column} < {}",
        ch_ts(from),
        ch_ts(until)
    )
}

/// How often something counts in a window.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Counted {
    times: u64,
    /// As a mobile app's crash, ANR or hang.
    faults: u64,
    /// Though it happened before the window.
    late: u64,
    /// When the first of these happened, in milliseconds.
    first_late_ms: Option<i64>,
}

impl Counted {
    fn of_row(row: &Value) -> Self {
        let number = |name: &str| json_u64(row.get(name)).unwrap_or_default();
        let late = number("late");
        let first = i64::try_from(number("firstMs")).ok();
        Self {
            times: number("times"),
            faults: number("faults"),
            late,
            first_late_ms: first.filter(|_| late > 0),
        }
    }

    fn add(&mut self, other: Self) {
        self.times += other.times;
        self.faults += other.faults;
        self.late += other.late;
        let first = [self.first_late_ms, other.first_late_ms];
        self.first_late_ms = first.into_iter().flatten().min();
    }
}

/// How often the exceptions that are not left out count.
fn counted_among(happened: &HashMap<String, Counted>, left_out: &HashSet<String>) -> Counted {
    let mut all = Counted::default();
    for (exception, counted) in happened {
        if !left_out.contains(exception) {
            all.add(*counted);
        }
    }
    all
}

/// The window of a check as its root cause names it, with when the crashes happened that count in
/// it because a mobile app reported them in it.
pub(crate) fn window_with_late_ones(window: String, check: &Value) -> String {
    let first = check.get("firstLateExceptionAt").and_then(Value::as_str);
    let first = first.and_then(|first| DateTime::parse_from_rfc3339(first).ok());
    let Some(first) = first else {
        return window;
    };
    let first = first.to_utc().format("%Y-%m-%d %H:%M:%S");
    match json_u64(check.get("lateExceptionCount")) {
        Some(late) if late > 1 => format!(
            "{window}. Mobile apps reported {late} crashes, ANRs or hangs in this time that \
             happened before it, the first at {first} UTC."
        ),
        _ => format!(
            "{window}. A mobile app reported a crash, ANR or hang in this time that happened \
             before it, at {first} UTC."
        ),
    }
}

/// What a check says of what counts in its window though it happened before: how often, since
/// when, and which exceptions the page of its alert is to show. Nothing when there is none.
fn late_ones(
    counted: Counted,
    in_window: &HashMap<String, Counted>,
    left_out: &HashSet<String>,
) -> Vec<(&'static str, Value)> {
    let first = counted.first_late_ms;
    let Some(first) = first.and_then(DateTime::from_timestamp_millis) else {
        return Vec::new();
    };
    let first = first.to_rfc3339_opts(SecondsFormat::Millis, true);
    let mut check = vec![
        ("lateExceptionCount", json!(counted.late)),
        ("firstLateExceptionAt", json!(first)),
    ];
    let exceptions = in_window.keys();
    let mut exceptions: Vec<&String> = exceptions
        .filter(|exception| !left_out.contains(*exception))
        .collect();
    if exceptions.len() <= MAX_SHOWN {
        exceptions.sort_unstable();
        check.push(("countedFingerprints", json!(exceptions)));
    }
    check
}

/// The condition that keeps what is left out from a statement that counts no exceptions. It names
/// those of the window only, most often none, or those that are kept when they are too many.
fn without(left_out: &HashSet<String>, in_window: &HashMap<String, Counted>) -> Option<String> {
    let of_window = in_window.keys().cloned();
    let (mut gone, kept): (Vec<String>, Vec<String>) =
        of_window.partition(|exception| left_out.contains(exception));
    if gone.is_empty() {
        return None;
    }
    if gone.len() <= MAX_NAMED || kept.len() > MAX_NAMED {
        gone.truncate(MAX_NAMED);
        return Some(format!("fingerprint NOT IN ({})", ch_in_list(&gone)));
    }
    if kept.is_empty() {
        return Some("1 = 0".to_string());
    }
    Some(format!("fingerprint IN ({})", ch_in_list(&kept)))
}

/// How far a count is above the usual one, in percent. The usual one is at least one: ten after
/// a quiet day are 900 percent more (`getExceptionIncreasePercent`).
fn increase_percent(count: f64, usual: f64) -> f64 {
    let usual = usual.max(1.0);
    if count <= usual {
        return 0.0;
    }
    ((count - usual) / usual * 100.0).round()
}

/// What one check of an Exceptions monitor looks at: the exceptions its filters let through, and
/// the time they happened in.
#[derive(Debug)]
pub(crate) struct ExceptionWindow {
    project_id: Uuid,
    filters: Filters,
    seconds: i64,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
}

impl ExceptionWindow {
    /// The window of a step's check that ends at a time.
    pub(crate) async fn of_step(
        evaluator: &PgMonitorEvaluator,
        project_id: Uuid,
        step: &Map<String, Value>,
        end: DateTime<Utc>,
    ) -> Result<Self, sqlx::Error> {
        let saved = step.get("exceptionMonitor");
        let signal = HashedAddressSignal::Exceptions;
        let hashed = evaluator
            .hashed_addresses(project_id, signal, saved)
            .await?;
        let config = saved.and_then(Value::as_object);
        let seconds = extract_lookback_seconds_with_default(
            config,
            "lastXSecondsOfExceptions",
            None,
            DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
        );
        Ok(Self {
            project_id,
            filters: Filters::of(config, &hashed),
            seconds,
            start: end - ChronoDuration::seconds(seconds),
            end,
        })
    }

    /// Reads what counts in the window, as [`of_window`] does.
    pub(crate) fn counted(&self, select: impl Fn(CountedBy<'_>) -> Selected) -> String {
        let of_the_monitor = self.filters.of_occurrences(self.project_id);
        of_window(&of_the_monitor, (self.start, self.end), select)
    }

    /// Those of some exceptions, by fingerprint, whose state says that they are new or back in
    /// the window for a mobile app's crash that does not count in it.
    pub(crate) async fn reported_elsewhere(
        &self,
        clickhouse: &ClickHouseClient,
        fingerprints: &[String],
    ) -> Result<HashSet<String>, ClickHouseError> {
        let mut elsewhere = HashSet::new();
        for named in fingerprints.chunks(MAX_NAMED) {
            let window = (self.start, self.end);
            let statement = reported_for_another_window(self.project_id, named, window);
            for row in clickhouse.query_json_rows::<Value>(&statement).await? {
                let exception = row.get("exception").and_then(Value::as_str);
                elsewhere.extend(exception.map(str::to_string));
            }
        }
        Ok(elsewhere)
    }

    /// The exceptions the monitor leaves out, by fingerprint
    /// (`getResolvedOrArchivedFingerprints`).
    pub(crate) async fn left_out(&self, pool: &PgPool) -> Result<HashSet<String>, sqlx::Error> {
        let filters = &self.filters;
        if filters.counts_resolved && filters.counts_archived {
            return Ok(HashSet::new());
        }
        let left_out: Vec<String> = sqlx::query_scalar(LEFT_OUT)
            .bind(self.project_id)
            .bind(!filters.counts_resolved)
            .bind(!filters.counts_archived)
            .bind(filters.services())
            .fetch_all(pool)
            .await?;
        Ok(left_out.into_iter().collect())
    }

    /// `selected` of the monitor's exceptions, [`IS_NEW`] and [`IS_BACK`] among them, and
    /// `narrowed`. `happened` are those that count in the window, by fingerprint, that are not
    /// left out, each with whether a mobile app reported it.
    pub(crate) async fn exceptions<'a>(
        &self,
        pool: &PgPool,
        (selected, narrowed): (&str, &str),
        happened: impl Iterator<Item = (&'a String, bool)>,
    ) -> Result<Vec<PgRow>, sqlx::Error> {
        let filters = &self.filters;
        // What a resource sent is known of what happened, not of an exception.
        let mut of_resources = (!filters.entity_keys.is_empty()).then(Vec::new);
        let mut reported: Vec<&String> = Vec::new();
        for (exception, is_reported) in happened {
            if let Some(of_resources) = &mut of_resources {
                of_resources.push(exception);
            }
            if is_reported {
                reported.push(exception);
            }
        }
        let statement = format!("SELECT {selected} {OF_THE_MONITOR} {narrowed}");
        sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(self.project_id)
            .bind(self.start)
            .bind(self.end)
            .bind(filters.counts_resolved)
            .bind(filters.counts_archived)
            .bind(filters.services())
            .bind(&filters.kept_types)
            .bind(&filters.left_out_types)
            .bind(&filters.environments)
            .bind(filters.is_unhandled_only)
            .bind(filters.message.as_ref().map(|message| &message.texts))
            .bind(of_resources)
            .bind(reported)
            .fetch_all(pool)
            .await
    }
}

impl TelemetryMonitorEvaluator {
    /// Everything the criteria of a step judge of the exceptions of its window. A check that
    /// cannot read all of it judges nothing.
    pub(super) async fn query_exceptions(
        &self,
        project_id: Uuid,
        step: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let asked = Asked::by(step);
        let window = ExceptionWindow::of_step(&self.evaluator, project_id, step, now).await?;
        let left_out = window.left_out(&self.pool).await?;
        let (filters, seconds, start) = (&window.filters, window.seconds, window.start);
        let occurrences = filters.of_occurrences(project_id);
        let in_window = self.times_counted(&occurrences, (start, now)).await?;
        let counted = counted_among(&in_window, &left_out);
        let count = counted.times;
        let mut check = vec![
            ("exceptionCount", json!(count)),
            ("evaluatedAt", json!(now.to_rfc3339())),
        ];
        check.extend(late_ones(counted, &in_window, &left_out));

        if asked.new_or_regressed {
            let counts = self.new_and_back(&window, &in_window, &left_out);
            let (new, regressed) = counts.await?;
            check.push(("newExceptionCount", json!(new)));
            check.push(("regressedExceptionCount", json!(regressed)));
        }

        if asked.increase {
            let day_before = start - ChronoDuration::seconds(DAY_SECONDS);
            let happened = self.times_counted(&occurrences, (day_before, start));
            let of_day = counted_among(&happened.await?, &left_out).times as f64;
            let usual = of_day * seconds as f64 / DAY_SECONDS as f64;
            let increase = increase_percent(count as f64, usual);
            let usual = (usual * 100.0).round() / 100.0;
            check.push(("exceptionCountBaseline", json!(usual)));
            check.push(("exceptionCountIncreasePercent", json!(increase)));
        }

        for (is_asked, reach) in [(asked.sessions, SESSIONS), (asked.installs, INSTALLS)] {
            if !is_asked {
                continue;
            }
            let mut of_spans = filters.of_spans(project_id);
            of_spans.push(between("startTime", start, now));
            let of_spans = of_spans.join(" AND ");
            let mut of_exceptions = vec![occurrences.clone()];
            of_exceptions.extend(without(&left_out, &in_window));
            let of_exceptions = of_exceptions.join(" AND ");
            let all = self.named_by_spans(reach, &of_spans).await?;
            let affected = self.affected(reach, &of_exceptions, (start, now));
            let affected = affected.await?;
            let share = share_with_exceptions_percent(affected, all);
            check.push((reach.all, json!(all)));
            check.push((reach.affected, json!(affected.min(all))));
            check.push((reach.share, json!(share)));
        }

        let counted = CountedExceptions {
            project_id,
            service_ids: &filters.service_ids,
            filters: &occurrences,
            left_out: &left_out,
        };
        let window = CountedWindow { end: now, seconds };
        let normal = self.read_exception_baselines(step, &counted, window).await;
        let mut check: Value = check.into_iter().collect();
        add_baselines(&mut check, EXCEPTION_BASELINES, &normal);
        Ok(check)
    }

    /// How often each exception counts in a window, by fingerprint.
    async fn times_counted(
        &self,
        occurrences: &str,
        window: Window,
    ) -> Result<HashMap<String, Counted>, EvaluationError> {
        let statement = of_window(occurrences, window, |by| {
            let selected = format!(
                "fingerprint AS exception, count() AS times, countIf({}) AS faults, \
                 countIf(time < {}) AS late, toUnixTimestamp64Milli(min(time)) AS firstMs",
                by.is_fault,
                ch_ts(window.0)
            );
            (selected, "GROUP BY exception")
        });
        let mut counted: HashMap<String, Counted> = HashMap::new();
        for row in self.query_rows(&statement).await? {
            if let Some(exception) = row.get("exception").and_then(Value::as_str) {
                let known = counted.entry(exception.to_string()).or_default();
                known.add(Counted::of_row(&row));
            }
        }
        Ok(counted)
    }

    /// How many of the monitor's exceptions are new in its window, and how many came back in it.
    async fn new_and_back(
        &self,
        window: &ExceptionWindow,
        in_window: &HashMap<String, Counted>,
        left_out: &HashSet<String>,
    ) -> Result<(i64, i64), EvaluationError> {
        // Every crash a mobile app reports is unhandled.
        let named = |are: &str| {
            format!(
                r#"coalesce(array_agg("fingerprint")
                       FILTER (WHERE {are} AND "unhandled" AND "fingerprint" <> ''), '{{}}')"#
            )
        };
        let selected = format!(
            "count(*) FILTER (WHERE {IS_NEW}), count(*) FILTER (WHERE {IS_BACK}), {}, {}",
            named(IS_NEW),
            named(IS_BACK)
        );
        let happened = in_window
            .iter()
            .filter(|(exception, _)| !left_out.contains(*exception))
            .map(|(exception, counted)| (exception, counted.faults > 0));
        let counts = window.exceptions(&self.pool, (&selected, ""), happened);
        let counts = counts.await?;
        let counts = counts.first().ok_or(sqlx::Error::RowNotFound)?;
        let (new, back): (i64, i64) = (counts.try_get(0)?, counts.try_get(1)?);
        let named_new: Vec<String> = counts.try_get(2)?;
        let named_back: Vec<String> = counts.try_get(3)?;

        let mut unexplained: Vec<String> = named_new
            .iter()
            .chain(&named_back)
            .filter(|exception| !in_window.contains_key(*exception))
            .cloned()
            .collect();
        unexplained.sort_unstable();
        unexplained.dedup();
        let elsewhere = window.reported_elsewhere(&self.clickhouse, &unexplained);
        let elsewhere = elsewhere
            .await
            .map_err(|error| EvaluationError::Telemetry(error.to_string()))?;
        let among = |named: &[String]| {
            let named = named.iter().filter(|one| elsewhere.contains(*one));
            i64::try_from(named.count()).unwrap_or(i64::MAX)
        };
        Ok((new - among(&named_new), back - among(&named_back)))
    }

    /// How many sessions, or installs, some spans name.
    async fn named_by_spans(&self, reach: Reach, spans: &str) -> Result<u64, EvaluationError> {
        let statement = format!(
            "SELECT uniqExactIf({named}, {named} != '') AS named FROM SpanItemV3 WHERE {spans}",
            named = reach.named,
        );
        self.query_single_u64(&statement, "named").await
    }

    /// How many an exception that counts in a window happened in, or on.
    async fn affected(
        &self,
        reach: Reach,
        occurrences: &str,
        window: Window,
    ) -> Result<u64, EvaluationError> {
        let parts = of_window(occurrences, window, |_| {
            let selected = format!(
                "uniqExactStateIf({named}, {named} != '') AS named",
                named = reach.named
            );
            (selected, "")
        });
        let statement = format!("SELECT uniqExactMerge(named) AS named FROM ({parts})");
        self.query_single_u64(&statement, "named").await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step(filters: Value, recovery_filters: Value) -> Map<String, Value> {
        let criteria = json!([{ "value": {
            "filters": filters, "recoveryFilters": recovery_filters,
        } }]);
        let step = json!({ "monitorCriteria": { "value": {
            "monitorCriteriaInstanceArray": criteria,
        } } });
        step.as_object().cloned().unwrap_or_default()
    }

    #[test]
    fn only_what_a_criteria_judges_is_read() {
        let on = |check_on: &str| json!([{ "checkOn": check_on }]);
        let new_or_regressed = Asked {
            new_or_regressed: true,
            ..Asked::default()
        };
        let increase = Asked {
            increase: true,
            ..Asked::default()
        };
        let sessions = Asked {
            sessions: true,
            ..Asked::default()
        };
        let installs = Asked {
            installs: true,
            ..Asked::default()
        };
        for (check_on, asked) in [
            ("Exception Count", Asked::default()),
            ("New Exceptions", new_or_regressed),
            ("Regressed Exceptions", new_or_regressed),
            ("Exception Increase (in %)", increase),
            ("Sessions", sessions),
            ("Sessions With Exceptions (in %)", sessions),
            ("Installs", installs),
            ("Installs With Exceptions (in %)", installs),
        ] {
            assert_eq!(Asked::by(&step(on(check_on), json!([]))), asked);
            assert_eq!(
                Asked::by(&step(json!([]), on(check_on))),
                asked,
                "{check_on}"
            );
        }
        assert_eq!(Asked::by(&Map::new()), Asked::default());
    }

    #[test]
    fn a_filter_is_read_as_it_was_written() {
        let of = |config: Value| Filters::of(config.as_object(), &HashedAddresses::default());
        let project = Uuid::nil();
        let all = of(json!({}));
        assert_eq!(all.services(), None);
        assert_eq!(
            all.of_occurrences(project),
            "projectId = '00000000-0000-0000-0000-000000000000' AND duplicateOf = ''"
        );

        let written = of(json!({
            "telemetryServiceIds": [{ "_type": "ObjectID", "value": Uuid::nil() }],
            "environments": " production ",
            "exceptionTypes": ["TypeError", " ANR", "ANR", "", 7],
            "excludedExceptionTypes": ["ANR", "Hang"],
            "unhandledOnly": " True ",
            "message": "it's",
            "includeResolved": true,
        }));
        assert_eq!(written.services(), Some(vec![Uuid::nil()]));
        assert_eq!(written.environments, ["production"]);
        assert_eq!(written.kept_types, Some(vec!["TypeError".to_string()]));
        assert!(written.is_unhandled_only && written.counts_resolved && !written.counts_archived);

        // A monitor that leaves out each type it keeps counts nothing, not everything.
        let none = of(json!({ "exceptionTypes": ["ANR"], "excludedExceptionTypes": ["ANR"] }));
        assert_eq!(none.kept_types, Some(Vec::new()));
        assert!(none.of_occurrences(project).ends_with(" AND 1 = 0"));
        // Nor does one of a service that cannot exist count those of all the others.
        let unknown = of(json!({ "telemetryServiceIds": ["none"] }));
        assert_eq!(unknown.services(), Some(Vec::new()));
        for not_only in [json!(false), json!("false"), json!(1), json!(null)] {
            assert!(!of(json!({ "unhandledOnly": not_only })).is_unhandled_only);
        }
    }

    #[test]
    fn a_rise_is_told_from_at_least_one() {
        for (count, usual, percent) in [
            (0.0, 0.0, 0.0),
            (1.0, 0.0, 0.0),
            (10.0, 0.0, 900.0),
            (5.0, 5.0, 0.0),
            (4.0, 5.0, 0.0),
            (15.0, 10.0, 50.0),
            (3.0, 2.25, 33.0),
        ] {
            assert_eq!(
                increase_percent(count, usual),
                percent,
                "{count} of {usual}"
            );
        }
    }

    #[test]
    fn a_statement_names_the_fewer_of_the_kept_and_the_left_out() {
        let named = |names: std::ops::Range<usize>| names.map(|name| format!("e{name}"));
        let once = Counted {
            times: 1,
            ..Counted::default()
        };
        let window = |names| {
            named(names)
                .map(|name| (name, once))
                .collect::<HashMap<_, _>>()
        };
        let left_out = |names| named(names).collect::<HashSet<_>>();
        // What did not happen in the window is not named.
        assert_eq!(without(&left_out(0..9_000), &window(9_000..9_005)), None);
        assert_eq!(
            without(&left_out(0..9_000), &window(8_999..9_005)).as_deref(),
            Some("fingerprint NOT IN ('e8999')")
        );
        let many = without(&left_out(0..9_000), &window(5_000..9_001));
        assert_eq!(many.as_deref(), Some("fingerprint IN ('e9000')"));
        let every = without(&left_out(0..9_000), &window(0..9_000));
        assert_eq!(every.as_deref(), Some("1 = 0"));
        assert_eq!(
            counted_among(&window(8_999..9_005), &left_out(0..9_000)).times,
            5,
            "each of the others once"
        );
    }
}
