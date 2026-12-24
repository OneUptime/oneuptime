//! The saved log, trace, metric and exception views, a saved funnel or retention table, a
//! dashboard playlist, and the one default AI agent.

use crate::support::{bad_data, refusal, Api, TestResult};
use http::{Method, StatusCode};
use ou_model_hooks::dashboard_playlist::{DASHBOARDS_SHAPE_PROBLEM, INTERVAL_PROBLEM};
use ou_model_hooks::rum_saved_views::problems;
use serde_json::{json, Value};
use uuid::Uuid;

/// The default ones of `table`, of `ids`.
async fn defaults(api: &Api, table: &str, ids: &[Uuid]) -> TestResult<Vec<bool>> {
    let mut held = Vec::new();
    for id in ids {
        held.push(api.saved(table, *id, "isDefault").await? == json!(true));
    }
    Ok(held)
}

/// What the Dashboard sends for a saved log view, with `more`.
fn log_view(more: Value) -> Value {
    let mut data =
        json!({ "name": "Errors", "query": {}, "columns": ["time", "body"], "pageSize": 100 });
    if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
        data.extend(more.clone());
    }
    data
}

/// The first view saved is the default; another takes the default when it is saved as it, or
/// made it; and another project's default stays.
#[tokio::test]
async fn a_project_has_one_default_view_of_each_kind() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let (elsewhere, _, its_session) = api.project_of_its_own("Elsewhere").await?;
    for (table, path, more) in [
        ("TraceSavedView", "trace-saved-view", json!({ "query": {} })),
        (
            "MetricSavedView",
            "metric-saved-view",
            json!({ "query": {} }),
        ),
        (
            "ExceptionSavedView",
            "exception-saved-view",
            json!({ "query": {} }),
        ),
        ("LogSavedView", "log-saved-view", log_view(json!({}))),
    ] {
        let view = |name: &str, extra: Value| {
            let mut data = json!({ "name": name });
            for part in [&more, &extra] {
                if let (Some(data), Some(part)) = (data.as_object_mut(), part.as_object()) {
                    data.extend(part.clone());
                }
            }
            data
        };
        let first = api.added(path, view("Errors", json!({}))).await?;
        let second = api.added(path, view("Slow", json!({}))).await?;
        assert_eq!(
            defaults(&api, table, &[first, second]).await?,
            [true, false],
            "{table}: the first is the default"
        );
        let (status, theirs) = api
            .ask_as(
                (elsewhere, &its_session),
                Method::POST,
                path,
                json!({ "data": view("Errors", json!({})) }),
            )
            .await?;
        assert_eq!(status, StatusCode::OK, "{theirs}");

        let third = api
            .added(path, view("Mine", json!({ "isDefault": true })))
            .await?;
        assert_eq!(
            defaults(&api, table, &[first, second, third]).await?,
            [false, false, true],
            "{table}: one saved as the default takes it"
        );
        let (status, answer) = api.edit(path, second, json!({ "isDefault": true })).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        // An edit of something else takes nothing.
        let (status, answer) = api.edit(path, third, json!({ "name": "Ours" })).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            defaults(&api, table, &[first, second, third]).await?,
            [false, true, false],
            "{table}: one made the default takes it"
        );
        // A refused create leaves the default where it was.
        let (status, _) = api.add(path, json!({ "isDefault": true })).await?;
        assert_ne!(status, StatusCode::OK, "{table}: a view without a name");
        assert_eq!(
            defaults(&api, table, &[second]).await?,
            [true],
            "{table}: the default stays after a refusal"
        );
        let their_defaults: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*) FROM "{table}" WHERE "projectId" = $1 AND "isDefault""#
        )))
        .bind(elsewhere)
        .fetch_one(&api.pool)
        .await?;
        assert_eq!(their_defaults, 1, "{table}: another project's stays");
    }
    Ok(())
}

/// A saved log view belongs to its page, and each page has a default of its own.
#[tokio::test]
async fn each_page_has_a_default_log_view_of_its_own() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let cluster = "kubernetes-cluster:7b3a4c2e-9f1d-4e8a-b5c6-1d2e3f4a5b6c";
    let logs = api.added("log-saved-view", log_view(json!({}))).await?;
    let on_cluster = api
        .added(
            "log-saved-view",
            log_view(json!({ "scope": format!(" {cluster} ") })),
        )
        .await?;
    assert_eq!(
        api.saved("LogSavedView", on_cluster, "scope").await?,
        json!(cluster)
    );
    assert_eq!(
        defaults(&api, "LogSavedView", &[logs, on_cluster]).await?,
        [true, true],
        "each is its page's first"
    );
    // Saved on the Logs page under its own name, and under none.
    for scope in ["explorer", "  "] {
        let view = api
            .added(
                "log-saved-view",
                log_view(json!({ "name": "Slow", "scope": scope, "isDefault": true })),
            )
            .await?;
        assert_eq!(api.saved("LogSavedView", view, "scope").await?, json!(null));
        assert_eq!(
            defaults(&api, "LogSavedView", &[logs, on_cluster, view]).await?,
            [false, true, true]
        );
    }
    Ok(())
}

/// The metrics Viewer and the Metric Explorer have a default view each (#20669). A view of no
/// type is the Viewer's.
#[tokio::test]
async fn each_metrics_page_has_a_default_view_of_its_own() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let (table, path) = ("MetricSavedView", "metric-saved-view");
    let view = |more: Value| {
        let mut data = json!({ "name": "Requests", "query": {} });
        if let (Some(data), Some(more)) = (data.as_object_mut(), more.as_object()) {
            data.extend(more.clone());
        }
        data
    };
    let explorer = json!({ "viewType": "explorer" });
    let unnamed = api.added(path, view(json!({}))).await?;
    let explored = api.added(path, view(explorer.clone())).await?;
    let listed = api.added(path, view(json!({ "viewType": "list" }))).await?;
    let explored_next = api.added(path, view(explorer.clone())).await?;
    let all = [unnamed, explored, listed, explored_next];
    assert_eq!(
        defaults(&api, table, &all).await?,
        [true, true, false, false],
        "each is its page's first"
    );

    // Made the default, saved as it, or moved to the other page as it: each takes the default
    // from the views of its own page alone.
    let make_default = json!({ "isDefault": true });
    for (changed, change, held) in [
        (listed, &make_default, [false, true, true, false]),
        (explored_next, &make_default, [false, false, true, true]),
        (unnamed, &make_default, [true, false, false, true]),
        (unnamed, &explorer, [true, false, false, false]),
        // Of a view that is no default, nothing is taken.
        (listed, &explorer, [true, false, false, false]),
    ] {
        let (status, answer) = api.edit(path, changed, change.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(defaults(&api, table, &all).await?, held, "{change}");
    }
    let saved_as_it = json!({ "viewType": "list", "isDefault": true });
    let viewers = api.added(path, view(saved_as_it)).await?;
    assert_eq!(
        defaults(&api, table, &[unnamed, viewers]).await?,
        [true, true]
    );
    Ok(())
}

/// A project runs on one default AI agent.
#[tokio::test]
async fn a_project_has_one_default_ai_agent() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let first = api.added("ai-agent", json!({ "name": "One" })).await?;
    let second = api.added("ai-agent", json!({ "name": "Two" })).await?;
    assert_eq!(
        defaults(&api, "AIAgent", &[first, second]).await?,
        [false, true]
    );
    let (status, answer) = api
        .edit("ai-agent", first, json!({ "isDefault": true }))
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        defaults(&api, "AIAgent", &[first, second]).await?,
        [true, false]
    );
    Ok(())
}

/// A funnel and a retention table are kept as the read routes take them, under a trimmed name,
/// and stay what they were saved as.
#[tokio::test]
async fn a_saved_funnel_is_kept_as_its_page_reads_it() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let application = api.rum_application().await?;
    let path = "rum-product-analytics-saved-view";
    let funnel = |name: &str, definition: Value| {
        json!({
            "name": name,
            "rumApplicationId": application,
            "viewType": "funnel",
            "definition": definition,
        })
    };
    let steps = json!([{ "kind": "session" }, { "kind": "page", "name": "/cart?x=1" }]);
    let saved = api
        .added(
            path,
            funnel("  Checkout ", json!({ "steps": steps, "colour": "red" })),
        )
        .await?;
    let table = "RumProductAnalyticsSavedView";
    assert_eq!(api.saved(table, saved, "name").await?, json!("Checkout"));
    let kept = json!({
        "steps": [{ "kind": "session", "name": "" }, { "kind": "page", "name": "/cart" }],
        "windowMs": 86_400_000,
        "filters": [],
    });
    assert_eq!(api.saved(table, saved, "definition").await?, kept);

    for (refused, problem) in [
        (funnel(" ", json!({ "steps": steps })), problems::NAME),
        (
            funnel("One step", json!({ "steps": [{ "kind": "session" }] })),
            problems::STEPS,
        ),
        (
            funnel(
                "An hour and a bit",
                json!({ "steps": steps, "windowMs": 4_000_000 }),
            ),
            problems::WINDOW,
        ),
    ] {
        let answer = api.add(path, refused).await?;
        assert_eq!(refusal(&answer), bad_data(problem), "{answer:?}");
    }

    // A rename is trimmed; a new definition is read as the funnel it is.
    let answer = api.edit(path, saved, json!({ "name": " Paid " })).await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(api.saved(table, saved, "name").await?, json!("Paid"));
    let answer = api
        .edit(
            path,
            saved,
            json!({ "definition": { "startEvent": { "kind": "session" } } }),
        )
        .await?;
    assert_eq!(refusal(&answer), bad_data(problems::STEPS), "{answer:?}");
    assert_eq!(api.saved(table, saved, "definition").await?, kept);
    Ok(())
}

/// An application keeps at most 100 saved funnels, and 100 saved retention tables.
#[tokio::test]
async fn an_application_keeps_a_hundred_saved_funnels() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let application = api.rum_application().await?;
    sqlx::query(
        r#"INSERT INTO "RumProductAnalyticsSavedView"
               ("_id", "version", "projectId", "rumApplicationId", "name", "viewType", "definition")
           SELECT gen_random_uuid(), 1, $1, $2, 'Funnel ' || n, 'funnel', '{}'::jsonb
           FROM generate_series(1, 100) AS n"#,
    )
    .bind(api.project)
    .bind(application)
    .execute(&api.pool)
    .await?;
    let steps = json!([{ "kind": "session" }, { "kind": "custom", "name": "paid" }]);
    let answer = api
        .add(
            "rum-product-analytics-saved-view",
            json!({
                "name": "One more",
                "rumApplicationId": application,
                "viewType": "funnel",
                "definition": { "steps": steps },
            }),
        )
        .await?;
    assert_eq!(refusal(&answer), bad_data(problems::TOO_MANY), "{answer:?}");
    api.added(
        "rum-product-analytics-saved-view",
        json!({
            "name": "The first of its kind",
            "rumApplicationId": application,
            "viewType": "retention",
            "definition": { "startEvent": { "kind": "session" }, "returnEvent": { "kind": "session" } },
        }),
    )
    .await?;
    Ok(())
}

/// A playlist that saves is one the player can play.
#[tokio::test]
async fn a_playlist_names_its_dashboards_and_how_long_each_is_shown() -> TestResult {
    let api = ou_testkit::or_skip!(Api::start().await?);
    let path = "dashboard-playlist";
    let dashboard = Uuid::new_v4();
    let list = json!([{ "dashboardId": dashboard }, { "dashboardId": dashboard }]);
    for (refused, problem) in [
        (
            json!({ "name": "Wall", "dashboards": "nope" }),
            DASHBOARDS_SHAPE_PROBLEM,
        ),
        (
            json!({ "name": "Wall", "dashboards": [dashboard] }),
            r#"Dashboard 1 of the list must be {"dashboardId": "<dashboard id>"}, with a dashboard's id."#,
        ),
        (
            json!({ "name": "Wall", "dashboards": list, "intervalInSeconds": 5 }),
            INTERVAL_PROBLEM,
        ),
    ] {
        let answer = api.add(path, refused).await?;
        assert_eq!(refusal(&answer), bad_data(problem), "{answer:?}");
    }
    let playlist = api
        .added(
            path,
            json!({ "name": "Wall", "dashboards": list.to_string(), "intervalInSeconds": 30 }),
        )
        .await?;
    assert_eq!(
        api.saved("DashboardPlaylist", playlist, "dashboards")
            .await?,
        list
    );
    let answer = api
        .edit(path, playlist, json!({ "intervalInSeconds": 100_000 }))
        .await?;
    assert_eq!(refusal(&answer), bad_data(INTERVAL_PROBLEM), "{answer:?}");
    let answer = api
        .edit(path, playlist, json!({ "dashboards": [] }))
        .await?;
    assert_eq!(answer.0, StatusCode::OK, "{answer:?}");
    assert_eq!(
        api.saved("DashboardPlaylist", playlist, "dashboards")
            .await?,
        json!([])
    );
    assert_eq!(
        api.saved("DashboardPlaylist", playlist, "intervalInSeconds")
            .await?,
        json!(30)
    );
    Ok(())
}
