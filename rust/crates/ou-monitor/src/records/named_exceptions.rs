//! The exceptions an Exceptions monitor's incident or alert is about, for its title, its
//! description and its remediation notes (`ExceptionMonitorTemplateExceptions.ts`,
//! `ExceptionTemplateVariables.ts`).
//!
//! They are read when a record really opens and one of its texts names them, and once for all
//! the records of a check. When they cannot be read the record opens without them.

use super::*;
use crate::criteria_types::extra_check_on as on;
use crate::evaluator::PgMonitorEvaluator;
use crate::telemetry_monitor::exceptions::{ExceptionWindow, IS_BACK, IS_NEW};
use crate::telemetry_monitor::json_u64;
use ou_config::js;
use ou_config::placeholders::placeholders;
use ou_db_ch::ClickHouseError;
use ou_domain_core::telemetry_usage::resource_names;
use sqlx::postgres::PgRow;
use std::cmp::Reverse;

/// The most exceptions a record lists.
const MAX_LISTED: usize = 5;

/// How many are looked at before the times they happened decide which of them are listed.
const MAX_CANDIDATES: usize = 25;

/// The longest message and the longest stack trace a record gets, in UTF-16 units.
const MAX_MESSAGE_LENGTH: usize = 1_000;
const MAX_STACK_TRACE_LENGTH: usize = 2_000;

/// Where a long text was cut.
const CUT: &str = "…";

/// An exception's id and fingerprint, and the fingerprints of all that was merged into it.
const CANDIDATE: &str = r#""_id", "fingerprint", ARRAY(
    SELECT merged."fingerprint" FROM "TelemetryException" merged
    WHERE merged."mergedIntoTelemetryExceptionId" = "TelemetryException"."_id"
      AND merged."projectId" = $1 AND merged."deletedAt" IS NULL AND merged."fingerprint" <> ''
) AS "merged""#;

/// The exceptions what happened under some fingerprints counts for.
const OF_FINGERPRINTS: &str = r#"
    FROM "TelemetryException"
    WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "mergedIntoTelemetryExceptionId" IS NULL
      AND ("fingerprint" = ANY($2) OR "_id" IN (
          SELECT merged."mergedIntoTelemetryExceptionId" FROM "TelemetryException" merged
          WHERE merged."projectId" = $1 AND merged."fingerprint" = ANY($2)
            AND merged."mergedIntoTelemetryExceptionId" IS NOT NULL
            AND merged."deletedAt" IS NULL))
    ORDER BY "lastSeenAt" DESC NULLS LAST, "_id""#;

#[derive(Debug, thiserror::Error)]
enum NamingError {
    #[error(transparent)]
    ClickHouse(#[from] ClickHouseError),
    #[error(transparent)]
    Postgres(#[from] sqlx::Error),
}

/// Whether a text places the exceptions, all of them or one (`placesExceptions`).
pub(super) fn names_exceptions(template: &str) -> bool {
    placeholders(template).any(|placeholder| {
        let named = js::trim(placeholder.inner);
        let of_a_loop = named
            .strip_prefix("#each")
            .filter(|path| path.starts_with(js::is_whitespace));
        let path = of_a_loop.map_or(named, js::trim_start);
        path.strip_prefix("exceptions").is_some_and(|rest| {
            let next = rest.chars().next();
            next.is_none_or(|next| matches!(next, '.' | '[') || js::is_whitespace(next))
        })
    })
}

/// Which exceptions a criteria judges (`getListedExceptions`). A record of one that judges the
/// new ones is about these, and not about the old one that happens most.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Judges {
    new: bool,
    back: bool,
}

impl Judges {
    fn by(criteria: &Map<String, Value>) -> Self {
        let filters = items(criteria.get("filters"));
        let judges = |check_on: &str| {
            let mut judged = filters.iter().map(|filter| filter.get("checkOn"));
            judged.any(|judged| judged.and_then(Value::as_str) == Some(check_on))
        };
        Self {
            new: judges(on::NEW_EXCEPTION_COUNT),
            back: judges(on::REGRESSED_EXCEPTION_COUNT),
        }
    }

    /// Whichever the monitor counted.
    const ALL: Self = Self {
        new: false,
        back: false,
    };
}

/// How often what has one fingerprint counts in the window, when it happened last, and where that
/// was.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Happened {
    times: u64,
    newest: String,
    environment: String,
    /// Whether a mobile app reported it: its crash, ANR or hang.
    is_reported: bool,
}

impl Happened {
    /// With what another part of the table says of it.
    fn add(&mut self, other: Self) {
        self.times += other.times;
        self.is_reported |= other.is_reported;
        if other.newest > self.newest {
            self.newest = other.newest;
            self.environment = other.environment;
        }
    }
}

/// An exception that may be listed.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Candidate {
    id: Uuid,
    /// Its own, then those of what was merged into it.
    fingerprints: Vec<String>,
}

impl Candidate {
    /// None for a row that has no fingerprint: nothing can have happened of it.
    fn of_row(row: &PgRow) -> Result<Option<Self>, sqlx::Error> {
        let own: Option<String> = row.try_get("fingerprint")?;
        let Some(own) = own.filter(|own| !own.is_empty()) else {
            return Ok(None);
        };
        let mut fingerprints = vec![own];
        for merged in row.try_get::<Vec<String>, _>("merged")? {
            if !fingerprints.contains(&merged) {
                fingerprints.push(merged);
            }
        }
        Ok(Some(Self {
            id: row.try_get("_id")?,
            fingerprints,
        }))
    }
}

/// An exception that is listed: how often it happened in the window, and where the last time.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Listed {
    id: Uuid,
    times: u64,
    environment: String,
}

/// The fingerprints that happened the most, ties by fingerprint.
fn most_frequent(happened: &HashMap<String, Happened>) -> Vec<&String> {
    let mut fingerprints: Vec<(&String, u64)> = happened
        .iter()
        .map(|(fingerprint, happened)| (fingerprint, happened.times))
        .collect();
    fingerprints.sort_by_key(|(fingerprint, times)| (Reverse(*times), *fingerprint));
    fingerprints.truncate(MAX_CANDIDATES);
    fingerprints
        .into_iter()
        .map(|(fingerprint, _)| fingerprint)
        .collect()
}

/// The exception each fingerprint counts for, each once, in the order of the fingerprints.
fn exceptions_of(fingerprints: &[&String], found: &[Candidate]) -> Vec<Candidate> {
    let mut candidates: Vec<Candidate> = Vec::new();
    for fingerprint in fingerprints {
        let own = found
            .iter()
            .find(|one| one.fingerprints.first() == Some(*fingerprint));
        let of = own.or_else(|| {
            let mut found = found.iter();
            found.find(|one| one.fingerprints.contains(fingerprint))
        });
        if let Some(of) = of.filter(|of| candidates.iter().all(|known| known.id != of.id)) {
            candidates.push(of.clone());
        }
    }
    candidates
}

/// Those that happened the most, in the order they came where that is the same.
fn listed(candidates: &[Candidate], happened: &HashMap<String, Happened>) -> Vec<Listed> {
    let mut listed: Vec<Listed> = candidates
        .iter()
        .map(|candidate| {
            let fingerprints = candidate.fingerprints.iter();
            let of_it = fingerprints.filter_map(|one| happened.get(one));
            let times = of_it.clone().map(|happened| happened.times).sum();
            let newest = of_it.reduce(|newest, next| {
                if next.newest > newest.newest {
                    next
                } else {
                    newest
                }
            });
            Listed {
                id: candidate.id,
                times,
                environment: newest.map_or_else(String::new, |newest| newest.environment.clone()),
            }
        })
        .collect();
    listed.sort_by_key(|one| Reverse(one.times));
    listed.truncate(MAX_LISTED);
    listed
}

/// A message as it was sent, or its beginning when it is long.
fn bounded_message(message: &str) -> String {
    if js::utf16_len(message) <= MAX_MESSAGE_LENGTH {
        return message.to_string();
    }
    format!("{}{CUT}", js::utf16_prefix(message, MAX_MESSAGE_LENGTH - 1))
}

/// A stack trace as it was sent, or its first and its last lines when it is long: where a
/// JavaScript or a Java one says what was thrown and where, and where a Python one does.
fn bounded_stack_trace(stack_trace: &str) -> String {
    if js::utf16_len(stack_trace) <= MAX_STACK_TRACE_LENGTH {
        return stack_trace.to_string();
    }
    let gap = format!("\n{CUT}\n");
    let half = (MAX_STACK_TRACE_LENGTH - js::utf16_len(&gap)) / 2;
    // Whole lines, unless that leaves too little of a long one.
    let first = js::utf16_prefix(stack_trace, half);
    let whole = first.rfind('\n').map(|end| &first[..end]);
    let first = whole
        .filter(|whole| js::utf16_len(whole) >= half.div_ceil(2))
        .unwrap_or(first);
    let last = utf16_suffix(stack_trace, half);
    let whole = last
        .find('\n')
        .filter(|end| js::utf16_len(&last[..*end]) < half.div_ceil(2));
    let last = whole.map_or(last, |end| &last[end + 1..]);
    format!("{}{gap}{last}", first.strip_suffix('\r').unwrap_or(first))
}

/// The end of a text, at most `max` UTF-16 units of it, without half a character.
fn utf16_suffix(text: &str, max: usize) -> &str {
    let mut units = 0;
    for (index, ch) in text.char_indices().rev() {
        units += ch.len_utf16();
        if units > max {
            return &text[index + ch.len_utf8()..];
        }
    }
    text
}

/// What the records of one check can say of the exceptions they are about.
pub(crate) struct NamedExceptions<'a> {
    evaluator: &'a PgMonitorEvaluator,
    /// The step, and when its window ends. None for a check of any other monitor: it has no
    /// exceptions to name.
    checked: Option<(&'a Map<String, Value>, DateTime<Utc>)>,
    project_id: Uuid,
    /// Each list that was read. None is one that could not be.
    lists: Vec<(Judges, Option<Vec<Json>>)>,
}

impl<'a> NamedExceptions<'a> {
    /// Of the check of a step whose window ends at a time. Nothing is read yet.
    pub(crate) fn of_check(
        evaluator: &'a PgMonitorEvaluator,
        (project_id, checked_type): (Uuid, &str),
        step: &'a Map<String, Value>,
        until: DateTime<Utc>,
    ) -> Self {
        let counts_exceptions = checked_type == monitor_type::EXCEPTIONS;
        Self {
            evaluator,
            checked: counts_exceptions.then_some((step, until)),
            project_id,
            lists: Vec::new(),
        }
    }

    /// The exceptions the records of a criteria can name, or none when they name none.
    pub(crate) async fn for_records(
        &mut self,
        criteria: &Map<String, Value>,
        records: &[RecordToOpen<'_>],
    ) -> Vec<Json> {
        if self.checked.is_none() || !records.iter().any(RecordToOpen::names_exceptions) {
            return Vec::new();
        }
        let judges = Judges::by(criteria);
        let judged = self.list(judges).await;
        // A criteria with several conditions can be met by another one, with none new or back.
        if judges != Judges::ALL && judged.as_ref().is_some_and(Vec::is_empty) {
            return self.list(Judges::ALL).await.unwrap_or_default();
        }
        judged.unwrap_or_default()
    }

    async fn list(&mut self, judges: Judges) -> Option<Vec<Json>> {
        if let Some((_, known)) = self.lists.iter().find(|(known, _)| *known == judges) {
            return known.clone();
        }
        let list = match self.read(judges).await {
            Ok(list) => Some(list),
            Err(error) => {
                tracing::error!(
                    project_id = %self.project_id,
                    %error,
                    "Could not read the exceptions an Exceptions monitor's incident or alert names; it is opened without them."
                );
                None
            }
        };
        self.lists.push((judges, list.clone()));
        list
    }

    /// The exceptions, the most frequent of the window first.
    async fn read(&self, judges: Judges) -> Result<Vec<Json>, NamingError> {
        let MonitorRecords {
            clickhouse, pool, ..
        } = self.evaluator.records();
        let (Some((step, until)), Some(clickhouse)) = (self.checked, clickhouse) else {
            return Ok(Vec::new());
        };
        let window = ExceptionWindow::of_step(self.evaluator, self.project_id, step, until).await?;
        let left_out = window.left_out(pool).await?;
        let mut happened = read_happened(clickhouse, &window).await?;
        happened.retain(|fingerprint, _| !left_out.contains(fingerprint));

        let mut candidates: Vec<Candidate> = Vec::new();
        for (is_judged, condition, latest) in [
            (judges.new, IS_NEW, "firstSeenAt"),
            (judges.back, IS_BACK, "regressedAt"),
        ] {
            if !is_judged {
                continue;
            }
            let narrowed = format!(
                r#"AND {condition} ORDER BY "{latest}" DESC, "_id" LIMIT {MAX_CANDIDATES}"#
            );
            let of_window = happened.iter().map(|(one, of_it)| (one, of_it.is_reported));
            let rows = window.exceptions(pool, (CANDIDATE, &narrowed), of_window);
            for row in rows.await? {
                let one = Candidate::of_row(&row)?;
                let one = one.filter(|one| candidates.iter().all(|known| known.id != one.id));
                candidates.extend(one);
            }
        }
        // None that is new or back for a crash of a mobile app that does not count here.
        let of_candidates = candidates.iter().flat_map(|one| &one.fingerprints);
        let unexplained: Vec<String> = of_candidates
            .filter(|fingerprint| !happened.contains_key(*fingerprint))
            .cloned()
            .collect();
        let elsewhere = window.reported_elsewhere(clickhouse, &unexplained).await?;
        candidates.retain(|candidate| {
            let mut fingerprints = candidate.fingerprints.iter();
            let counts = fingerprints.any(|one| happened.contains_key(one));
            let mut fingerprints = candidate.fingerprints.iter();
            counts || !fingerprints.any(|one| elsewhere.contains(one))
        });
        if judges == Judges::ALL {
            let fingerprints = most_frequent(&happened);
            let statement = format!("SELECT {CANDIDATE} {OF_FINGERPRINTS}");
            let rows = sqlx::query(sqlx::AssertSqlSafe(statement))
                .bind(self.project_id)
                .bind(&fingerprints)
                .fetch_all(pool)
                .await?;
            let found = rows
                .iter()
                .filter_map(|row| Candidate::of_row(row).transpose());
            let found: Vec<Candidate> = found.collect::<Result<_, _>>()?;
            candidates = exceptions_of(&fingerprints, &found);
        }
        self.describe(&listed(&candidates, &happened)).await
    }

    /// What a record can say of each exception, in the order they are listed. One that was
    /// deleted since it happened is left out.
    async fn describe(&self, listed: &[Listed]) -> Result<Vec<Json>, NamingError> {
        if listed.is_empty() {
            return Ok(Vec::new());
        }
        let records = self.evaluator.records();
        let ids: Vec<Uuid> = listed.iter().map(|one| one.id).collect();
        let rows = sqlx::query(
            r#"SELECT "_id", "exceptionType", "message", "stackTrace", "environment",
                      "primaryEntityId"::text AS "service", "primaryEntityType"
               FROM "TelemetryException"
               WHERE "projectId" = $1 AND "_id" = ANY($2) AND "deletedAt" IS NULL"#,
        )
        .bind(self.project_id)
        .bind(&ids)
        .fetch_all(&records.pool)
        .await?;
        let mut told: HashMap<Uuid, &PgRow> = HashMap::new();
        let mut services: Vec<(&str, Option<&str>)> = Vec::new();
        for row in &rows {
            told.insert(row.try_get("_id")?, row);
            services.push((row.try_get("service")?, row.try_get("primaryEntityType")?));
        }
        let names = resource_names(
            &records.service,
            &records.pool,
            self.project_id,
            &services,
            &InteractionProps::root(),
        )
        .await;

        let mut described = Vec::new();
        for one in listed {
            let Some(row) = told.get(&one.id) else {
                continue;
            };
            let text = |column: &str| -> Result<String, sqlx::Error> {
                Ok(row
                    .try_get::<Option<String>, _>(column)?
                    .unwrap_or_default())
            };
            let environment = if one.environment.is_empty() {
                text("environment")?
            } else {
                one.environment.clone()
            };
            let service = names.get(&text("service")?).cloned().unwrap_or_default();
            let page = format!("/{}/exceptions/{}", self.project_id, one.id);
            let texts = [
                ("type", text("exceptionType")?),
                ("message", bounded_message(&text("message")?)),
                ("stackTrace", bounded_stack_trace(&text("stackTrace")?)),
                ("serviceName", service),
                ("environment", environment),
            ];
            let mut fields: Vec<(String, Json)> = texts
                .map(|(name, text)| (name.to_string(), Json::String(text)))
                .into();
            let times = Json::Number(one.times as f64);
            let page = Json::String(records.dashboard.add_route(&page));
            fields.push(("occurrenceCount".to_string(), times));
            fields.push(("url".to_string(), page));
            described.push(Json::Object(fields));
        }
        Ok(described)
    }
}

/// What counts in the window, by fingerprint.
async fn read_happened(
    clickhouse: &ClickHouseClient,
    window: &ExceptionWindow,
) -> Result<HashMap<String, Happened>, ClickHouseError> {
    let statement = window.counted(|by| {
        let selected = format!(
            "fingerprint AS exception, count() AS times, countIf({}) AS faults, \
             toString(max(time)) AS newest, ifNull(argMax(environment, time), '') AS lastSeenIn",
            by.is_fault
        );
        (selected, "GROUP BY exception")
    });
    let rows: Vec<Value> = clickhouse.query_json_rows(&statement).await?;
    let text = |row: &Value, name: &str| {
        let text = row.get(name).and_then(Value::as_str);
        text.unwrap_or_default().to_string()
    };
    let number = |row: &Value, name: &str| json_u64(row.get(name)).unwrap_or_default();
    let mut happened: HashMap<String, Happened> = HashMap::new();
    for row in &rows {
        let exception = text(row, "exception");
        if exception.is_empty() {
            continue;
        }
        happened.entry(exception).or_default().add(Happened {
            times: number(row, "times"),
            newest: text(row, "newest"),
            environment: text(row, "lastSeenIn"),
            is_reported: number(row, "faults") > 0,
        });
    }
    Ok(happened)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_text_names_the_exceptions_where_a_placeholder_starts_with_them() {
        for template in [
            "{{exceptions}}",
            "{{ exceptions[0].type }} in checkout",
            "{{exceptions.0.message}}",
            "{{exceptions [0]}}",
            "It broke:\n{{#each exceptions}}- {{message}}\n{{/each}}",
            "{{#each   exceptions }}{{/each}}",
        ] {
            assert!(names_exceptions(template), "{template}");
        }
        for template in [
            "",
            "exceptions[0].type",
            "{{exceptionCount}} exceptions",
            "{{exceptionsOfToday}}",
            "{{monitorName}} {{message}}",
            "{{#eachexceptions}}",
            "{{#each services}}{{exception}}{{/each}}",
            "{{exceptions[0].type",
            "{{\nexceptions}}",
        ] {
            assert!(!names_exceptions(template), "{template}");
        }
    }

    #[test]
    fn a_criteria_is_about_what_its_conditions_judge() {
        let of = |check_on: &[&str]| {
            let filters: Vec<Value> = check_on
                .iter()
                .map(|check_on| json!({ "checkOn": check_on }))
                .collect();
            let judges = Judges::by(&Map::from_iter([("filters".to_string(), json!(filters))]));
            (judges.new, judges.back)
        };
        assert_eq!(of(&[]), (false, false));
        assert_eq!(of(&["Exception Count"]), (false, false));
        assert_eq!(of(&["Exception Count", "New Exceptions"]), (true, false));
        assert_eq!(of(&["Regressed Exceptions"]), (false, true));
        assert_eq!(
            of(&["Regressed Exceptions", "New Exceptions"]),
            (true, true)
        );
        assert_eq!(Judges::by(&Map::new()), Judges::ALL);
    }

    fn happened(times: &[(&str, u64, &str, &str)]) -> HashMap<String, Happened> {
        let of = |(fingerprint, times, newest, environment): &(&str, u64, &str, &str)| {
            let happened = Happened {
                times: *times,
                newest: newest.to_string(),
                environment: environment.to_string(),
                is_reported: false,
            };
            (fingerprint.to_string(), happened)
        };
        times.iter().map(of).collect()
    }

    fn candidate(id: u128, fingerprints: &[&str]) -> Candidate {
        Candidate {
            id: Uuid::from_u128(id),
            fingerprints: fingerprints.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn what_was_merged_counts_for_the_exception_it_was_merged_into() {
        let happened = happened(&[
            ("a", 2, "10:01", "staging"),
            ("b", 2, "10:03", "production"),
            ("c", 3, "10:02", ""),
            ("d", 3, "10:00", "production"),
            ("nobody's", 9, "10:00", ""),
        ]);
        let fingerprints = most_frequent(&happened);
        assert_eq!(fingerprints, ["nobody's", "c", "d", "a", "b"]);
        // `d` has a row of its own, although it was merged into another once.
        let found = [
            candidate(1, &["a", "b"]),
            candidate(2, &["c", "d"]),
            candidate(3, &["d"]),
        ];
        let candidates = exceptions_of(&fingerprints, &found);
        let ids: Vec<u128> = candidates.iter().map(|one| one.id.as_u128()).collect();
        assert_eq!(ids, [2, 3, 1]);
        let of_a_and_b = listed(&candidates[2..], &happened);
        assert_eq!(
            of_a_and_b,
            [Listed {
                id: Uuid::from_u128(1),
                times: 4,
                environment: "production".to_string(),
            }]
        );
    }

    #[test]
    fn five_are_listed_and_those_that_happened_as_often_keep_their_order() {
        let happened = happened(&[
            ("often", 7, "", ""),
            ("once", 1, "", ""),
            ("one", 1, "", ""),
        ]);
        let candidates = [
            candidate(1, &["never"]),
            candidate(2, &["once"]),
            candidate(3, &["often"]),
            candidate(4, &["one"]),
            candidate(5, &["not"]),
            candidate(6, &["neither"]),
        ];
        let listed: Vec<(u128, u64)> = listed(&candidates, &happened)
            .iter()
            .map(|one| (one.id.as_u128(), one.times))
            .collect();
        assert_eq!(listed, [(3, 7), (2, 1), (4, 1), (1, 0), (5, 0)]);
    }

    /// Node's `boundExceptionMessage` and `boundStackTrace`.
    #[test]
    fn a_long_text_is_cut_as_node_cuts_it() {
        let short = "x".repeat(1_000);
        assert_eq!(bounded_message(&short), short);
        assert_eq!(
            bounded_message(&"x".repeat(1_001)),
            format!("{}…", "x".repeat(999))
        );
        // Never in the middle of a character.
        let faces = "\u{1f600}".repeat(501);
        assert_eq!(
            bounded_message(&faces),
            format!("{}…", "\u{1f600}".repeat(499))
        );

        let fits = "at f\n".repeat(400);
        assert_eq!(bounded_stack_trace(&fits), fits);
        let one_line = format!("{}{}", "a".repeat(1_500), "z".repeat(1_500));
        assert_eq!(
            bounded_stack_trace(&one_line),
            format!("{}\n…\n{}", "a".repeat(998), "z".repeat(998))
        );
        let line = |number: usize| format!("at frame{number:04} (cart.js:{number:04}:7)\r\n");
        let frames: String = (0..100).map(line).collect();
        let cut = bounded_stack_trace(&frames);
        // A line has 31 characters: 32 of them fit in each half.
        let first: String = (0..32).map(line).collect();
        let last: String = (68..100).map(line).collect();
        assert_eq!(cut, format!("{}\n…\n{last}", first.trim_end()));
        // A line break that is near the other end of its half would leave too little.
        let long_line = format!("Error: x\n{}\nthe end", "y".repeat(3_000));
        let cut = bounded_stack_trace(&long_line);
        assert_eq!(js::utf16_len(&cut), 2 * 998 + 3);
        assert!(cut.starts_with("Error: x\nyyy") && cut.ends_with("yyy\nthe end"));
    }
}
