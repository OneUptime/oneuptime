//! A filter's window, table by table: each row is a filter, the checks there are, and what
//! Node's code (`MonitorCriteriaEvaluator`) answered and said for them.

use super::*;
use crate::criteria_filter_values::read_criteria_values;
use crate::history::{
    ClickHouseMonitorSeriesReader, SeriesSample, WindowAggregate, CRITERIA_FILTER_KEY_ATTRIBUTE,
    CRITERIA_FILTER_MATCH_METRIC_NAME, MONITOR_STEP_ID_ATTRIBUTE,
};
use crate::monitor_metrics::{extract_monitor_metric_points, MonitorMetricPoint};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, SubsecRound as _};
use std::collections::HashMap;
use std::error::Error;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

const PROJECT: Uuid = Uuid::from_u128(1);
const PROBE_A: Uuid = Uuid::from_u128(0xa);
const PROBE_B: Uuid = Uuid::from_u128(0xb);
const STEP: &str = "step";
const OTHER_STEP: &str = "other-step";
const AT_LEAST: &str = "Greater Than Or Equal To";
const MORE_THAN: &str = "Greater Than";
const FEWER_THAN: &str = "Less Than";
const MET: bool = true;
const NOT_MET: bool = false;

/// A row of a table.
#[derive(Debug)]
struct Row {
    name: &'static str,
    filter: Map<String, Value>,
    /// The checks there are: `"a0..4=900 b1=100"` is 900 to probe A on this check and on each of
    /// the four minutes before it, and 100 to probe B a minute ago. `s` is another step of the
    /// monitor, checked by probe A; `r` and `d` are a server's disks, `/` and `/data`.
    checks: String,
    is_met: bool,
    /// What Node's code said, up to where the finding of the check alone follows. Empty where
    /// the two are worded apart.
    finding: &'static str,
    /// How long ago the judged check was made: one that was made before now is read back.
    minutes_ago: i64,
    schedule: Option<&'static str>,
}

fn row(
    name: &'static str,
    filter: Value,
    checks: &str,
    is_met: bool,
    finding: &'static str,
) -> Row {
    Row {
        name,
        filter: filter.as_object().cloned().unwrap_or_default(),
        checks: checks.to_string(),
        is_met,
        finding,
        minutes_ago: 0,
        schedule: Some("* * * * *"),
    }
}

impl Row {
    fn read_back(mut self, minutes_ago: i64) -> Self {
        self.minutes_ago = minutes_ago;
        self
    }

    fn without_schedule(mut self) -> Self {
        self.schedule = None;
        self
    }

    fn check_on(&self) -> &str {
        text_of(&self.filter, "checkOn")
    }

    fn monitor_type(&self) -> &'static str {
        match self.check_on() {
            extra_check_on::DNS_RECORD_VALUE => "DNS",
            extra_check_on::DISK_USAGE_PERCENT => monitor_type::SERVER,
            _ => "Website",
        }
    }
}

/// A window of ten minutes.
fn over(kind: &str) -> Value {
    json!({ "timeValueInMinutes": 10, "evaluateOverTimeType": kind })
}

fn with(mut options: Value, name: &str, value: impl Into<Value>) -> Value {
    options[name] = value.into();
    options
}

fn no_data(policy: &str, window: Value) -> Value {
    with(window, "onNoDataPolicy", policy)
}

fn counted(kind: &str, comparison: &str, value: impl Into<Value>) -> Value {
    with(
        with(over(kind), "countFilterType", comparison),
        "countValue",
        value,
    )
}

fn count(comparison: &str, value: impl Into<Value>) -> Value {
    counted("Count", comparison, value)
}

fn share(comparison: &str, value: impl Into<Value>) -> Value {
    counted("Percentage", comparison, value)
}

fn changes(comparison: &str, value: impl Into<Value>) -> Value {
    counted("Status Changes", comparison, value)
}

fn judged_over(window: Value, mut filter: Value) -> Value {
    filter["evaluateOverTime"] = true.into();
    filter["evaluateOverTimeOptions"] = window;
    filter
}

/// Slower than half a second.
fn slow(window: Value) -> Value {
    let filter =
        json!({ "checkOn": check_on::RESPONSE_TIME, "filterType": MORE_THAN, "value": 500 });
    judged_over(window, filter)
}

fn offline(window: Value) -> Value {
    let filter = json!({ "checkOn": check_on::IS_ONLINE, "filterType": "False" });
    judged_over(window, filter)
}

fn says_error(window: Value) -> Value {
    let filter =
        json!({ "checkOn": check_on::RESPONSE_BODY, "filterType": "Contains", "value": "error" });
    judged_over(window, filter)
}

fn another_answer(window: Value) -> Value {
    let filter =
        json!({ "checkOn": extra_check_on::DNS_RECORD_VALUE, "filterType": "Not Equal To" });
    judged_over(window, filter)
}

fn same_answer(window: Value) -> Value {
    with(another_answer(window), "filterType", "Equal To")
}

/// A disk that is more than 90% full.
fn full(disk_path: &str, window: Value) -> Value {
    with(fuller(disk_path, window), "value", 90)
}

fn fuller(disk_path: &str, window: Value) -> Value {
    let filter = json!({
        "checkOn": extra_check_on::DISK_USAGE_PERCENT,
        "filterType": MORE_THAN,
        "serverMonitorOptions": { "diskPath": disk_path },
    });
    judged_over(window, filter)
}

/// One check of a row.
#[derive(Debug, Clone, PartialEq)]
struct Check {
    of: String,
    minutes_ago: i64,
    value: f64,
}

fn read_checks(text: &str) -> Result<Vec<Check>, Box<dyn Error + Send + Sync>> {
    let mut checks = Vec::new();
    for part in text.split_whitespace() {
        let (when, value) = part.split_once('=').ok_or("a check without a value")?;
        let (of, minutes) = when.split_at(1);
        let (from, to) = minutes.split_once("..").unwrap_or((minutes, minutes));
        for minutes_ago in from.parse()?..=to.parse()? {
            checks.push(Check {
                of: of.to_string(),
                minutes_ago,
                value: value.parse()?,
            });
        }
    }
    Ok(checks)
}

/// What a monitor's probe or agent sent for `checks`, which were made together.
fn response_of(row: &Row, checks: &[&Check]) -> Value {
    let value = checks.first().map(|check| check.value);
    match row.check_on() {
        check_on::IS_ONLINE => json!({ "isOnline": value != Some(0.0) }),
        check_on::RESPONSE_BODY => {
            let page = if value == Some(0.0) { "ok" } else { "error" };
            json!({ "isOnline": true, "responseBody": page })
        }
        extra_check_on::DNS_RECORD_VALUE => {
            let records = match value.map(|value| value as i64) {
                None => json!([]),
                Some(0) => json!([
                    { "type": "A", "value": "192.0.2.1", "ttl": 60 },
                    { "type": "A", "value": "192.0.2.2", "ttl": 60 },
                ]),
                // The first answer in another order, some seconds later.
                Some(1) => json!([
                    { "type": "A", "value": "192.0.2.2", "ttl": 12 },
                    { "type": "A", "value": "192.0.2.1", "ttl": 12 },
                ]),
                Some(_) => json!([{ "type": "A", "value": "198.51.100.7", "ttl": 60 }]),
            };
            json!({ "dnsResponse": { "isOnline": value.is_some(), "records": records } })
        }
        extra_check_on::DISK_USAGE_PERCENT => {
            let disks: Vec<Value> = checks
                .iter()
                .map(|check| {
                    let path = if check.of == "d" { "/data" } else { "/" };
                    json!({ "diskPath": path, "percentUsed": check.value })
                })
                .collect();
            json!({ "basicInfrastructureMetrics": { "diskMetrics": disks } })
        }
        _ => json!({ "isOnline": true, "responseTimeInMs": value.unwrap_or(900.0) }),
    }
}

/// The checks of a filter that keeps a history of its matches: a page that was read.
fn is_page(row: &Row) -> bool {
    has_match_history(row.monitor_type(), row.check_on())
}

/// Keeps the checks of every row under its monitor, as the server keeps them.
async fn keep_checks(
    reader: &dyn MonitorSeriesReader,
    rows: &[(Uuid, Row)],
    now: DateTime<Utc>,
) -> TestResult {
    let mut points: Vec<MonitorMetricPoint> = Vec::new();
    for (monitor_id, row) in rows {
        let filter_key = match_history_filter_key(STEP, &row.filter);
        let mut matches: BTreeMap<Uuid, Vec<(String, bool, DateTime<Utc>)>> = BTreeMap::new();
        for check in read_checks(&row.checks)? {
            let probe_id = if check.of == "b" { PROBE_B } else { PROBE_A };
            let step_id = if check.of == "s" { OTHER_STEP } else { STEP };
            let at = now - ChronoDuration::minutes(check.minutes_ago);
            if !is_page(row) {
                points.extend(extract_monitor_metric_points(
                    row.monitor_type(),
                    PROJECT,
                    *monitor_id,
                    None,
                    Some(probe_id),
                    None,
                    Some(step_id),
                    &response_of(row, &[&check]),
                    at,
                    30,
                    &[],
                ));
            } else if check.minutes_ago > 0 || row.minutes_ago > 0 {
                let of_probe = matches.entry(probe_id).or_default();
                of_probe.push((filter_key.clone(), check.value == 1.0, at));
            }
        }
        for (probe_id, matches) in matches {
            reader
                .record_match_history(PROJECT, *monitor_id, Some(probe_id), Some(STEP), &matches)
                .await?;
        }
    }
    Ok(reader.write_monitor_metrics(&points).await?)
}

/// Whether the criteria of `row` is met on its check, and what its filter found.
async fn judge_row(
    reader: &dyn MonitorSeriesReader,
    monitor_id: Uuid,
    row: &Row,
    now: DateTime<Utc>,
) -> Result<(bool, String), Box<dyn Error + Send + Sync>> {
    let checks = read_checks(&row.checks)?;
    let own: Vec<&Check> = checks
        .iter()
        .filter(|check| {
            check.minutes_ago == row.minutes_ago && !matches!(check.of.as_str(), "b" | "s")
        })
        .collect();
    let checked_at = now - ChronoDuration::minutes(row.minutes_ago);
    let mut response = response_of(row, &own);
    response["monitoredAt"] = checked_at.to_rfc3339().into();

    let step = step_with(json!([criteria_with("criteria", json!([row.filter]))]));
    let mut steps = vec![json!({ "value": step })];
    if checks.iter().any(|check| check.of == "s") {
        steps.push(json!({ "value": { "id": OTHER_STEP } }));
    }
    let mut monitor_steps = json!({ "value": { "monitorStepsInstanceArray": steps } });
    read_criteria_values(&mut monitor_steps);
    let mut ctx = context_of(reader, monitor_id, &monitor_steps, now);
    ctx.monitor.monitor_type = row.monitor_type();
    ctx.monitoring_interval = row.schedule;
    if row.monitor_type() == monitor_type::SERVER {
        ctx.probe_id = None;
    }
    let step = monitor_steps["value"]["monitorStepsInstanceArray"][0]["value"]
        .as_object()
        .ok_or("a step")?;
    let (verdict, summary) = if row.minutes_ago > 0 {
        judge_step_async_read_only(&ctx, step, &response).await?
    } else {
        judge_step_async(&ctx, step, &response).await?
    };
    let filters = summary
        .criteria_results
        .first()
        .map(|criteria| &criteria.filters);
    let finding = filters
        .and_then(|filters| filters.first())
        .map(|filter| filter.message.clone());
    Ok((verdict.first_met.is_some(), finding.unwrap_or_default()))
}

fn criteria_with(id: &str, filters: Value) -> Value {
    json!({ "value": { "id": id, "name": id, "filterCondition": "All", "filters": filters } })
}

fn step_with(criteria: Value) -> Value {
    json!({
        "id": STEP,
        "monitorCriteria": { "value": { "monitorCriteriaInstanceArray": criteria } },
    })
}

fn context_of<'a>(
    reader: &'a dyn MonitorSeriesReader,
    monitor_id: Uuid,
    monitor_steps: &'a Value,
    now: DateTime<Utc>,
) -> AsyncJudgeContext<'a> {
    AsyncJudgeContext {
        monitor: JudgedMonitor {
            monitor_type: "Website",
            now,
        },
        project_id: PROJECT,
        monitor_id,
        probe_id: Some(PROBE_A),
        monitoring_interval: Some("* * * * *"),
        monitor_steps,
        keep_response_content: true,
        series_reader: Some(reader),
        criteria_in_effect: None,
        receiving_coverage: None,
    }
}

/// Judges every row of a table on the checks `reader` keeps.
async fn judge_table(reader: &dyn MonitorSeriesReader, table: Vec<Row>) -> TestResult {
    let now = Utc::now().trunc_subsecs(0);
    let rows: Vec<(Uuid, Row)> = table.into_iter().map(|row| (Uuid::new_v4(), row)).collect();
    keep_checks(reader, &rows, now).await?;
    let mut wrong = Vec::new();
    for (monitor_id, row) in &rows {
        let (is_met, finding) = judge_row(reader, *monitor_id, row, now).await?;
        let is_worded_alike = if row.finding.ends_with(": ") || row.finding.is_empty() {
            finding.starts_with(row.finding)
        } else {
            finding == row.finding
        };
        if is_met != row.is_met || !is_worded_alike {
            wrong.push(format!(
                "{} ({}): {}, not {}\n  {finding}\n  {}",
                row.name, row.checks, is_met, row.is_met, row.finding
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// How many checks of a window matched: how many, what share of them, how often that changed.
fn counted_checks() -> Vec<Row> {
    vec![
row(
"the first check there ever was, against a number it reaches",
slow(count(AT_LEAST, 1)),
"a0=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 1 of the 1 check over the last 10 minutes. That is at least 1."#,
),
row(
"the first check there ever was, against a number it may still reach",
slow(count(FEWER_THAN, 3)),
"a0=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 1 of the 1 check over the last 10 minutes. The checks reach back less than a minute so far, so Count waits until they cover the last 10 minutes."#,
),
row(
"the first check there ever was, as a share",
slow(share(MORE_THAN, 50)),
"a0=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (1 of 1 check). The checks reach back less than a minute so far, so Percentage waits until they cover the last 10 minutes."#,
),
row(
"a monitor created four minutes ago, as a share",
slow(share(MORE_THAN, 50)),
"a0..4=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (5 of 5 checks). The checks reach back 4 minutes so far, so Percentage waits until they cover the last 10 minutes."#,
),
row(
"the same, when no data triggers",
slow(no_data("Trigger", share(MORE_THAN, 50))),
"a0..4=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (5 of 5 checks). The checks reach back 4 minutes so far, not the last 10 minutes, and its If No Data setting is Trigger."#,
),
row(
"the same, when no data is a check that did not match",
slow(no_data("Treat As Zero", share(MORE_THAN, 50))),
"a0..4=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 50% of the checks over the last 10 minutes (5 of 10 checks). The criteria needs more than 50%."#,
),
row(
"the same, against a share it reaches",
slow(no_data("Treat As Zero", share(AT_LEAST, 50))),
"a0..4=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 50% of the checks over the last 10 minutes (5 of 10 checks). That is at least 50%."#,
),
row(
"a window with a check for every minute",
slow(share(MORE_THAN, 50)),
"a0..5=900 a6..10=100",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 54.5% of the checks over the last 10 minutes (6 of 11 checks). That is more than 50%."#,
),
row(
"the same, short of the share",
slow(share(MORE_THAN, 60)),
"a0..5=900 a6..10=100",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 54.5% of the checks over the last 10 minutes (6 of 11 checks). The criteria needs more than 60%."#,
),
row(
"a window that reaches back nearly to its start",
slow(share(MORE_THAN, 50)),
"a0..9=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (10 of 10 checks). That is more than 50%."#,
),
row(
"a window short of its start by two checks",
slow(share(MORE_THAN, 50)),
"a0..8=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (9 of 9 checks). The checks reach back 8 minutes so far, so Percentage waits until they cover the last 10 minutes."#,
),
row(
"no check in the window",
slow(count(AT_LEAST, 1)),
"a11..20=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" has no checks over the last 10 minutes, so it was not counted."#,
),
row(
"no check in the window, when no data triggers",
slow(no_data("Trigger", count(AT_LEAST, 1))),
"a11..20=900",
MET,
r#"Response Time (in ms) Greater Than "500" has no checks over the last 10 minutes, and its If No Data setting is Trigger."#,
),
row(
"no check in the window, when no data is no match",
slow(no_data("Treat As Zero", count(FEWER_THAN, 3))),
"a11..20=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 0 of the 0 checks over the last 10 minutes. That is fewer than 3."#,
),
row(
"checks that stopped three minutes ago",
slow(share(MORE_THAN, 50)),
"a3..10=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (8 of 8 checks). The checks reach back 10 minutes so far, so Percentage waits until they cover the last 10 minutes."#,
),
row(
"another probe's checks",
slow(count(AT_LEAST, 1)),
"a0=100 b0..10=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 0 of the 1 check over the last 10 minutes. The checks reach back less than a minute so far, so Count waits until they cover the last 10 minutes."#,
),
row(
"another step's checks",
slow(count(AT_LEAST, 2)),
"a0=900 s0..10=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 1 of the 1 check over the last 10 minutes. The checks reach back less than a minute so far, so Count waits until they cover the last 10 minutes."#,
),
row(
"changes of this probe's checks",
slow(changes(AT_LEAST, 3)),
"a0=900 a1=100 a2=900 a3..10=100",
MET,
r#"Response Time (in ms) Greater Than "500" changed between matching and not matching 3 times over the last 10 minutes (11 checks). That is at least 3."#,
),
row(
"changes of another probe's checks",
slow(changes(AT_LEAST, 1)),
"a0..10=100 b0=900 b1=100 b2=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" changed between matching and not matching 0 times over the last 10 minutes (11 checks). The criteria needs at least 1."#,
),
row(
"a monitor without a schedule, whose checks reach back",
slow(share(MORE_THAN, 50)),
"a0=900 a5=900 a10=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (3 of 3 checks). That is more than 50%."#,
).without_schedule(),
row(
"a monitor without a schedule, on its first check",
slow(share(MORE_THAN, 50)),
"a0=900",
NOT_MET,
r#"Response Time (in ms) Greater Than "500" matched on 100% of the checks over the last 10 minutes (1 of 1 check). The checks reach back less than a minute so far, so Percentage waits until they cover the last 10 minutes."#,
).without_schedule(),
row(
"a value saved as text",
slow(with(count(AT_LEAST, json!("2")), "timeValueInMinutes", "10")),
"a0..1=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 2 of the 2 checks over the last 10 minutes. That is at least 2."#,
),
row(
"no comparison saved: more than none",
slow(over("Count")),
"a0..1=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 2 of the 2 checks over the last 10 minutes. That is more than 0."#,
),
row(
"a yes or a no",
offline(count(AT_LEAST, 2)),
"a0..1=0 a2=1",
MET,
"Is Online False matched on 2 of the 3 checks over the last 10 minutes. That is at least 2.",
),
row(
"what a page says, on the first check",
says_error(count(AT_LEAST, 1)),
"a0=1",
MET,
r#"Response Body Contains "error" matched on 1 of the 1 check over the last 10 minutes. That is at least 1."#,
),
row(
"what a page says, counted with this check",
says_error(count(AT_LEAST, 3)),
"a0=1 a1=0 a2=1 a3=0 a4=1",
MET,
r#"Response Body Contains "error" matched on 3 of the 5 checks over the last 10 minutes. That is at least 3."#,
),
row(
"what a page says, short by one",
says_error(count(AT_LEAST, 4)),
"a0=1 a1=0 a2=1 a3=0 a4=1",
NOT_MET,
r#"Response Body Contains "error" matched on 3 of the 5 checks over the last 10 minutes. The checks reach back 4 minutes so far, so Count waits until they cover the last 10 minutes."#,
),
row(
"what a page says, as a share",
says_error(share(AT_LEAST, 60)),
"a0=0 a1..5=1 a6..10=0",
NOT_MET,
r#"Response Body Contains "error" matched on 45.5% of the checks over the last 10 minutes (5 of 11 checks). The criteria needs at least 60%."#,
),
row(
"what a page says, as changes",
says_error(changes(AT_LEAST, 2)),
"a0=1 a1=0 a2=1",
MET,
r#"Response Body Contains "error" changed between matching and not matching 2 times over the last 10 minutes (3 checks). That is at least 2."#,
),
row(
"what a page says, to another probe",
says_error(count(AT_LEAST, 2)),
"a0=1 b1..10=1",
NOT_MET,
r#"Response Body Contains "error" matched on 1 of the 1 check over the last 10 minutes. The checks reach back less than a minute so far, so Count waits until they cover the last 10 minutes."#,
),
row(
"a check that is read back",
slow(share(MORE_THAN, 70)),
"a0..2=100 a3..13=900",
MET,
r#"Response Time (in ms) Greater Than "500" matched on 72.7% of the checks over the last 10 minutes (8 of 11 checks). That is more than 70%."#,
).read_back(3),
row(
"what a page said, read back",
says_error(count(AT_LEAST, 2)),
"a3..4=1",
MET,
r#"Response Body Contains "error" matched on 2 of the 2 checks over the last 10 minutes. That is at least 2."#,
).read_back(3),
row(
"what a page said, read back, without its own row",
says_error(count(AT_LEAST, 2)),
"a4=1",
NOT_MET,
r#"Response Body Contains "error" matched on 1 of the 1 check over the last 10 minutes. The checks reach back 4 minutes so far, so Count waits until they cover the last 10 minutes."#,
).read_back(3),
    ]
}

/// A check beside the one before it.
fn compared_checks() -> Vec<Row> {
    vec![
row(
"the first check there ever was",
slow(over("Previous Check")),
"a0=900",
NOT_MET,
"Response Time (in ms) has no previous check in the last 10 minutes, so it was not compared with one.",
),
row(
"the first check there ever was, when no data triggers",
slow(no_data("Trigger", over("Previous Check"))),
"a0=900",
MET,
"Response Time (in ms) has no previous check in the last 10 minutes, and its If No Data setting is Trigger.",
),
row(
"the first check there ever was, beside nothing",
slow(no_data("Treat As Zero", over("Previous Check"))),
"a0=900",
MET,
"Response Time (in ms) is above the previous check. It has no previous check in the last 10 minutes, so it was compared with 0 (its If No Data setting is Treat As Zero), so this check needed more than 0: ",
),
row(
"a slower check than the one before",
slow(over("Previous Check")),
"a0=900 a1=400",
MET,
"Response Time (in ms) is above the previous check. The previous check, 1 minute ago, read 400, so this check needed more than 400: ",
),
row(
"a check as slow as the one before",
slow(over("Previous Check")),
"a0..1=900",
NOT_MET,
"Response Time (in ms) is not above the previous check. The previous check, 1 minute ago, read 900, so this check needed more than 900.",
),
row(
"half as slow again as the one before",
with(slow(with(with(over("Previous Check"), "changeType", "Percentage"), "changeValue", 50)), "filterType", AT_LEAST),
"a0=900 a1=600",
MET,
"Response Time (in ms) is at least 50% above the previous check. The previous check, 1 minute ago, read 600, so this check needed at least 900: ",
),
row(
"not more than half as slow again",
slow(with(with(over("Previous Check"), "changeType", "Percentage"), "changeValue", 50)),
"a0=900 a1=600",
NOT_MET,
"Response Time (in ms) is not more than 50% above the previous check. The previous check, 1 minute ago, read 600, so this check needed more than 900.",
),
row(
"slower by an amount",
slow(with(over("Previous Check"), "changeValue", "200")),
"a0=900 a1=600",
MET,
"Response Time (in ms) is more than 200 above the previous check. The previous check, 1 minute ago, read 600, so this check needed more than 800: ",
),
row(
"faster by an amount",
with(slow(with(over("Previous Check"), "changeValue", 200)), "filterType", FEWER_THAN),
"a0=900 a1=1101",
MET,
"Response Time (in ms) is more than 200 below the previous check. The previous check, 1 minute ago, read 1101, so this check needed less than 901: ",
),
row(
"another value than before",
with(slow(over("Previous Check")), "filterType", "Not Equal To"),
"a0=900 a1=901",
MET,
"Response Time (in ms) is different from the previous check. The previous check, 1 minute ago, read 901, so this check needed anything but 901: ",
),
row(
"the check before, though there is an older slower one",
slow(over("Previous Check")),
"a0=900 a1=800 a2=950",
MET,
"Response Time (in ms) is above the previous check. The previous check, 1 minute ago, read 800, so this check needed more than 800: ",
),
row(
"only another probe checked before",
slow(over("Previous Check")),
"a0=900 b1=100",
NOT_MET,
"Response Time (in ms) has no previous check in the last 10 minutes, so it was not compared with one.",
),
row(
"only another step was checked before",
slow(over("Previous Check")),
"a0=900 s1=100",
NOT_MET,
"Response Time (in ms) has no previous check in the last 10 minutes, so it was not compared with one.",
),
row(
"the check before is older than the window",
slow(over("Previous Check")),
"a0=900 a11=100",
NOT_MET,
"Response Time (in ms) has no previous check in the last 10 minutes, so it was not compared with one.",
),
row(
"down, and up before",
offline(over("Previous Check")),
"a0=0 a1=1",
MET,
"Is Online False matched on this check, and did not on the previous check, 1 minute ago: it started matching.",
),
row(
"down, as before",
offline(over("Previous Check")),
"a0..1=0",
NOT_MET,
"Is Online False matched on this check, as it did on the previous check, 1 minute ago: it did not start matching on this one.",
),
row(
"up, and down before",
offline(over("Previous Check")),
"a0=1 a1=0",
NOT_MET,
"Is Online False did not match on this check, though it did on the previous check, 1 minute ago: it stopped matching.",
),
row(
"down on the first check",
offline(over("Previous Check")),
"a0=0",
NOT_MET,
"Is Online False has no previous check in the last 10 minutes, so it was not compared with one.",
),
row(
"down on the first check, when no data is up",
offline(no_data("Treat As Zero", over("Previous Check"))),
"a0=0",
MET,
"Is Online False matched on this check. It has no previous check in the last 10 minutes, which its If No Data setting (Treat As Zero) reads as one it did not match on.",
),
row(
"a page that says it now, and did not before",
says_error(over("Previous Check")),
"a0=1 a1=0",
MET,
r#"Response Body Contains "error" matched on this check, and did not on the previous check, 1 minute ago: it started matching."#,
),
row(
"a page that says it still",
says_error(over("Previous Check")),
"a0..1=1",
NOT_MET,
r#"Response Body Contains "error" matched on this check, as it did on the previous check, 1 minute ago: it did not start matching on this one."#,
),
row(
"a page that says it on the first check",
says_error(over("Previous Check")),
"a0=1",
NOT_MET,
r#"Response Body Contains "error" has no previous check in the last 10 minutes, so it was not compared with one."#,
),
row(
"a page that said it to another probe before",
says_error(over("Previous Check")),
"a0=1 b1=0",
NOT_MET,
r#"Response Body Contains "error" has no previous check in the last 10 minutes, so it was not compared with one."#,
),
    ]
}

/// A DNS answer beside the one before it: 0 and 1 are the same answer, 2 is another one.
fn dns_answers() -> Vec<Row> {
    vec![
row(
"the first check there ever was",
another_answer(over("Previous Check")),
"a0=0",
NOT_MET,
"The DNS answer has no previous check in the last 10 minutes to be compared with. This check's answer: A 192.0.2.1, A 192.0.2.2.",
),
row(
"the first check there ever was, when no data triggers",
another_answer(no_data("Trigger", over("Previous Check"))),
"a0=0",
MET,
"The DNS answer has no previous check in the last 10 minutes, and its If No Data setting is Trigger. This check's answer: A 192.0.2.1, A 192.0.2.2.",
),
row(
"the first check there ever was, when no data is another answer",
another_answer(no_data("Treat As Zero", over("Previous Check"))),
"a0=0",
MET,
"The DNS answer has no previous check in the last 10 minutes, which its If No Data setting (Treat As Zero) reads as a different answer. This check's answer: A 192.0.2.1, A 192.0.2.2.",
),
row(
"another answer",
another_answer(over("Previous Check")),
"a0=2 a1=0",
MET,
"The DNS answer is different from the previous check, 1 minute ago: it was A 192.0.2.1, A 192.0.2.2, and is now A 198.51.100.7.",
),
row(
"the same answer in another order, with its time to live counted down",
another_answer(over("Previous Check")),
"a0=1 a1=0",
NOT_MET,
"The DNS answer is the same as on the previous check, 1 minute ago: A 192.0.2.1, A 192.0.2.2.",
),
row(
"the same answer, asked for",
same_answer(over("Previous Check")),
"a0=1 a1=0",
MET,
"The DNS answer is the same as on the previous check, 1 minute ago: A 192.0.2.1, A 192.0.2.2.",
),
row(
"another answer, when the same one is asked for",
same_answer(over("Previous Check")),
"a0=2 a1=0",
NOT_MET,
"The DNS answer is different from the previous check, 1 minute ago: it was A 192.0.2.1, A 192.0.2.2, and is now A 198.51.100.7.",
),
row(
"another probe's answer",
another_answer(over("Previous Check")),
"a0=0 b1=2",
NOT_MET,
"The DNS answer has no previous check in the last 10 minutes to be compared with. This check's answer: A 192.0.2.1, A 192.0.2.2.",
),
row(
"another step's answer",
another_answer(over("Previous Check")),
"a0=0 s1=2",
NOT_MET,
"The DNS answer has no previous check in the last 10 minutes to be compared with. This check's answer: A 192.0.2.1, A 192.0.2.2.",
),
row(
"the answer before the last",
another_answer(over("Previous Check")),
"a0..1=0 a2=2",
NOT_MET,
"The DNS answer is the same as on the previous check, 1 minute ago: A 192.0.2.1, A 192.0.2.2.",
),
row(
"an answer older than the window",
another_answer(over("Previous Check")),
"a0=0 a11=2",
NOT_MET,
"The DNS answer has no previous check in the last 10 minutes to be compared with. This check's answer: A 192.0.2.1, A 192.0.2.2.",
),
row(
"a name that did not answer",
another_answer(over("Previous Check")),
"a1=0",
NOT_MET,
"This check got no DNS answer, so it was not compared with the previous one.",
),
row(
"an answer after checks that got none",
another_answer(over("Previous Check")),
"a0=2 a7=0",
MET,
"The DNS answer is different from the previous check, 7 minutes ago: it was A 192.0.2.1, A 192.0.2.2, and is now A 198.51.100.7.",
),
row(
"a comparison an answer has not",
with(another_answer(over("Previous Check")), "filterType", "Contains"),
"a0=2 a1=0",
NOT_MET,
"DNS Record Value compares the whole DNS answer with the previous check's, with Equal To or Not Equal To, and Contains is neither, so it was not judged.",
),
row(
"a check that is read back",
another_answer(over("Previous Check")),
"a3=2 a4=0",
MET,
"The DNS answer is different from the previous check, 1 minute ago: it was A 192.0.2.1, A 192.0.2.2, and is now A 198.51.100.7.",
).read_back(3),
row(
"a check that is read back, its answer older than now's window",
another_answer(over("Previous Check")),
"a9=2 a18=0",
MET,
"The DNS answer is different from the previous check, 9 minutes ago: it was A 192.0.2.1, A 192.0.2.2, and is now A 198.51.100.7.",
).read_back(9),
    ]
}

/// A page that says "error", or does not: 1 or 0.
fn pages() -> Vec<Row> {
    vec![
row(
"the first check there ever was",
says_error(over("All Values")),
"a0=1",
NOT_MET,
r#"Response Body Contains "error" has matched on 1 check so far; All Values waits until it has matched on every check for 10 minutes."#,
),
row(
"a monitor created four minutes ago",
says_error(over("All Values")),
"a0..4=1",
NOT_MET,
r#"Response Body Contains "error" has matched on every check for 4 minutes (5 checks); All Values waits until it has matched on every check for 10 minutes."#,
),
row(
"the same, when no data triggers",
says_error(no_data("Trigger", over("All Values"))),
"a0..4=1",
MET,
r#"Response Body Contains "error" has matched on every check for 4 minutes (5 checks), not yet for 10 minutes, and its If No Data setting is Trigger."#,
),
row(
"every check of the window",
says_error(over("All Values")),
"a0..10=1",
MET,
r#"Response Body Contains "error" matched on every check over the last 10 minutes (11 checks)."#,
),
row(
"every check but this one",
says_error(over("All Values")),
"a0=0 a1..10=1",
NOT_MET,
r#"Response Body Contains "error" did not match on this check, so it has not matched on every check over the last 10 minutes."#,
),
row(
"every check but one",
says_error(over("All Values")),
"a0..4=1 a5=0 a6..10=1",
NOT_MET,
r#"Response Body Contains "error" has matched on every check for 4 minutes (5 checks); All Values waits until it has matched on every check for 10 minutes."#,
),
row(
"checks with a hole in them",
says_error(over("All Values")),
"a0..3=1 a8..12=1",
NOT_MET,
r#"Response Body Contains "error" has matched on every check for 3 minutes (4 checks) since a 5-minute gap in its checks; All Values waits until it has matched on every check for 10 minutes."#,
),
row(
"another probe's checks",
says_error(over("All Values")),
"a0=1 b1..10=1",
NOT_MET,
r#"Response Body Contains "error" has matched on 1 check so far; All Values waits until it has matched on every check for 10 minutes."#,
),
row(
"any check, on this one",
says_error(over("Any Value")),
"a0=1",
MET,
r#"Response Body Contains "error" matched on this check (Any Value over the last 10 minutes)."#,
),
row(
"any check, on an earlier one",
says_error(over("Any Value")),
"a0..1=0 a2=1 a3=0",
MET,
r#"Response Body Contains "error" matched on 1 of the 4 checks over the last 10 minutes, though not on this one."#,
),
row(
"any check, on none",
says_error(over("Any Value")),
"a0..10=0",
NOT_MET,
r#"Response Body Contains "error" did not match on any of the 11 checks over the last 10 minutes."#,
),
row(
"an average of a yes or a no",
says_error(over("Average")),
"a0..10=1",
MET,
r#"Response Body Contains "error" matched on every check over the last 10 minutes (11 checks)."#,
),
row(
"a check that is read back",
says_error(over("All Values")),
"a3..13=1",
NOT_MET,
r#"Response Body Contains "error" has not been checked for 3 minutes, so it was not judged over the last 10 minutes."#,
).read_back(3),
row(
"a check that is read back, and matched since",
says_error(over("All Values")),
"a0..10=1",
MET,
r#"Response Body Contains "error" matched on every check over the last 10 minutes (11 checks)."#,
).read_back(3),
row(
"a check that is read back, without its own row",
says_error(over("All Values")),
"a4..13=1",
NOT_MET,
r#"Response Body Contains "error" has not been checked for 3 minutes, so it was not judged over the last 10 minutes."#,
).read_back(3),
    ]
}

/// What the checks of a window measured.
fn measured_values() -> Vec<Row> {
    vec![
        row(
            "all, on the first check there ever was",
            slow(over("All Values")),
            "a0=900",
            NOT_MET,
            "",
        ),
        row(
            "all, on a monitor created four minutes ago",
            slow(over("All Values")),
            "a0..4=900",
            NOT_MET,
            "",
        ),
        row(
            "all, on a monitor created four minutes ago, when no data triggers",
            slow(no_data("Trigger", over("All Values"))),
            "a0..4=900",
            MET,
            "",
        ),
        row(
            "all, on a monitor created four minutes ago, when no data is zero",
            slow(no_data("Treat As Zero", over("All Values"))),
            "a0..4=900",
            NOT_MET,
            "",
        ),
        row(
            "all below, when no data is zero",
            with(
                slow(no_data("Treat As Zero", over("All Values"))),
                "filterType",
                FEWER_THAN,
            ),
            "a0..4=100",
            MET,
            "",
        ),
        row(
            "all, over the whole window",
            slow(over("All Values")),
            "a0..10=900",
            MET,
            "Response Time (in ms) over the last 10 minutes was 900 in all 11 readings, above the 500 threshold.",
        ),
        row(
            "all, over the whole window but its first check",
            slow(over("All Values")),
            "a0..9=900",
            MET,
            "",
        ),
        row(
            "all, two checks short of the window",
            slow(over("All Values")),
            "a0..8=900",
            NOT_MET,
            "",
        ),
        row(
            "all, but one",
            slow(over("All Values")),
            "a0..4=900 a5=100 a6..10=900",
            NOT_MET,
            "",
        ),
        row(
            "all, with checks that stopped",
            slow(over("All Values")),
            "a3..10=900",
            NOT_MET,
            "",
        ),
        row(
            "all, with nothing in the window",
            slow(over("All Values")),
            "a11..20=900",
            NOT_MET,
            "",
        ),
        row(
            "all, though another probe's was fast",
            slow(over("All Values")),
            "a0..10=900 b4=100",
            NOT_MET,
            "",
        ),
        row(
            "all, though another step's was fast",
            slow(over("All Values")),
            "a0..10=900 s4=100",
            MET,
            "",
        ),
        row(
            "all, without a schedule, on one check",
            slow(over("All Values")),
            "a0=900",
            NOT_MET,
            "",
        )
        .without_schedule(),
        row(
            "all, without a schedule, on checks that reach back",
            slow(over("All Values")),
            "a0=900 a5=900 a10=900",
            MET,
            "",
        )
        .without_schedule(),
        row(
            "any, on the first check there ever was",
            slow(over("Any Value")),
            "a0=900",
            MET,
            "Response Time (in ms) over the last 10 minutes was 900 in 1 reading, above the 500 threshold.",
        ),
        row(
            "any, on an earlier check of another probe",
            slow(over("Any Value")),
            "a0..10=100 b4=900",
            MET,
            "Response Time (in ms) over the last 10 minutes was 900 in 1 of 12 readings, above the 500 threshold.",
        ),
        row(
            "any, on two that differ",
            slow(over("Any Value")),
            "a0=900 a1=100 a2=700",
            MET,
            "Response Time (in ms) over the last 10 minutes ranged from 700 to 900 across 2 of 3 readings, above the 500 threshold.",
        ),
        row(
            "any, on none",
            slow(over("Any Value")),
            "a0..10=100",
            NOT_MET,
            "",
        ),
        row(
            "an average of what there is",
            slow(over("Average")),
            "a0=900 a1=300",
            MET,
            "The average of Response Time (in ms) over the last 10 minutes was 600, above the 500 threshold.",
        ),
        row(
            "an average of nothing",
            slow(over("Average")),
            "",
            NOT_MET,
            "",
        ),
        row(
            "an average of nothing, when no data triggers",
            slow(no_data("Trigger", over("Average"))),
            "",
            MET,
            "",
        ),
        row(
            "a sum",
            slow(over("Sum")),
            "a0..1=300",
            MET,
            "The sum of Response Time (in ms) over the last 10 minutes was 600, above the 500 threshold.",
        ),
        row(
            "the largest",
            slow(over("Maximum Value")),
            "a0=100 a7=501",
            MET,
            "The maximum of Response Time (in ms) over the last 10 minutes was 501, above the 500 threshold.",
        ),
        row(
            "the smallest",
            slow(over("Minimum Value")),
            "a0=900 a7=500",
            NOT_MET,
            "",
        ),
        row(
            "the 95th percentile, between two checks",
            slow(over("Percentile")),
            "a0=400 a1=510",
            MET,
            "The p95 of Response Time (in ms) over the last 10 minutes was 504.5, above the 500 threshold.",
        ),
        row(
            "the median, between two checks",
            slow(with(over("Percentile"), "percentile", 50)),
            "a0=400 a1=510",
            NOT_MET,
            "",
        ),
        row(
            "an average that was given another name",
            slow(over("Mean")),
            "a0..10=900",
            MET,
            "",
        ),
        row(
            "down for the whole window",
            offline(over("All Values")),
            "a0..10=0",
            MET,
            "All values of Is Online over the last 10 minutes is false.",
        ),
        row(
            "down on the first check",
            offline(over("All Values")),
            "a0=0",
            NOT_MET,
            "",
        ),
        row(
            "down, when no data is down",
            offline(no_data("Treat As Zero", over("All Values"))),
            "a0=0",
            MET,
            "",
        ),
    ]
}

/// A server's disks, `/` and `/data`. A filter on every disk is judged on each of them on its own,
/// and the record that is opened names the disk.
fn disks() -> Vec<Row> {
    vec![
row(
"every disk, one of them full for the whole window",
full("*", over("All Values")),
"r0..10=20 d0..10=95",
MET,
"Disk Usage (in %) on disk /data over the last 10 minutes was 95 in all 11 readings, above the 90 threshold.",
),
row(
"every disk, none of them full for the whole window",
full("*", over("All Values")),
"r0..10=20 d0..4=95 d5..10=20",
NOT_MET,
"",
),
row(
"two disks full by turns",
full("*", over("All Values")),
"r0..5=95 r6..10=20 d0..5=20 d6..10=95",
NOT_MET,
"",
),
row(
"counted on every disk, each on its own",
full("*", count(AT_LEAST, 7)),
"r0..5=95 r6..10=20 d0..5=95 d6..10=20",
NOT_MET,
r#"Disk Usage (in %) Greater Than "90" matched on 6 of the 11 checks over the last 10 minutes. The criteria needs at least 7."#,
),
row(
"counted on every disk, one of them often enough",
full("*", count(AT_LEAST, 6)),
"r0..10=20 d0..5=95 d6..10=20",
MET,
r#"Disk Usage (in %) Greater Than "90" matched on 6 of the 11 checks over the last 10 minutes. That is at least 6."#,
),
row(
"one disk beside another one",
full("/data", count(AT_LEAST, 1)),
"r0..10=95 d0..10=20",
NOT_MET,
r#"Disk Usage (in %) Greater Than "90" matched on 0 of the 11 checks over the last 10 minutes. The criteria needs at least 1."#,
),
row(
"fuller than before, on every disk",
fuller("*", with(over("Previous Check"), "changeValue", 10)),
"r0=30 r1=25 d0=40 d1=20",
MET,
"Disk Usage (in %) is more than 10 above the previous check. The previous check, 1 minute ago, read 20, so this check needed more than 30: ",
),
row(
"fuller than another disk was",
fuller("/data", with(over("Previous Check"), "changeValue", 10)),
"d0=40 d1=38 r1=20",
NOT_MET,
"Disk Usage (in %) is not more than 10 above the previous check. The previous check, 1 minute ago, read 38, so this check needed more than 48.",
),
row(
"no disk reported",
full("*", count(AT_LEAST, 1)),
"",
NOT_MET,
"",
),
row(
"no disk reported, when no data triggers",
full("*", no_data("Trigger", count(AT_LEAST, 1))),
"",
NOT_MET,
"",
),
row(
"no disk reported, over all of its values",
full("*", no_data("Trigger", over("All Values"))),
"",
NOT_MET,
"",
),
    ]
}

#[tokio::test]
async fn checks_are_counted_once_they_answer_for_their_window() -> TestResult {
    judge_table(&InMemoryMonitorSeriesReader::new(), counted_checks()).await
}

#[tokio::test]
async fn a_check_is_compared_with_the_one_its_probe_made_before() -> TestResult {
    judge_table(&InMemoryMonitorSeriesReader::new(), compared_checks()).await
}

#[tokio::test]
async fn a_dns_answer_is_compared_with_the_one_its_probe_got_before() -> TestResult {
    judge_table(&InMemoryMonitorSeriesReader::new(), dns_answers()).await
}

#[tokio::test]
async fn a_page_is_judged_over_every_check_of_its_window() -> TestResult {
    judge_table(&InMemoryMonitorSeriesReader::new(), pages()).await
}

#[tokio::test]
async fn measured_values_are_judged_over_their_window() -> TestResult {
    judge_table(&InMemoryMonitorSeriesReader::new(), measured_values()).await
}

/// Issue #17025: for how many minutes a new monitor that is checked every minute has to fail
/// before its criteria is met. A window counted in checks was met by the first or second one.
#[tokio::test]
async fn a_short_window_is_met_once_the_checks_of_a_new_monitor_cover_it() -> TestResult {
    let mut table = Vec::new();
    for minutes in 2..=5 {
        let window = |options: Value| with(options, "timeValueInMinutes", minutes);
        for (name, filter, value, met_after) in [
            (
                "an error on the page",
                says_error(window(over("All Values"))),
                1,
                minutes,
            ),
            ("down", offline(window(over("All Values"))), 0, minutes - 1),
            ("slow", slow(window(over("All Values"))), 900, minutes - 1),
            (
                "mostly slow",
                slow(window(share(MORE_THAN, 50))),
                900,
                minutes - 1,
            ),
        ] {
            table.extend((0..=minutes).map(|passed| {
                let checks = format!("a0..{passed}={value}");
                row(name, filter.clone(), &checks, passed >= met_after, "")
            }));
        }
    }
    judge_table(&InMemoryMonitorSeriesReader::new(), table).await
}

/// Issue #17025: a filter on what a page says is judged over a period like one on a number, on
/// what the checks before this one made of it. Five checks, a minute apart, of which the second,
/// the fourth and the fifth match.
#[tokio::test]
async fn a_filter_on_what_a_page_says_is_judged_on_the_checks_before_this_one() -> TestResult {
    let page = |is_broken: bool, checked_at: DateTime<Utc>| {
        let (code, body, header) = if is_broken {
            (500, "an error", ("x-state", "broken"))
        } else {
            (200, "fine", ("x-health", "good"))
        };
        json!({
            "isOnline": true, "isTimeout": is_broken, "responseCode": code, "responseBody": body,
            "responseHeaders": { (header.0): header.1 }, "monitoredAt": checked_at.to_rfc3339(),
        })
    };
    // Whether each of the checks met the criteria, and what Node said of the last one.
    let windows = [
        (
            count(MORE_THAN, 1),
            [NOT_MET, NOT_MET, NOT_MET, MET, MET],
            "matched on 3 of the 5 checks over the last 10 minutes. That is more than 1.",
        ),
        (
            changes(MORE_THAN, 1),
            [NOT_MET, NOT_MET, MET, MET, MET],
            "changed between matching and not matching 3 times over the last 10 minutes (5 checks). \
             That is more than 1.",
        ),
        (
            share(MORE_THAN, 50),
            [NOT_MET; 5],
            "matched on 60% of the checks over the last 10 minutes (3 of 5 checks). The checks \
             reach back 4 minutes so far, so Percentage waits until they cover the last 10 minutes.",
        ),
        (
            over("Previous Check"),
            [NOT_MET, MET, NOT_MET, MET, NOT_MET],
            "matched on this check, as it did on the previous check, 1 minute ago: it did not \
             start matching on this one.",
        ),
    ];
    let last_check = Utc::now().trunc_subsecs(0);
    for (check_on, filter_type, value) in [
        (check_on::RESPONSE_BODY, "Contains", "error"),
        (check_on::RESPONSE_HEADER, "Contains", "x-state"),
        (check_on::RESPONSE_HEADER_VALUE, "Contains", "broken"),
        (
            check_on::JAVASCRIPT_EXPRESSION,
            "Evaluates To True",
            "{{responseStatusCode}} === 500",
        ),
        (check_on::IS_REQUEST_TIMEOUT, "True", ""),
    ] {
        let mut name = format!("{check_on} {filter_type}");
        let mut filter = json!({ "checkOn": check_on, "filterType": filter_type });
        if !value.is_empty() {
            name = format!("{name} \"{value}\"");
            filter["value"] = value.into();
        }
        for (window, met, finding) in &windows {
            let filters = json!([judged_over(window.clone(), filter.clone())]);
            let step = step_with(json!([criteria_with("criteria", filters)]));
            let monitor_steps =
                json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
            let step = step.as_object().ok_or("a step")?;
            let reader = InMemoryMonitorSeriesReader::new();
            let monitor_id = Uuid::new_v4();
            let (mut answers, mut said) = (Vec::new(), String::new());
            for (minutes_ago, is_broken) in (0..5).rev().zip([false, true, false, true, true]) {
                let now = last_check - ChronoDuration::minutes(minutes_ago);
                let ctx = context_of(&reader, monitor_id, &monitor_steps, now);
                let (verdict, summary) =
                    judge_step_async(&ctx, step, &page(is_broken, now)).await?;
                answers.push(verdict.first_met.is_some());
                let criteria = summary.criteria_results.first();
                let filter = criteria.and_then(|criteria| criteria.filters.first());
                said = filter.map_or_else(String::new, |filter| filter.message.clone());
            }
            assert_eq!(answers, met, "{name}: {finding}");
            assert_eq!(said, format!("{name} {finding}"));
        }
    }
    Ok(())
}

/// Issue #18665: a ping that timed out counts as such on its check and in the period that is
/// judged. One that was answered does not, nor one that failed otherwise.
#[tokio::test]
async fn a_ping_that_timed_out_is_judged_as_such_on_its_check_and_over_a_period() -> TestResult {
    let last_check = Utc::now().trunc_subsecs(0);
    let check_on = check_on::IS_REQUEST_TIMEOUT;
    let timed_out = |filter_type: &str| json!({ "checkOn": check_on, "filterType": filter_type });
    let more_than_once =
        |filter_type: &str| judged_over(count(MORE_THAN, 1), timed_out(filter_type));
    for (filter, met) in [
        (timed_out("True"), [NOT_MET, MET, NOT_MET, MET]),
        (timed_out("False"), [MET, NOT_MET, MET, NOT_MET]),
        (more_than_once("True"), [NOT_MET, NOT_MET, NOT_MET, MET]),
        (more_than_once("False"), [NOT_MET, NOT_MET, MET, MET]),
    ] {
        let step = step_with(json!([criteria_with("criteria", json!([filter]))]));
        let monitor_steps =
            json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
        let step = step.as_object().ok_or("a step")?;
        for monitor_type in ["Ping", "IP"] {
            let reader = InMemoryMonitorSeriesReader::new();
            let monitor_id = Uuid::new_v4();
            let mut answers = Vec::new();
            // The host answers, then does not, then the probe cannot ping, then can again.
            for (minutes_ago, is_online, is_timeout) in [
                (3, true, false),
                (2, false, true),
                (1, false, false),
                (0, false, true),
            ] {
                let now = last_check - ChronoDuration::minutes(minutes_ago);
                let mut ctx = context_of(&reader, monitor_id, &monitor_steps, now);
                ctx.monitor.monitor_type = monitor_type;
                let check = json!({
                    "isOnline": is_online,
                    "isTimeout": is_timeout,
                    "monitoredAt": now.to_rfc3339(),
                });
                let (verdict, _) = judge_step_async(&ctx, step, &check).await?;
                answers.push(verdict.first_met.is_some());
            }
            assert_eq!(answers, met, "{monitor_type}: {filter}");
        }
    }
    Ok(())
}

/// What a Ping or an IP monitor's probe reports: how many of its five pings were answered, or
/// nothing of them when it could not send any.
fn pinged(replies: Option<u32>, at: DateTime<Utc>) -> Value {
    let mut check = json!({
        "isOnline": replies.is_some_and(|replies| replies > 0),
        "isTimeout": replies == Some(0),
        "monitoredAt": at.to_rfc3339(),
    });
    if let Some(replies) = replies {
        check["pingResponse"] = json!({
            "packetsSent": 5, "packetsReceived": replies,
            "packetLossPercent": 100.0 - 20.0 * f64::from(replies),
        });
    }
    check
}

fn loses_more_than(percent: u32) -> Value {
    json!({
        "checkOn": check_on::PACKET_LOSS_PERCENT, "filterType": MORE_THAN, "value": percent,
    })
}

/// Issue #18730: a host that answers no ping has a packet loss of 100 %, on its check, in what is
/// kept of it and over a period. A check that could not send a ping says nothing of it.
#[tokio::test]
async fn a_host_that_answers_no_ping_has_lost_every_packet() -> TestResult {
    let last_check = Utc::now().trunc_subsecs(0);
    let over_time = |window: Value| judged_over(window, loses_more_than(50));
    for (filter, met) in [
        (loses_more_than(50), [NOT_MET, MET, NOT_MET, MET]),
        (
            over_time(count(MORE_THAN, 1)),
            [NOT_MET, NOT_MET, NOT_MET, MET],
        ),
        (over_time(over("Maximum Value")), [NOT_MET, MET, MET, MET]),
        // 0 %, then 50 %, twice, then 67 %.
        (over_time(over("Average")), [NOT_MET, NOT_MET, NOT_MET, MET]),
    ] {
        let step = step_with(json!([criteria_with("criteria", json!([filter]))]));
        let monitor_steps =
            json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
        let step = step.as_object().ok_or("a step")?;
        for monitor_type in ["Ping", "IP"] {
            let reader = InMemoryMonitorSeriesReader::new();
            let monitor_id = Uuid::new_v4();
            let (mut answers, mut kept) = (Vec::new(), Vec::new());
            // The host answers, then does not, then the probe cannot ping, then can again.
            for (minutes_ago, replies) in (0..4).rev().zip([Some(5), Some(0), None, Some(0)]) {
                let now = last_check - ChronoDuration::minutes(minutes_ago);
                let mut ctx = context_of(&reader, monitor_id, &monitor_steps, now);
                ctx.monitor.monitor_type = monitor_type;
                let check = pinged(replies, now);
                let points = extract_monitor_metric_points(
                    monitor_type,
                    PROJECT,
                    monitor_id,
                    None,
                    Some(PROBE_A),
                    None,
                    Some(STEP),
                    &check,
                    now,
                    30,
                    &[],
                );
                reader.write_monitor_metrics(&points).await?;
                kept.extend(points.into_iter().filter_map(|point| {
                    let of_ping = point.name.strip_prefix("oneuptime.monitor.ping.")?;
                    Some((of_ping.to_string(), point.value))
                }));
                let (verdict, _) = judge_step_async(&ctx, step, &check).await?;
                answers.push(verdict.first_met.is_some());
            }
            assert_eq!(answers, met, "{monitor_type}: {filter}");
            let losses = [0.0, 100.0, 100.0].map(|loss| ("packet.loss.percent".to_string(), loss));
            assert_eq!(kept, losses, "{monitor_type}");
        }
    }
    Ok(())
}

/// Issue #18730: a host that is down is offline and not only degraded, also where the criteria on
/// packet loss stands first. All else is judged from top to bottom.
#[tokio::test]
async fn a_host_that_answers_no_ping_is_offline_before_it_is_degraded() -> TestResult {
    let offline_now = || json!({ "checkOn": check_on::IS_ONLINE, "filterType": "False" });
    let timed_out = json!({ "checkOn": check_on::IS_REQUEST_TIMEOUT, "filterType": "True" });
    let slow = json!({ "checkOn": check_on::RESPONSE_TIME, "filterType": MORE_THAN, "value": 500 });
    let offline_for_long = judged_over(count(MORE_THAN, 3), offline_now());
    let step = |criteria: &[(&str, &Value)]| {
        let criteria: Vec<Value> = criteria
            .iter()
            .map(|(name, filter)| criteria_with(name, json!([filter])))
            .collect();
        step_with(json!(criteria))
    };
    let (lossy, down) = (loses_more_than(20), offline_now());
    let (is_down, loses_some, cannot_ping) = (Some(0), Some(1), None);
    for (criteria, replies, met, judged) in [
        (
            step(&[("lossy", &lossy), ("slow", &slow), ("down", &down)]),
            is_down,
            "down",
            vec!["slow", "down", "lossy (left out)"],
        ),
        (
            step(&[("down", &down), ("lossy", &lossy)]),
            is_down,
            "down",
            vec!["down", "lossy (left out)"],
        ),
        (
            step(&[("lossy", &lossy), ("down", &down)]),
            loses_some,
            "lossy",
            vec!["lossy", "down (left out)"],
        ),
        (
            step(&[("lossy", &lossy), ("down", &down)]),
            cannot_ping,
            "down",
            vec!["lossy", "down"],
        ),
        // Not for long enough yet: it has lost every packet all the same.
        (
            step(&[("lossy", &lossy), ("down for long", &offline_for_long)]),
            is_down,
            "lossy",
            vec!["down for long", "lossy"],
        ),
        // Nothing asks whether it is offline.
        (
            step(&[("lossy", &lossy), ("timed out", &timed_out)]),
            is_down,
            "lossy",
            vec!["lossy", "timed out (left out)"],
        ),
    ] {
        let monitor_steps =
            json!({ "value": { "monitorStepsInstanceArray": [{ "value": criteria }] } });
        let step = criteria.as_object().ok_or("a step")?;
        for monitor_type in ["Ping", "IP"] {
            let (reader, now) = (InMemoryMonitorSeriesReader::new(), Utc::now());
            let mut ctx = context_of(&reader, Uuid::new_v4(), &monitor_steps, now);
            ctx.monitor.monitor_type = monitor_type;
            let (verdict, summary) = judge_step_async(&ctx, step, &pinged(replies, now)).await?;
            let decides = verdict.first_met.map(|met| met.criteria_id);
            assert_eq!(decides.as_deref(), Some(met), "{monitor_type}: {judged:?}");
            let results = summary.criteria_results.iter().map(|result| {
                let name = result.criteria_id.as_deref().unwrap_or_default();
                let left_out = result.skipped == Some(true);
                format!("{name}{}", if left_out { " (left out)" } else { "" })
            });
            assert_eq!(results.collect::<Vec<_>>(), judged, "{monitor_type}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_filter_on_every_disk_is_judged_disk_by_disk() -> TestResult {
    judge_table(&InMemoryMonitorSeriesReader::new(), disks()).await
}

#[tokio::test]
async fn the_checks_kept_in_clickhouse_are_judged_the_same() -> TestResult {
    let (_db, client) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let reader = ClickHouseMonitorSeriesReader::new(client);
    let mut table = counted_checks();
    table.extend(compared_checks());
    table.extend(dns_answers());
    table.extend(pages());
    table.extend(measured_values());
    table.extend(disks());
    judge_table(&reader, table).await
}

/// Checks that say nothing of what their filter is on, while the checks before them do: of a
/// server whose agent went silent, of a device that was only pinged or that sent a trap.
/// `node_silent_checks.json` holds what Node's code made of each.
#[tokio::test]
async fn a_check_that_says_nothing_of_a_filter_is_judged_as_node_judges_it() -> TestResult {
    let node: Value = serde_json::from_str(include_str!(
        "../../../tests/fixtures/node_silent_checks.json"
    ))?;
    let now = node["now"]
        .as_i64()
        .and_then(DateTime::from_timestamp_millis)
        .ok_or("when Node judged them")?;
    let mut wrong = Vec::new();
    for case in node["cases"].as_array().ok_or("the checks")? {
        let monitor_type = case["monitorType"].as_str().ok_or("a type")?;
        let probe_id = (monitor_type != monitor_type::SERVER).then_some(PROBE_A);
        let reader = InMemoryMonitorSeriesReader::new();
        let monitor_id = Uuid::new_v4();
        if let Some(kept) = case["kept"].as_object() {
            let minutes = |at: usize| kept["minutesAgo"][at].as_i64().ok_or("a minute");
            let disk = kept.get("diskPath").and_then(Value::as_str);
            for minutes_ago in minutes(0)?..=minutes(1)? {
                reader.push(
                    monitor_id,
                    kept["metric"].as_str().ok_or("a metric")?,
                    SeriesSample {
                        time: now - ChronoDuration::minutes(minutes_ago),
                        value: kept["value"].as_f64().ok_or("a value")?,
                        probe_id: probe_id.map(|probe| probe.to_string()),
                    },
                    [
                        Some((MONITOR_STEP_ID_ATTRIBUTE, STEP)),
                        disk.map(|path| (DISK_PATH_ATTRIBUTE, path)),
                    ]
                    .into_iter()
                    .flatten()
                    .map(|(name, value)| (name.to_string(), value.to_string()))
                    .collect::<HashMap<_, _>>(),
                );
            }
        }
        let step = step_with(json!([criteria_with("criteria", json!([case["filter"]]))]));
        let monitor_steps =
            json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
        let mut ctx = context_of(&reader, monitor_id, &monitor_steps, now);
        ctx.monitor.monitor_type = monitor_type;
        ctx.probe_id = probe_id;
        let step = step.as_object().ok_or("a step")?;
        let (verdict, _) = judge_step_async(&ctx, step, &case["check"]).await?;
        if Some(verdict.first_met.is_some()) != case["met"].as_bool() {
            wrong.push(format!("{}: not {}", case["case"], case["met"]));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// The matches kept for a monitor: which filter, and whether it matched, oldest first.
async fn kept_matches(
    reader: &InMemoryMonitorSeriesReader,
    monitor_id: Uuid,
    filter: &Value,
    now: DateTime<Utc>,
) -> Result<Vec<bool>, Box<dyn Error + Send + Sync>> {
    let filter = filter.as_object().ok_or("a filter")?;
    let of_filter = [(
        CRITERIA_FILTER_KEY_ATTRIBUTE.to_string(),
        match_history_filter_key(STEP, filter),
    )];
    let kept = reader
        .read_window_samples(
            PROJECT,
            monitor_id,
            CRITERIA_FILTER_MATCH_METRIC_NAME,
            now - ChronoDuration::hours(1),
            now,
            None,
            &of_filter,
        )
        .await?;
    Ok(kept.iter().map(|check| check.value == 1.0).collect())
}

/// Node's `judgeMatchHistoryFilters` and `CriteriaFilterMatchHistory.record`: every filter that
/// keeps a history of its matches is judged on each check, so that its window has no holes.
#[tokio::test]
async fn whether_a_filter_matched_is_kept_on_every_check_that_is_made() -> TestResult {
    let reader = InMemoryMonitorSeriesReader::new();
    let monitor_id = Uuid::new_v4();
    let now = Utc::now().trunc_subsecs(0);
    let online = json!({ "checkOn": check_on::IS_ONLINE, "filterType": "True" });
    let says = |text: &str| with(says_error(count(AT_LEAST, 2)), "value", text);
    let mut recovers = criteria_with("not-reached", json!([says("error"), says("error")]));
    recovers["value"]["recoveryFilters"] = json!([says("ok")]);
    let mut disabled = criteria_with("disabled", json!([says("down")]));
    disabled["value"]["isEnabled"] = false.into();
    let on_this_check_alone = with(says("alone"), "evaluateOverTime", false);
    let step = step_with(json!([
        criteria_with("met-first", json!([online])),
        recovers,
        disabled,
        criteria_with("ordinary", json!([on_this_check_alone])),
    ]));
    let monitor_steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
    let ctx = context_of(&reader, monitor_id, &monitor_steps, now);
    let step = step.as_object().ok_or("a step")?;
    let response = json!({
        "isOnline": true,
        "responseBody": "error: down, not alone",
        "monitoredAt": now.to_rfc3339(),
    });

    // A check that is read back was kept when it was made.
    judge_step_async_read_only(&ctx, step, &response).await?;
    assert!(kept_matches(&reader, monitor_id, &says("error"), now)
        .await?
        .is_empty());

    let (verdict, _) = judge_step_async(&ctx, step, &response).await?;
    assert_eq!(
        verdict.first_met.map(|met| met.criteria_id).as_deref(),
        Some("met-first")
    );
    for (filter, kept) in [
        (says("error"), vec![true]),
        (says("ok"), vec![false]),
        (says("down"), vec![]),
        (says("alone"), vec![]),
    ] {
        assert_eq!(
            kept_matches(&reader, monitor_id, &filter, now).await?,
            kept,
            "{filter}"
        );
    }
    Ok(())
}

/// Issue #17813: a poll that did not read a port says neither that it is up nor that it is down.
/// It is no check of the filter's window, and what the filter opened stays open.
#[tokio::test]
async fn a_poll_that_did_not_read_a_port_is_no_check_of_it() -> TestResult {
    let now = Utc::now().trunc_subsecs(0);
    let is_down = |window: Option<Value>| {
        let filter = json!({
            "checkOn": extra_check_on::SNMP_INTERFACE_IS_DOWN, "filterType": "True",
            "snmpMonitorOptions": { "interfaceName": "Gi1/0/1" },
        });
        match window {
            Some(window) => judged_over(window, filter),
            None => filter,
        }
    };
    let port = |is_up: bool| {
        json!([{ "interfaceIndex": 1, "name": "Gi1/0/1", "isAdministrativelyUp": true,
                 "isOperationallyUp": is_up }])
    };
    let failed = json!({ "isOnline": true, "interfaceWalkFailure": "Request timed out" });
    for filter in [is_down(None), is_down(Some(count(AT_LEAST, 2)))] {
        for (walk, is_undecided, kept) in [
            (failed.clone(), true, vec![]),
            (json!({ "isOnline": false }), true, vec![]),
            (
                json!({ "isOnline": true, "interfaces": port(true) }),
                false,
                vec![false],
            ),
            (
                json!({ "isOnline": true, "interfaces": port(false) }),
                false,
                vec![true],
            ),
        ] {
            let reader = InMemoryMonitorSeriesReader::new();
            let monitor_id = Uuid::new_v4();
            let step = step_with(json!([criteria_with("port", json!([filter]))]));
            let steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
            let mut ctx = context_of(&reader, monitor_id, &steps, now);
            ctx.monitor.monitor_type = monitor_type::NETWORK_DEVICE;
            let check = json!({ "snmpResponse": walk, "monitoredAt": now.to_rfc3339() });
            let step = step.as_object().ok_or("a step")?;
            let (verdict, _) = judge_step_async(&ctx, step, &check).await?;
            let undecided = verdict.undecided_criteria_ids;
            assert_eq!(
                undecided.len(),
                usize::from(is_undecided),
                "{filter} {check}"
            );
            let matches = kept_matches(&reader, monitor_id, &filter, now).await?;
            let has_window = filter["evaluateOverTime"] == true;
            let kept = if has_window { kept } else { vec![] };
            assert_eq!(matches, kept, "{filter} {check}");
        }
    }
    Ok(())
}

/// A store that does not answer.
#[derive(Debug)]
struct SilentStore;

#[async_trait]
impl MonitorSeriesReader for SilentStore {
    async fn read_window_aggregate(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _percentile: Option<f64>,
        _extra_attributes: &[(String, String)],
    ) -> Result<WindowAggregate, String> {
        Err("it timed out".to_string())
    }

    async fn read_window_samples(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _metric_name: &str,
        _window_start: DateTime<Utc>,
        _window_end: DateTime<Utc>,
        _step_scope: Option<&MonitorStepSeriesScope>,
        _extra_attributes: &[(String, String)],
    ) -> Result<Vec<SeriesSample>, String> {
        Err("it timed out".to_string())
    }

    async fn record_match_history(
        &self,
        _project_id: Uuid,
        _monitor_id: Uuid,
        _probe_id: Option<Uuid>,
        _step_id: Option<&str>,
        _checks: &[(String, bool, DateTime<Utc>)],
    ) -> Result<(), String> {
        Err("it timed out".to_string())
    }
}

/// A window that could not be read says nothing of its filter, which is not met then
/// (`OverTimeEvaluation.isReadError`), whatever its If No Data setting is.
#[tokio::test]
async fn a_window_that_could_not_be_read_opens_nothing() -> TestResult {
    let unread = "could not be read, so";
    let slow_checks = r#"Response Time (in ms) Greater Than "500""#;
    let error_page = r#"Response Body Contains "error""#;
    let ten_minutes = "The checks of the last 10 minutes";
    let trigger = |kind: &str| no_data("Trigger", over(kind));
    for (filter, finding) in [
        (
            slow(trigger("Average")),
            format!("{ten_minutes} {unread} Response Time (in ms) was not judged over them."),
        ),
        (
            slow(trigger("All Values")),
            format!("{ten_minutes} {unread} Response Time (in ms) was not judged over them."),
        ),
        (
            slow(no_data("Trigger", count(AT_LEAST, 1))),
            format!("{ten_minutes} {unread} {slow_checks} was not counted over them."),
        ),
        (
            slow(trigger("Previous Check")),
            format!("The previous check {unread} Response Time (in ms) was not compared with it."),
        ),
        (
            another_answer(trigger("Previous Check")),
            format!("The previous check {unread} DNS Record Value was not compared with it."),
        ),
        (
            says_error(no_data("Trigger", count(AT_LEAST, 1))),
            format!("{ten_minutes} {unread} {error_page} was not counted over them."),
        ),
        (
            says_error(trigger("All Values")),
            format!("{ten_minutes} {unread} {error_page} was not judged over them."),
        ),
        (
            says_error(trigger("Previous Check")),
            format!("The previous check {unread} {error_page} was not compared with it."),
        ),
    ] {
        let judged_row = row("a store that does not answer", filter, "a0=1", NOT_MET, "");
        let judged = judge_row(&SilentStore, Uuid::new_v4(), &judged_row, Utc::now()).await?;
        assert_eq!(judged, (NOT_MET, finding));
    }
    Ok(())
}

/// What a check says on its own still counts when a window cannot be read: a site that is down
/// is reported by the criteria after the unread one. The unread one is said to be undecided
/// where only its window keeps it from being met.
#[tokio::test]
async fn a_criteria_is_judged_though_the_window_of_another_could_not_be_read() -> TestResult {
    let is_down = json!({ "checkOn": check_on::IS_ONLINE, "filterType": "False" });
    let slow_on_average = || slow(over("Average"));
    let any = |id: &str, filters: Value| {
        let mut criteria = criteria_with(id, filters);
        criteria["value"]["filterCondition"] = "Any".into();
        criteria
    };
    let step = step_with(json!([
        criteria_with("slow", json!([slow_on_average()])),
        any(
            "slow, or down for a while",
            json!([slow_on_average(), offline(over("All Values"))])
        ),
        criteria_with(
            "slow, and up",
            json!([
                slow_on_average(),
                { "checkOn": check_on::IS_ONLINE, "filterType": "True" },
            ])
        ),
        any("slow or down", json!([slow_on_average(), is_down])),
    ]));
    let monitor_steps = json!({ "value": { "monitorStepsInstanceArray": [{ "value": step }] } });
    let ctx = context_of(&SilentStore, Uuid::new_v4(), &monitor_steps, Utc::now());
    let step = step.as_object().ok_or("a step")?;

    let (verdict, _) = judge_step_async(&ctx, step, &json!({ "isOnline": false })).await?;
    let met = verdict.first_met.map(|met| met.criteria_id);
    assert_eq!(met.as_deref(), Some("slow or down"));
    assert_eq!(
        verdict.undecided_criteria_ids,
        ["slow", "slow, or down for a while"]
    );
    Ok(())
}
