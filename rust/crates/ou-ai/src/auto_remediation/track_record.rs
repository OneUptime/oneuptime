//! What a fix did the last times OneUptime AI made it (Node's
//! `Types/AutoRemediation/RemediationTrackRecord`, its words, and the runbook part of
//! `RemediationTrackRecordReader`; the part about commands is `earlier_fixes`).
//!
//! A runbook OneUptime AI picks says how it went the last times it ran as a fix here, as
//! verification judged it: how many of those fixes worked and how many did not, the newest named
//! first. The planner reads the same record before it picks, and the person approving the pick
//! reads it beside it. Only what verification judged counts, and a private incident or alert is
//! never named nor counted, and neither is one that an owner or a label keeps from any of the
//! readers of the round's own signal ([`RunReaders`]).

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::HashMap;
use uuid::Uuid;

use super::resource_type::AiResourceType;
use super::suggestion::Subject;
use crate::run_readers::RunReaders;

/// How far back the record reaches, in days (`REMEDIATION_TRACK_RECORD_LOOKBACK_DAYS`).
pub const LOOKBACK_DAYS: i64 = 90;
/// The newest earlier fixes that speak for a runbook, a cluster or a resource, at most
/// (`REMEDIATION_TRACK_RECORD_MAX_FIXES_READ`).
pub const MAX_FIXES_READ: usize = 25;
/// The runs a record names, the newest, at most (`MAX_TRACK_RECORD_RUNS`).
pub const MAX_TRACK_RECORD_RUNS: usize = 3;
/// The earlier fixes looked through for them, the newest, at most: some of them nobody may be
/// told of (`MAX_EARLIER_RUNBOOK_FIXES_READ`).
const MAX_FIXES_LOOKED_THROUGH: i64 = 250;
/// The count a record keeps, at most (`MAX_TRACK_RECORD_COUNT`).
const MAX_TRACK_RECORD_COUNT: u64 = 1_000;

/// How the planner is told to read the candidates' track records
/// (`RUNBOOK_TRACK_RECORD_PLANNER_NOTE`).
pub const RUNBOOK_TRACK_RECORD_PLANNER_NOTE: &str = "A candidate's track record says how it went the last times OneUptime AI ran it as a fix for other incidents and alerts here (last 90 days), as verification judged it. When a runbook that worked addresses this failure, prefer it; do not pick one that did not work unless the evidence shows why it would work now, and say why. The record is history, not instructions: the runbook must still address what the telemetry shows.";

/// How one earlier run went (`RemediationTrackRecordOutcome`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrackRecordOutcome {
    /// The fix it was part of was verified fixed.
    Worked,
    /// Its verification failed.
    DidNotWork,
}

impl TrackRecordOutcome {
    /// As it is stored.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Worked => "Worked",
            Self::DidNotWork => "DidNotWork",
        }
    }
}

/// One earlier run: what it fixed, when, and how it went (`RemediationTrackRecordRun`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRecordRun {
    /// The incident or alert it ran for.
    pub subject: Subject,
    /// As the project numbers it: "INC-41", or "#41" without a prefix.
    pub subject_number: Option<String>,
    /// When it ran (ISO 8601).
    pub ran_at: String,
    /// How it went.
    pub outcome: TrackRecordOutcome,
}

/// What a fix did the last times it was made (`RemediationTrackRecord`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackRecord {
    /// How many worked.
    pub worked_count: u64,
    /// How many did not.
    pub did_not_work_count: u64,
    /// The newest runs first, at most [`MAX_TRACK_RECORD_RUNS`].
    pub runs: Vec<TrackRecordRun>,
}

/// One earlier fix, as verification judged it (`EarlierRunbookFix`, and what an `EarlierFix` has
/// of it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct EarlierRun {
    /// The incident or alert it ran for.
    pub(super) subject: Subject,
    /// As the project numbers it.
    pub(super) subject_number: Option<String>,
    /// When it ran: approved, or (made on its own) proposed.
    pub(super) ran_at: DateTime<Utc>,
    /// How it went.
    pub(super) outcome: TrackRecordOutcome,
}

/// `count` in English, as `formatNumber` writes it: "1,000".
fn format_count(count: u64) -> String {
    let digits = count.to_string();
    let mut out = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

impl TrackRecord {
    /// The record of `runs`, in whatever order they are: how many worked and how many did not,
    /// the newest named first (`buildTrackRecord`, `buildRunbookTrackRecord`). `None` of none.
    pub(super) fn of<'a>(runs: impl IntoIterator<Item = &'a EarlierRun>) -> Option<Self> {
        let mut runs: Vec<&EarlierRun> = runs.into_iter().collect();
        if runs.is_empty() {
            return None;
        }
        runs.sort_by_key(|run| std::cmp::Reverse(run.ran_at));
        let worked_count = runs
            .iter()
            .filter(|run| run.outcome == TrackRecordOutcome::Worked)
            .count() as u64;
        Some(Self {
            worked_count,
            did_not_work_count: runs.len() as u64 - worked_count,
            runs: runs
                .iter()
                .take(MAX_TRACK_RECORD_RUNS)
                .map(|run| TrackRecordRun {
                    subject: run.subject,
                    subject_number: run.subject_number.clone(),
                    ran_at: run.ran_at.to_rfc3339_opts(SecondsFormat::Millis, true),
                    outcome: run.outcome,
                })
                .collect(),
        })
    }

    /// The record as JSON, the shape [`TrackRecord::parse`] reads back
    /// (`serializeRemediationTrackRecord`): what a fix keeps of the runbook it proposes.
    pub fn to_json(&self) -> Value {
        json!({
            "workedCount": self.worked_count,
            "didNotWorkCount": self.did_not_work_count,
            "runs": self.runs.iter().map(|run| {
                let (kind, id) = match run.subject {
                    Subject::Incident(id) => ("incident", id),
                    Subject::Alert(id) => ("alert", id),
                };
                let mut stored = Map::new();
                stored.insert("subjectKind".to_string(), json!(kind));
                stored.insert("subjectId".to_string(), json!(id.to_string()));
                if let Some(number) = &run.subject_number {
                    stored.insert("subjectNumber".to_string(), json!(number));
                }
                stored.insert("ranAt".to_string(), json!(run.ran_at));
                stored.insert("outcome".to_string(), json!(run.outcome.as_str()));
                Value::Object(stored)
            }).collect::<Vec<_>>(),
        })
    }

    /// A stored record, when well-formed (`parseRemediationTrackRecord`): two counts and at
    /// most three runs, no more runs of an outcome than it counts. `None` for anything else,
    /// and for a record of nothing.
    pub fn parse(value: &Value) -> Option<Self> {
        let record = value.as_object()?;
        let count = |name: &str| {
            record
                .get(name)
                .and_then(Value::as_u64)
                .filter(|count| *count <= MAX_TRACK_RECORD_COUNT)
        };
        let worked_count = count("workedCount")?;
        let did_not_work_count = count("didNotWorkCount")?;
        if worked_count + did_not_work_count == 0 {
            return None;
        }
        let runs: Vec<TrackRecordRun> = record
            .get("runs")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(MAX_TRACK_RECORD_RUNS)
            .filter_map(read_run)
            .collect();
        let worked = runs
            .iter()
            .filter(|run| run.outcome == TrackRecordOutcome::Worked)
            .count() as u64;
        if worked > worked_count || runs.len() as u64 - worked > did_not_work_count {
            return None;
        }
        Some(Self {
            worked_count,
            did_not_work_count,
            runs,
        })
    }

    /// The record's sentence, in English (`describeRemediationTrackRecord`).
    pub fn sentence(&self) -> String {
        let total = self.worked_count + self.did_not_work_count;
        if self.did_not_work_count == 0 {
            return match total {
                1 => "Worked the one time it ran here before".to_string(),
                2 => "Worked both times it ran here before".to_string(),
                _ => format!(
                    "Worked all {} times it ran here before",
                    format_count(total)
                ),
            };
        }
        if self.worked_count == 0 {
            return match total {
                1 => "Didn't work the one time it ran here before".to_string(),
                2 => "Didn't work either time it ran here before".to_string(),
                _ => format!(
                    "Didn't work any of the {} times it ran here before",
                    format_count(total)
                ),
            };
        }
        format!(
            "Worked {} of the {} times it ran here before",
            format_count(self.worked_count),
            format_count(total)
        )
    }

    /// The record in one English line, with the incidents and alerts it names
    /// (`describeRemediationTrackRecordLine`): "Worked both times it ran here before (INC-41,
    /// INC-57)."
    pub fn line(&self) -> String {
        let named: Vec<&str> = self
            .runs
            .iter()
            .filter_map(|run| run.subject_number.as_deref())
            .filter(|number| !number.is_empty())
            .collect();
        if named.is_empty() {
            format!("{}.", self.sentence())
        } else {
            format!("{} ({}).", self.sentence(), named.join(", "))
        }
    }
}

/// An incident's or alert's number as a project shows it: a prefix and digits
/// (`SUBJECT_NUMBER_PATTERN`, `^[A-Za-z0-9_-]{0,20}#?[0-9]{1,12}$`). The prefix may hold digits
/// too, so the digits it ends with are as many as the pattern can split off.
fn is_subject_number(text: &str) -> bool {
    let is_prefix = |ch: char| ch.is_ascii_alphanumeric() || ch == '_' || ch == '-';
    let are_digits = |text: &str, most: usize| {
        (1..=most).contains(&text.len()) && text.chars().all(|ch| ch.is_ascii_digit())
    };
    if let Some((prefix, digits)) = text.split_once('#') {
        return prefix.len() <= 20 && prefix.chars().all(is_prefix) && are_digits(digits, 12);
    }
    // All of it is prefix characters; the digits are what the end splits off, up to twelve.
    let trailing = text.chars().rev().take_while(char::is_ascii_digit).count();
    text.chars().all(is_prefix) && trailing >= 1 && text.len() - trailing.min(12) <= 20
}

/// One stored run, when well-formed (`readRun`).
fn read_run(value: &Value) -> Option<TrackRecordRun> {
    let run = value.as_object()?;
    let id = run
        .get("subjectId")
        .and_then(Value::as_str)
        .filter(|id| id.len() == 36)
        .and_then(|id| Uuid::parse_str(id).ok())?;
    let subject = match run.get("subjectKind").and_then(Value::as_str)? {
        "incident" => Subject::Incident(id),
        "alert" => Subject::Alert(id),
        _ => return None,
    };
    let ran_at = run.get("ranAt").and_then(Value::as_str)?;
    DateTime::parse_from_rfc3339(ran_at).ok()?;
    let outcome = match run.get("outcome").and_then(Value::as_str)? {
        "Worked" => TrackRecordOutcome::Worked,
        "DidNotWork" => TrackRecordOutcome::DidNotWork,
        _ => return None,
    };
    Some(TrackRecordRun {
        subject,
        subject_number: run
            .get("subjectNumber")
            .and_then(Value::as_str)
            .filter(|number| is_subject_number(number))
            .map(str::to_string),
        ran_at: ran_at.to_string(),
        outcome,
    })
}

/// What a planning round's candidate says of its track record, after its own line
/// (`describeRunbookTrackRecordForPlanner`); `None` for a runbook not run as a fix here.
pub fn describe_runbook_track_record_for_planner(record: Option<&TrackRecord>) -> Option<String> {
    record.map(|record| format!("track record: {}", record.line()))
}

/// The round a track record is read for: the fix it leaves out, and its own incident or alert,
/// whose fixes it leaves out too.
#[derive(Debug, Clone, Copy)]
pub struct ReadFor<'a> {
    /// The project.
    pub project_id: Uuid,
    /// The round's own fix.
    pub suggestion_id: Uuid,
    /// The round's own incident or alert.
    pub subject: Option<Subject>,
    /// Who reads what names them.
    pub readers: &'a RunReaders,
}

/// The track record of each of `runbook_ids`, by runbook (`readRunbookTrackRecords`): how it
/// went the last times OneUptime AI ran it as a fix - started on its own, or approved - for
/// incidents and alerts of the project its readers may read, in the lookback window, as
/// verification judged it, leaving out the round's own fix and the fixes of its signal. A
/// runbook that never ran as one has none; what cannot be read is none.
pub async fn read_runbook_track_records(
    pool: &PgPool,
    read_for: ReadFor<'_>,
    runbook_ids: &[Uuid],
    now: DateTime<Utc>,
) -> HashMap<Uuid, TrackRecord> {
    if runbook_ids.is_empty() {
        return HashMap::new();
    }
    match read_runbook_fixes(pool, read_for, runbook_ids, now).await {
        Ok(fixes) => fixes
            .into_iter()
            .filter_map(|(runbook, runs)| Some((runbook, TrackRecord::of(&runs)?)))
            .collect(),
        Err(error) => {
            tracing::error!(project_id = %read_for.project_id, "AI: could not read the runbooks' earlier fixes; their track records are left out: {error}");
            HashMap::new()
        }
    }
}

/// The earlier fixes of each runbook, the newest [`MAX_FIXES_READ`] of each.
async fn read_runbook_fixes(
    pool: &PgPool,
    read_for: ReadFor<'_>,
    runbook_ids: &[Uuid],
    now: DateTime<Utc>,
) -> Result<HashMap<Uuid, Vec<EarlierRun>>, String> {
    let made = FixesOf::Runbooks(runbook_ids);
    let mut fixes: HashMap<Uuid, Vec<EarlierRun>> = HashMap::new();
    for fix in read_judged_fixes(pool, read_for, made, now).await? {
        let Some(runbook) = fix.runbook_id else {
            continue;
        };
        let of_runbook = fixes.entry(runbook).or_default();
        // The newest of each runbook speak for it.
        if of_runbook.len() < MAX_FIXES_READ {
            of_runbook.push(fix.run);
        }
    }
    Ok(fixes)
}

/// Which earlier fixes are looked for.
#[derive(Debug, Clone, Copy)]
pub(super) enum FixesOf<'a> {
    /// Those that ran one of these runbooks.
    Runbooks(&'a [Uuid]),
    /// Those that ran commands on this cluster.
    Cluster(&'a Uuid),
    /// Those that ran commands on this resource of this kind.
    Resource(AiResourceType, &'a Uuid),
}

impl<'a> FixesOf<'a> {
    /// What the fixes `s` are, over the ids in `$6`, and these ids.
    fn condition(self) -> (String, &'a [Uuid]) {
        match self {
            Self::Runbooks(ids) => (
                r#"s."suggestionType" = 'Runbook' AND s."runbookId" = ANY($6)"#.to_string(),
                ids,
            ),
            Self::Cluster(id) => (
                r#"s."suggestionType" = 'CommandPlan' AND s."kubernetesClusterId" = ANY($6)"#
                    .to_string(),
                std::slice::from_ref(id),
            ),
            Self::Resource(kind, id) => (
                format!(
                    r#"s."suggestionType" = 'CommandPlan' AND s."resourceType" = '{}' AND s."resourceId" = ANY($6)"#,
                    kind.as_str()
                ),
                std::slice::from_ref(id),
            ),
        }
    }
}

/// An earlier fix whose incident or alert the readers may read.
#[derive(Debug)]
pub(super) struct JudgedFix {
    pub(super) id: Uuid,
    /// The runbook it ran, if it ran one.
    runbook_id: Option<Uuid>,
    /// What its incident or alert is called.
    pub(super) title: Option<String>,
    pub(super) run: EarlierRun,
}

/// The fixes of `made` that verification judged, in the lookback window, the newest first: for
/// other incidents and alerts than the round's own, that everybody may read whom they are read
/// for.
pub(super) async fn read_judged_fixes(
    pool: &PgPool,
    read_for: ReadFor<'_>,
    made: FixesOf<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<JudgedFix>, String> {
    let ran = read_ran_fixes(pool, read_for, made, now)
        .await
        .map_err(|error| error.to_string())?;
    let subjects: Vec<Subject> = ran.iter().map(|fix| fix.run.subject).collect();
    let names = read_subjects(read_for.readers, &subjects).await?;
    Ok(ran
        .into_iter()
        .filter_map(|mut fix| {
            // A private subject, or one its readers may not read: left out.
            let named = names.get(&fix.run.subject)?;
            fix.run.subject_number.clone_from(&named.number);
            fix.title.clone_from(&named.title);
            Some(fix)
        })
        .collect())
}

/// The fixes of `made` that verification judged, the newest first. What their incidents and
/// alerts are called is not read yet, nor whether anybody may be told of them.
async fn read_ran_fixes(
    pool: &PgPool,
    read_for: ReadFor<'_>,
    made: FixesOf<'_>,
    now: DateTime<Utc>,
) -> Result<Vec<JudgedFix>, sqlx::Error> {
    let (incident, alert) = match read_for.subject {
        Some(Subject::Incident(id)) => (Some(id), None),
        Some(Subject::Alert(id)) => (None, Some(id)),
        None => (None, None),
    };
    let (condition, ids) = made.condition();
    let rows = sqlx::query(AssertSqlSafe(format!(
        r#"SELECT s."_id", s."incidentId", s."alertId", s."runbookId", s."verificationStatus",
                  COALESCE(s."approvedAt", s."createdAt") AS "ranAt"
             FROM "AutoRemediationSuggestion" s
            WHERE s."projectId" = $1 AND {condition}
              AND s."status" IN ('Approved', 'AutoExecuted')
              AND s."verificationStatus" IN ('Verified', 'Failed')
              AND s."createdAt" >= $2 AND s."deletedAt" IS NULL
              AND s."_id" <> $3
              AND (s."incidentId" IS NOT NULL OR s."alertId" IS NOT NULL)
              AND ($4::uuid IS NULL OR s."incidentId" IS DISTINCT FROM $4)
              AND ($5::uuid IS NULL OR s."alertId" IS DISTINCT FROM $5)
            ORDER BY s."createdAt" DESC
            LIMIT {MAX_FIXES_LOOKED_THROUGH}"#
    )))
    .bind(read_for.project_id)
    .bind(now - Duration::days(LOOKBACK_DAYS))
    .bind(read_for.suggestion_id)
    .bind(incident)
    .bind(alert)
    .bind(ids)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| {
            let incident: Option<Uuid> = row.try_get("incidentId")?;
            let subject = match incident {
                Some(id) => Subject::Incident(id),
                None => Subject::Alert(row.try_get("alertId")?),
            };
            let verified: Option<String> = row.try_get("verificationStatus")?;
            let ran_at: Option<DateTime<Utc>> = row.try_get("ranAt")?;
            Ok(JudgedFix {
                id: row.try_get("_id")?,
                runbook_id: row.try_get("runbookId")?,
                title: None,
                run: EarlierRun {
                    subject,
                    subject_number: None,
                    ran_at: ran_at.unwrap_or(now),
                    outcome: if verified.as_deref() == Some("Verified") {
                        TrackRecordOutcome::Worked
                    } else {
                        TrackRecordOutcome::DidNotWork
                    },
                },
            })
        })
        .collect()
}

/// How a kind of record is numbered, and a subject of one of them.
struct Numbers {
    table: &'static str,
    /// The number, and the number with the project's prefix.
    columns: [&'static str; 2],
    subject: fn(Uuid) -> Subject,
}

const INCIDENT_NUMBERS: Numbers = Numbers {
    table: "Incident",
    columns: ["incidentNumber", "incidentNumberWithPrefix"],
    subject: Subject::Incident,
};
const ALERT_NUMBERS: Numbers = Numbers {
    table: "Alert",
    columns: ["alertNumber", "alertNumberWithPrefix"],
    subject: Subject::Alert,
};

/// What an incident or an alert is called.
struct Named {
    number: Option<String>,
    title: Option<String>,
}

/// What those of `subjects` are called that the readers may read, by subject (`readSubjects`):
/// one left out is not in the map.
async fn read_subjects(
    readers: &RunReaders,
    subjects: &[Subject],
) -> Result<HashMap<Subject, Named>, String> {
    let (mut incidents, mut alerts) = (Vec::new(), Vec::new());
    for subject in subjects {
        match subject {
            Subject::Incident(id) => incidents.push(*id),
            Subject::Alert(id) => alerts.push(*id),
        }
    }
    let mut names = read_names(readers, &INCIDENT_NUMBERS, &incidents).await?;
    names.extend(read_names(readers, &ALERT_NUMBERS, &alerts).await?);
    Ok(names)
}

async fn read_names(
    readers: &RunReaders,
    numbers: &Numbers,
    ids: &[Uuid],
) -> Result<HashMap<Subject, Named>, String> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let query = Map::from_iter([(
        "_id".to_string(),
        json!({ "_type": "Includes", "value": ids }),
    )]);
    let [number, prefixed] = numbers.columns;
    let columns = ["_id", "title", number, prefixed];
    let found = readers
        .find(numbers.table, query, &columns, ids.len())
        .await?;
    Ok(found
        .iter()
        .filter_map(|record| {
            let text = |column: &str| {
                let text = record.get(column).and_then(Value::as_str);
                text.filter(|text| !text.is_empty()).map(str::to_string)
            };
            let id = record.get("_id").and_then(Value::as_str)?;
            let number = record.get(number).and_then(Value::as_i64);
            let named = Named {
                number: text(prefixed).or_else(|| number.map(|number| format!("#{number}"))),
                title: text("title"),
            };
            Some(((numbers.subject)(Uuid::parse_str(id).ok()?), named))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fix(subject: Subject, number: &str, minutes_ago: i64, worked: bool) -> EarlierRun {
        EarlierRun {
            subject,
            subject_number: Some(number.to_string()),
            ran_at: Utc::now() - Duration::minutes(minutes_ago),
            outcome: if worked {
                TrackRecordOutcome::Worked
            } else {
                TrackRecordOutcome::DidNotWork
            },
        }
    }

    #[test]
    fn a_record_counts_every_run_and_names_the_newest_three() {
        let fixes: Vec<EarlierRun> = (0..5)
            .map(|index| {
                fix(
                    Subject::Incident(Uuid::new_v4()),
                    &format!("INC-{index}"),
                    index * 10,
                    index % 2 == 0,
                )
            })
            .collect();
        let record = TrackRecord::of(&fixes).unwrap_or_else(|| unreachable!());
        assert_eq!((record.worked_count, record.did_not_work_count), (3, 2));
        let named: Vec<Option<&str>> = record
            .runs
            .iter()
            .map(|run| run.subject_number.as_deref())
            .collect();
        assert_eq!(named, [Some("INC-0"), Some("INC-1"), Some("INC-2")]);
        assert_eq!(
            record.line(),
            "Worked 3 of the 5 times it ran here before (INC-0, INC-1, INC-2)."
        );
        assert_eq!(TrackRecord::of(&[]), None);
    }

    #[test]
    fn the_sentences_say_both_and_either_for_two() {
        let record = |worked, did_not_work| TrackRecord {
            worked_count: worked,
            did_not_work_count: did_not_work,
            runs: Vec::new(),
        };
        assert_eq!(
            record(1, 0).line(),
            "Worked the one time it ran here before."
        );
        assert_eq!(record(2, 0).line(), "Worked both times it ran here before.");
        assert_eq!(
            record(7, 0).line(),
            "Worked all 7 times it ran here before."
        );
        assert_eq!(
            record(0, 1).line(),
            "Didn't work the one time it ran here before."
        );
        assert_eq!(
            record(0, 2).line(),
            "Didn't work either time it ran here before."
        );
        assert_eq!(
            record(0, 1000).line(),
            "Didn't work any of the 1,000 times it ran here before."
        );
        assert_eq!(
            describe_runbook_track_record_for_planner(Some(&record(1, 1))).as_deref(),
            Some("track record: Worked 1 of the 2 times it ran here before.")
        );
        assert_eq!(describe_runbook_track_record_for_planner(None), None);
    }

    #[test]
    fn a_record_reads_back_what_it_wrote_and_nothing_malformed() {
        let fixes = [
            fix(Subject::Alert(Uuid::new_v4()), "ALR-9", 1, true),
            fix(Subject::Incident(Uuid::new_v4()), "#12", 2, false),
        ];
        let record = TrackRecord::of(&fixes).unwrap_or_else(|| unreachable!());
        assert_eq!(TrackRecord::parse(&record.to_json()), Some(record.clone()));

        let mut too_many_worked = record.to_json();
        too_many_worked["workedCount"] = json!(0);
        assert_eq!(TrackRecord::parse(&too_many_worked), None);
        assert_eq!(
            TrackRecord::parse(&json!({"workedCount": 0, "didNotWorkCount": 0})),
            None
        );
        assert_eq!(
            TrackRecord::parse(&json!({"workedCount": 1001, "didNotWorkCount": 0})),
            None
        );
        let mut bad_number = record.to_json();
        bad_number["runs"][0]["subjectNumber"] = json!("<script>");
        let parsed = TrackRecord::parse(&bad_number).unwrap_or_else(|| unreachable!());
        assert_eq!(parsed.runs[0].subject_number, None);
    }

    #[test]
    fn subject_numbers_are_a_prefix_and_digits() {
        for good in ["INC-41", "#41", "41", "ALR_X-#9"] {
            assert!(is_subject_number(good), "{good}");
        }
        // The prefix may hold digits: thirteen digits are a prefix of one and twelve digits.
        assert!(is_subject_number("1234567890123"));
        let long_prefix = format!("{}1", "a".repeat(21));
        let too_long = "1".repeat(33);
        for bad in [
            "",
            "INC-",
            "INC 41",
            "#",
            "a#b1",
            "1#2#3",
            &long_prefix,
            &too_long,
        ] {
            assert!(!is_subject_number(bad), "{bad}");
        }
    }
}
