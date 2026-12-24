//! An entry put on a record's list or taken off it (`addToList`, `removeFromList`) is checked and
//! told of as the whole list it leaves is (#17647).

use crate::support::{Answer, TestResult, World};
use http::{Method, StatusCode};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The Runners the variable `id` is for.
async fn runners_of(world: &World, id: Uuid) -> TestResult<BTreeSet<Uuid>> {
    let runners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "runnerId" FROM "RunbookVariableRunner" WHERE "runbookVariableId" = $1"#,
    )
    .bind(id)
    .fetch_all(&world.pool)
    .await?;
    Ok(runners.into_iter().collect())
}

#[tokio::test]
async fn a_secret_goes_to_the_kubernetes_agents_runner_neither_whole_nor_by_an_entry() -> TestResult
{
    let world = ou_testkit::or_skip!(World::new().await?);
    let runner = |name: &str| {
        json!({
            "projectId": world.project, "name": name, "slug": name, "description": "",
            "key": Uuid::new_v4(),
        })
    };
    let agent = world.row("Runner", runner("kubernetes-agent/prod")).await?;
    let builds = world.row("Runner", runner("builds")).await?;
    let deploys = world.row("Runner", runner("deploys")).await?;
    let author = world
        .member(&[
            "ProjectMember",
            "CreateRunbookSecret",
            "ReadRunbookSecret",
            "EditRunbookSecret",
        ])
        .await?;
    let secret = json!({ "data": {
        "projectId": world.project, "name": "KEY", "description": "", "isSecret": true,
        "secretValue": "s3cret", "runners": [builds],
    }});
    let created = world
        .ask(&author, Method::POST, "runbook-variable", secret)
        .await?;
    assert_eq!(created.status, StatusCode::OK, "{created:?}");
    let id = created.id()?;
    let path = format!("runbook-variable/{id}");

    for body in [
        json!({ "data": { "runners": [builds, agent] } }),
        json!({ "addToList": { "runners": [agent] } }),
    ] {
        let refused = world.ask(&author, Method::PUT, &path, body).await?;
        let said = refused.message();
        assert!(
            refused.status == StatusCode::BAD_REQUEST
                && said.starts_with("Runner \"kubernetes-agent/prod\" is the in-cluster Runner"),
            "{refused:?}"
        );
        assert_eq!(runners_of(&world, id).await?, BTreeSet::from([builds]));
    }

    let moved = json!({
        "addToList": { "runners": [deploys] }, "removeFromList": { "runners": [builds] },
    });
    let answer = world.ask(&author, Method::PUT, &path, moved).await?;
    assert_eq!(answer.status, StatusCode::OK, "{answer:?}");
    assert_eq!(runners_of(&world, id).await?, BTreeSet::from([deploys]));
    Ok(())
}

#[tokio::test]
async fn a_label_put_on_a_monitor_or_taken_off_by_its_entry_is_in_its_feed() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let (eu, us) = (world.label("eu").await?, world.label("us").await?);
    let status = json!({
        "projectId": world.project, "name": "Operational", "slug": "operational",
        "color": "#00ff00", "priority": 1,
    });
    let status = world.row("MonitorStatus", status).await?;
    let monitor = json!({
        "projectId": world.project, "name": "API", "slug": "api", "monitorType": "Manual",
        "currentMonitorStatusId": status,
    });
    let monitor = world.row("Monitor", monitor).await?;
    let editor = world.member(&["ProjectMember"]).await?;
    let path = format!("monitor/{monitor}");
    let changed = |body: Value| world.ask(&editor, Method::PUT, &path, body);
    let is_ok = |answer: Answer| assert_eq!(answer.status, StatusCode::OK, "{answer:?}");

    is_ok(changed(json!({ "data": { "labels": [eu] } })).await?);
    is_ok(changed(json!({ "addToList": { "labels": [us] } })).await?);
    is_ok(changed(json!({ "removeFromList": { "labels": [eu, us] } })).await?);
    let told: Vec<String> = sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "MonitorFeed"
        WHERE "monitorId" = $1 AND "monitorFeedEventType" = 'MonitorUpdated' ORDER BY "createdAt""#,
    )
    .bind(monitor)
    .fetch_all(&world.pool)
    .await?;
    let labels: Vec<&str> = told
        .iter()
        .filter_map(|entry| Some(entry.split_once("Labels**:")?.1.trim()))
        .collect();
    assert_eq!(
        labels,
        ["- eu", "- eu\n- us", "- All labels removed."],
        "{told:?}"
    );
    Ok(())
}
