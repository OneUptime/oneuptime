//! The monitors that the import makes of the alert rules of Prometheus (#18345), judged minute by
//! minute. `for: 15m` is "every value" of the last fifteen minutes: a series that the expression
//! did not return at one of them, although its data was there, has not held for so long.

use super::{catalogue, monitor_over, TestError, TestResult};
use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use serde_json::{json, Value};
use uuid::Uuid;

/// A monitor for a rule with `for: 15m` whose expression compares by itself: the import makes a 1
/// of each series that it returns.
async fn rule(project: &Project, expression: &str) -> Result<Uuid, TestError> {
    let window = ("Past 15 Minutes", "All Values");
    let written = format!("({expression}) * 0 + 1");
    monitor_over(project, window, &written, 0.0, &[]).await
}

/// The cases that a rule has an alert open for.
async fn open_alerts(project: &Project, monitor: Uuid) -> Result<Vec<String>, TestError> {
    let open = sqlx::query_scalar(
        r#"SELECT alert."seriesLabels"->>'case' FROM "Alert" alert
           JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
           WHERE alert."monitorId" = $1 AND NOT state."isResolvedState"
           ORDER BY 1"#,
    );
    Ok(open.bind(monitor).fetch_all(&project.pool).await?)
}

/// A point of a gauge ten seconds before a minute of the test.
fn point(project: &Project, minute: i64, name: &str, attributes: Value, value: f64) -> Value {
    let at = project.now + ChronoDuration::minutes(minute) - ChronoDuration::seconds(10);
    let point = json!({
        "name": name, "metricPointType": "Gauge", "value": value, "attributes": attributes,
    });
    project.row(Uuid::nil(), "time", at, point)
}

/// Whether a minute of the test is one of those meant.
type IsMinute = fn(i64) -> bool;

/// Cases, and at which minutes of the test something is wrong with each.
const CASES: [(&str, IsMinute); 4] = [
    ("every third minute", |minute| {
        minute >= 0 && minute % 3 == 0
    }),
    ("one minute", |minute| minute == 0),
    ("seventeen minutes", |minute| (0..17).contains(&minute)),
    ("two minutes", |minute| (0..2).contains(&minute)),
];

/// Twenty minutes in which all is fine, and those in which something is wrong: there are more
/// errors then, one host has more load than the other, and no heartbeat was heard for five
/// minutes.
async fn send(project: &Project) -> TestResult {
    let metrics = ["alive", "errors", "heartbeat", "load"].map(|name| (name, "", false));
    catalogue(project, &metrics).await?;
    let mut rows = Vec::new();
    for (case, is_wrong) in CASES {
        for minute in -20..=17 {
            let much = if is_wrong(minute) { 9.0 } else { 1.0 };
            let of_case = json!({ "case": case });
            let of_host = |host: &str| json!({ "case": case, "host": host });
            rows.push(point(project, minute, "alive", of_case.clone(), 1.0));
            rows.push(point(project, minute, "errors", of_case.clone(), much));
            rows.push(point(project, minute, "load", of_host("busy"), much));
            rows.push(point(project, minute, "load", of_host("idle"), 5.0));
            // It is heard until five minutes later.
            if !(minute..minute + 5).any(is_wrong) {
                rows.push(point(project, minute, "heartbeat", of_case, 1.0));
            }
        }
    }
    project.insert("MetricItemV3", &rows).await
}

/// The alert of a series opens when the expression has returned it at every minute of `for:`, and
/// is over at the first minute at which it does not.
#[tokio::test]
async fn a_rule_opens_an_alert_for_what_holds_at_every_minute() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    send(&project).await?;
    // One that is heard of every five minutes is never missing for a minute out of three.
    let silences = ["one minute", "seventeen minutes", "two minutes"]
        .map(|case| format!(r#"absent(heartbeat{{case="{case}"}})"#));
    for expression in [
        "errors > 5",
        "alive == 1 and on (case) errors > 5",
        "alive unless on (case) errors <= 5",
        "topk by (case) (1, load) > 5",
        &silences.join(" or "),
    ] {
        let monitor = rule(&project, expression).await?;
        for (minute, open) in [
            (0, &[][..]),
            (1, &[]),
            (2, &[]),
            (3, &[]),
            (11, &[]),
            (13, &[]),
            (14, &["seventeen minutes"]),
            (16, &["seventeen minutes"]),
            (17, &[]),
        ] {
            let at = project.now + ChronoDuration::minutes(minute);
            project.judge(monitor, at).await?;
            let is_open = open_alerts(&project, monitor).await?;
            assert_eq!(is_open, open, "{expression} at minute {minute}");
        }
    }
    Ok(())
}

/// The log of the monitor says at which minute the expression did not return the series.
#[tokio::test]
async fn the_log_of_a_rule_says_when_it_did_not_hold() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    send(&project).await?;
    for (case, minute, last, earlier) in [
        (
            "one minute",
            0,
            -1,
            ", nor at 13 earlier times in the window",
        ),
        (
            "one minute",
            3,
            3,
            ", nor at 13 earlier times in the window",
        ),
        ("seventeen minutes", 13, -1, ""),
    ] {
        let monitor = rule(&project, &format!(r#"errors{{case="{case}"}} > 5"#)).await?;
        let at = project.now + ChronoDuration::minutes(minute);
        project.judge(monitor, at).await?;
        let log = project.log_of_check(monitor, at).await?;
        let last = project.now + ChronoDuration::minutes(last);
        let last = last.format("%Y-%m-%d %H:%M:%S");
        let expected = format!(
            "The expression did not return the series case={case} at {last} UTC{earlier}, although \
             its data was there."
        );
        assert_eq!(
            log.pointer("/evaluationSummary/criteriaResults/0/filters/0/message"),
            Some(&json!(expected)),
            "{case} at minute {minute}"
        );
    }
    Ok(())
}

/// Data that is late, comes less often than every minute or has a gap says nothing of the minutes
/// that it is missing at: the alert of such a series opens, and stays open.
#[tokio::test]
async fn a_rule_whose_data_is_missing_at_some_minutes_opens_its_alert() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    catalogue(&project, &[("errors", "", false)]).await?;
    let is_sent: [(&str, IsMinute, [i64; 3]); 3] = [
        ("every six minutes", |minute| minute % 6 == 0, [0, 1, 5]),
        ("seven minutes late", |minute| minute <= -7, [0, 1, 2]),
        ("a gap", |minute| !(1..9).contains(&minute), [0, 8, 10]),
    ];
    for (case, is_sent, checks) in is_sent {
        let sent = (-36..=10).filter(|minute| is_sent(*minute));
        let point = |minute| point(&project, minute, "errors", json!({ "case": case }), 9.0);
        let rows: Vec<Value> = sent.map(point).collect();
        project.insert("MetricItemV3", &rows).await?;

        let monitor = rule(&project, &format!(r#"errors{{case="{case}"}} > 5"#)).await?;
        for minute in checks {
            let at = project.now + ChronoDuration::minutes(minute);
            project.judge(monitor, at).await?;
            let open = open_alerts(&project, monitor).await?;
            assert_eq!(open, [case], "minute {minute}");
        }
    }
    Ok(())
}
