//! What the Profiler answers of a window of profiles, on a real ClickHouse server
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): a function
//! is one, whatever lines it was sampled at, and a share is one of all the window's samples,
//! however many different stacks they are of.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};

use crate::common::{owner_headers, send_json, HeaderCallers, TEST_SERVICE_ID, TEST_TENANT_ID};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TABLES: [&str; 2] = ["ProfileSampleItemV3", "ProfileStackV1"];

struct Profiler {
    clickhouse: ClickHouseClient,
    router: Router,
    now: DateTime<Utc>,
}

impl Profiler {
    fn new(clickhouse: ClickHouseClient) -> Self {
        let router = analytics_router(Arc::new(AnalyticsApiState::new(
            clickhouse.clone(),
            Arc::new(HeaderCallers),
        )));
        Self {
            clickhouse,
            router,
            now: Utc::now(),
        }
    }

    /// Adds `count` samples of CPU time, taken `minutes_ago`. `frames` and `value` say in SQL
    /// what each holds by its `number`. Every other one carries only the hash of its stack, which
    /// is stored once: a server writes samples either way.
    async fn add(&self, minutes_ago: i64, count: u64, [frames, value]: [&str; 2]) -> TestResult {
        let time = (self.now - Duration::minutes(minutes_ago)).timestamp_millis();
        let samples = format!(
            "INSERT INTO ProfileSampleItemV3 (_id, createdAt, projectId, primaryEntityId, \
             primaryEntityType, profileId, time, retentionDate, stacktrace, stacktraceHash, \
             frameTypes, value, profileType) \
             SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', 'Service', \
             'one', fromUnixTimestamp64Milli({time}), toDateTime('2099-01-01 00:00:00'), \
             if(number % 2 = 0, frames, []), toString(cityHash64(frames)), \
             arrayMap(frame -> 'js', frames), {value}, 'cpu' \
             FROM (SELECT number, {frames} AS frames FROM numbers({count}))"
        );
        let stacks = format!(
            "INSERT INTO ProfileStackV1 (projectId, stacktraceHash, stacktrace, retentionDate) \
             SELECT DISTINCT '{TEST_TENANT_ID}', toString(cityHash64(frames)), frames, \
             toDateTime('2099-01-01 00:00:00') \
             FROM (SELECT number, {frames} AS frames FROM numbers({count}))"
        );
        self.clickhouse.execute(&samples).await?;
        self.clickhouse.execute(&stacks).await?;
        Ok(())
    }

    async fn ask(
        &self,
        route: &str,
        body: Value,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let path = format!("/telemetry/profiles/{route}");
        let headers = owner_headers();
        let (status, answer) =
            send_json(&self.router, Method::POST, &path, &headers, Some(body)).await?;
        Ok((status, serde_json::from_str(&answer)?))
    }

    async fn read(&self, route: &str, body: Value) -> Result<Value, Box<dyn std::error::Error>> {
        let (status, answer) = self.ask(route, body).await?;
        assert_eq!(status, StatusCode::OK, "{route}: {answer}");
        Ok(answer)
    }

    /// The window from `from` to `to` minutes ago, its two times named after `prefix`.
    fn window(&self, prefix: &str, from: i64, to: i64) -> Value {
        let at = |ago| (self.now - Duration::minutes(ago)).to_rfc3339();
        json!({ format!("{prefix}StartTime"): at(from), format!("{prefix}EndTime"): at(to) })
    }

    /// `asked` of the samples since an hour ago.
    fn last_hour(&self, mut asked: Value) -> Value {
        asked["startTime"] = json!((self.now - Duration::hours(1)).to_rfc3339());
        asked
    }

    /// The hour before a change `change` minutes ago and the time since, their times named after
    /// `before` and `after`, with `more` of a request.
    fn windows(&self, [before, after]: [&str; 2], change: i64, more: Value) -> Value {
        let mut body = self.window(before, change + 60, change);
        for part in [self.window(after, change - 1, -1), more] {
            for (key, value) in part.as_object().into_iter().flatten() {
                body[key] = value.clone();
            }
        }
        body
    }
}

/// A tree as `function:line figures (what it calls)`, `figures` being the fields of that name.
fn drawn(node: &Value, figures: [&str; 2]) -> String {
    let below: Vec<String> = node["children"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|child| drawn(child, figures))
        .collect();
    let below = match below.is_empty() {
        true => String::new(),
        false => format!(" ({})", below.join(", ")),
    };
    let [one, other] = figures.map(|figure| node[figure].to_string());
    let name = node["functionName"].as_str().unwrap_or_default();
    format!("{name}:{} {one}/{other}{below}", node["lineNumber"])
}

/// The functions of a list or a comparison with one of their figures.
fn listed(functions: &Value, figure: impl Fn(&Value) -> String) -> Vec<String> {
    functions
        .as_array()
        .into_iter()
        .flatten()
        .map(|function| {
            let name = function["functionName"].as_str().unwrap_or_default();
            format!("{name} {}", figure(function))
        })
        .collect()
}

/// A request's function is sampled at whatever line it is at: each caller holds it once, with the
/// line of its heaviest stack, in the graph, in the list and among the callees of another.
#[tokio::test]
async fn a_function_sampled_at_many_lines_is_one() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let profiler = Profiler::new(clickhouse);
    // Every stack has 2 samples: one with its frames, one with only its hash.
    for (frames, value) in [
        ("['parse@src/parse.ts:12', 'handle@src/server.ts:5', 'main@src/app.ts:1']", "30"),
        ("['parse@src/parse.ts:18', 'handle@src/server.ts:9', 'main@src/app.ts:2']", "15"),
        (
            "['read@node:fs:3', 'parse@src/parse.ts:14', 'handle@src/server.ts:5', 'main@src/app.ts:1']",
            "5",
        ),
    ] {
        profiler.add(5, 2, [frames, value]).await?;
    }

    let times = ["selfValue", "totalValue"];
    let graph = profiler
        .read("flamegraph", profiler.last_hour(json!({})))
        .await?;
    assert_eq!(
        drawn(&graph["flamegraph"], times),
        "(root):0 0/100 (main:1 0/100 (handle:5 0/100 (parse:12 90/100 (read:3 10/10))))"
    );
    assert_eq!(graph["truncated"], false);

    let list = profiler.read("function-list", json!({})).await?;
    assert_eq!(
        listed(&list["functions"], |part| format!(
            "{}/{} of {}",
            part["selfValue"], part["totalValue"], part["sampleCount"]
        )),
        [
            "parse 90/100 of 6",
            "read 10/10 of 2",
            "handle 0/100 of 6",
            "main 0/100 of 6"
        ]
    );
    assert_eq!(
        (&list["windowTotal"], &list["windowSampleCount"]),
        (&json!(100), &json!(6))
    );

    let of = json!({ "functionName": "handle", "fileName": "src/server.ts" });
    let panel = profiler
        .read("function-focus", profiler.last_hour(of))
        .await?;
    assert_eq!(panel["lineNumber"], 5);
    assert_eq!(
        drawn(&panel["callers"], times),
        "handle:0 0/100 (main:1 100/100)"
    );
    assert_eq!(
        drawn(&panel["callees"], times),
        "handle:0 0/100 (parse:12 90/100 (read:3 10/10))"
    );
    assert_eq!(panel["callees"]["fileName"], "src/server.ts");
    assert_eq!(panel["callees"]["frameType"], "js");
    Ok(())
}

/// A deploy moved every line by one and doubled the traffic. The same function is laid over itself
/// at the line it has now, and nothing got slower.
#[tokio::test]
async fn a_deploy_that_moves_every_line_changes_nothing() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let profiler = Profiler::new(clickhouse);
    for (minutes_ago, count, lines) in [(40, 60, [12, 5, 1]), (5, 120, [13, 6, 2])] {
        let [parse, handle, main] = lines;
        let below = format!("'handle@src/server.ts:{handle}', 'main@src/app.ts:{main}'");
        let frames =
            format!("if(number % 4 < 2, ['parse@src/parse.ts:{parse}', {below}], [{below}])");
        profiler.add(minutes_ago, count, [&frames, "10"]).await?;
    }

    let graph = profiler
        .read(
            "diff-flamegraph",
            profiler.windows(["baseline", "comparison"], 20, json!({})),
        )
        .await?;
    assert_eq!(
        drawn(
            &graph["diffFlamegraph"],
            ["baselineValue", "comparisonValue"]
        ),
        "(root):0 600/1200 (main:2 600/1200 (handle:6 600/1200 (parse:13 300/600)))"
    );

    let comparison = profiler
        .read(
            "function-comparison",
            profiler.windows(["before", "after"], 20, json!({})),
        )
        .await?;
    assert_eq!(comparison["isFooted"], true);
    assert_eq!(
        listed(&comparison["changes"], |change| format!(
            "{}:{} {} to {}",
            change["direction"],
            change["lineNumber"],
            change["before"]["totalShare"],
            change["after"]["totalShare"]
        )),
        [
            "handle \"same\":6 100.0 to 100.0",
            "parse \"same\":13 50.0 to 50.0",
            "main \"same\":2 100.0 to 100.0",
        ]
    );
    Ok(())
}

/// 12,000 different stacks, more than are read: 10,000 of them hold 100,000 of the window's
/// 110,000. The graph draws those, and what each function has is still a part of all.
#[tokio::test]
async fn a_share_is_one_of_every_sample_of_a_window() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let profiler = Profiler::new(clickhouse);
    let below = "'busy@src/busy.ts:7', 'main@src/app.ts:1'";
    let frames = format!(
        "if(number < 10000, [concat('step', toString(number), '@src/steps.ts:1'), {below}], \
         [concat('step', toString(number), '@src/steps.ts:1'), 'rare@src/rare.ts:3', {below}])"
    );
    profiler
        .add(5, 12_000, [&frames, "if(number < 10000, 10, 5)"])
        .await?;

    let graph = profiler
        .read("flamegraph", profiler.last_hour(json!({})))
        .await?;
    let root = &graph["flamegraph"];
    assert_eq!(graph["truncated"], true);
    assert_eq!(root["totalValue"], 110_000);
    let main = &root["children"][0];
    assert_eq!(
        (&main["functionName"], &main["totalValue"]),
        (&json!("main"), &json!(100_000))
    );
    let steps = main["children"][0]["children"].as_array().map(Vec::len);
    assert_eq!(steps, Some(10_000));

    let sorted = json!({ "sortBy": "totalValue", "limit": 1 });
    let list = profiler.read("function-list", sorted).await?;
    assert_eq!(list["truncated"], true);
    assert_eq!(list["windowTotal"], 110_000);
    assert_eq!(list["windowSampleCount"], 12_000);

    // What the panel says of a function is counted over every stack through it.
    for (name, file, total, samples, truncated) in [
        ("busy", "src/busy.ts", 110_000, 12_000, true),
        ("rare", "src/rare.ts", 10_000, 2_000, false),
        ("step11999", "src/steps.ts", 5, 1, false),
    ] {
        let of = json!({ "functionName": name, "fileName": file });
        let panel = profiler
            .read("function-focus", profiler.last_hour(of))
            .await?;
        assert_eq!(panel["totalValue"], total, "{name}");
        assert_eq!(panel["sampleCount"], samples, "{name}");
        assert_eq!(panel["windowTotal"], 110_000, "{name}");
        assert_eq!(panel["windowSampleCount"], 12_000, "{name}");
        assert_eq!(panel["truncated"], truncated, "{name}");
        assert_eq!(panel["callers"]["totalValue"], total, "{name}");
        assert_eq!(panel["callees"]["totalValue"], total, "{name}");
    }

    let graph = profiler
        .read(
            "diff-flamegraph",
            profiler.windows(["baseline", "comparison"], 20, json!({})),
        )
        .await?;
    assert_eq!(graph["truncated"], true);
    assert_eq!(graph["diffFlamegraph"]["comparisonValue"], 110_000);

    let services = json!({ "serviceIds": [TEST_SERVICE_ID] });
    let hot_spots = profiler.read("service-hot-spots", services).await?;
    assert_eq!(hot_spots["services"][0]["serviceId"], TEST_SERVICE_ID);
    assert_eq!(hot_spots["services"][0]["windowTotal"], 110_000);
    assert_eq!(hot_spots["services"][0]["truncated"], true);
    Ok(())
}

/// A function that calls itself is counted once a stack, with its self time wherever it is the one
/// that runs, and is told from another of its name by its file.
#[tokio::test]
async fn a_function_that_calls_itself_has_its_self_time() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let profiler = Profiler::new(clickhouse);
    for (frames, value) in [
        (
            "['walk@src/tree.ts:9', 'walk@src/tree.ts:9', 'main@src/app.ts:1']",
            "20",
        ),
        ("['walk@src/tree.ts:4', 'main@src/app.ts:1']", "5"),
        (
            "['read@node:fs:3', 'walk@src/tree.ts:7', 'main@src/app.ts:1']",
            "15",
        ),
        // Neither is it: one has another file, one no file, one a longer name.
        ("['walk@src/tree.ts.map:1', 'main@src/app.ts:1']", "1"),
        ("['walk', 'main@src/app.ts:1']", "2"),
        ("['walkAll@src/tree.ts:9', 'main@src/app.ts:1']", "4"),
    ] {
        profiler.add(5, 2, [frames, value]).await?;
    }
    let times = ["selfValue", "totalValue"];
    for (file, totals, callees) in [
        (
            json!("src/tree.ts"),
            [50, 80, 6],
            "walk:0 10/80 (walk:9 40/40, read:3 30/30)",
        ),
        (json!("src/tree.ts.map"), [2, 2, 2], "walk:0 2/2"),
        (json!(""), [4, 4, 2], "walk:0 4/4"),
        // Without one, every function of that name.
        (
            json!(null),
            [56, 86, 10],
            "walk:0 16/86 (walk:9 40/40, read:3 30/30)",
        ),
    ] {
        let of = json!({ "functionName": "walk", "fileName": file });
        let panel = profiler
            .read("function-focus", profiler.last_hour(of))
            .await?;
        let figures = ["selfValue", "totalValue", "sampleCount"].map(|key| panel[key].clone());
        assert_eq!(
            figures,
            totals.map(|figure| json!(figure)),
            "{file}: {panel}"
        );
        assert_eq!(drawn(&panel["callees"], times), callees, "{file}");
        assert_eq!(panel["windowTotal"], 94, "{file}");
    }

    Ok(())
}

/// What a route has to know is asked for and not made up: an answer about an hour that nobody
/// named looks like any other.
#[tokio::test]
async fn a_request_that_leaves_out_what_a_route_needs_is_refused() -> TestResult {
    let tables = ["ProfileItemV3", "ProfileSampleItemV3", "ProfileStackV1"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let profiler = Profiler::new(clickhouse);
    let samples = "Either profileId, startTime, or traceId must be provided";
    for (route, whole, needed) in [
        ("flamegraph", profiler.last_hour(json!({})), samples),
        (
            "function-focus",
            profiler.last_hour(json!({ "functionName": "main" })),
            samples,
        ),
        (
            "breakdown",
            json!({
                "startTime": "2026-05-01T10:00:00Z",
                "endTime": "2026-05-01T11:00:00Z",
                "breakdownBy": "service",
            }),
            "startTime, endTime, and breakdownBy are all required",
        ),
        (
            "diff-flamegraph",
            profiler.windows(["baseline", "comparison"], 20, json!({})),
            "baselineStartTime, baselineEndTime, comparisonStartTime, and comparisonEndTime are all required",
        ),
        (
            "function-comparison",
            profiler.windows(["before", "after"], 20, json!({})),
            "beforeStartTime, beforeEndTime, afterStartTime and afterEndTime are all required",
        ),
    ] {
        profiler.read(route, whole.clone()).await?;
        for key in whole.as_object().into_iter().flat_map(|fields| fields.keys()) {
            let refused_for = |value: Value| {
                let mut asked = whole.clone();
                asked[key] = value;
                profiler.ask(route, asked)
            };
            let needed = match key.as_str() {
                "functionName" => "functionName is required",
                _ => needed,
            };
            for left_out in [Value::Null, json!("")] {
                let (status, refused) = refused_for(left_out).await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{route} without {key}");
                assert!(refused.to_string().contains(needed), "{key}: {refused}");
            }
            if key.ends_with("Time") {
                let (status, refused) = refused_for(json!("an hour ago")).await?;
                assert_eq!(status, StatusCode::BAD_REQUEST, "{route} by {key}");
                let reason = format!("{key} is not a valid date");
                assert!(refused.to_string().contains(&reason), "{refused}");
            }
        }
    }
    // A profile or a trace has a time of its own, and a list of functions is one of the last hour.
    for named in ["profileId", "traceId"] {
        profiler.read("flamegraph", json!({ named: "one" })).await?;
    }
    profiler.read("function-list", json!({})).await?;
    let late = json!({ "startTime": "an hour ago" });
    let (status, _) = profiler.ask("function-list", late).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    Ok(())
}

/// The application's own function that all the time is spent under has none of its own: it is
/// named wherever functions are, after those that lead.
#[tokio::test]
async fn own_code_is_named_whatever_a_list_is_sorted_by() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let profiler = Profiler::new(clickhouse);
    let library = "concat('query', toString(number % 12), '@/app/node_modules/pg/client.js:1')";
    let main = "'main@/app/node_modules/express/index.js:1'";
    let before = format!("[{library}, {main}]");
    let after = format!("[{library}, 'parseOrder@src/orders.ts:4', {main}]");
    // `query0` takes the most and `query11` the least.
    let value = "120 - number % 12";
    profiler.add(40, 120, [&before, value]).await?;
    profiler.add(5, 120, [&after, value]).await?;

    let own = |part: &Value| part["ownValue"].to_string();
    let list = profiler
        .read("function-list", json!({ "limit": 2 }))
        .await?;
    let names = ["query0 0", "query1 0", "parseOrder 13740"];
    assert_eq!(listed(&list["functions"], own), names);

    let services = json!({ "serviceIds": [TEST_SERVICE_ID] });
    let hot_spots = profiler.read("service-hot-spots", services).await?;
    let functions = listed(&hot_spots["services"][0]["functions"], own);
    assert_eq!(functions.len(), 11);
    assert_eq!(
        functions.last().map(String::as_str),
        Some("parseOrder 13740")
    );

    let comparison = profiler
        .read(
            "function-comparison",
            profiler.windows(["before", "after"], 20, json!({ "limit": 1 })),
        )
        .await?;
    let changes = &comparison["changes"];
    assert_eq!(changes.as_array().map(Vec::len), Some(2), "{changes}");
    assert_eq!(changes[1]["functionName"], "parseOrder");
    assert_eq!(changes[1]["ownShareChange"], 100.0);
    // It is in one of the two windows only.
    assert_eq!(changes[1]["before"], Value::Null);
    assert_eq!(changes[1]["after"]["totalShare"], 100.0);
    Ok(())
}

/// Of 49 samples one more or less moves a share by two points: the page says that two such
/// windows are not to be compared.
#[tokio::test]
async fn a_window_of_few_samples_is_said_not_to_be_comparable() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let profiler = Profiler::new(clickhouse);
    let samples = ["['parse@src/parse.ts:1', 'main@src/app.ts:1']", "10"];
    profiler.add(40, 50, samples).await?;
    profiler.add(5, 49, samples).await?;
    let windows = profiler.windows(["before", "after"], 20, json!({}));
    let few = profiler
        .read("function-comparison", windows.clone())
        .await?;
    assert_eq!(few["isFooted"], false);
    assert_eq!(few["before"]["windowSampleCount"], 50);
    assert_eq!(few["after"]["windowSampleCount"], 49);

    profiler.add(5, 1, samples).await?;
    let enough = profiler.read("function-comparison", windows).await?;
    assert_eq!(enough["isFooted"], true);
    Ok(())
}
