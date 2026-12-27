//! A sample of a profile may come without the frames of its call stack, which `ProfileStackV1` then
//! holds once for all the samples of that stack (#12728). What filters, sorts, groups, counts or
//! aggregates samples by their frames answers the same for a project whose samples came with them,
//! as every sample did before, for one whose samples came without, and for one that has both.

use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    count_in_answer, AggregateRequest, AggregationInterval, AggregationType, ClickHouseClient,
    CompiledQuery, CountRequest, FindRequest, SortOrder, StatementGenerator, TopKConfig,
    TopKRankBy,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Map, Value};

type AnyError = Box<dyn std::error::Error>;
type TestResult = Result<(), AnyError>;

const TABLES: [&str; 2] = ["ProfileSampleItemV3", "ProfileStackV1"];

/// The projects: the first sent every sample with its frames, the second none, the third both.
const WITH_FRAMES: &str = "with-frames";
const PROJECTS: [&str; 3] = [WITH_FRAMES, "without-frames", "with-both"];

const CART: [&str; 2] = ["cart@shop.js:10", "main@shop.js:1"];
const PAY: [&str; 3] = ["charge@pay.js:7", "cart@shop.js:10", "main@shop.js:1"];
const IDLE: [&str; 1] = ["idle@loop.js:3"];

/// The samples of each project: id, time, value and frames. The last one was sent with none.
fn samples() -> [(&'static str, &'static str, u64, Vec<&'static str>); 6] {
    [
        ("s1", "2026-05-14 10:00:00", 10, CART.to_vec()),
        ("s2", "2026-05-14 10:01:00", 20, PAY.to_vec()),
        ("s3", "2026-05-14 10:02:00", 30, IDLE.to_vec()),
        ("s4", "2026-05-14 10:06:00", 40, CART.to_vec()),
        ("s5", "2026-05-14 10:11:00", 50, PAY.to_vec()),
        ("s6", "2026-05-14 10:12:00", 60, vec![]),
    ]
}

/// The rows of every project, and the stacks each of them has stored.
async fn write_samples(client: &ClickHouseClient) -> TestResult {
    let mut sent = String::new();
    let mut stacks = String::new();
    for project in PROJECTS {
        for (index, (id, time, value, frames)) in samples().into_iter().enumerate() {
            let has_frames = match project {
                WITH_FRAMES => true,
                "with-both" => index.is_multiple_of(2),
                _ => false,
            };
            let row = json!({
                "_id": id, "projectId": project, "primaryEntityId": "shop", "profileId": "cpu",
                "profileType": "cpu", "time": time, "value": value,
                "stacktrace": if has_frames { frames.clone() } else { vec![] },
                "stacktraceHash": frames.join("|"), "frameTypes": vec!["js"; frames.len()],
                "retentionDate": "2099-01-01 00:00:00", "createdAt": time,
            });
            sent.push_str(&format!("{row}\n"));
        }
        // Stored twice, as two servers that each saw the stack store it.
        for frames in [CART.to_vec(), PAY.to_vec(), IDLE.to_vec()]
            .iter()
            .cycle()
            .take(6)
        {
            let row = json!({
                "projectId": project, "stacktraceHash": frames.join("|"), "stacktrace": frames,
                "retentionDate": "2099-01-07 00:00:00",
            });
            stacks.push_str(&format!("{row}\n"));
        }
    }
    // Another project's stack of the same hash is not this one's.
    let foreign = json!({
        "projectId": "someone-else", "stacktraceHash": CART.join("|"),
        "stacktrace": ["foreign@other.js:1"], "retentionDate": "2099-01-07 00:00:00",
    });
    stacks.push_str(&format!("{foreign}\n"));
    client
        .insert_json_each_row_bytes("ProfileSampleItemV3", sent.as_bytes())
        .await?;
    client
        .insert_json_each_row_bytes("ProfileStackV1", stacks.as_bytes())
        .await?;
    Ok(())
}

fn generator(client: &ClickHouseClient) -> Result<StatementGenerator<'static>, AnyError> {
    let table = find_ch_table("ProfileSampleItemV3").ok_or("no table of samples")?;
    Ok(StatementGenerator::new(table, client.database()))
}

/// `filter` on the samples of `project`.
fn of_project(project: &str, filter: &Value) -> Result<Map<String, Value>, AnyError> {
    let mut query = filter.as_object().cloned().ok_or("a filter is an object")?;
    query.insert("projectId".to_string(), json!(project));
    Ok(query)
}

async fn answer(client: &ClickHouseClient, compiled: &CompiledQuery) -> Result<Value, AnyError> {
    let rows = client
        .query_statement_json_values(&compiled.statement, &compiled.settings)
        .await?;
    Ok(Value::Array(rows))
}

/// Holds what `ask` answers for each of the projects to `expected`.
macro_rules! answers_alike {
    ($what:expr, $expected:expr, |$project:ident| $ask:expr) => {
        let expected = $expected;
        for $project in PROJECTS {
            assert_eq!($ask, expected, "{}: {:?}", $project, $what);
        }
    };
}

/// Every operator a list of texts can be filtered with, alone and beside other conditions, and the
/// samples it finds.
fn filters() -> [(Value, &'static [&'static str]); 19] {
    let of_shop = json!({"_type": "Includes", "value": ["cart@shop.js:10"]});
    [
        (
            json!({"stacktrace": {"_type": "EqualTo", "value": "charge@pay.js:7"}}),
            &["s2", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "NotEqual", "value": "charge@pay.js:7"}}),
            &["s1", "s3", "s4", "s6"],
        ),
        (json!({"stacktrace": CART}), &["s1", "s4"]),
        (
            json!({"stacktrace": {"_type": "Includes", "value": ["idle@loop.js:3", "charge@pay.js:7"]}}),
            &["s2", "s3", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "IncludesAll", "value": ["main@shop.js:1", "cart@shop.js:10"]}}),
            &["s1", "s2", "s4", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "IncludesNone", "value": ["cart@shop.js:10"]}}),
            &["s3", "s6"],
        ),
        (json!({"stacktrace": {"_type": "IsNull"}}), &["s6"]),
        (
            json!({"stacktrace": {"_type": "NotNull"}}),
            &["s1", "s2", "s3", "s4", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "Search", "value": "CART@"}}),
            &["s1", "s2", "s4", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "StartsWith", "value": "idle"}}),
            &["s3"],
        ),
        (
            json!({"stacktrace": {"_type": "EndsWith", "value": "pay.js:7"}}),
            &["s2", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "NotContains", "value": "cart"}}),
            &["s3", "s6"],
        ),
        (
            json!({"stacktrace": {"_type": "Wildcard", "value": ["*@pay.js*"]}}),
            &["s2", "s5"],
        ),
        (
            json!({"stacktrace": {"_type": "NotWildcard", "value": ["*@pay.js*"]}}),
            &["s1", "s3", "s4", "s6"],
        ),
        (
            json!({"stacktrace": {"_type": "Includes", "value": ["foreign@other.js:1"]}}),
            &[],
        ),
        // Two on the same column, one beside other columns, and in alternatives.
        (
            json!({"stacktrace": [of_shop, {"_type": "NotContains", "value": "charge"}]}),
            &["s1", "s4"],
        ),
        (
            json!({
                "stacktrace": of_shop, "primaryEntityId": "shop", "value": {"_type": "GreaterThan", "value": 10},
                "time": {
                    "_type": "InBetween", "startValue": "2026-05-14T10:00:00.000Z",
                    "endValue": "2026-05-14T10:06:00.000Z",
                },
            }),
            &["s2", "s4"],
        ),
        (
            json!({"$or": [{"stacktrace": {"_type": "Includes", "value": IDLE}}, {"value": 10}]}),
            &["s1", "s3"],
        ),
        // One that does not ask for frames.
        (
            json!({"value": {"_type": "GreaterThanOrEqual", "value": 50}}),
            &["s5", "s6"],
        ),
    ]
}

/// A list, a count and whether there is any: of the same samples for each filter.
#[tokio::test]
async fn samples_are_found_by_frames_that_are_stored_apart() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    write_samples(&client).await?;
    let generator = generator(&client)?;
    for (filter, expected) in filters() {
        let ids: Vec<Value> = expected.iter().map(|id| json!({ "_id": id })).collect();
        answers_alike!(filter, Value::Array(ids.clone()), |project| {
            let found = generator.to_find_statement(&FindRequest {
                query: of_project(project, &filter)?,
                select: vec!["_id".to_string()],
                sort: vec![("time".to_string(), SortOrder::Asc)],
                limit: 100,
                ..FindRequest::default()
            })?;
            answer(&client, &found).await?
        });
        answers_alike!(filter, Some(expected.len() as u64), |project| {
            let count = generator.to_count_statement(&CountRequest {
                query: of_project(project, &filter)?,
                exact: true,
                ..CountRequest::default()
            })?;
            let rows = client
                .query_statement_json_values(&count.statement, &count.settings)
                .await?;
            count_in_answer(&rows)
        });
        answers_alike!(filter, !expected.is_empty(), |project| {
            let exists = generator.to_exists_statement(&of_project(project, &filter)?)?;
            answer(&client, &exists).await? != json!([])
        });
    }
    Ok(())
}

/// Pages of a list that is sorted or filtered by frames are the same ones, from the first to one
/// past the end.
#[tokio::test]
async fn pages_by_frames_are_the_same() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    write_samples(&client).await?;
    let generator = generator(&client)?;
    let by_frames = |direction| vec![("stacktrace".to_string(), direction)];
    let newest = vec![("time".to_string(), SortOrder::Desc)];
    let of_shop = json!({"stacktrace": {"_type": "Includes", "value": ["main@shop.js:1"]}});
    let pages: [(_, _, &[&str]); 4] = [
        (
            json!({}),
            by_frames(SortOrder::Asc),
            &["s6", "s1", "s4", "s2", "s5", "s3"],
        ),
        (
            json!({}),
            by_frames(SortOrder::Desc),
            &["s3", "s5", "s2", "s4", "s1", "s6"],
        ),
        (of_shop.clone(), newest.clone(), &["s5", "s4", "s2", "s1"]),
        (
            of_shop,
            by_frames(SortOrder::Desc),
            &["s5", "s2", "s4", "s1"],
        ),
    ];
    for (filter, sort, expected) in pages {
        for (skip, limit) in [(0, 2), (1, 2), (3, 2), (0, 100), (6, 2)] {
            let page: Vec<Value> = expected
                .iter()
                .skip(skip)
                .take(limit)
                .map(|id| json!({ "_id": id }))
                .collect();
            answers_alike!(
                (&filter, &sort, skip),
                Value::Array(page.clone()),
                |project| {
                    let found = generator.to_find_statement(&FindRequest {
                        query: of_project(project, &filter)?,
                        select: vec!["_id".to_string()],
                        sort: sort.clone(),
                        limit: limit as u32,
                        skip: skip as u64,
                        ..FindRequest::default()
                    })?;
                    answer(&client, &found).await?
                }
            );
        }
    }
    Ok(())
}

/// The groups of samples with the same frames, how many there are, and what a chart of each shows.
#[tokio::test]
async fn groups_by_frames_are_the_same() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    write_samples(&client).await?;
    let generator = generator(&client)?;
    let frames = || vec!["stacktrace".to_string()];

    let groups = json!([
        { "stacktrace": [] }, { "stacktrace": CART }, { "stacktrace": PAY }, { "stacktrace": IDLE }
    ]);
    answers_alike!("groups", groups, |project| {
        let found = generator.to_find_statement(&FindRequest {
            query: of_project(project, &json!({}))?,
            sort: vec![("stacktrace".to_string(), SortOrder::Asc)],
            group_by: frames(),
            limit: 100,
            ..FindRequest::default()
        })?;
        answer(&client, &found).await?
    });
    answers_alike!("how many groups", Some(4), |project| {
        let count = generator.to_count_statement(&CountRequest {
            query: of_project(project, &json!({}))?,
            group_by: frames(),
            exact: true,
        })?;
        let rows = client
            .query_statement_json_values(&count.statement, &count.settings)
            .await?;
        count_in_answer(&rows)
    });

    let all = json!({});
    let of_shop = json!({"stacktrace": {"_type": "Includes", "value": ["cart@shop.js:10"]}});
    // The newest first: the values of five minutes, or those of each stack by its first sample.
    let charts: [(&Value, AggregationType, &str, Chart, &[u64]); 6] = [
        (
            &of_shop,
            AggregationType::Sum,
            "value",
            Chart::FiveMinutes,
            &[50, 40, 30],
        ),
        (
            &of_shop,
            AggregationType::Max,
            "value",
            Chart::FiveMinutes,
            &[50, 40, 20],
        ),
        (
            &all,
            AggregationType::Count,
            "stacktrace",
            Chart::FiveMinutes,
            &[2, 1, 3],
        ),
        (
            &all,
            AggregationType::Sum,
            "value",
            Chart::Stacks(None),
            &[60, 30, 70, 50],
        ),
        (
            &of_shop,
            AggregationType::Avg,
            "value",
            Chart::Stacks(None),
            &[35, 25],
        ),
        (
            &all,
            AggregationType::Sum,
            "value",
            Chart::Stacks(Some(1)),
            &[60],
        ),
    ];
    for (filter, aggregation_type, column, chart, expected) in charts {
        let what = format!("{aggregation_type:?} of {column} as {chart:?}: {filter}");
        let mut answers = Vec::new();
        for project in PROJECTS {
            let compiled = generator.to_aggregate_statement(&AggregateRequest {
                query: of_project(project, filter)?,
                start_timestamp: "2026-05-14T10:00:00Z".parse()?,
                end_timestamp: "2026-05-14T10:15:00Z".parse()?,
                aggregation_type,
                aggregate_column_name: column.to_string(),
                aggregation_timestamp_column_name: "time".to_string(),
                aggregation_interval: Some(match chart {
                    Chart::FiveMinutes => AggregationInterval::FiveMinutes,
                    Chart::Stacks(_) => AggregationInterval::Total,
                }),
                timezone: None,
                group_by: match chart {
                    Chart::FiveMinutes => vec![],
                    Chart::Stacks(_) => frames(),
                },
                group_by_attribute_keys: vec![],
                include_sample_attributes: false,
                top_k: match chart {
                    Chart::Stacks(Some(count)) => Some(TopKConfig {
                        count,
                        rank_by: TopKRankBy::Max,
                    }),
                    _ => None,
                },
                sort: vec![],
                limit: 100,
                skip: 0,
            })?;
            let rows = client
                .query_statement_json_values(&compiled.statement, &compiled.settings)
                .await?;
            let values: Result<Vec<u64>, AnyError> =
                rows.iter().map(|row| number(&row[column])).collect();
            assert_eq!(values?, expected, "{project}: {what}");
            answers.push(rows);
        }
        // Each group is named by its frames.
        let named_alike = answers.iter().all(|rows| *rows == answers[0]);
        assert!(named_alike, "{what}: {answers:?}");
    }
    Ok(())
}

/// What an aggregate is charted by.
#[derive(Debug, Clone, Copy)]
enum Chart {
    FiveMinutes,
    /// Each stack, or only so many, those of the largest samples.
    Stacks(Option<u32>),
}

/// A whole number of an answer, which ClickHouse may quote or write as a fraction.
fn number(value: &Value) -> Result<u64, AnyError> {
    let number = match value {
        Value::String(text) => text.parse()?,
        other => other
            .as_f64()
            .ok_or_else(|| format!("no number: {other}"))?,
    };
    Ok(number as u64)
}

/// A read that does not ask for frames does not read the stacks, however many a project has.
#[tokio::test]
async fn only_a_read_that_asks_for_frames_reads_the_stacks() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&TABLES).await?);
    let generator = generator(&client)?;
    let find = |query: &Value, sort: &str, select: &str| {
        let request = FindRequest {
            query: of_project(WITH_FRAMES, query)?,
            select: vec![select.to_string()],
            sort: vec![(sort.to_string(), SortOrder::Desc)],
            limit: 10,
            ..FindRequest::default()
        };
        Ok::<_, AnyError>(generator.to_find_statement(&request)?.statement.sql)
    };
    let by_frames = json!({"stacktrace": {"_type": "NotNull"}});
    assert!(find(&by_frames, "time", "_id")?.contains("ProfileStackV1"));
    assert!(find(&json!({}), "stacktrace", "_id")?.contains("ProfileStackV1"));
    // Those of the rows a list shows are looked up by the list.
    assert!(!find(&json!({"value": 10}), "time", "stacktrace")?.contains("ProfileStackV1"));

    // The stacks' own column of that name is read as it is.
    let stacks = find_ch_table("ProfileStackV1").ok_or("no table of stacks")?;
    let count = StatementGenerator::new(stacks, client.database());
    let count = count.to_count_statement(&CountRequest {
        query: of_project(WITH_FRAMES, &by_frames)?,
        ..CountRequest::default()
    })?;
    assert!(!count.statement.sql.contains("JOIN"));

    // A project without samples has nothing to join.
    write_samples(&client).await?;
    let none = generator.to_count_statement(&CountRequest {
        query: of_project("empty", &json!({"stacktrace": {"_type": "IsNull"}}))?,
        ..CountRequest::default()
    })?;
    let rows = client
        .query_statement_json_values(&none.statement, &none.settings)
        .await?;
    assert_eq!(count_in_answer(&rows), Some(0));
    Ok(())
}
