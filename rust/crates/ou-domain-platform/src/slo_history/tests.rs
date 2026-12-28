//! The lines of an SLO's history against those Node's own `SloFeedMarkdown` writes for the same
//! rows (`node_slo_history.json`).

use super::*;
use crate::slo_feed::to_slo_feed_markdown;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn slo() -> MarkdownText {
    FeedMarkdown::as_markdown("[SLO Shop](https://oneuptime.test/dashboard/p/slos/s)")
}

fn row(value: &Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// What `line` says of each of Node's cases of `kind` is what Node says.
fn check(kind: &str, line: impl Fn(&Value) -> Option<Line>) -> TestResult {
    let node: Value = serde_json::from_str(include_str!("node_slo_history.json"))?;
    let cases = node[kind].as_array().ok_or("no such cases")?;
    assert!(!cases.is_empty(), "{kind}");
    for case in cases {
        let said = line(case).map_or(Value::Null, |line| {
            let (said, more) = to_slo_feed_markdown(&line.says);
            json!([said, more])
        });
        assert_eq!(said, case["says"], "{kind}: {case}");
    }
    Ok(())
}

/// What differs between the rows of `case`, of those of `columns` it holds.
fn changed(columns: &[Column], case: &Value) -> Vec<Change> {
    let (before, after) = (row(&case["before"]), row(&case["after"]));
    let held: Vec<Column> = columns
        .iter()
        .copied()
        .filter(|column| before.contains_key(column.name) || after.contains_key(column.name))
        .collect();
    changes(&held, &before, &after)
}

#[test]
fn every_change_of_an_slo_reads_as_node_writes_it() -> TestResult {
    let ada = FeedMarkdown::as_markdown("[Ada](https://oneuptime.test/dashboard/p/users/u)");
    check("created", |case| {
        let rules = case["rules"].as_array().into_iter().flatten().map(row);
        let by = (case["by"] == true).then_some(&ada);
        let rules: Vec<PgRow> = rules.collect();
        Some(created(&slo(), by, &row(&case["row"]), &rules))
    })?;
    check("updated", |case| {
        let changes = changed(&SLO_COLUMNS, case);
        (!changes.is_empty()).then(|| updated(&slo(), &changes))
    })?;
    check("enabled", |case| {
        let is_archived = case["isArchived"] == true;
        Some(switched(&slo(), case["isEnabled"] == true, is_archived))
    })?;
    check("archived", |case| {
        let is_enabled = case["isEnabled"] == true;
        Some(archived(&slo(), case["isArchived"] == true, is_enabled))
    })?;
    check("monitors", |case| {
        let names = case["names"].as_array().into_iter().flatten();
        let page = "https://oneuptime.test/dashboard/p/monitors/m";
        let monitors = names
            .filter_map(|name| Some((name.as_str()?.to_string(), page.to_string())))
            .collect();
        let were_added = case["change"] == "attached";
        Some(monitors_changed(&slo(), monitors, were_added))
    })
}

#[test]
fn every_change_of_a_burn_rate_rule_reads_as_node_writes_it() -> TestResult {
    check("ruleAdded", |case| {
        Some(rule_added(&slo(), &row(&case["row"])))
    })?;
    check("ruleRemoved", |case| {
        Some(rule_removed(&slo(), &row(&case["row"])))
    })?;
    check("ruleChanged", |case| {
        let changes = changed(&RULE_COLUMNS, case);
        let rule = row(&case["after"]);
        (!changes.is_empty()).then(|| rule_changed(&slo(), &rule, &changes))
    })
}
