//! Metric, log and trace recording rules write into one metric store: none takes an output metric
//! name another one of the project has, whichever kind it is of, and rules that shared one before
//! go on as they are (#18721).

use crate::support::{bad_data, refusal, Api, TestResult};
use http::StatusCode;
use ou_db_pg::{find_table, DbError, UpdateBy, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// The kinds of recording rule: the table, its path, and its name in a sentence.
const KINDS: [(&str, &str, &str); 3] = [
    (
        "MetricRecordingRule",
        "metric-recording-rule",
        "metric recording rule",
    ),
    (
        "LogRecordingRule",
        "log-recording-rule",
        "log recording rule",
    ),
    (
        "TraceRecordingRule",
        "trace-recording-rule",
        "trace recording rule",
    ),
];

fn rule(name: &str, metric: &str) -> Value {
    json!({ "name": name, "outputMetricName": metric, "isEnabled": true, "definition": {} })
}

/// The refusal of a name that `holder` has, a rule of `kind`.
fn taken(kind: &str, holder: &str, metric: &str) -> String {
    format!("The {kind} \"{holder}\" already has the output metric name {metric}. Give this rule another one, so that the numbers of the two rules do not mix.")
}

#[tokio::test]
async fn a_recording_rule_takes_no_name_another_one_has() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let mut rules = Vec::new();
    for (table, path, kind) in KINDS {
        let id = api
            .added(path, rule(kind, &format!("{table}.errors")))
            .await?;
        rules.push((table, path, kind, id));
    }
    // One that is off has its name too.
    let (_, metrics, kind, off) = rules.first().copied().ok_or("no rule")?;
    let answer = api
        .edit(metrics, off, json!({ "isEnabled": false }))
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{kind}: {answer:?}");

    for (_, path, kind, id) in &rules {
        for (table, _, holder, holder_id) in &rules {
            let metric = format!("{table}.errors");
            let refused = taken(holder, holder, &metric);
            // The store trims a name, so the check does.
            let answer = api
                .add(path, rule("Second", &format!(" {metric} ")))
                .await?;
            assert_eq!(refusal(&answer), bad_data(&refused), "a new {kind}");
            if id == holder_id {
                continue;
            }
            let answer = api
                .edit(path, *id, json!({ "outputMetricName": metric }))
                .await?;
            assert_eq!(refusal(&answer), bad_data(&refused), "a renamed {kind}");
        }
        // The store keeps capital letters: this is another metric.
        api.added(path, rule("Capitals", &format!("{path}.ERRORS")))
            .await?;
        api.added(path, rule("Small letters", &format!("{path}.errors")))
            .await?;
    }
    Ok(())
}

/// Two rules that shared a name before it was checked keep running and are edited in everything
/// else. Only switching one back on asks for a name of its own, while the other one runs.
#[tokio::test]
async fn recording_rules_that_share_a_name_go_on_and_can_be_edited() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let shared = "http.server.error_rate";
    for (table, path, kind) in KINDS {
        // The other rule is of the next kind.
        let (other_table, other_path, other_kind) = KINDS
            .into_iter()
            .cycle()
            .skip_while(|(name, _, _)| *name != table)
            .nth(1)
            .ok_or("there are three kinds")?;
        let mut mine = rule("Mine", shared);
        let id = api.written(table, mine.clone()).await?;
        let other = api.written(other_table, rule("Other", shared)).await?;

        // The form sends every field of the rule, the name and Enabled as they were.
        mine["name"] = json!("Mine, renamed");
        mine["description"] = json!("What it counts");
        let answer = api.edit(path, id, mine).await?;
        assert_eq!(answer.0, StatusCode::OK, "{kind}: {answer:?}");
        assert_eq!(api.saved(table, id, "name").await?, json!("Mine, renamed"));

        let on = json!({ "isEnabled": true });
        let off = json!({ "isEnabled": false });
        let answer = api.edit(path, id, off.clone()).await?;
        assert_eq!(answer.0, StatusCode::OK, "{kind}: {answer:?}");
        let refused = taken(other_kind, "Other", shared);
        let answer = api.edit(path, id, on.clone()).await?;
        assert_eq!(refusal(&answer), bad_data(&refused), "{kind}");
        assert_eq!(api.saved(table, id, "isEnabled").await?, json!(false));

        // With the other one off, or with a name of its own, it is switched on.
        let answer = api.edit(other_path, other, off).await?;
        assert_eq!(answer.0, StatusCode::OK, "{other_kind}: {answer:?}");
        let answer = api.edit(path, id, on.clone()).await?;
        assert_eq!(answer.0, StatusCode::OK, "{kind}: {answer:?}");
        let answer = api.edit(other_path, other, on).await?;
        let refused = taken(kind, "Mine, renamed", shared);
        assert_eq!(refusal(&answer), bad_data(&refused), "{other_kind}");
        let renamed =
            json!({ "outputMetricName": format!("{path}.of_its_own"), "isEnabled": true });
        let answer = api.edit(other_path, other, renamed).await?;
        assert_eq!(answer.0, StatusCode::OK, "{other_kind}: {answer:?}");
        for (path, id) in [(path, id), (other_path, other)] {
            let answer = api.remove(path, id).await?;
            assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
        }
    }
    Ok(())
}

/// One update of several rules, as a workflow sends it, gives no two of them one name and does
/// not switch on two that share one.
#[tokio::test]
async fn one_update_gives_no_two_recording_rules_one_name() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let table = find_table("TraceRecordingRule").ok_or("there are trace recording rules")?;
    for name in ["First", "Second"] {
        let mut rule = rule(name, "latency");
        rule["isEnabled"] = json!(false);
        api.written(table.table_name, rule).await?;
    }
    for (data, metric) in [
        (json!({ "outputMetricName": "duration" }), "duration"),
        (json!({ "isEnabled": true }), "latency"),
    ] {
        let every = Map::from_iter([("projectId".to_string(), json!(api.project))]);
        let data = data.as_object().cloned().unwrap_or_default();
        let answer = api
            .service
            .update_by(table, UpdateBy::new(every, data, api.as_owner()))
            .await;
        let Err(DbError::BadData(refused)) = answer else {
            return Err(format!("not refused: {answer:?}").into());
        };
        let either = ["First", "Second"].map(|name| taken("trace recording rule", name, metric));
        assert!(either.contains(&refused), "{refused}");
    }
    let saved: Vec<(String, bool)> = sqlx::query_as(
        r#"SELECT DISTINCT "outputMetricName", "isEnabled" FROM "TraceRecordingRule""#,
    )
    .fetch_all(&api.pool)
    .await?;
    assert_eq!(saved, [("latency".to_string(), false)]);
    Ok(())
}

/// Whoever may write rules of one kind only is told that the name is taken, not by which rule.
#[tokio::test]
async fn a_recording_rule_its_writer_may_not_read_is_not_named() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    api.added("log-recording-rule", rule("Not for them", "latency"))
        .await?;
    let mut props = api.as_owner();
    let may = ["Create", "Edit", "Read"]
        .map(|does| UserPermission::allow(format!("{does}ProjectMetricRecordingRule")));
    props.user_tenant_access_permission = HashMap::from([(
        api.project.to_string(),
        UserTenantAccessPermission {
            permissions: may.to_vec(),
            is_sso_sign_in_awaited: false,
        },
    )]);
    let table = find_table("MetricRecordingRule").ok_or("there are metric recording rules")?;
    let mut added = rule("Theirs", "latency");
    added["projectId"] = json!(api.project);
    let data = added.as_object().cloned().unwrap_or_default();
    let answer = api.service.create(table, data, &props, Vec::new()).await;
    let Err(DbError::BadData(refused)) = answer else {
        return Err(format!("not refused: {:?}", answer.map(|made| made.record)).into());
    };
    assert_eq!(refused, "Another recording rule of this project already has the output metric name latency. Give this rule another one, so that the numbers of the two rules do not mix.");
    Ok(())
}

/// The form shows the metric while the rule's name is typed; a rule made over the API writes the
/// same one (#18683).
#[tokio::test]
async fn a_rule_without_a_metric_name_writes_the_one_the_form_shows() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    for ((table, path, _), (name, metric)) in KINDS.into_iter().zip([
        ("Fréquence des erreurs", "frequence_des_erreurs"),
        ("错误率", "recording_rule"),
        ("Частота ошибок", "recording_rule_2"),
    ]) {
        let id = api
            .added(path, json!({ "name": name, "definition": {} }))
            .await?;
        assert_eq!(
            api.saved(table, id, "outputMetricName").await?,
            metric,
            "{name}"
        );
    }
    Ok(())
}
