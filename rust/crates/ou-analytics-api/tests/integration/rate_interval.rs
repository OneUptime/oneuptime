//! How long Grafana's `$__rate_interval` is over a project's own metrics (#22196), on a real
//! ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`), and what it costs to find that out.

use std::sync::{mpsc, Arc};
use std::time::Instant;

use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::scope::TelemetryReadScope;
use ou_analytics_api::AnalyticsApiState;
use ou_db_ch::testing::fresh_clickhouse_tables;
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::task::block_in_place;

use crate::common::{
    inlined_statement, ndjson, telemetry_row, HeaderCallers, MockClickHouse, TEST_SERVICE_ID,
    TEST_TENANT_ID, TIMED_OUT,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MINUTE: i64 = 60;
const HOUR: i64 = 60 * MINUTE;

const OTHER_PROJECT: &str = "11111111-1111-1111-1111-222222222222";

/// The service with this number. That of the others is [`TEST_SERVICE_ID`].
fn service(number: usize) -> String {
    format!("33333333-3333-4000-8000-0000000001{number:02}")
}

/// Everything a project's owner may read.
const ALL: TelemetryReadScope = TelemetryReadScope::unrestricted();

/// A series of the counter `name`, with `more` of a point's columns.
struct Series {
    name: &'static str,
    more: Value,
}

impl Series {
    fn of(name: &'static str) -> Self {
        Self {
            name,
            more: json!({}),
        }
    }

    fn with(mut self, column: &str, value: Value) -> Self {
        self.more[column] = value;
        self
    }

    /// Its points `ago` seconds before `now`.
    fn sent(&self, now: DateTime<Utc>, ago: impl IntoIterator<Item = i64>) -> Vec<Value> {
        let point = |ago: i64| {
            let mut row = telemetry_row(now - Duration::seconds(ago), self.more.clone());
            row["name"] = json!(self.name);
            row["metricPointType"] = json!("Sum");
            row["isMonotonic"] = json!(true);
            row["value"] = json!(HOUR - ago);
            if row["aggregationTemporality"].is_null() {
                row["aggregationTemporality"] = json!("Cumulative");
            }
            row
        };
        ago.into_iter().map(point).collect()
    }

    /// Its points of the last hour, one each `seconds`.
    fn each(&self, now: DateTime<Utc>, seconds: i64) -> Vec<Value> {
        // The first is on its way: none is as old as the moment it is asked about.
        self.sent(
            now,
            (1..HOUR).step_by(usize::try_from(seconds).unwrap_or(1)),
        )
    }
}

/// `query` as a chart of the last hour in `project` runs it, with a point each `step` seconds.
async fn filled_in(
    (state, project): (&Arc<AnalyticsApiState>, &str),
    scope: &TelemetryReadScope,
    query: &str,
    step: u64,
) -> String {
    let now = Utc::now();
    let hour = (now - Duration::hours(1), now);
    let filter = scope.to_service_filter(None, None);
    state
        .fill_in_grafana_macros(project, &filter, query, hour, step)
        .await
}

/// [`filled_in`] for a chart in the test project, once it is told how often its metrics are sent.
/// A chart waits a second for that: what a busy ClickHouse says later is there for the next one.
async fn filled(
    state: &Arc<AnalyticsApiState>,
    scope: &TelemetryReadScope,
    query: &str,
    step: u64,
) -> String {
    let mut filled = String::new();
    for _ in 0..30 {
        let asked = Instant::now();
        filled = filled_in((state, TEST_TENANT_ID), scope, query, step).await;
        if asked.elapsed().as_secs() < 1 {
            break;
        }
    }
    filled
}

/// The window holds four points of a metric, however often it is sent. One that is sent each 15
/// seconds has the window that Grafana gives it.
#[tokio::test]
async fn a_rate_interval_follows_how_often_a_metric_is_sent() -> TestResult {
    let tables = ["MetricItemV3"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let now = Utc::now();
    let mut points = Vec::new();
    for (name, seconds) in [
        ("each_5s", 5),
        ("each_15s", 15),
        ("each_30s", 30),
        ("each_minute", MINUTE),
        ("each_5m", 5 * MINUTE),
        // Its newest quarter of an hour has one point: the hour tells.
        ("each_14m", 14 * MINUTE),
    ] {
        points.extend(Series::of(name).each(now, seconds));
    }
    // A service that was started again, sent its last points early, and lost one.
    let restarted = [1, 61, 121, 128, 188, 308, 368];
    points.extend(Series::of("restarted").sent(now, restarted));
    // Too few to tell.
    points.extend(Series::of("new").sent(now, [1, 31, 61]));

    // A label tells the job that sends each minute from the one that does it four times as often.
    let of_job = |job: &str| Series::of("by_job").with("attributes", json!({ "team": job }));
    points.extend(of_job("fast").each(now, 15));
    points.extend(of_job("slow").each(now, MINUTE));

    // A delta is sent when there was something to count, which is seldom, but each point says
    // since when it was counted. One says it was counted since its service was started.
    let delta =
        |name: &'static str| Series::of(name).with("aggregationTemporality", json!("Delta"));
    for ago in [1, 241, 251, 1_201, 2_401, 3_001] {
        let start = (now - Duration::seconds(ago + 10)).timestamp_nanos_opt();
        let counted = delta("seldom_counted").with("startTimeUnixNano", json!(start));
        points.extend(counted.sent(now, [ago]));
    }
    let start = (now - Duration::hours(9)).timestamp_nanos_opt();
    let since_started = delta("since_started").with("startTimeUnixNano", json!(start));
    points.extend(since_started.each(now, 30));

    // Two metrics of four services: half of them send the first one each minute, and one of them
    // the second one each three.
    let by = |name: &'static str, number: usize| {
        Series::of(name).with("primaryEntityId", json!(service(number)))
    };
    for number in 0..4 {
        points.extend(by("half_slow", number).each(now, if number < 2 { 15 } else { MINUTE }));
        points.extend(by("one_slow", number).each(now, if number < 3 { 15 } else { 3 * MINUTE }));
    }
    // However many series a fast one has.
    for route in 0..20 {
        let of_route = by("half_slow", 0).with("attributes", json!({ "route": route.to_string() }));
        points.extend(of_route.each(now, 15));
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&points).as_bytes())
        .await?;
    let state = Arc::new(AnalyticsApiState::new(clickhouse, Arc::new(HeaderCallers)));

    for (query, step, told) in [
        ("rate(each_5s[$__rate_interval])", 15, "rate(each_5s[60s])"),
        (
            "rate(each_15s[$__rate_interval])",
            15,
            "rate(each_15s[60s])",
        ),
        (
            "rate(each_30s[$__rate_interval])",
            15,
            "rate(each_30s[120s])",
        ),
        (
            "rate(each_minute[$__rate_interval])",
            15,
            "rate(each_minute[240s])",
        ),
        (
            "rate(each_5m[${__rate_interval}])",
            15,
            "rate(each_5m[1200s])",
        ),
        (
            "rate(each_14m[$__rate_interval])",
            15,
            "rate(each_14m[3360s])",
        ),
        // One further back than a step.
        (
            "rate(each_15s[$__rate_interval])",
            300,
            "rate(each_15s[315s])",
        ),
        (
            "rate(each_minute[$__rate_interval])",
            300,
            "rate(each_minute[360s])",
        ),
        (
            "rate(restarted[$__rate_interval])",
            15,
            "rate(restarted[240s])",
        ),
        // As in Grafana, where nothing else is known.
        ("rate(new[$__rate_interval])", 15, "rate(new[60s])"),
        ("rate(nothing[$__rate_interval])", 15, "rate(nothing[60s])"),
        (
            "rate(nothing[$__rate_interval]) or rate(each_30s[$__rate_interval])",
            15,
            "rate(nothing[120s]) or rate(each_30s[120s])",
        ),
        // One window for a query: that of the slowest.
        (
            "rate(each_15s[$__rate_interval]) / rate(each_minute[$__rate_interval])",
            15,
            "rate(each_15s[240s]) / rate(each_minute[240s])",
        ),
        // Only what is read by ranges matters.
        (
            "rate(each_15s[$__rate_interval]) and each_5m",
            15,
            "rate(each_15s[60s]) and each_5m",
        ),
        (
            r#"rate(by_job{team="fast"}[$__rate_interval])"#,
            15,
            r#"rate(by_job{team="fast"}[60s])"#,
        ),
        (
            r#"rate({__name__="by_job", team!~"fast|quick"}[$__rate_interval])"#,
            15,
            r#"rate({__name__="by_job", team!~"fast|quick"}[240s])"#,
        ),
        (
            "rate(seldom_counted[$__rate_interval])",
            15,
            "rate(seldom_counted[60s])",
        ),
        (
            "rate(since_started[$__rate_interval])",
            15,
            "rate(since_started[120s])",
        ),
        (
            "sum(rate(half_slow[$__rate_interval]))",
            15,
            "sum(rate(half_slow[240s]))",
        ),
        // Four times what the others need, and not the twelve minutes that it needs itself.
        (
            "sum(rate(one_slow[$__rate_interval]))",
            15,
            "sum(rate(one_slow[240s]))",
        ),
        // The other macros are what they are in Grafana.
        (
            "increase(each_minute[$__range]) / $__rate_interval_ms * $__interval_ms",
            15,
            "increase(each_minute[3600s]) / 240000 * 15000",
        ),
        (
            "max_over_time(each_minute[$__interval])",
            15,
            "max_over_time(each_minute[15s])",
        ),
    ] {
        assert_eq!(filled(&state, &ALL, query, step).await, told);
    }

    // Whoever may read some of the services is told of those.
    let limited = |readable: Option<usize>, blocked: &[usize]| TelemetryReadScope {
        readable_ids: readable.map(|number| vec![service(number)]),
        blocked_ids: blocked.iter().map(|number| service(*number)).collect(),
    };
    for (scope, window) in [
        (limited(Some(0), &[]), "60s"),
        (limited(Some(3), &[]), "240s"),
        (limited(None, &[2, 3]), "60s"),
    ] {
        let told = filled(&state, &scope, "rate(half_slow[$__rate_interval])", 15).await;
        assert_eq!(told, format!("rate(half_slow[{window}])"), "{scope:?}");
    }
    Ok(())
}

/// What `seconds` is answered with where a statement asks how often points are sent.
fn seconds(seconds: u64) -> (u16, String) {
    (200, ndjson(&[json!({ "seconds": seconds })]))
}

/// What a look may cost is told in `read_limits.rs`.
#[tokio::test]
async fn how_often_a_metric_is_sent_is_looked_up_once_and_kept() -> TestResult {
    let mock = MockClickHouse::start(|_| seconds(30)).await?;
    let state = mock.state()?;
    for query in [
        "rate(requests[5m])",
        "avg_over_time(requests[$__interval]) + $__range_s",
        // What is wrong with it is told by its run.
        "rate(requests[$__rate_interval]",
        // Nothing of it is a range.
        "requests * $__rate_interval_ms",
        // What is measured of an incident is not sent again and again.
        r#"rate({__name__="oneuptime.incident.time-to-resolve"}[$__rate_interval])"#,
    ] {
        filled(&state, &ALL, query, 15).await;
        assert_eq!(mock.request_count(), 0, "{query}");
    }

    let query = r#"rate(requests{team="shop", zone!="eu"}[$__rate_interval])"#;
    let told = query.replace("$__rate_interval", "120s");
    assert_eq!(filled(&state, &ALL, query, 15).await, told);
    let requests = mock.requests.lock().clone();
    let [request] = requests.as_slice() else {
        return Err(format!("{} reads", requests.len()).into());
    };
    let statement = inlined_statement(request);
    let of_the_project = format!("projectId = '{TEST_TENANT_ID}'");
    for limit in [
        of_the_project.as_str(),
        " AND name IN [",
        " AND time >= ",
        " AND time < ",
        " AND retentionDate >= now()",
        "'shop'",
        "'eu'",
    ] {
        assert!(statement.contains(limit), "{limit} in {statement}");
    }

    // The next chart is told the same, however the matchers are sorted.
    let sorted = r#"irate(requests{zone!="eu", team="shop"}[$__rate_interval])"#;
    for query in [query, sorted] {
        let told = query.replace("$__rate_interval", "120s");
        assert_eq!(filled(&state, &ALL, query, 15).await, told);
    }
    assert_eq!(mock.request_count(), 1);

    // Other series are asked about on their own, and so are those that somebody else may read, and
    // those of the same name in another project.
    let one = TelemetryReadScope {
        readable_ids: Some(vec![TEST_SERVICE_ID.to_string()]),
        blocked_ids: Vec::new(),
    };
    filled(&state, &one, query, 15).await;
    assert_eq!(mock.request_count(), 2);
    filled(&state, &ALL, "rate(requests[$__rate_interval])", 15).await;
    assert_eq!(mock.request_count(), 3);
    mock.set_responder(|_| seconds(60));
    let told = query.replace("$__rate_interval", "240s");
    let elsewhere = (&state, OTHER_PROJECT);
    assert_eq!(filled_in(elsewhere, &ALL, query, 15).await, told);
    assert_eq!(mock.request_count(), 4);
    let of_the_other = format!("projectId = '{OTHER_PROJECT}'");
    let last = mock.last_request().unwrap_or_default();
    assert!(inlined_statement(&last).contains(&of_the_other), "{last}");

    // A query of many metrics asks about its first five, each once.
    let many: Vec<String> = ["a", "b", "a", "c", "d", "e", "f", "g"]
        .iter()
        .map(|name| format!("rate({name}[$__rate_interval])"))
        .collect();
    filled(&state, &ALL, &many.join(" + "), 15).await;
    assert_eq!(mock.request_count(), 9);
    Ok(())
}

/// Where metrics do not tell how often they are sent, or ClickHouse does not, a query is run with
/// the window that Grafana gives it.
#[tokio::test]
async fn a_rate_interval_is_as_in_grafana_where_nobody_knows_better() -> TestResult {
    const FAILED: &str = "Code: 241. DB::Exception: Memory limit (total) exceeded: would use \
                          9.32 GiB. (MEMORY_LIMIT_EXCEEDED) (version 26.7.38.18 (official build))";
    for (answer, reads) in [
        // Neither its newest points tell nor all those of the hour. That is asked again a minute
        // later, as what took too long is.
        (seconds(0), 2),
        ((408, TIMED_OUT.to_string()), 1),
        // The next chart asks again.
        ((500, FAILED.to_string()), 3),
    ] {
        let mock = MockClickHouse::start(move |_| answer.clone()).await?;
        let state = mock.state()?;
        for _ in 0..3 {
            let told = filled(&state, &ALL, "rate(requests[$__rate_interval])", 15).await;
            assert_eq!(told, "rate(requests[60s])");
        }
        assert_eq!(mock.request_count(), reads);
    }
    Ok(())
}

/// Somebody waits for a chart, so it does not wait for a ClickHouse that takes its time. What that
/// answers in the end is there for the next chart.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chart_does_not_wait_to_be_told_how_often_its_metric_is_sent() -> TestResult {
    let (let_it_answer, answer) = mpsc::channel::<()>();
    let answer = Mutex::new(answer);
    let mock = MockClickHouse::start(move |_| {
        let _ = block_in_place(|| answer.lock().recv());
        seconds(60)
    })
    .await?;
    let state = mock.state()?;
    let query = "rate(requests[$__rate_interval])";
    let told = filled_in((&state, TEST_TENANT_ID), &ALL, query, 15).await;
    assert_eq!(told, "rate(requests[60s])");
    let_it_answer.send(())?;
    assert_eq!(
        filled(&state, &ALL, query, 15).await,
        "rate(requests[240s])"
    );
    assert_eq!(mock.request_count(), 1);
    Ok(())
}
