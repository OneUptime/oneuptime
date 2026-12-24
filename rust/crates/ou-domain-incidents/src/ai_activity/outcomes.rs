//! The counts of AI Results (Node's `AiOutcomesBuilder`): each row in the week it was made, a Data
//! Security change in the week it settled, and each under one outcome.

use super::outcome_reads::{iso, CountedRow, OutcomePart, OutcomeRows, SubjectId};
use super::AI_OUTCOMES_WEEK_COUNT;
use crate::ai_outcomes_data_security::{count_data_security_outcomes, DataSecurityOutcomeRows};
use crate::setup_health::model::locale_compare;
use chrono::{DateTime, Duration, NaiveTime, TimeZone, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};

/// `AiOutcomesBuilder.getWindowStart`: the window's first moment - `AI_OUTCOMES_WEEK_COUNT` whole
/// weeks of UTC days, the last of them ending with today.
pub(crate) fn outcomes_window_start(now: DateTime<Utc>) -> DateTime<Utc> {
    let start_of_today = Utc.from_utc_datetime(&now.date_naive().and_time(NaiveTime::MIN));
    start_of_today + Duration::days(1) - Duration::weeks(AI_OUTCOMES_WEEK_COUNT as i64)
}

/// `AiOutcomesBuilder.getWeekIndex`: which week of the window that starts at `window_start` a
/// moment falls in, or `None` outside it.
pub(crate) fn outcomes_week_index(window_start: DateTime<Utc>, at: DateTime<Utc>) -> Option<usize> {
    let offset = at.timestamp_millis() - window_start.timestamp_millis();
    if offset < 0 {
        return None;
    }
    let index = usize::try_from(offset / Duration::weeks(1).num_milliseconds()).ok()?;
    (index < AI_OUTCOMES_WEEK_COUNT).then_some(index)
}

/// `AiOutcomesBuilder.isInWindow`: whether a moment falls in the window that ends at `now`.
pub(crate) fn is_in_outcomes_window(now: DateTime<Utc>, at: DateTime<Utc>) -> bool {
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
pub(crate) fn outcomes_clip_text(text: &str, max_length: usize) -> Option<String> {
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

/// A row, with the week of the window it was made in.
type InWeek<'a> = (usize, &'a CountedRow);

/// How many of `rows` count under each outcome of `part`.
fn count_outcomes<'a>(
    part: OutcomePart,
    rows: impl IntoIterator<Item = &'a CountedRow>,
) -> Map<String, Value> {
    let outcomes = part.outcomes().iter();
    let mut counts: BTreeMap<&str, usize> = outcomes.map(|(_, outcome)| (*outcome, 0)).collect();
    for outcome in rows.into_iter().filter_map(|row| row.outcome) {
        *counts.entry(outcome).or_default() += 1;
    }
    let counts = counts.into_iter();
    counts
        .map(|(outcome, count)| (outcome.to_string(), json!(count)))
        .collect()
}

/// Whether a fix that was checked helped; `None` for one that was not checked, or not yet.
fn helped(fix: &CountedRow) -> Option<bool> {
    match fix.outcome? {
        "verified" => Some(true),
        "failed" | "regressed" => Some(false),
        _ => None,
    }
}

/// `countPullRequestFixKinds`: the fix pull requests by what the check on each watches, the most
/// checked first. One that names no check is an exception's, from before the check was kept.
fn count_by_check(pull_requests: &[InWeek<'_>]) -> Vec<Value> {
    let mut by_check: BTreeMap<&str, Vec<&CountedRow>> = BTreeMap::new();
    for (_, row) in pull_requests {
        if row.outcome.is_some() {
            let check = row.columns.get("productionCheck").and_then(Value::as_str);
            let check = check.filter(|check| !check.is_empty());
            by_check
                .entry(check.unwrap_or("Exception"))
                .or_default()
                .push(row);
        }
    }
    let mut kinds: Vec<(&str, Vec<&CountedRow>)> = by_check.into_iter().collect();
    let checked = |rows: &[&CountedRow]| rows.iter().filter(|row| helped(row).is_some()).count();
    kinds.sort_by(|(a, a_rows), (b, b_rows)| {
        let most_checked_first = checked(b_rows).cmp(&checked(a_rows));
        most_checked_first.then_with(|| locale_compare(a, b))
    });
    let kinds = kinds.into_iter().map(|(check, rows)| {
        let mut kind = count_outcomes(OutcomePart::PullRequestFixes, rows);
        kind.insert("check".to_string(), json!(check));
        Value::Object(kind)
    });
    kinds.collect()
}

/// `countRootCauses`: the completed investigations, and what was said of what they found.
fn count_root_causes(investigations: &[InWeek<'_>]) -> Value {
    let rows = || investigations.iter().map(|(_, row)| *row);
    let is_judged_by_a_person = |row: &&CountedRow| {
        let verdict = row.columns.get("humanVerdict").and_then(Value::as_str);
        matches!(verdict, Some("Confirmed" | "Rejected"))
    };
    let mut counts = count_outcomes(OutcomePart::RootCauses, rows());
    let judged_by_people = rows().filter(is_judged_by_a_person).count();
    counts.insert("judgedByPeople".to_string(), json!(judged_by_people));
    counts.insert("completed".to_string(), json!(investigations.len()));
    Value::Object(counts)
}

/// The model an investigation ran on; empty when it was not kept (`AI_OUTCOMES_UNKNOWN_MODEL`).
fn model_of(investigation: &CountedRow) -> &str {
    let model = investigation.columns.get("modelName");
    model.and_then(Value::as_str).unwrap_or_default().trim()
}

/// What went well and what was counted, by model (`ModelTally`).
#[derive(Default)]
struct ModelTally<'a>(BTreeMap<&'a str, (usize, usize)>);

impl<'a> ModelTally<'a> {
    fn add(&mut self, model: &'a str, went_well: bool) {
        let (value, total) = self.0.entry(model).or_default();
        *value += usize::from(went_well);
        *total += 1;
    }

    /// The most counted first, by name among equals; work with no model last.
    fn results(self) -> Vec<Value> {
        let mut models: Vec<(&str, (usize, usize))> = self.0.into_iter().collect();
        models.sort_by(|(a, (_, a_total)), (b, (_, b_total))| {
            let no_model_last = a.is_empty().cmp(&b.is_empty());
            let most_first = no_model_last.then(b_total.cmp(a_total));
            most_first.then_with(|| locale_compare(a, b))
        });
        let models = models.into_iter();
        models
            .map(|(model, (value, total))| {
                json!({ "modelName": model, "value": value, "total": total })
            })
            .collect()
    }
}

/// `countModels`: how the investigations of each model were judged, and the fixes that followed
/// them. A fix counts for the newest investigation of its incident or alert from before it.
fn count_models<'a>(
    investigations: &'a [InWeek<'a>],
    fixes: impl Iterator<Item = &'a CountedRow>,
    week_starts: &[String],
) -> Value {
    let mut root_causes = ModelTally::default();
    let mut by_subject: HashMap<&SubjectId, Vec<&CountedRow>> = HashMap::new();
    for (_, investigation) in investigations {
        if let Some(outcome) = investigation.outcome {
            root_causes.add(model_of(investigation), outcome == "confirmed");
        }
        if let Some(subject) = &investigation.subject {
            by_subject.entry(subject).or_default().push(investigation);
        }
    }
    let mut fix_models = ModelTally::default();
    for fix in fixes {
        let about = fix.subject.as_ref();
        let Some(investigations) = about.and_then(|subject| by_subject.get(subject)) else {
            continue;
        };
        let before = investigations
            .iter()
            .filter(|investigation| investigation.created_at <= fix.started_at);
        let source = before.max_by_key(|investigation| investigation.created_at);
        if let (Some(source), Some(helped)) = (source, helped(fix)) {
            fix_models.add(model_of(source), helped);
        }
    }
    json!({
        "rootCauses": root_causes.results(),
        "fixes": fix_models.results(),
        "changes": model_changes(investigations, week_starts),
    })
}

/// `getModelChanges`: the weeks OneUptime AI's investigations changed model - a week whose main
/// model (the one that ran most of its investigations) is not the main model of the last week
/// before it that had one. A tie keeps the model the weeks before ran on, when it is one of
/// them. Investigations with no model recorded say nothing either way.
fn model_changes(investigations: &[InWeek<'_>], week_starts: &[String]) -> Vec<Value> {
    let mut counts_by_week: BTreeMap<usize, BTreeMap<&str, usize>> = BTreeMap::new();
    for (week, investigation) in investigations {
        let model = model_of(investigation);
        if !model.is_empty() {
            let counts = counts_by_week.entry(*week).or_default();
            *counts.entry(model).or_default() += 1;
        }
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

/// What a week adds up to of the pages, the fixes and the investigations.
#[derive(Debug, Clone, Default)]
struct WeekCounts {
    pages_avoided: usize,
    pages_held: usize,
    fixes_verified: usize,
    fixes_checked: usize,
    root_causes_confirmed: usize,
    root_causes_judged: usize,
}

/// The rows of `part` with the week each was made in; `None` when the caller may not read them.
fn in_weeks(
    rows: &OutcomeRows,
    part: OutcomePart,
    window_start: DateTime<Utc>,
) -> Option<Vec<InWeek<'_>>> {
    let rows = rows.of(part)?.iter();
    let rows =
        rows.filter_map(|row| Some((outcomes_week_index(window_start, row.created_at)?, row)));
    Some(rows.collect())
}

/// The counts of the answer for a part; `None` when the caller may not read it.
fn count_part(part: OutcomePart, rows: Option<&[InWeek<'_>]>) -> Option<Map<String, Value>> {
    rows.map(|rows| count_outcomes(part, rows.iter().map(|(_, row)| *row)))
}

/// The answer of `POST /ai-activity/outcomes` (`AiOutcomes`). A part the caller may not read is
/// null, and so are the models for one who may not read the project's AI logs.
pub(crate) fn build_outcomes(
    now: DateTime<Utc>,
    rows: &OutcomeRows,
    can_read_models: bool,
    data_security: &DataSecurityOutcomeRows,
) -> Value {
    let window_start = outcomes_window_start(now);
    let week_starts = outcomes_week_starts(window_start);
    let pages = in_weeks(rows, OutcomePart::Pages, window_start);
    let fixes = in_weeks(rows, OutcomePart::RemediationFixes, window_start);
    let pull_requests = in_weeks(rows, OutcomePart::PullRequestFixes, window_start);
    let investigations = in_weeks(rows, OutcomePart::RootCauses, window_start);

    let mut weeks = vec![WeekCounts::default(); AI_OUTCOMES_WEEK_COUNT];
    for (week, page) in pages.iter().flatten() {
        // A page that is still held counts in no week yet.
        if let Some(outcome) = page.outcome.filter(|outcome| *outcome != "holding") {
            weeks[*week].pages_held += 1;
            weeks[*week].pages_avoided += usize::from(outcome == "resolvedByAi");
        }
    }
    for (week, fix) in fixes.iter().chain(&pull_requests).flatten() {
        if let Some(helped) = helped(fix) {
            weeks[*week].fixes_checked += 1;
            weeks[*week].fixes_verified += usize::from(helped);
        }
    }
    for (week, investigation) in investigations.iter().flatten() {
        if let Some(outcome) = investigation.outcome {
            weeks[*week].root_causes_judged += 1;
            weeks[*week].root_causes_confirmed += usize::from(outcome == "confirmed");
        }
    }

    let models = can_read_models.then(|| {
        let fixes = fixes.iter().chain(&pull_requests).flatten();
        count_models(
            investigations.as_deref().unwrap_or_default(),
            fixes.map(|(_, fix)| *fix),
            &week_starts,
        )
    });
    let data_security_counts = count_data_security_outcomes(now, data_security);
    let weeks = week_starts
        .iter()
        .zip(weeks)
        .zip(data_security_counts.weeks);
    let weeks: Vec<Value> = weeks
        .map(|((week_start, week), data_security)| {
            json!({
                "weekStart": week_start,
                "pagesAvoided": week.pages_avoided,
                "pagesHeld": week.pages_held,
                "fixesVerified": week.fixes_verified,
                "fixesChecked": week.fixes_checked,
                "rootCausesConfirmed": week.root_causes_confirmed,
                "rootCausesJudged": week.root_causes_judged,
                "dataSecurityChangesProven": data_security.changes_proven,
                "dataSecurityChangesMade": data_security.changes_made,
                "verdictsAgreed": data_security.verdicts_agreed,
                "verdictsDecided": data_security.verdicts_decided,
                "leaksCaught": data_security.leaks_caught,
                "leaksCounted": data_security.leaks_counted,
            })
        })
        .collect();

    json!({
        "windowStart": iso(window_start),
        "windowEnd": iso(now),
        "pages": count_part(OutcomePart::Pages, pages.as_deref()),
        "remediationFixes": count_part(OutcomePart::RemediationFixes, fixes.as_deref()),
        "pullRequestFixes": count_part(OutcomePart::PullRequestFixes, pull_requests.as_deref()),
        "pullRequestFixKinds": pull_requests.as_deref().map(count_by_check),
        "rootCauses": investigations.as_deref().map(count_root_causes),
        "dataSecurity": data_security_counts.data_security,
        "models": models,
        "issueVerdicts": data_security_counts.issue_verdicts,
        "leaks": data_security_counts.leaks,
        "weeks": weeks,
        "isPartial": rows.is_partial || data_security.is_partial,
    })
}
