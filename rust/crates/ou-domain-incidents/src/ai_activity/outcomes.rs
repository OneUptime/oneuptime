//! `AiOutcomesReader` (`POST /ai-activity/outcomes` and `POST /ai-activity/outcomes/records`),
//! decomposed into per-outcome counting and drilldown helpers.

use super::{
    canonical_log_kind, classify_page_outcome, classify_pull_request_outcome,
    classify_remediation_outcome, classify_root_cause_outcome, AiActivityAccess, ReadableSubject,
    AI_LOGS_TEXT_MAX_LENGTH, AI_OUTCOMES_SCAN_LIMIT, AI_OUTCOMES_WEEK_COUNT,
};
use crate::ai_outcomes_data_security::{count_data_security_outcomes, DataSecurityOutcomeRows};
use crate::setup_health::model::locale_compare;
use crate::state::{AiActivityLogEntry, AiActivityStoreExtras, AiHeldPageRow, AiPullRequestFixRow};
use chrono::{DateTime, Duration, NaiveTime, SecondsFormat, TimeZone, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// `AiOutcomesBuilder.getWindowStart`: the window's first moment - `AI_OUTCOMES_WEEK_COUNT` whole
/// weeks of UTC days, the last of them ending with today.
pub fn outcomes_window_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let start_of_today = Utc.from_utc_datetime(&now.date_naive().and_time(NaiveTime::MIN));
    start_of_today + Duration::days(1) - Duration::weeks(AI_OUTCOMES_WEEK_COUNT as i64)
}

/// `AiOutcomesBuilder.getWeekIndex`: which week of the window that starts at `window_start` a
/// moment falls in, or `None` outside it.
pub fn outcomes_week_index(window_start: DateTime<Utc>, at: DateTime<Utc>) -> Option<usize> {
    let offset = at.timestamp_millis() - window_start.timestamp_millis();
    if offset < 0 {
        return None;
    }
    let index = usize::try_from(offset / Duration::weeks(1).num_milliseconds()).ok()?;
    (index < AI_OUTCOMES_WEEK_COUNT).then_some(index)
}

/// `AiOutcomesBuilder.isInWindow`: whether a moment falls in the window that ends at `now`.
pub fn is_in_outcomes_window(now: DateTime<Utc>, at: DateTime<Utc>) -> bool {
    outcomes_week_index(outcomes_window_start(now), at).is_some()
}

/// The first day of each week of the window that starts at `window_start`, `YYYY-MM-DD` (UTC),
/// oldest first.
fn outcomes_week_starts(window_start: DateTime<Utc>) -> Vec<String> {
    (0..AI_OUTCOMES_WEEK_COUNT)
        .map(|index| {
            (window_start + Duration::weeks(index as i64))
                .format("%Y-%m-%d")
                .to_string()
        })
        .collect()
}

/// Whether `c` is space JavaScript's `trim` takes away.
fn is_js_space(c: char) -> bool {
    ou_config::js::is_whitespace(c)
}

/// `clipText` of the AI Results records: the text trimmed, and cut with an ellipsis when it is
/// longer than `max_length` - counted, and cut, as JavaScript counts a string, in UTF-16 units.
pub fn outcomes_clip_text(text: &str, max_length: usize) -> Option<String> {
    let trimmed = text.trim_matches(is_js_space);
    if trimmed.is_empty() {
        return None;
    }
    let units: Vec<u16> = trimmed.encode_utf16().collect();
    if units.len() <= max_length {
        return Some(trimmed.to_string());
    }
    let cut = String::from_utf16_lossy(&units[..max_length.saturating_sub(1)]);
    Some(format!("{}…", cut.trim_end_matches(is_js_space)))
}

/// A link only when it is a web address (`toWebUrl`: `/^https?:\/\//i`), as stored.
fn outcomes_web_url(url: &str) -> Option<&str> {
    crate::ai_outcomes_data_security::is_web_address(url).then_some(url)
}

/// Whether a row's incident or alert is one the caller may read (`isReadable`): a row about
/// neither is not.
fn subject_key_is_readable(
    kind: Option<&str>,
    id: Option<&str>,
    subjects: &HashMap<(String, String), ReadableSubject>,
) -> bool {
    match (kind, id) {
        (Some(k), Some(i)) => subjects.contains_key(&(k.to_ascii_lowercase(), i.to_lowercase())),
        _ => false,
    }
}

/// Whether a fix pull request counts for the caller: one about an incident or alert when they
/// may read it, as a fix OneUptime AI ran does; one about neither (an exception's, an insight's)
/// as it always was.
fn subject_is_readable(
    kind: Option<&str>,
    id: Option<&str>,
    subjects: &HashMap<(String, String), ReadableSubject>,
) -> bool {
    match (kind, id) {
        (None, None) => true,
        _ => subject_key_is_readable(kind, id, subjects),
    }
}

/// Whether an investigation completed: the outcomes count completed investigations alone
/// (`AIRunStatus.Completed`). An entry with no status is a finished one.
fn is_completed_investigation(entry: &AiActivityLogEntry) -> bool {
    entry
        .status
        .as_deref()
        .is_none_or(|status| status.trim().eq_ignore_ascii_case("completed"))
}

/// Collects merged pull request fixes from `extras` (authoritative `AIAgentTaskPullRequest`
/// rows when present), falling back to `FixTask` log entries for in-memory fixtures.
fn collect_pull_request_fixes(
    logs: &[AiActivityLogEntry],
    extras: &AiActivityStoreExtras,
) -> Vec<AiPullRequestFixRow> {
    if !extras.pull_request_fixes.is_empty() {
        return extras.pull_request_fixes.clone();
    }
    let mut out = Vec::new();
    for entry in logs {
        if canonical_log_kind(&entry.kind) != "FixTask" {
            continue;
        }
        let status = entry
            .production_status
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(entry.outcome.as_str());
        if classify_pull_request_outcome(status).is_none() {
            continue;
        }
        out.push(AiPullRequestFixRow {
            id: entry.id.clone(),
            subject_kind: Some(entry.subject_kind.to_lowercase()),
            subject_id: Some(entry.subject_id.to_lowercase()),
            production_status: status.to_string(),
            production_check: entry.production_check.clone(),
            pull_request_number: entry.pull_request_number,
            pull_request_title: entry.pull_request_title.clone(),
            pull_request_url: entry.pull_request_url.clone(),
            created_at: entry.created_at,
            fix_started_at: Some(entry.created_at),
        });
    }
    out
}

/// An investigation the outcomes count: completed, in the window, about an incident or alert the
/// caller may read (`AiOutcomesInvestigationRow`).
struct CountedInvestigation {
    created_at: DateTime<Utc>,
    week: usize,
    /// The model that wrote its answer, trimmed; `""` before OneUptime recorded it
    /// (`AI_OUTCOMES_UNKNOWN_MODEL`).
    model_name: String,
    subject: (String, String),
    outcome: Option<&'static str>,
}

/// What went well and what was counted, model by model (`ModelTally`).
#[derive(Default)]
struct ModelTally(Vec<(String, usize, usize)>);

impl ModelTally {
    fn add(&mut self, model_name: &str, went_well: bool) {
        let index = self
            .0
            .iter()
            .position(|(name, _, _)| name == model_name)
            .unwrap_or_else(|| {
                self.0.push((model_name.to_string(), 0, 0));
                self.0.len() - 1
            });
        let (_, value, total) = &mut self.0[index];
        *total += 1;
        if went_well {
            *value += 1;
        }
    }

    /// The most counted first, by name among equals; work with no model last.
    fn results(mut self) -> Value {
        self.0.sort_by(|a, b| {
            a.0.is_empty()
                .cmp(&b.0.is_empty())
                .then_with(|| b.2.cmp(&a.2))
                .then_with(|| locale_compare(&a.0, &b.0))
        });
        Value::Array(
            self.0
                .into_iter()
                .map(|(model_name, value, total)| {
                    json!({ "modelName": model_name, "value": value, "total": total })
                })
                .collect(),
        )
    }
}

/// `getModelChanges`: the weeks OneUptime AI's investigations changed model - a week whose main
/// model (the one that ran most of its investigations) is not the main model of the last week
/// before it that had one. A tie keeps the model the weeks before ran on, when it is one of
/// them. Investigations with no model recorded say nothing either way.
fn model_changes(investigations: &[CountedInvestigation], week_starts: &[String]) -> Vec<Value> {
    let mut counts_by_week: BTreeMap<usize, BTreeMap<&str, usize>> = BTreeMap::new();
    for investigation in investigations {
        if investigation.model_name.is_empty() {
            continue;
        }
        *counts_by_week
            .entry(investigation.week)
            .or_default()
            .entry(investigation.model_name.as_str())
            .or_default() += 1;
    }
    let mut changes = Vec::new();
    let mut previous: Option<&str> = None;
    for (week, counts) in counts_by_week {
        let most = counts.values().copied().max().unwrap_or(0);
        // A `BTreeMap` lists its models in order: the leaders sorted.
        let leaders: Vec<&str> = counts
            .iter()
            .filter(|(_, count)| **count == most)
            .map(|(model_name, _)| *model_name)
            .collect();
        let Some(first) = leaders.first().copied() else {
            continue;
        };
        let main = match previous {
            Some(previous) if leaders.contains(&previous) => previous,
            _ => first,
        };
        if previous.is_some_and(|previous| previous != main) {
            changes.push(json!({
                "weekStart": week_starts.get(week).cloned().unwrap_or_default(),
                "modelName": main,
            }));
        }
        previous = Some(main);
    }
    changes
}

#[derive(Default)]
struct WeekCounts {
    pages_avoided: usize,
    pages_held: usize,
    fixes_verified: usize,
    fixes_checked: usize,
    root_causes_confirmed: usize,
    root_causes_judged: usize,
}

fn find_source_model(
    investigations: &[CountedInvestigation],
    subject: &(String, String),
    fix_started_at: DateTime<Utc>,
) -> Option<String> {
    investigations
        .iter()
        .filter(|investigation| {
            investigation.subject == *subject && investigation.created_at <= fix_started_at
        })
        .fold(
            None::<&CountedInvestigation>,
            |source, investigation| match source {
                Some(source) if source.created_at >= investigation.created_at => Some(source),
                _ => Some(investigation),
            },
        )
        .map(|investigation| investigation.model_name.clone())
}

fn count_held_pages(
    window_start: DateTime<Utc>,
    extras: &AiActivityStoreExtras,
    subjects: &HashMap<(String, String), ReadableSubject>,
    week_data: &mut [WeekCounts],
    is_partial: &mut bool,
) -> Value {
    let mut resolved_by_ai = 0usize;
    let mut recovered = 0usize;
    let mut handled = 0usize;
    let mut handed_off = 0usize;
    let mut time_out = 0usize;
    let mut page_now = 0usize;
    let mut holding = 0usize;
    if extras.held_pages.len() >= AI_OUTCOMES_SCAN_LIMIT {
        *is_partial = true;
    }
    for row in &extras.held_pages {
        let Some(week) = outcomes_week_index(window_start, row.created_at) else {
            continue;
        };
        if !subject_key_is_readable(
            row.subject_kind.as_deref(),
            row.subject_id.as_deref(),
            subjects,
        ) {
            continue;
        }
        let Some(outcome) = classify_page_outcome(&row.outcome) else {
            continue;
        };
        match outcome {
            "resolvedByAi" => resolved_by_ai += 1,
            "recoveredOnItsOwn" => recovered += 1,
            "handledByPerson" => handled += 1,
            "handedOff" => handed_off += 1,
            "holdTimeRanOut" => time_out += 1,
            "pageNowPressed" => page_now += 1,
            "holding" => holding += 1,
            _ => {}
        }
        // Still held: counted as held, in no week yet.
        if outcome != "holding" {
            week_data[week].pages_held += 1;
            if outcome == "resolvedByAi" {
                week_data[week].pages_avoided += 1;
            }
        }
    }
    json!({
        "resolvedByAi": resolved_by_ai,
        "recoveredOnItsOwn": recovered,
        "handledByPerson": handled,
        "handedOff": handed_off,
        "holdTimeRanOut": time_out,
        "pageNowPressed": page_now,
        "holding": holding,
    })
}

fn count_investigations(
    window_start: DateTime<Utc>,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    week_data: &mut [WeekCounts],
    is_partial: &mut bool,
) -> (Vec<CountedInvestigation>, Value) {
    let mut investigations: Vec<CountedInvestigation> = Vec::new();
    let mut confirmed = 0usize;
    let mut partial = 0usize;
    let mut wrong = 0usize;
    let mut judged_by_people = 0usize;
    let mut scanned = 0usize;
    for entry in logs {
        if canonical_log_kind(&entry.kind) != "Investigation" || !is_completed_investigation(entry)
        {
            continue;
        }
        let Some(week) = outcomes_week_index(window_start, entry.created_at) else {
            continue;
        };
        let subject = (
            entry.subject_kind.to_lowercase(),
            entry.subject_id.to_lowercase(),
        );
        if !subjects.contains_key(&subject) {
            continue;
        }
        scanned += 1;
        let outcome = classify_root_cause_outcome(entry);
        if let Some(outcome) = outcome {
            match outcome {
                "confirmed" => confirmed += 1,
                "partial" => partial += 1,
                "wrong" => wrong += 1,
                _ => {}
            }
            if entry
                .human_verdict
                .as_deref()
                .is_some_and(|v| !v.trim().is_empty())
            {
                judged_by_people += 1;
            }
            week_data[week].root_causes_judged += 1;
            if outcome == "confirmed" {
                week_data[week].root_causes_confirmed += 1;
            }
        }
        investigations.push(CountedInvestigation {
            created_at: entry.created_at,
            week,
            model_name: entry.model.trim().to_string(),
            subject,
            outcome,
        });
    }
    if scanned >= AI_OUTCOMES_SCAN_LIMIT {
        *is_partial = true;
    }
    let val = json!({
        "confirmed": confirmed,
        "partial": partial,
        "wrong": wrong,
        "judgedByPeople": judged_by_people,
        "completed": scanned,
    });
    (investigations, val)
}

fn count_remediation_fixes(
    window_start: DateTime<Utc>,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    investigations: &[CountedInvestigation],
    week_data: &mut [WeekCounts],
    fix_models: &mut ModelTally,
) -> Value {
    let mut verified = 0usize;
    let mut failed = 0usize;
    let mut pending = 0usize;
    let mut skipped = 0usize;
    for entry in logs {
        if canonical_log_kind(&entry.kind) != "Fix" {
            continue;
        }
        let Some(week) = outcomes_week_index(window_start, entry.created_at) else {
            continue;
        };
        let subject = (
            entry.subject_kind.to_lowercase(),
            entry.subject_id.to_lowercase(),
        );
        if !subjects.contains_key(&subject) {
            continue;
        }
        let Some(outcome) = classify_remediation_outcome(entry) else {
            continue;
        };
        match outcome {
            "verified" => verified += 1,
            "failed" => failed += 1,
            "pending" => pending += 1,
            "skipped" => skipped += 1,
            _ => {}
        }
        if matches!(outcome, "verified" | "failed") {
            week_data[week].fixes_checked += 1;
            if outcome == "verified" {
                week_data[week].fixes_verified += 1;
            }
            if let Some(model_name) = find_source_model(investigations, &subject, entry.created_at)
            {
                fix_models.add(&model_name, outcome == "verified");
            }
        }
    }
    json!({
        "verified": verified,
        "failed": failed,
        "pending": pending,
        "skipped": skipped,
    })
}

struct PullRequestFixTally<'a> {
    week_data: &'a mut [WeekCounts],
    fix_models: &'a mut ModelTally,
    is_partial: &'a mut bool,
}

fn count_pull_request_fixes(
    window_start: DateTime<Utc>,
    logs: &[AiActivityLogEntry],
    extras: &AiActivityStoreExtras,
    subjects: &HashMap<(String, String), ReadableSubject>,
    investigations: &[CountedInvestigation],
    tally: PullRequestFixTally<'_>,
) -> (Value, Value) {
    let PullRequestFixTally {
        week_data,
        fix_models,
        is_partial,
    } = tally;
    let pr_rows = collect_pull_request_fixes(logs, extras);
    if pr_rows.len() >= AI_OUTCOMES_SCAN_LIMIT {
        *is_partial = true;
    }
    let mut totals = [0usize; 5]; // verified, regressed, watching, awaitingDeploy, unverifiable
    let mut by_check: Vec<(String, [usize; 5])> = Vec::new();
    for pr in &pr_rows {
        let Some(week) = outcomes_week_index(window_start, pr.created_at) else {
            continue;
        };
        if !subject_is_readable(
            pr.subject_kind.as_deref(),
            pr.subject_id.as_deref(),
            subjects,
        ) {
            continue;
        }
        let Some(outcome) = classify_pull_request_outcome(&pr.production_status) else {
            continue;
        };
        let idx_o = match outcome {
            "verified" => 0,
            "regressed" => 1,
            "watching" => 2,
            "awaitingDeploy" => 3,
            "unverifiable" => 4,
            _ => continue,
        };
        totals[idx_o] += 1;
        // A row with no check is an exception's fix, watched before the column existed.
        let check = pr
            .production_check
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Exception");
        match by_check.iter_mut().find(|(name, _)| name == check) {
            Some((_, counts)) => counts[idx_o] += 1,
            None => {
                let mut counts = [0usize; 5];
                counts[idx_o] += 1;
                by_check.push((check.to_string(), counts));
            }
        }

        if matches!(outcome, "verified" | "regressed") {
            week_data[week].fixes_checked += 1;
            if outcome == "verified" {
                week_data[week].fixes_verified += 1;
            }
            if let (Some(sk_kind), Some(sk_id)) = (&pr.subject_kind, &pr.subject_id) {
                let subject = (sk_kind.to_lowercase(), sk_id.to_lowercase());
                let fix_started_at = pr.fix_started_at.unwrap_or(pr.created_at);
                if let Some(model_name) =
                    find_source_model(investigations, &subject, fix_started_at)
                {
                    fix_models.add(&model_name, outcome == "verified");
                }
            }
        }
    }
    // Every kind with one counted, the most checked first.
    by_check.sort_by(|a, b| {
        (b.1[0] + b.1[1])
            .cmp(&(a.1[0] + a.1[1]))
            .then_with(|| locale_compare(&a.0, &b.0))
    });
    let kinds_out: Vec<Value> = by_check
        .into_iter()
        .map(|(check, c)| {
            json!({
                "check": check,
                "verified": c[0],
                "regressed": c[1],
                "watching": c[2],
                "awaitingDeploy": c[3],
                "unverifiable": c[4],
            })
        })
        .collect();
    (
        json!({
            "verified": totals[0],
            "regressed": totals[1],
            "watching": totals[2],
            "awaitingDeploy": totals[3],
            "unverifiable": totals[4],
        }),
        Value::Array(kinds_out),
    )
}

/// Builds the full `AiOutcomes` response for `POST /ai-activity/outcomes`, as Node's
/// `AiOutcomesBuilder.build` counts it: every row in the week the work started (a Data Security
/// proposal in the week it settled), each under one outcome.
pub fn build_outcomes_response(
    now: DateTime<Utc>,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    extras: &AiActivityStoreExtras,
    access: AiActivityAccess,
    data_security: &DataSecurityOutcomeRows,
) -> Value {
    let window_start = outcomes_window_start(now);
    let week_starts = outcomes_week_starts(window_start);
    // The held pages, fixes and investigations of a caller who may read neither incidents nor
    // alerts are left out (`canReadSubjects`).
    let can_read_subjects = access.can_read_incidents || access.can_read_alerts;

    let mut week_data: Vec<WeekCounts> = (0..AI_OUTCOMES_WEEK_COUNT)
        .map(|_| WeekCounts::default())
        .collect();
    let mut is_partial = data_security.is_partial;

    // 1. Held pages: each about an incident or alert the caller may read.
    let pages_val = if access.can_read_pages && can_read_subjects {
        count_held_pages(
            window_start,
            extras,
            subjects,
            &mut week_data,
            &mut is_partial,
        )
    } else {
        Value::Null
    };

    // 2. Investigations (root causes): the completed ones of the window.
    let (investigations, root_causes_val) = if can_read_subjects {
        count_investigations(
            window_start,
            logs,
            subjects,
            &mut week_data,
            &mut is_partial,
        )
    } else {
        (Vec::new(), Value::Null)
    };

    let mut fix_models = ModelTally::default();

    // 3. Remediation fixes: each about an incident or alert the caller may read.
    let remediation_val = if access.can_read_fixes && can_read_subjects {
        count_remediation_fixes(
            window_start,
            logs,
            subjects,
            &investigations,
            &mut week_data,
            &mut fix_models,
        )
    } else {
        Value::Null
    };

    // 4. Pull request fixes + pullRequestFixKinds.
    let (pr_fixes_val, pr_fix_kinds_val) = if access.can_read_pull_requests {
        count_pull_request_fixes(
            window_start,
            logs,
            extras,
            subjects,
            &investigations,
            PullRequestFixTally {
                week_data: &mut week_data,
                fix_models: &mut fix_models,
                is_partial: &mut is_partial,
            },
        )
    } else {
        (Value::Null, Value::Null)
    };

    // 5. Models: named only to a caller who may read the project's AI Logs (`LlmLog`).
    let models_val = if access.can_read_models {
        let mut root_cause_models = ModelTally::default();
        for investigation in &investigations {
            if let Some(outcome) = investigation.outcome {
                root_cause_models.add(&investigation.model_name, outcome == "confirmed");
            }
        }
        json!({
            "rootCauses": root_cause_models.results(),
            "fixes": fix_models.results(),
            "changes": model_changes(&investigations, &week_starts),
        })
    } else {
        Value::Null
    };

    // 6. Data Security, its verdicts on issues and the leaks caught
    // (`crate::ai_outcomes_data_security`).
    let data_security_counts = count_data_security_outcomes(now, data_security);

    let weeks_out: Vec<Value> = week_starts
        .into_iter()
        .zip(week_data)
        .zip(data_security_counts.weeks)
        .map(|((week_start_str, w), ds)| {
            json!({
                "weekStart": week_start_str,
                "pagesAvoided": w.pages_avoided,
                "pagesHeld": w.pages_held,
                "fixesVerified": w.fixes_verified,
                "fixesChecked": w.fixes_checked,
                "rootCausesConfirmed": w.root_causes_confirmed,
                "rootCausesJudged": w.root_causes_judged,
                "dataSecurityChangesProven": ds.changes_proven,
                "dataSecurityChangesMade": ds.changes_made,
                "verdictsAgreed": ds.verdicts_agreed,
                "verdictsDecided": ds.verdicts_decided,
                "leaksCaught": ds.leaks_caught,
                "leaksCounted": ds.leaks_counted,
            })
        })
        .collect();

    json!({
        "windowStart": node_iso(window_start),
        "windowEnd": node_iso(now),
        "pages": pages_val,
        "remediationFixes": remediation_val,
        "pullRequestFixes": pr_fixes_val,
        "pullRequestFixKinds": pr_fix_kinds_val,
        "rootCauses": root_causes_val,
        "dataSecurity": data_security_counts.data_security,
        "models": models_val,
        "issueVerdicts": data_security_counts.issue_verdicts,
        "leaks": data_security_counts.leaks,
        "weeks": weeks_out,
        "isPartial": is_partial,
    })
}

/// A moment as Node's `toISOString` writes it: UTC, to the millisecond.
fn node_iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Builds the `AiOutcomesRecords` response for `POST /ai-activity/outcomes/records` for the
/// held pages, fixes, fix pull requests and investigations (Node's `readRecords`): the rows of
/// the part that count under `outcome` in the window that ends at `window_end`, newest first
/// (the same moment by id), `page_size` at a time. `None` when the caller may not read what the
/// number counts; the Data Security parts are read by `crate::ai_outcomes_data_security`.
#[allow(clippy::too_many_arguments)]
pub fn build_outcomes_records_response(
    part: &str,
    outcome: &str,
    window_end: DateTime<Utc>,
    skip: usize,
    page_size: usize,
    logs: &[AiActivityLogEntry],
    subjects: &HashMap<(String, String), ReadableSubject>,
    extras: &AiActivityStoreExtras,
    access: AiActivityAccess,
) -> Option<Value> {
    let window_start = outcomes_window_start(window_end);
    // Read up to the window's end, and counted in its weeks.
    let in_window =
        |at: DateTime<Utc>| at <= window_end && outcomes_week_index(window_start, at).is_some();
    let can_read_subjects = access.can_read_incidents || access.can_read_alerts;
    let mut matched: Vec<(DateTime<Utc>, String, Value)> = Vec::new();

    match part {
        "pages" if access.can_read_pages && can_read_subjects => {
            for row in &extras.held_pages {
                if !in_window(row.created_at) {
                    continue;
                }
                let (Some(kind), Some(id)) = (&row.subject_kind, &row.subject_id) else {
                    continue;
                };
                let Some(subj) = subjects.get(&(kind.to_lowercase(), id.to_lowercase())) else {
                    continue;
                };
                if classify_page_outcome(&row.outcome) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(row.id));
                obj.insert("at".to_string(), json!(node_iso(row.created_at)));
                obj.insert("subject".to_string(), subj.to_wire());
                matched.push((row.created_at, row.id.to_lowercase(), Value::Object(obj)));
            }
        }
        "remediationFixes" if access.can_read_fixes && can_read_subjects => {
            for entry in logs {
                if canonical_log_kind(&entry.kind) != "Fix" || !in_window(entry.created_at) {
                    continue;
                }
                let sk = (
                    entry.subject_kind.to_lowercase(),
                    entry.subject_id.to_lowercase(),
                );
                let Some(subj) = subjects.get(&sk) else {
                    continue;
                };
                if classify_remediation_outcome(entry) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(entry.id));
                obj.insert("at".to_string(), json!(node_iso(entry.created_at)));
                obj.insert("subject".to_string(), subj.to_wire());
                if let Some(rn) = entry
                    .runbook_name
                    .as_deref()
                    .and_then(|s| outcomes_clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    obj.insert("runbookName".to_string(), json!(rn));
                }
                if let Some(st) = entry.suggestion_type.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("suggestionType".to_string(), json!(st));
                }
                matched.push((
                    entry.created_at,
                    entry.id.to_lowercase(),
                    Value::Object(obj),
                ));
            }
        }
        "pullRequestFixes" if access.can_read_pull_requests => {
            for pr in collect_pull_request_fixes(logs, extras) {
                if !in_window(pr.created_at) {
                    continue;
                }
                if !subject_is_readable(
                    pr.subject_kind.as_deref(),
                    pr.subject_id.as_deref(),
                    subjects,
                ) {
                    continue;
                }
                if classify_pull_request_outcome(&pr.production_status) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(pr.id));
                obj.insert("at".to_string(), json!(node_iso(pr.created_at)));
                if let (Some(sk_kind), Some(sk_id)) = (&pr.subject_kind, &pr.subject_id) {
                    if let Some(subj) =
                        subjects.get(&(sk_kind.to_lowercase(), sk_id.to_lowercase()))
                    {
                        obj.insert("subject".to_string(), subj.to_wire());
                    }
                }
                if let Some(num) = pr.pull_request_number {
                    obj.insert("pullRequestNumber".to_string(), json!(num));
                }
                if let Some(title) = pr
                    .pull_request_title
                    .as_deref()
                    .and_then(|s| outcomes_clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    obj.insert("pullRequestTitle".to_string(), json!(title));
                }
                if let Some(url) = pr.pull_request_url.as_deref().and_then(outcomes_web_url) {
                    obj.insert("pullRequestUrl".to_string(), json!(url));
                }
                matched.push((pr.created_at, pr.id.to_lowercase(), Value::Object(obj)));
            }
        }
        "rootCauses" if can_read_subjects => {
            for entry in logs {
                if canonical_log_kind(&entry.kind) != "Investigation"
                    || !is_completed_investigation(entry)
                    || !in_window(entry.created_at)
                {
                    continue;
                }
                let sk = (
                    entry.subject_kind.to_lowercase(),
                    entry.subject_id.to_lowercase(),
                );
                let Some(subj) = subjects.get(&sk) else {
                    continue;
                };
                if classify_root_cause_outcome(entry) != Some(outcome) {
                    continue;
                }
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(entry.id));
                obj.insert("at".to_string(), json!(node_iso(entry.created_at)));
                obj.insert("subject".to_string(), subj.to_wire());
                // A run with no TL;DR has its posted report's own Summary instead.
                if let Some(sum) = outcomes_clip_text(&entry.summary, AI_LOGS_TEXT_MAX_LENGTH)
                    .or_else(|| {
                        entry
                            .report_summary
                            .as_deref()
                            .and_then(|s| outcomes_clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                    })
                {
                    obj.insert("summary".to_string(), json!(sum));
                }
                if let Some(v) = entry.human_verdict.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("humanVerdict".to_string(), json!(v));
                }
                if let Some(g) = entry.auto_grade.as_deref().filter(|s| !s.is_empty()) {
                    obj.insert("autoGrade".to_string(), json!(g));
                }
                matched.push((
                    entry.created_at,
                    entry.id.to_lowercase(),
                    Value::Object(obj),
                ));
            }
        }
        _ => return None,
    }

    // Newest first; records of the same moment by id.
    matched.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let total = matched.len();
    let page: Vec<Value> = matched
        .into_iter()
        .skip(skip)
        .take(page_size.max(1))
        .map(|(_, _, v)| v)
        .collect();
    let next_skip = if skip + page.len() < total {
        Some(skip + page.len())
    } else {
        None
    };

    Some(json!({
        "part": part,
        "outcome": outcome,
        "total": total,
        "records": page,
        "nextSkip": next_skip,
    }))
}

/// Converts a single `AiHeldPageRow` into a normalized subject-keyed view (helper for tests).
pub fn held_page_counts_as_avoided(row: &AiHeldPageRow) -> bool {
    classify_page_outcome(&row.outcome) == Some("resolvedByAi")
}
