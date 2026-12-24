//! OneUptime AI's tools that read continuous profiles, on a real ClickHouse server
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): what they
//! say of a window is what the Profiler's pages say of it.

use chrono::{DateTime, Duration, Utc};
use ou_ai::agentic::{ObservabilityToolExecutor, ReadDetails, ToolExecutionOutcome};
use ou_ai::{HttpClickHouseQueryClient, PgClickHouseToolExecutor, ToolCallerContext};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use ou_testkit::TestClickHouseDatabase;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TABLES: [&str; 3] = ["ProfileItemV3", "ProfileSampleItemV3", "ProfileStackV1"];

struct Tools {
    clickhouse: ClickHouseClient,
    executor: PgClickHouseToolExecutor,
    project: Uuid,
    now: DateTime<Utc>,
}

impl Tools {
    fn new(database: &TestClickHouseDatabase, clickhouse: ClickHouseClient) -> TestResult<Self> {
        let server = database.server();
        let reads = HttpClickHouseQueryClient::new(
            server.base_url.clone(),
            server.username.clone(),
            server.password.clone(),
            database.database(),
        )?;
        let project = Uuid::new_v4();
        let executor = PgClickHouseToolExecutor::new(
            // No profile tool reads it.
            PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?,
            Some(Arc::new(reads.with_native_client(clickhouse.clone()))),
            ToolCallerContext {
                project_id: project,
                user_id: None,
                ai_run_id: None,
                allow_mutations: false,
                shared_report_of: None,
            },
        );
        Ok(Self {
            clickhouse,
            executor,
            project,
            now: Utc::now(),
        })
    }

    /// Adds `count` samples of a profile of `profile_type`, taken `minutes_ago`. `frames` and
    /// `value` say in SQL what each holds by its `number`; every other one carries only the hash
    /// of its stack, which is stored once.
    async fn add(
        &self,
        [profile_type, frames, value]: [&str; 3],
        minutes_ago: i64,
        count: u64,
    ) -> TestResult {
        let project = self.project;
        let time = (self.now - Duration::minutes(minutes_ago)).timestamp_millis();
        let rows = format!("(SELECT number, {frames} AS frames FROM numbers({count}))");
        for statement in [
            format!(
                "INSERT INTO ProfileSampleItemV3 (_id, createdAt, projectId, primaryEntityId, \
                 profileId, time, retentionDate, stacktrace, stacktraceHash, frameTypes, value, \
                 profileType) \
                 SELECT toString(number), now(), '{project}', 'checkout', 'one', \
                 fromUnixTimestamp64Milli({time}), toDateTime('2099-01-01 00:00:00'), \
                 if(number % 2 = 0, frames, []), toString(cityHash64(frames)), \
                 arrayMap(frame -> 'js', frames), {value}, '{profile_type}' FROM {rows}"
            ),
            format!(
                "INSERT INTO ProfileStackV1 (projectId, stacktraceHash, stacktrace, retentionDate) \
                 SELECT DISTINCT '{project}', toString(cityHash64(frames)), frames, \
                 toDateTime('2099-01-01 00:00:00') FROM {rows}"
            ),
        ] {
            self.clickhouse.execute(&statement).await?;
        }
        Ok(())
    }

    async fn run(&self, tool: &str, arguments: Value) -> Result<ToolExecutionOutcome, String> {
        let arguments: Map<String, Value> = arguments.as_object().cloned().unwrap_or_default();
        self.executor
            .execute_observability_tool(&self.project.to_string(), tool, &arguments)
            .await
    }

    async fn ask(&self, tool: &str, arguments: Value) -> Result<Value, String> {
        let answer = self.run(tool, arguments).await?;
        serde_json::from_str(&answer.text).map_err(|error| format!("{tool}: {error}"))
    }

    /// The source and the table a person is shown of an answer.
    async fn shown(&self, tool: &str, arguments: Value) -> Result<ReadDetails, String> {
        let answer = self.run(tool, arguments).await?;
        answer.details.ok_or_else(|| format!("{tool}: no source"))
    }

    fn at(&self, minutes_ago: i64) -> String {
        (self.now - Duration::minutes(minutes_ago)).to_rfc3339()
    }
}

/// The functions of a list, each with the fields named.
fn listed(functions: &Value, fields: &[&str]) -> Vec<String> {
    let text = |function: &Value| {
        let fields = fields.iter().map(|field| match &function[*field] {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        });
        fields.collect::<Vec<_>>().join(" ")
    };
    functions
        .as_array()
        .into_iter()
        .flatten()
        .map(text)
        .collect()
}

/// 12,000 different stacks, more than are read: 10,000 of them hold 100,000 of the window's
/// 110,000.
#[tokio::test]
async fn a_share_is_one_of_every_sample_of_a_window() -> TestResult {
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let tools = Tools::new(&database, clickhouse)?;
    let below = "'busy@src/busy.ts:7', 'main@src/app.ts:1'";
    let frames = format!(
        "if(number < 10000, [concat('step', toString(number), '@src/steps.ts:1'), {below}], \
         [concat('step', toString(number), '@src/steps.ts:1'), 'rare@src/rare.ts:3', {below}])"
    );
    let samples = ["cpu", &frames, "if(number < 10000, 10, 5)"];
    tools.add(samples, 5, 12_000).await?;

    let list = tools.ask("get_profile_hotspots", json!({})).await?;
    assert_eq!(list["windowTotal"], 110_000);
    assert_eq!(list["windowSampleCount"], 12_000);
    assert_eq!(list["truncated"], true);
    assert_eq!(
        (&list["measures"], &list["unit"]),
        (&json!("CPU time"), &json!("nanoseconds"))
    );
    let note = list["note"].as_str().unwrap_or_default();
    assert!(
        note.contains("more distinct stacks than are read"),
        "{list}"
    );
    // 10 of 110,000, not of the 100,000 that were read.
    assert_eq!(list["hotspots"][0]["selfSharePct"], 0.01);

    let fields = ["totalValue", "sampleCount", "totalSharePct"];
    for (name, part, caller_share, is_truncated) in [
        // Its callers are those of the stacks that were read, and the answer says that.
        ("busy", "110000 12000 100.0", 90.91, true),
        ("rare", "10000 2000 9.09", 9.09, false),
    ] {
        let one = tools
            .ask("get_profile_function", json!({ "functionName": name }))
            .await?;
        assert_eq!(listed(&json!([one]), &fields), [part], "{name}");
        assert_eq!(one["callers"][0]["sharePct"], caller_share, "{name}");
        assert_eq!(one["truncated"], is_truncated, "{name}");
    }

    let change = json!({ "changeTime": tools.at(20) });
    let comparison = tools.ask("compare_profiles", change).await?;
    assert_eq!(comparison["afterWindow"]["totalValue"], 110_000);
    assert_eq!(comparison["afterWindow"]["sampleCount"], 12_000);
    assert_eq!(comparison["afterWindow"]["truncated"], true);
    Ok(())
}

/// A deploy moved every line by one, and the time went on being spent as before.
#[tokio::test]
async fn a_deploy_that_moves_every_line_changes_nothing() -> TestResult {
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let tools = Tools::new(&database, clickhouse)?;
    for (minutes_ago, [parse, handle]) in [(40, [12, 5]), (5, [13, 6])] {
        let frames = format!(
            "if(number % 4 < 2, ['parse@src/parse.ts:{parse}', 'handle@src/server.ts:{handle}'], \
             ['handle@src/server.ts:{handle}'])"
        );
        tools.add(["cpu", &frames, "10"], minutes_ago, 100).await?;
    }
    let change = json!({ "changeTime": tools.at(20) });
    let same = tools.ask("compare_profiles", change.clone()).await?;
    assert_eq!(same["beforeWindow"]["totalValue"], 1_000);
    assert_eq!(same["afterWindow"]["totalValue"], 1_000);
    for list in ["slower", "faster", "ownCodeGrowth"] {
        assert_eq!(same[list], json!([]), "{list}");
    }
    assert_eq!(same["note"], Value::Null);

    // The same function at the line it is at now, once.
    tools
        .add(["cpu", "['parse@src/parse.ts:14']", "20"], 5, 100)
        .await?;
    let slower = tools.ask("compare_profiles", change).await?;
    let fields = [
        "function",
        "line",
        "selfBeforePct",
        "selfAfterPct",
        "status",
    ];
    assert_eq!(
        listed(&slower["slower"], &fields),
        ["parse 14 50.0 83.33 slower"]
    );
    assert_eq!(
        listed(&slower["faster"], &fields),
        ["handle 6 50.0 16.67 faster"]
    );
    Ok(())
}

/// Nanoseconds and bytes are not added together: one kind of profile is read, CPU time where
/// none is named, and an answer says which.
#[tokio::test]
async fn a_window_is_read_by_one_kind_of_profile() -> TestResult {
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let tools = Tools::new(&database, clickhouse)?;
    for (profile_type, function, value) in [
        ("cpu", "parse", "10"),
        ("alloc_space", "copy", "1000000"),
        ("our_own_events", "publish", "1"),
    ] {
        let frames = format!("['{function}@src/{function}.ts:1']");
        tools.add([profile_type, &frames, value], 5, 60).await?;
    }
    let fields = ["function", "selfSharePct"];
    for (asked, measures, unit, listed_function) in [
        (json!({}), "CPU time", json!("nanoseconds"), "parse 100.0"),
        (
            json!({ "profileType": "cpu" }),
            "CPU time",
            json!("nanoseconds"),
            "parse 100.0",
        ),
        (
            json!({ "profileType": "allocations" }),
            "memory allocations",
            json!("bytes"),
            "copy 100.0",
        ),
        (
            json!({ "profileType": "our_own_events" }),
            "the \"our_own_events\" profile",
            Value::Null,
            "publish 100.0",
        ),
    ] {
        let list = tools.ask("get_profile_hotspots", asked.clone()).await?;
        assert_eq!(
            listed(&list["hotspots"], &fields),
            [listed_function],
            "{asked}"
        );
        assert_eq!(
            (&list["measures"], &list["unit"]),
            (&json!(measures), &unit),
            "{asked}"
        );
    }
    let one = tools
        .ask("get_profile_function", json!({ "functionName": "copy" }))
        .await?;
    assert_eq!(
        one["found"], false,
        "it allocates, and takes no CPU time: {one}"
    );
    Ok(())
}

/// Two files have a function of one name: what is said is of one of them, and which is said too.
/// Its own time is counted wherever it is the one that runs, also under a call of itself.
#[tokio::test]
async fn a_function_is_one_of_its_file() -> TestResult {
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let tools = Tools::new(&database, clickhouse)?;
    let main = "'main@src/app.ts:1'";
    for (frames, value) in [
        ("['walk@src/tree.ts:9', 'walk@src/tree.ts:4', ", "30"),
        ("['read@node:fs:3', 'walk@src/tree.ts:7', ", "10"),
        ("['walk@src/graph.ts:2', ", "5"),
    ] {
        let frames = format!("{frames}{main}]");
        tools.add(["cpu", &frames, value], 5, 2).await?;
    }
    let fields = [
        "fileName",
        "hottestLine",
        "selfValue",
        "totalValue",
        "ownValue",
        "sampleCount",
    ];
    for (asked, answer) in [
        (
            json!({ "functionName": "walk" }),
            "src/tree.ts 9 60 80 80 4",
        ),
        (
            json!({ "functionName": "walk", "fileName": "src/graph.ts" }),
            "src/graph.ts 2 10 10 10 2",
        ),
    ] {
        let one = tools.ask("get_profile_function", asked.clone()).await?;
        assert_eq!(listed(&json!([one]), &fields), [answer], "{asked}");
        assert_eq!(one["windowTotal"], 90, "{asked}");
        assert_eq!(listed(&one["callers"], &["function"]), ["main"], "{asked}");
    }
    let one = tools
        .ask("get_profile_function", json!({ "functionName": "walk" }))
        .await?;
    assert_eq!(
        listed(&one["callees"], &["function", "sharePct"]),
        ["read 22.22"]
    );
    Ok(())
}

/// Under an answer stand the window it was read of, which opens in the Profiler, and a table of
/// the functions.
#[tokio::test]
async fn what_was_read_is_shown_with_its_window() -> TestResult {
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let tools = Tools::new(&database, clickhouse)?;
    let at = |minutes_ago: i64| {
        let time = tools.now - Duration::minutes(minutes_ago);
        time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
    };
    let below = "'handle@src/server.ts:2'";
    for (frames, minutes_ago, count) in [
        (format!("['parse@src/parse.ts:1', {below}]"), 5, 90),
        (format!("[{below}]"), 5, 10),
        (format!("['parse@src/parse.ts:1', {below}]"), 45, 50),
        (format!("[{below}]"), 45, 50),
    ] {
        tools
            .add(["cpu", &frames, "10"], minutes_ago, count)
            .await?;
    }
    let [start, change, end] = [at(60), at(30), at(0)];

    let window = json!({ "startTime": change, "endTime": end });
    let hotspots = tools.shown("get_profile_hotspots", window.clone()).await?;
    let between = json!({ "start": { "moment": change }, "end": { "moment": end } });
    let page = json!({
        "type": "Profiles",
        "params": { "startTime": change, "endTime": end, "profileType": "cpu" },
    });
    assert_eq!(
        (hotspots.words, hotspots.target.as_ref()),
        (
            Some(
                json!({ "template": "Profile hotspots, {{start}} to {{end}}", "values": between })
            ),
            Some(&page)
        )
    );
    let table = hotspots.widget.unwrap_or_default();
    assert_eq!(table["title"], "Where the time goes");
    assert_eq!(
        table["data"]["rows"],
        json!([
            {
                "function": "parse",
                "file": "src/parse.ts",
                "code": "the application's own code",
                "self": "90%",
                "total": "90%",
            },
            {
                "function": "handle",
                "file": "src/server.ts",
                "code": "the application's own code",
                "self": "10%",
                "total": "100%",
            },
        ])
    );
    let said = &table["data"]["tableWords"]["description"];
    assert_eq!(said["template"], "{{kind}} · {{start}} to {{end}}");
    assert_eq!(said["values"]["kind"], json!({ "term": "CPU time" }));

    let windows = json!({
        "beforeStartTime": start,
        "beforeEndTime": change,
        "afterStartTime": change,
        "afterEndTime": end,
    });
    let comparison = tools.shown("compare_profiles", windows).await?;
    assert_eq!(
        comparison.words.unwrap_or_default()["template"],
        "Profile comparison, {{beforeStart}} to {{beforeEnd}} vs {{afterStart}} to {{afterEnd}}"
    );
    let table = comparison.widget.unwrap_or_default();
    assert_eq!(table["title"], "What got slower");
    assert_eq!(
        table["data"]["rows"],
        json!([{
            "function": "parse",
            "code": "the application's own code",
            "selfBefore": "50%",
            "selfAfter": "90%",
            "change": "+40.0 points",
        }])
    );

    let mut asked = window;
    asked["functionName"] = json!("parse");
    let function = tools.shown("get_profile_function", asked).await?;
    assert_eq!(
        function.words.unwrap_or_default()["template"],
        "Profile of {{function}}, {{start}} to {{end}}"
    );
    assert_eq!((function.target, function.widget), (Some(page), None));
    Ok(())
}

/// Two windows are compared over the same length, and what rests on few samples is said to.
#[tokio::test]
async fn a_comparison_says_what_it_rests_on() -> TestResult {
    let (database, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let tools = Tools::new(&database, clickhouse)?;
    let samples = ["cpu", "['parse@src/parse.ts:1']", "10"];
    tools.add(samples, 25, 60).await?;
    tools.add(samples, 5, 49).await?;

    // There are twenty minutes after the change, so twenty minutes before it are read.
    let change = json!({ "changeTime": tools.at(20), "windowMinutes": 60 });
    let few = tools.ask("compare_profiles", change).await?;
    assert_eq!(few["beforeWindow"]["sampleCount"], 60);
    assert_eq!(few["afterWindow"]["sampleCount"], 49);
    let length = |window: &Value| -> TestResult<Duration> {
        let time =
            |key: &str| DateTime::parse_from_rfc3339(window[key].as_str().unwrap_or_default());
        Ok(time("end")? - time("start")?)
    };
    assert_eq!(length(&few["beforeWindow"])?, length(&few["afterWindow"])?);
    assert_eq!(length(&few["beforeWindow"])?.num_minutes(), 20);
    let note = few["note"].as_str().unwrap_or_default();
    assert!(note.contains("too few samples"), "{few}");

    let tomorrow = json!({ "changeTime": tools.at(-24 * 60) });
    let refused = tools.ask("compare_profiles", tomorrow).await;
    assert!(refused.is_err_and(|error| error.contains("must be in the past")));
    Ok(())
}
