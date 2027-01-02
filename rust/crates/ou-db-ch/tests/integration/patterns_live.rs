//! Patterns that somebody wrote, as ClickHouse matches them.

use ou_db_ch::testing::{fresh_clickhouse_tables, logged_queries};
use ou_db_ch::{
    ClickHouseClient, ClickHouseError, ParamOptions, QuerySettings, Statement, StatementGenerator,
    MAX_PATTERN_CHARACTERS, MAX_WILDCARD_PATTERNS,
};
use ou_schema_ir::find_ch_table;
use serde_json::{json, Value};
use std::collections::BTreeSet;

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

/// Writes a log for each of `bodies`, named by its place among them.
async fn write_logs(client: &ClickHouseClient, bodies: &[&str]) -> TestResult {
    let rows = bodies.iter().enumerate().map(|(place, body)| {
        let row = json!({
            "_id": place.to_string(), "projectId": "p1", "primaryEntityId": "s1",
            "time": "2026-05-14 10:00:00", "body": body, "attributes": { "said": body },
            "attributeKeys": ["said"], "retentionDate": "2099-01-01 00:00:00",
        });
        format!("{row}\n")
    });
    client
        .insert_json_each_row_bytes("LogItemV3", rows.collect::<String>().as_bytes())
        .await?;
    Ok(())
}

/// The logs that a filter finds.
async fn found(client: &ClickHouseClient, filter: Value) -> Result<BTreeSet<String>, TestError> {
    let table = find_ch_table("LogItemV3").ok_or("no logs")?;
    let filter = filter.as_object().ok_or("no filter")?;
    let conditions = StatementGenerator::new(table, client.database());
    let mut statement = Statement::from_sql("SELECT _id FROM LogItemV3 WHERE projectId = 'p1'");
    statement.append(&conditions.to_where_statement(filter, None)?);
    let rows = client
        .query_statement_json_values(&statement, &QuerySettings::for_find())
        .await?;
    Ok(rows
        .iter()
        .filter_map(|row| row["_id"].as_str().map(ToString::to_string))
        .collect())
}

/// What is asked of several patterns at once is what is asked of each.
#[tokio::test]
async fn several_patterns_find_what_each_of_them_finds() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let bodies = [
        "", " ", "a", "A", "b", "ab", "AB", "aab", "abb", "a b", "a\nb", "\n", "a\n", "a\r\nb",
        "*", "?", "%", "_", "\\", "a*b", "a%b", "a_b", "a\\b", ".", "a.b", "[ab]", "(", ")", "a|b",
        "^a$", "{2}", "a{2}", "é", "É", "日本", "日", "a日b", "\0", "a\0b", "#", "a-b", "\\d", "1",
        "\t", "~", "`", "'", "\"", "/a/b", "//",
    ];
    write_logs(&client, &bodies).await?;
    let globs = [
        "", "*", "?", "??", "a", "a*", "*b", "a?b", "*a*b*", "**", "*?", "\\*", "\\?", "\\\\",
        "\\", "%", "_", "a%b", ".", "a.b", "[ab]", "(", "*)", "*|*", "^a$", "*{2}", "é", "É*",
        "日*", "*本", "a\nb", "*\n", "a\0b", "\0", "#*", "a-b", "\\d", "*'*", "/*/b",
    ];
    let filters = |operator: &str, globs: &[&str]| {
        let filter = json!({ "_type": operator, "value": globs });
        [
            json!({ "body": filter }),
            json!({ "attributes": { "said": filter } }),
        ]
    };
    let mut of_each = Vec::new();
    for glob in globs {
        let [of_body, of_attribute] = filters("Wildcard", &[glob]);
        let of_glob = found(&client, of_body).await?;
        assert_eq!(found(&client, of_attribute).await?, of_glob, "{glob:?}");
        of_each.push((glob, of_glob));
    }
    let everything = found(&client, json!({})).await?;
    assert_eq!(everything.len(), bodies.len());

    // Each with the next, and with the two after those.
    for count in [2, 4] {
        for several in of_each.windows(count) {
            let globs: Vec<&str> = several.iter().map(|(glob, _)| *glob).collect();
            let of_any: BTreeSet<String> =
                several.iter().flat_map(|(_, ids)| ids.clone()).collect();
            let of_none: BTreeSet<String> = everything.difference(&of_any).cloned().collect();
            for (operator, expected) in [("Wildcard", &of_any), ("NotWildcard", &of_none)] {
                for filter in filters(operator, &globs) {
                    assert_eq!(found(&client, filter.clone()).await?, *expected, "{filter}");
                }
            }
        }
    }
    Ok(())
}

/// Whatever is taken ClickHouse compiles: none of these fails on the row it is matched with.
#[tokio::test]
async fn the_longest_patterns_that_are_taken_are_matched() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    write_logs(&client, &["a log"]).await?;
    for character in ["?", "k", "\u{1f600}", "\0", "%"] {
        let longest = character.repeat(MAX_PATTERN_CHARACTERS);
        let each = character.repeat(MAX_PATTERN_CHARACTERS / MAX_WILDCARD_PATTERNS);
        let several = vec![each; MAX_WILDCARD_PATTERNS];
        for filter in [
            json!({ "_type": "Wildcard", "value": longest }),
            json!({ "_type": "Wildcard", "value": several }),
            json!({ "_type": "StartsWith", "value": longest }),
            json!({ "_type": "EndsWith", "value": longest }),
        ] {
            let filter = json!({ "body": filter });
            let of_filter = found(&client, filter).await?;
            assert!(of_filter.is_empty(), "{character:?}: {of_filter:?}");
        }
    }

    // A whole text has no such limit, nor one that is looked for anywhere.
    let text = "a long text \u{1f600}".repeat(5_000);
    write_logs(&client, &[text.as_str()]).await?;
    for filter in [
        json!({ "_type": "EqualTo", "value": text }),
        json!({ "_type": "Search", "value": text }),
        json!({ "_type": "Includes", "value": ["another", text] }),
    ] {
        let filter = json!({ "body": filter });
        assert_eq!(found(&client, filter).await?.len(), 1);
    }
    Ok(())
}

/// An index holds what the rows of every project say. It is asked for a whole value, which somebody
/// has to know, and not for part of one: whether a part of the table is read would tell how the
/// values of others begin.
#[tokio::test]
async fn an_index_is_asked_for_a_whole_value_and_not_for_part_of_one() -> TestResult {
    let tables = fresh_clickhouse_tables(&["ExceptionItemV3"]).await?;
    let (_db, client) = ou_testkit::or_skip!(tables);
    let row = json!({
        "_id": "e1", "projectId": "p1", "time": "2026-05-14 10:00:00", "release": "1.0",
        "environment": "test", "retentionDate": "2099-01-01 00:00:00",
    });
    client
        .insert_json_each_row_bytes("ExceptionItemV3", format!("{row}\n").as_bytes())
        .await?;

    let table = find_ch_table("ExceptionItemV3").ok_or("no exceptions")?;
    let generator = StatementGenerator::new(table, client.database());
    let is_whole = |value: &str| {
        [
            json!(value),
            json!({ "_type": "EqualTo", "value": value }),
            json!({ "_type": "Includes", "value": [value] }),
        ]
    };
    let is_part = |value: &str| {
        [
            json!({ "_type": "StartsWith", "value": value }),
            json!({ "_type": "EndsWith", "value": value }),
            json!({ "_type": "Search", "value": value }),
            json!({ "_type": "Wildcard", "value": [format!("{value}*")] }),
            json!({ "_type": "Wildcard", "value": [format!("{value}*"), format!("*{value}")] }),
            json!({ "_type": "GreaterThan", "value": value }),
            json!({ "_type": "GreaterThanOrEqual", "value": value }),
            json!({ "_type": "InBetween", "startValue": value, "endValue": "~" }),
            json!({ "_type": "MultiSearch", "value": value, "fields": ["release"] }),
        ]
    };
    let of_row = "1.0 and more";
    let filters = is_whole(of_row)
        .map(|filter| (filter, 0))
        .into_iter()
        .chain(is_part(of_row).map(|filter| (filter, 1)));
    let mut reads = Vec::new();
    for (place, (filter, rows)) in filters.enumerate() {
        let query = json!({ "projectId": "p1", "release": filter });
        let query = query.as_object().ok_or("no query")?;
        let mut statement = Statement::from_sql(format!(
            "SELECT {place} AS place FROM ExceptionItemV3 WHERE TRUE"
        ));
        statement.append(&generator.to_where_statement(query, None)?);
        let found = client
            .query_statement_json_values(&statement, &QuerySettings::for_find())
            .await?;
        assert!(found.is_empty(), "{filter}: {found:?}");
        reads.push((format!("SELECT {place} AS place "), filter, rows));
    }
    let logged = logged_queries(&client).await?;
    for (beginning, filter, rows) in reads {
        let read = logged
            .iter()
            .find(|read| read.query.starts_with(&beginning));
        assert_eq!(read.map(|read| read.rows), Some(rows), "{filter}");
    }
    Ok(())
}

/// OneUptime compiles some regular expressions that ClickHouse cannot. Whether one is refused may
/// not depend on the rows that there are: here are none.
#[tokio::test]
async fn a_pattern_that_clickhouse_cannot_compile_is_refused_before_a_row_is_read() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    for options in [ParamOptions::plain(), ParamOptions::keep_out_of_plan()] {
        let counted = |pattern: &str| {
            let mut statement = Statement::from_sql(
                "SELECT toUInt32(count()) AS logs FROM LogItemV3 WHERE match(body, ",
            );
            statement.push_regex_param(pattern, options);
            statement.push_sql(")");
            let client = client.clone();
            async move {
                client
                    .query_statement_json_values(&statement, &QuerySettings::interactive())
                    .await
            }
        };
        assert_eq!(counted("^a.*b$").await?, [json!({ "logs": 0 })]);
        for pattern in [r"\pL{600}", "a("] {
            let refused = counted(pattern).await;
            assert!(
                matches!(&refused, Err(ClickHouseError::BadQuery(said)) if said.contains("pattern")),
                "{pattern}: {refused:?}"
            );
        }
    }
    Ok(())
}

/// A chain of patterns is matched by RE2, one after another, and not by Hyperscan, which takes
/// none that is as large as these.
#[tokio::test]
async fn a_long_list_of_patterns_is_matched_one_by_one() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    write_logs(&client, &["a log"]).await?;
    let chain: Vec<String> = ('a'..='p')
        .map(|letter| format!("body ILIKE '%{letter}{}c%'", "_".repeat(100)))
        .collect();
    let sql = format!("SELECT count() FROM LogItemV3 WHERE {}", chain.join(" OR "));
    assert_eq!(client.execute(&sql).await?.trim(), "0");
    Ok(())
}
