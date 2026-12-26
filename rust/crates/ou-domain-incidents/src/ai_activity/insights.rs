//! `IncidentAlertAiInsightsReader` (`POST /ai-activity/{incident,alert}/insights`),
//! decomposed into per-section aggregation helpers.

use super::{
    canonical_log_kind, classify_remediation_outcome, classify_root_cause_outcome, clip_text,
    is_active_run_status, is_command_failed, is_command_timed_out, is_failed_run_status,
    problem_key_for_subject, public_problem_key, AiActivityAccess, ReadableSubject,
    AI_INSIGHTS_HOTSPOT_MIN, AI_INSIGHTS_MAX_FAILED_COMMANDS, AI_INSIGHTS_MAX_HOTSPOTS,
    AI_INSIGHTS_MAX_INSIGHTS, AI_INSIGHTS_MAX_PREVENTIVE, AI_INSIGHTS_MAX_PROBLEMS,
    AI_INSIGHTS_RECENT_DAYS, AI_INSIGHTS_RECURRING_ATTENTION_MIN, AI_INSIGHTS_RECURRING_MIN,
    AI_INSIGHTS_WINDOW_DAYS, AI_LOGS_COMMAND_MAX_LENGTH, AI_LOGS_TEXT_MAX_LENGTH,
};
use crate::state::{AiActivityLogEntry, AiActivityStoreExtras};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

type LogWithSubject<'a> = (&'a AiActivityLogEntry, &'a ReadableSubject);

struct PartitionedWindowLogs<'a> {
    investigations: Vec<LogWithSubject<'a>>,
    fixes: Vec<LogWithSubject<'a>>,
    fix_tasks: Vec<LogWithSubject<'a>>,
    commands: Vec<LogWithSubject<'a>>,
}

#[derive(Default)]
struct InvestigationTotals {
    completed: usize,
    failed: usize,
    active: usize,
    confirmed_findings: usize,
    rejected_findings: usize,
}

#[derive(Default)]
struct FixOutcomeTotals {
    planning: usize,
    awaiting: usize,
    auto: usize,
    approved: usize,
    dismissed: usize,
    no_fix: usize,
    verified: usize,
    failed: usize,
    verifying: usize,
    approved_dashboard: usize,
    approved_slack: usize,
    approved_teams: usize,
    approved_first_by_reader: usize,
}

#[derive(Default)]
struct FixTaskTotals {
    pr_opened: usize,
    no_fix: usize,
    in_progress: usize,
    failed: usize,
    cancelled: usize,
}

struct CommandTotals {
    failed: usize,
    timed_out: usize,
    failed_list: Vec<Value>,
}

struct ProblemAcc<'a> {
    key: String,
    title: String,
    occurrence_count: usize,
    recent_count: usize,
    previous_count: usize,
    investigation_count: usize,
    subject_ids: HashSet<String>,
    first_seen: Option<DateTime<Utc>>,
    last_seen: Option<DateTime<Utc>>,
    latest_subject: &'a ReadableSubject,
    monitor_ids: HashSet<String>,
    latest_finding: Option<(DateTime<Utc>, Value)>,
    verdicts: [usize; 5], // confirmed, rejected, matched, partly, mismatched
    fixes: [usize; 5],    // proposed, applied, verified, failed, awaiting
}

fn partition_window_logs<'a>(
    subject_kind: &str,
    window_start: DateTime<Utc>,
    logs: &'a [AiActivityLogEntry],
    subjects_by_key: &'a HashMap<(String, String), ReadableSubject>,
    access: AiActivityAccess,
) -> PartitionedWindowLogs<'a> {
    let mut out = PartitionedWindowLogs {
        investigations: Vec::new(),
        fixes: Vec::new(),
        fix_tasks: Vec::new(),
        commands: Vec::new(),
    };
    for entry in logs {
        if !entry.subject_kind.eq_ignore_ascii_case(subject_kind) || entry.created_at < window_start
        {
            continue;
        }
        let key = (subject_kind.to_string(), entry.subject_id.to_lowercase());
        let Some(subject) = subjects_by_key.get(&key) else {
            continue;
        };
        match canonical_log_kind(&entry.kind) {
            "Investigation" => out.investigations.push((entry, subject)),
            "Fix" if access.can_read_fixes => out.fixes.push((entry, subject)),
            "FixTask" => out.fix_tasks.push((entry, subject)),
            "Command" => out.commands.push((entry, subject)),
            _ => {}
        }
    }
    out
}

fn compute_coverage(
    subject_kind: &str,
    window_subjects: &[ReadableSubject],
    investigations: &[LogWithSubject<'_>],
    extras: &AiActivityStoreExtras,
) -> (usize, Vec<(String, usize)>) {
    let investigated_subject_ids: HashSet<String> =
        investigations.iter().map(|(_, s)| s.id.clone()).collect();
    let mut not_investigated_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut investigated_subjects_in_window = 0usize;
    for subj in window_subjects {
        if investigated_subject_ids.contains(&subj.id) {
            investigated_subjects_in_window += 1;
        } else if let Some(code) = extras
            .not_started_codes
            .get(&(subject_kind.to_string(), subj.id.clone()))
        {
            *not_investigated_counts.entry(code.clone()).or_insert(0) += 1;
        }
    }
    let mut not_investigated: Vec<(String, usize)> = not_investigated_counts.into_iter().collect();
    not_investigated.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    (investigated_subjects_in_window, not_investigated)
}

fn tally_investigations(investigations: &[LogWithSubject<'_>]) -> InvestigationTotals {
    let mut totals = InvestigationTotals::default();
    for (inv, _) in investigations {
        let st = inv.status.as_deref().unwrap_or("Completed");
        if is_active_run_status(st) {
            totals.active += 1;
        } else if is_failed_run_status(st) {
            totals.failed += 1;
        } else if st.eq_ignore_ascii_case("completed") {
            totals.completed += 1;
        }
        match classify_root_cause_outcome(inv) {
            Some("confirmed") => totals.confirmed_findings += 1,
            Some("wrong") => totals.rejected_findings += 1,
            _ => {}
        }
    }
    totals
}

fn tally_fixes(fixes: &[LogWithSubject<'_>], caller_user_id: Option<&str>) -> FixOutcomeTotals {
    let mut totals = FixOutcomeTotals::default();
    for (fix, _) in fixes {
        let st = fix
            .status
            .as_deref()
            .unwrap_or(fix.outcome.as_str())
            .trim()
            .to_ascii_lowercase();
        match st.as_str() {
            "planning" => totals.planning += 1,
            "suggested" => {
                totals.awaiting += 1;
                if let (Some(first_by), Some(caller)) =
                    (fix.first_approved_by_user_id.as_deref(), caller_user_id)
                {
                    if first_by.eq_ignore_ascii_case(caller) {
                        totals.approved_first_by_reader += 1;
                    }
                }
            }
            "autoexecuted" => totals.auto += 1,
            "approved" => {
                totals.approved += 1;
                match fix
                    .approved_from
                    .as_deref()
                    .unwrap_or("")
                    .trim()
                    .to_ascii_lowercase()
                    .as_str()
                {
                    "dashboard" => totals.approved_dashboard += 1,
                    "slack" => totals.approved_slack += 1,
                    "microsoftteams" => totals.approved_teams += 1,
                    _ => {}
                }
            }
            "dismissed" => totals.dismissed += 1,
            "noneapplicable" => totals.no_fix += 1,
            _ => {}
        }
        match classify_remediation_outcome(fix) {
            Some("verified") => totals.verified += 1,
            Some("failed") => totals.failed += 1,
            Some("pending") => totals.verifying += 1,
            _ => {}
        }
    }
    totals
}

fn tally_fix_tasks(fix_tasks: &[LogWithSubject<'_>]) -> FixTaskTotals {
    let mut totals = FixTaskTotals::default();
    for (task, _) in fix_tasks {
        let st = task
            .status
            .as_deref()
            .unwrap_or("Completed")
            .trim()
            .to_ascii_lowercase();
        match st.as_str() {
            "completed" => totals.pr_opened += 1,
            "nofixfound" => totals.no_fix += 1,
            "cancelled" => totals.cancelled += 1,
            s if is_active_run_status(s) => totals.in_progress += 1,
            s if is_failed_run_status(s) => totals.failed += 1,
            _ => {}
        }
    }
    totals
}

/// How many commands failed and how many ran out of time, and the newest of the failed ones. A
/// failed one is counted and listed only for a caller who may read it (`readable`, by the ids of
/// the Runner jobs), and with what it ran only for one who may read that (`with_text`).
fn tally_commands(
    commands: &[LogWithSubject<'_>],
    readable: &HashSet<String>,
    with_text: bool,
) -> CommandTotals {
    let mut failed = 0usize;
    let mut timed_out = 0usize;
    let mut failed_list: Vec<Value> = Vec::new();
    let mut sorted_cmds = commands.to_vec();
    sorted_cmds.sort_by_key(|(a, _)| std::cmp::Reverse(a.created_at));
    for (cmd, subj) in &sorted_cmds {
        if is_command_timed_out(cmd) {
            timed_out += 1;
        } else if is_command_failed(cmd) && readable.contains(&cmd.id.to_lowercase()) {
            failed += 1;
            if failed_list.len() < AI_INSIGHTS_MAX_FAILED_COMMANDS {
                let mut obj = Map::new();
                obj.insert("id".to_string(), json!(cmd.id));
                obj.insert(
                    "at".to_string(),
                    json!(cmd.completed_at.unwrap_or(cmd.created_at).to_rfc3339()),
                );
                let ran = with_text.then(|| clip_text(&cmd.summary, AI_LOGS_COMMAND_MAX_LENGTH));
                if let Some(c) = ran.flatten() {
                    obj.insert("command".to_string(), json!(c));
                }
                if let Some(code) = cmd.exit_code {
                    obj.insert("exitCode".to_string(), json!(code));
                }
                if let Some(err) = cmd
                    .error_message
                    .as_deref()
                    .and_then(|s| clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                {
                    obj.insert("errorMessage".to_string(), json!(err));
                }
                if let Some(orig) = cmd
                    .command_origin
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    obj.insert("origin".to_string(), json!(orig));
                }
                obj.insert("subject".to_string(), subj.to_wire());
                failed_list.push(Value::Object(obj));
            }
        }
    }
    CommandTotals {
        failed,
        timed_out,
        failed_list,
    }
}

fn group_problems<'a>(
    window_subjects: &'a [ReadableSubject],
    investigations: &[LogWithSubject<'a>],
    fixes: &[LogWithSubject<'a>],
    recent_cutoff: DateTime<Utc>,
    previous_cutoff: DateTime<Utc>,
) -> Vec<ProblemAcc<'a>> {
    let mut problems_map: HashMap<String, ProblemAcc<'a>> = HashMap::new();
    for subj in window_subjects {
        let (key, title) = problem_key_for_subject(subj);
        let entry = problems_map
            .entry(key.clone())
            .or_insert_with(|| ProblemAcc {
                key,
                title,
                occurrence_count: 0,
                recent_count: 0,
                previous_count: 0,
                investigation_count: 0,
                subject_ids: HashSet::new(),
                first_seen: None,
                last_seen: None,
                latest_subject: subj,
                monitor_ids: HashSet::new(),
                latest_finding: None,
                verdicts: [0; 5],
                fixes: [0; 5],
            });
        entry.occurrence_count += 1;
        if subj.created_at >= recent_cutoff {
            entry.recent_count += 1;
        } else if subj.created_at >= previous_cutoff {
            entry.previous_count += 1;
        }
        entry.first_seen = Some(
            entry
                .first_seen
                .map_or(subj.created_at, |t| t.min(subj.created_at)),
        );
        if entry.last_seen.is_none_or(|t| subj.created_at >= t) {
            entry.last_seen = Some(subj.created_at);
            entry.latest_subject = subj;
            if !subj.title.trim().is_empty() {
                entry.title = subj.title.clone();
            }
        }
        for mid in &subj.monitor_ids {
            entry.monitor_ids.insert(mid.clone());
        }
    }

    for &(inv, subj) in investigations {
        let (key, title) = problem_key_for_subject(subj);
        let entry = problems_map
            .entry(key.clone())
            .or_insert_with(|| ProblemAcc {
                key,
                title,
                occurrence_count: 1,
                recent_count: usize::from(subj.created_at >= recent_cutoff),
                previous_count: usize::from(
                    subj.created_at < recent_cutoff && subj.created_at >= previous_cutoff,
                ),
                investigation_count: 0,
                subject_ids: HashSet::new(),
                first_seen: Some(subj.created_at),
                last_seen: Some(subj.created_at),
                latest_subject: subj,
                monitor_ids: subj.monitor_ids.iter().cloned().collect(),
                latest_finding: None,
                verdicts: [0; 5],
                fixes: [0; 5],
            });
        entry.investigation_count += 1;
        entry.subject_ids.insert(subj.id.clone());
        let inv_at = inv.completed_at.unwrap_or(inv.created_at);
        let finding = clip_text(&inv.summary, AI_LOGS_TEXT_MAX_LENGTH)
            .map(|txt| (txt, "tldr"))
            .or_else(|| {
                inv.report_summary
                    .as_deref()
                    .and_then(|s| clip_text(s, AI_LOGS_TEXT_MAX_LENGTH))
                    .map(|txt| (txt, "report"))
            });
        if let Some((txt, source)) = finding {
            if entry
                .latest_finding
                .as_ref()
                .is_none_or(|(prev_at, _)| inv_at >= *prev_at)
            {
                entry.latest_finding = Some((
                    inv_at,
                    json!({
                        "aiRunId": inv.id,
                        "text": txt,
                        "source": source,
                        "at": inv_at.to_rfc3339(),
                    }),
                ));
            }
        }
        if let Some(v) = inv.human_verdict.as_deref() {
            if v.eq_ignore_ascii_case("confirmed") {
                entry.verdicts[0] += 1;
            } else if v.eq_ignore_ascii_case("rejected") {
                entry.verdicts[1] += 1;
            }
        }
        if let Some(g) = inv.auto_grade.as_deref() {
            if g.eq_ignore_ascii_case("match") {
                entry.verdicts[2] += 1;
            } else if g.eq_ignore_ascii_case("partial") {
                entry.verdicts[3] += 1;
            } else if g.eq_ignore_ascii_case("mismatch") {
                entry.verdicts[4] += 1;
            }
        }
    }

    for &(fix, subj) in fixes {
        let (key, _) = problem_key_for_subject(subj);
        if let Some(entry) = problems_map.get_mut(&key) {
            entry.fixes[0] += 1;
            let st = fix
                .status
                .as_deref()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if matches!(st.as_str(), "approved" | "autoexecuted") {
                entry.fixes[1] += 1;
            } else if st == "suggested" {
                entry.fixes[4] += 1;
            }
            match classify_remediation_outcome(fix) {
                Some("verified") => entry.fixes[2] += 1,
                Some("failed") => entry.fixes[3] += 1,
                _ => {}
            }
        }
    }

    let mut problem_accs: Vec<ProblemAcc<'a>> = problems_map
        .into_values()
        .filter(|p| p.investigation_count > 0 || p.occurrence_count >= AI_INSIGHTS_RECURRING_MIN)
        .collect();
    problem_accs.sort_by(|a, b| {
        b.occurrence_count
            .cmp(&a.occurrence_count)
            .then_with(|| b.investigation_count.cmp(&a.investigation_count))
            .then_with(|| b.last_seen.cmp(&a.last_seen))
    });
    problem_accs
}

fn serialize_problems(
    problem_accs: &[ProblemAcc<'_>],
    monitor_names: &HashMap<String, String>,
    can_read_monitors: bool,
) -> Vec<Value> {
    problem_accs
        .iter()
        .take(AI_INSIGHTS_MAX_PROBLEMS)
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("key".to_string(), json!(public_problem_key(&p.key)));
            obj.insert("title".to_string(), json!(p.title));
            obj.insert("occurrenceCount".to_string(), json!(p.occurrence_count));
            obj.insert("recentOccurrenceCount".to_string(), json!(p.recent_count));
            obj.insert(
                "previousOccurrenceCount".to_string(),
                json!(p.previous_count),
            );
            obj.insert(
                "investigationCount".to_string(),
                json!(p.investigation_count),
            );
            obj.insert("subjectCount".to_string(), json!(p.subject_ids.len()));
            obj.insert(
                "isRecurring".to_string(),
                json!(p.occurrence_count >= AI_INSIGHTS_RECURRING_MIN),
            );
            if let Some(fs) = p.first_seen {
                obj.insert("firstSeenAt".to_string(), json!(fs.to_rfc3339()));
            }
            if let Some(ls) = p.last_seen {
                obj.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
            }
            obj.insert("latestSubject".to_string(), p.latest_subject.to_wire());
            obj.insert("objects".to_string(), json!([]));
            if can_read_monitors {
                let mut mons: Vec<Value> = p
                    .monitor_ids
                    .iter()
                    .filter_map(|mid| {
                        monitor_names
                            .get(mid)
                            .map(|name| json!({ "id": mid, "name": name }))
                    })
                    .take(3)
                    .collect();
                mons.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                if !mons.is_empty() {
                    obj.insert("monitors".to_string(), Value::Array(mons));
                }
            }
            if let Some((_, ref finding)) = p.latest_finding {
                obj.insert("latestFinding".to_string(), finding.clone());
            }
            obj.insert(
                "verdicts".to_string(),
                json!({
                    "confirmed": p.verdicts[0],
                    "rejected": p.verdicts[1],
                    "matched": p.verdicts[2],
                    "partlyMatched": p.verdicts[3],
                    "mismatched": p.verdicts[4],
                }),
            );
            obj.insert(
                "fixes".to_string(),
                json!({
                    "proposed": p.fixes[0],
                    "applied": p.fixes[1],
                    "verified": p.fixes[2],
                    "failed": p.fixes[3],
                    "awaitingApproval": p.fixes[4],
                }),
            );
            Value::Object(obj)
        })
        .collect()
}

fn build_daily_trend(
    now: DateTime<Utc>,
    investigations: &[LogWithSubject<'_>],
    fixes: &[LogWithSubject<'_>],
) -> Vec<Value> {
    let mut trend_by_day: BTreeMap<String, (usize, usize, usize)> = BTreeMap::new();
    for offset in (0..AI_INSIGHTS_WINDOW_DAYS).rev() {
        let day = (now - Duration::days(offset))
            .format("%Y-%m-%d")
            .to_string();
        trend_by_day.insert(day, (0, 0, 0));
    }
    for (inv, _) in investigations {
        let day = inv.created_at.format("%Y-%m-%d").to_string();
        if let Some(bucket) = trend_by_day.get_mut(&day) {
            bucket.0 += 1;
            let st = inv.status.as_deref().unwrap_or("Completed");
            if is_failed_run_status(st) {
                bucket.1 += 1;
            }
        }
    }
    for (fix, _) in fixes {
        let day = fix.created_at.format("%Y-%m-%d").to_string();
        if let Some(bucket) = trend_by_day.get_mut(&day) {
            bucket.2 += 1;
        }
    }
    trend_by_day
        .into_iter()
        .map(|(date, (inv, fail_inv, fx))| {
            json!({
                "date": date,
                "investigations": inv,
                "failedInvestigations": fail_inv,
                "fixes": fx,
            })
        })
        .collect()
}

fn build_prioritized_insights(
    problem_accs: &[ProblemAcc<'_>],
    fix_totals: &FixOutcomeTotals,
    not_investigated: &[(String, usize)],
    window_subject_count: usize,
) -> Vec<Value> {
    let mut insights_out: Vec<Value> = Vec::new();
    for p in problem_accs
        .iter()
        .filter(|p| p.occurrence_count >= AI_INSIGHTS_RECURRING_ATTENTION_MIN)
        .take(2)
    {
        let tone = if p.recent_count > p.previous_count && p.recent_count >= 2 {
            "Critical"
        } else {
            "Warning"
        };
        let mut ins = Map::new();
        ins.insert("kind".to_string(), json!("RecurringProblem"));
        ins.insert("tone".to_string(), json!(tone));
        ins.insert("count".to_string(), json!(p.occurrence_count));
        ins.insert("recentCount".to_string(), json!(p.recent_count));
        ins.insert("previousCount".to_string(), json!(p.previous_count));
        let key = public_problem_key(&p.key);
        ins.insert("problemKey".to_string(), json!(key));
        ins.insert("title".to_string(), json!(p.title));
        if let Some(fs) = p.first_seen {
            ins.insert("firstSeenAt".to_string(), json!(fs.to_rfc3339()));
        }
        if let Some(ls) = p.last_seen {
            ins.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
        }
        if let Some((_, ref finding)) = p.latest_finding {
            ins.insert("finding".to_string(), finding.clone());
        }
        ins.insert("subject".to_string(), p.latest_subject.to_wire());
        insights_out.push(Value::Object(ins));
    }
    if fix_totals.awaiting > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        let mut ins = Map::new();
        ins.insert("kind".to_string(), json!("FixesAwaitingApproval"));
        ins.insert("tone".to_string(), json!("Warning"));
        ins.insert("count".to_string(), json!(fix_totals.awaiting));
        if fix_totals.approved_first_by_reader > 0 {
            ins.insert(
                "approvedFirstByReaderCount".to_string(),
                json!(fix_totals.approved_first_by_reader),
            );
        }
        insights_out.push(Value::Object(ins));
    }
    if fix_totals.failed > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        insights_out.push(json!({
            "kind": "FixesDidNotHelp",
            "tone": "Warning",
            "count": fix_totals.failed,
            "total": fix_totals.verified + fix_totals.failed,
        }));
    }
    if fix_totals.auto > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
        insights_out.push(json!({
            "kind": "FixedAutomatically",
            "tone": "Positive",
            "count": fix_totals.auto,
            "verifiedCount": fix_totals.verified,
        }));
    }
    if let Some((code, count)) = not_investigated.first() {
        if *count > 0 && insights_out.len() < AI_INSIGHTS_MAX_INSIGHTS {
            let mut ins = Map::new();
            ins.insert("kind".to_string(), json!("NotInvestigated"));
            ins.insert("tone".to_string(), json!("Pattern"));
            ins.insert("count".to_string(), json!(count));
            if window_subject_count > 0 {
                ins.insert("total".to_string(), json!(window_subject_count));
            }
            ins.insert("reason".to_string(), json!(code));
            insights_out.push(Value::Object(ins));
        }
    }
    insights_out
}

fn serialize_preventive_insights(extras: &AiActivityStoreExtras, can_read: bool) -> Vec<Value> {
    if !can_read {
        return Vec::new();
    }
    extras
        .preventive_insights
        .iter()
        .take(AI_INSIGHTS_MAX_PREVENTIVE)
        .map(|row| {
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(row.id));
            obj.insert("title".to_string(), json!(row.title));
            obj.insert("insightType".to_string(), json!(row.insight_type));
            obj.insert("severity".to_string(), json!(row.severity));
            obj.insert("status".to_string(), json!(row.status));
            if let Some(ls) = row.last_seen_at {
                obj.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
            }
            if let Some(oc) = row.occurrence_count {
                obj.insert("occurrenceCount".to_string(), json!(oc));
            }
            Value::Object(obj)
        })
        .collect()
}

fn build_resource_hotspots(
    window_subjects: &[ReadableSubject],
    investigations: &[LogWithSubject<'_>],
    names: &HashMap<String, String>,
    is_monitors: bool,
) -> Vec<Value> {
    struct Acc {
        id: String,
        name: String,
        occurrence_count: usize,
        investigated_subjects: HashSet<String>,
        investigation_count: usize,
        problem_keys: HashSet<String>,
        last_seen: Option<DateTime<Utc>>,
    }
    let mut map: HashMap<String, Acc> = HashMap::new();
    for subj in window_subjects {
        let (pkey, _) = problem_key_for_subject(subj);
        let ids = if is_monitors {
            &subj.monitor_ids
        } else {
            &subj.service_ids
        };
        for rid in ids {
            let Some(name) = names.get(rid) else {
                continue;
            };
            let acc = map.entry(rid.clone()).or_insert_with(|| Acc {
                id: rid.clone(),
                name: name.clone(),
                occurrence_count: 0,
                investigated_subjects: HashSet::new(),
                investigation_count: 0,
                problem_keys: HashSet::new(),
                last_seen: None,
            });
            acc.occurrence_count += 1;
            acc.problem_keys.insert(pkey.clone());
            acc.last_seen = Some(
                acc.last_seen
                    .map_or(subj.created_at, |t| t.max(subj.created_at)),
            );
        }
    }
    for (_, subj) in investigations {
        let ids = if is_monitors {
            &subj.monitor_ids
        } else {
            &subj.service_ids
        };
        for rid in ids {
            if let Some(acc) = map.get_mut(rid) {
                acc.investigation_count += 1;
                acc.investigated_subjects.insert(subj.id.clone());
            }
        }
    }
    let mut list: Vec<Acc> = map
        .into_values()
        .filter(|a| a.occurrence_count >= AI_INSIGHTS_HOTSPOT_MIN)
        .collect();
    list.sort_by(|a, b| {
        b.occurrence_count
            .cmp(&a.occurrence_count)
            .then_with(|| b.problem_keys.len().cmp(&a.problem_keys.len()))
            .then_with(|| a.name.cmp(&b.name))
    });
    list.into_iter()
        .take(AI_INSIGHTS_MAX_HOTSPOTS)
        .map(|a| {
            let mut obj = Map::new();
            obj.insert("id".to_string(), json!(a.id));
            obj.insert("name".to_string(), json!(a.name));
            obj.insert("occurrenceCount".to_string(), json!(a.occurrence_count));
            obj.insert(
                "subjectCount".to_string(),
                json!(a.investigated_subjects.len()),
            );
            obj.insert(
                "investigationCount".to_string(),
                json!(a.investigation_count),
            );
            obj.insert("problemCount".to_string(), json!(a.problem_keys.len()));
            if let Some(ls) = a.last_seen {
                obj.insert("lastSeenAt".to_string(), json!(ls.to_rfc3339()));
            }
            Value::Object(obj)
        })
        .collect()
}

/// Builds the full `IncidentAlertAiInsights` response for
/// `POST /ai-activity/{incident,alert}/insights`. Every command is counted; the failed ones only
/// where `readable_failed_commands` has their ids, lower-cased.
#[allow(clippy::too_many_arguments)]
pub fn build_insights_response(
    subject_kind: &str,
    now: DateTime<Utc>,
    window_subjects: &[ReadableSubject],
    logs: &[AiActivityLogEntry],
    subjects_by_key: &HashMap<(String, String), ReadableSubject>,
    monitor_names: &HashMap<String, String>,
    service_names: &HashMap<String, String>,
    extras: &AiActivityStoreExtras,
    access: AiActivityAccess,
    readable_failed_commands: &HashSet<String>,
    caller_user_id: Option<&str>,
) -> Value {
    let window_start = now - Duration::days(AI_INSIGHTS_WINDOW_DAYS);
    let recent_cutoff = now - Duration::days(AI_INSIGHTS_RECENT_DAYS);
    let previous_cutoff = now - Duration::days(AI_INSIGHTS_RECENT_DAYS * 2);

    let part = partition_window_logs(subject_kind, window_start, logs, subjects_by_key, access);
    let (investigated_subjects_in_window, not_investigated) =
        compute_coverage(subject_kind, window_subjects, &part.investigations, extras);
    let inv_totals = tally_investigations(&part.investigations);
    let fix_totals = tally_fixes(&part.fixes, caller_user_id);
    let ft_totals = tally_fix_tasks(&part.fix_tasks);
    let cmd_totals = tally_commands(
        &part.commands,
        readable_failed_commands,
        access.can_read_command_text,
    );

    let problem_accs = group_problems(
        window_subjects,
        &part.investigations,
        &part.fixes,
        recent_cutoff,
        previous_cutoff,
    );
    let total_problems = problem_accs.len();
    let recurring_problems_count = problem_accs
        .iter()
        .filter(|p| p.occurrence_count >= AI_INSIGHTS_RECURRING_MIN)
        .count();
    let problems_out = serialize_problems(&problem_accs, monitor_names, access.can_read_monitors);
    let monitors_out = if access.can_read_monitors {
        build_resource_hotspots(window_subjects, &part.investigations, monitor_names, true)
    } else {
        Vec::new()
    };
    let services_out = if access.can_read_services {
        build_resource_hotspots(window_subjects, &part.investigations, service_names, false)
    } else {
        Vec::new()
    };
    let trend_out = build_daily_trend(now, &part.investigations, &part.fixes);
    let preventive_out = serialize_preventive_insights(extras, access.can_read_preventive_insights);
    let insights_out = build_prioritized_insights(
        &problem_accs,
        &fix_totals,
        &not_investigated,
        window_subjects.len(),
    );

    let mut out = Map::new();
    out.insert("subjectKind".to_string(), json!(subject_kind));
    out.insert("windowInDays".to_string(), json!(AI_INSIGHTS_WINDOW_DAYS));
    out.insert("windowStart".to_string(), json!(window_start.to_rfc3339()));
    out.insert("generatedAt".to_string(), json!(now.to_rfc3339()));
    out.insert(
        "totals".to_string(),
        json!({
            "occurrences": window_subjects.len(),
            "investigations": part.investigations.len(),
            "completedInvestigations": inv_totals.completed,
            "failedInvestigations": inv_totals.failed,
            "activeInvestigations": inv_totals.active,
            "confirmedFindings": inv_totals.confirmed_findings,
            "rejectedFindings": inv_totals.rejected_findings,
            "problems": total_problems,
            "recurringProblems": recurring_problems_count,
            "fixes": part.fixes.len(),
            "commands": part.commands.len(),
            "failedCommands": cmd_totals.failed,
            "timedOutCommands": cmd_totals.timed_out,
            "fixTasks": part.fix_tasks.len(),
        }),
    );
    out.insert(
        "coverage".to_string(),
        json!({
            "subjects": window_subjects.len(),
            "investigatedSubjects": investigated_subjects_in_window,
            "notInvestigated": not_investigated
                .into_iter()
                .map(|(code, count)| json!({ "code": code, "count": count }))
                .collect::<Vec<_>>(),
        }),
    );
    out.insert("insights".to_string(), Value::Array(insights_out));
    out.insert("problems".to_string(), Value::Array(problems_out));
    out.insert("hotspots".to_string(), json!([]));
    out.insert("monitors".to_string(), Value::Array(monitors_out));
    out.insert("services".to_string(), Value::Array(services_out));
    out.insert(
        "fixOutcomes".to_string(),
        json!({
            "total": part.fixes.len(),
            "planning": fix_totals.planning,
            "awaitingApproval": fix_totals.awaiting,
            "appliedAutomatically": fix_totals.auto,
            "appliedAfterApproval": fix_totals.approved,
            "dismissed": fix_totals.dismissed,
            "noFixFound": fix_totals.no_fix,
            "verified": fix_totals.verified,
            "failed": fix_totals.failed,
            "verifying": fix_totals.verifying,
            "approvedFrom": {
                "dashboard": fix_totals.approved_dashboard,
                "slack": fix_totals.approved_slack,
                "microsoftTeams": fix_totals.approved_teams,
            },
        }),
    );
    out.insert(
        "fixTaskOutcomes".to_string(),
        json!({
            "total": part.fix_tasks.len(),
            "pullRequestsOpened": ft_totals.pr_opened,
            "noFixFound": ft_totals.no_fix,
            "inProgress": ft_totals.in_progress,
            "failed": ft_totals.failed,
            "cancelled": ft_totals.cancelled,
        }),
    );
    out.insert("fixesHidden".to_string(), json!(!access.can_read_fixes));
    out.insert("trend".to_string(), Value::Array(trend_out));
    out.insert(
        "preventiveInsights".to_string(),
        Value::Array(preventive_out),
    );
    if !cmd_totals.failed_list.is_empty() {
        out.insert(
            "failedCommandList".to_string(),
            Value::Array(cmd_totals.failed_list),
        );
    }
    out.insert(
        "isPartial".to_string(),
        json!(
            window_subjects.len() >= 1000
                || part.investigations.len() >= 1000
                || part.fixes.len() >= 1000
                || part.fix_tasks.len() >= 1000
        ),
    );
    Value::Object(out)
}
