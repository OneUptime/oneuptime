//! A read's conditions are worked out in the order they are written in, and what says whose rows
//! are read stands before all that a caller asks of them.

use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    append_attribute_filters, ClickHouseError, QuerySettings, Statement, StatementGenerator,
    BOUND_WATCHLIST_OP_TYPE, READ_SETTINGS,
};
use ou_schema_ir::{ch_tables, find_ch_table, ChColumnDescriptor};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The columns that `statement` names, in the order it names them in.
fn columns_of(statement: &Statement) -> Vec<&str> {
    let mut columns: Vec<&str> = statement
        .sql
        .match_indices(":Identifier}")
        .filter_map(|(end, _)| {
            let start = statement.sql[..end].rfind('{')? + 1;
            statement.params.get(&statement.sql[start..end])
        })
        .map(String::as_str)
        .collect();
    columns.dedup();
    columns
}

/// A filter that a caller may write on a column of this kind: a pattern where it takes one.
fn a_filter(column: &ChColumnDescriptor) -> Value {
    match column.column_type {
        "Object ID" => json!({ "_type": "Includes", "value": ["a", "b"] }),
        "Map(String, String)" => json!({ "key": { "_type": "StartsWith", "value": "a" } }),
        "Text" | "Array of Text" => json!({ "_type": "StartsWith", "value": "a" }),
        _ => json!({ "_type": "NotNull" }),
    }
}

#[test]
fn what_a_caller_may_read_is_asked_first_of_every_table() -> TestResult {
    for table in ch_tables() {
        let named = |is_wanted: fn(&ChColumnDescriptor) -> bool| -> Vec<&str> {
            let columns = table.columns().iter().filter(|column| is_wanted(column));
            columns.map(|column| column.key).collect()
        };
        let of_tenant = named(|column| column.is_tenant_id);
        let of_ids = named(|column| !column.is_tenant_id && column.column_type == "Object ID");

        // The project last, as where a scope was added to what somebody asked.
        let mut query: Map<String, Value> = table
            .columns()
            .iter()
            .filter(|column| !column.is_tenant_id)
            .map(|column| (column.key.to_string(), a_filter(column)))
            .collect();
        query.extend(of_tenant.iter().map(|key| (key.to_string(), json!("p1"))));
        let generator = StatementGenerator::new(table, "db");
        let conditions = generator.to_where_statement(&query, None)?;

        let asked = columns_of(&conditions);
        let (whose, others) = asked.split_at(of_tenant.len() + of_ids.len());
        assert_eq!(whose[..of_tenant.len()], of_tenant, "{}", table.table_name);
        for id in of_ids {
            assert!(whose.contains(&id), "{}: {asked:?}", table.table_name);
            assert!(!others.contains(&id), "{}: {asked:?}", table.table_name);
        }
    }
    Ok(())
}

/// Patterns may, and so may a search for a text that begins again within itself. Of the others, what
/// is read fastest is asked first.
#[test]
fn what_may_take_long_on_a_row_is_asked_last() -> TestResult {
    let table = find_ch_table("LogItemV3").ok_or("no logs")?;
    let query = json!({
        "body": [
            { "_type": "NotContains", "value": "=".repeat(80) },
            { "_type": "Search", "value": "disk" },
        ],
        "attributes": {
            "host": [{ "_type": "Wildcard", "value": ["web-*", "db-*"] }, { "_type": "EqualTo", "value": "h" }],
        },
        "severityNumber": { "_type": "GreaterThan", "value": 1 },
        "severityText": [
            { "_type": "Wildcard", "value": ["E*R", "W?RN"] },
            { "_type": "StartsWith", "value": "ER" },
            { "_type": "NotEqual", "value": "ERR" },
        ],
        "traceId": "t1",
        "primaryEntityId": { "_type": "Includes", "value": ["s1"] },
        "projectId": "p1",
    });
    let query = query.as_object().ok_or("no query")?;
    let conditions = StatementGenerator::new(table, "db").to_where_statement(query, None)?;
    assert_eq!(
        columns_of(&conditions),
        [
            "projectId",
            "primaryEntityId",
            "severityNumber",
            "severityText",
            "projectId",
            "traceId",
            "body",
            "projectId",
            "attributeKeys",
            "attributes",
            "severityText",
            "projectId",
            "body",
            "projectId",
            "attributes",
        ],
        "{}",
        conditions.sql
    );

    // The same of the filters that a route reads by themselves.
    let mut conditions = Statement::new();
    let attributes = json!({
        "a": { "_type": "NotContains", "value": "x" },
        "b": "1",
        "c": [{ "_type": "EndsWith", "value": "y" }, { "_type": "GreaterThan", "value": 2 }],
    });
    let attributes = attributes.as_object().ok_or("no attributes")?;
    append_attribute_filters(&mut conditions, attributes, |_| Ok(()))?;
    let first_pattern = conditions.sql.find("ILIKE").ok_or("no pattern")?;
    let last_number = conditions.sql.rfind("toFloat64OrNull").ok_or("no number")?;
    let last_value = conditions.sql.rfind("v = ").ok_or("no value")?;
    assert!(
        last_number.max(last_value) < first_pattern,
        "{}",
        conditions.sql
    );
    Ok(())
}

/// A detection rule reads what arrived in the last minutes, of a day of events.
#[test]
fn when_an_event_arrived_is_asked_before_what_it_says() -> TestResult {
    let table = find_ch_table("SecurityEventItemV1").ok_or("no security events")?;
    let query = json!({
        "message": { "_type": "Search", "value": "disk" },
        "attributes": { "host": "web-1" },
        "securityEventArrival": {
            "arrivedAfter": "2026-05-01T00:00:00Z", "arrivedUntil": "2026-05-01T01:00:00Z",
        },
        "projectId": "p1",
    });
    let query = query.as_object().ok_or("no query")?;
    let conditions = StatementGenerator::new(table, "db").to_where_statement(query, None)?;
    let asked = columns_of(&conditions);
    let of_arrival = asked.iter().rposition(|column| *column == "createdAt");
    let of_text = asked.iter().position(|column| *column == "message");
    assert!(
        of_arrival.is_some() && of_arrival < of_text,
        "{}",
        conditions.sql
    );
    Ok(())
}

/// The ClickHouse that OneUptime comes with reads with the settings that keep the order, and one
/// that does not know a setting says so by the code that OneUptime goes by.
#[tokio::test]
async fn a_read_is_told_to_keep_to_the_order_of_its_conditions() -> TestResult {
    let (db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let names = READ_SETTINGS
        .map(|(name, _)| format!("'{name}'"))
        .join(", ");
    let read_with = format!(
        "SELECT name, value FROM system.settings WHERE name IN ({names}) AND NOT is_obsolete \
         ORDER BY name"
    );
    let mut asked = READ_SETTINGS.map(|(name, value)| json!({ "name": name, "value": value }));
    asked.sort_by_key(|setting| setting["name"].to_string());
    assert_eq!(client.query_json_rows::<Value>(&read_with).await?, asked);

    let server = db.server();
    let refusal = reqwest::Client::new()
        .post(&server.base_url)
        .query(&[("keeps_to_the_order", "1")])
        .header("X-ClickHouse-User", &server.username)
        .header("X-ClickHouse-Key", &server.password)
        .body("SELECT 1")
        .send()
        .await?;
    let code = refusal.headers().get("X-ClickHouse-Exception-Code");
    assert_eq!(code.ok_or("no code")?, "115");
    Ok(())
}

/// ClickHouse sorts the conditions of a read by what it takes to read their columns, when it is
/// left to: the project's then comes last, as the rows are sorted by it.
#[tokio::test]
async fn a_condition_is_worked_out_on_the_rows_that_those_before_it_leave() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let row = |project: &str, severity: &str| {
        let row = json!({
            "_id": project, "projectId": project, "primaryEntityId": "s1",
            "time": "2026-05-14 10:00:00", "severityText": severity,
            "retentionDate": "2099-01-01 00:00:00",
        });
        format!("{row}\n")
    };
    let of_two_projects = [row("p1", "INFO"), row("p2", "ERROR")].concat();
    client
        .insert_json_each_row_bytes("LogItemV3", of_two_projects.as_bytes())
        .await?;

    let of_project = |project: &str| {
        format!(
            "SELECT count() AS logs FROM LogItemV3 WHERE projectId = '{project}' \
             AND throwIf(severityText = 'ERROR', 'worked out on an error') = 0"
        )
    };
    let ours = of_project("p1");
    let answers = [
        client.execute(&ours).await?,
        client
            .execute_statement(&Statement::from_sql(ours), &QuerySettings::interactive())
            .await?,
    ];
    assert_eq!(answers.map(|answer| answer.trim().to_string()), ["1", "1"]);
    let theirs = client.execute(&of_project("p2")).await;
    let said = theirs.err().ok_or("no error was found")?.to_string();
    assert!(said.contains("worked out on an error"), "{said}");
    Ok(())
}

/// Of a column with few values ClickHouse keeps a list, and of some columns an index. Both say what
/// the rows of every project hold, so a pattern is held to neither.
#[tokio::test]
async fn a_pattern_is_worked_out_on_no_list_of_a_columns_values() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    // Between the two, as the rows are sorted, there may be one of `p2`: it is looked for there.
    let rows = ["p1", "p3"].map(|project| {
        let row = json!({
            "_id": project, "projectId": project, "primaryEntityId": "s1",
            "time": "2026-05-14 10:00:00", "severityText": "ERROR",
            "retentionDate": "2099-01-01 00:00:00",
        });
        format!("{row}\n")
    });
    client
        .insert_json_each_row_bytes("LogItemV3", rows.concat().as_bytes())
        .await?;

    let table = find_ch_table("LogItemV3").ok_or("no logs")?;
    let settings = QuerySettings::interactive();
    for filter in [
        json!({ "_type": "StartsWith", "value": "marker" }),
        json!({ "_type": "NotContains", "value": "marker" }),
        json!({ "_type": "Wildcard", "value": "marker*" }),
        json!({ "_type": "NotWildcard", "value": ["marker?"] }),
    ] {
        let mut answers = Vec::new();
        for project in ["p2", "p3"] {
            let query = json!({ "projectId": project, "severityText": filter });
            let query = query.as_object().ok_or("no query")?;
            // Of a column that no projection has, which would answer without the index.
            let mut statement = Statement::from_sql("SELECT count(body) FROM LogItemV3 WHERE TRUE");
            statement
                .append(&StatementGenerator::new(table, "db").to_where_statement(query, None)?);
            // One that ClickHouse refuses when it comes to a text that is to match it.
            let patterns = statement.params.values_mut();
            for pattern in patterns.filter(|value| value.contains("marker")) {
                *pattern = "_".repeat(100_000);
            }
            answers.push(client.execute_statement(&statement, &settings).await);
        }
        assert!(
            matches!(&answers[..], [Ok(none), Err(ClickHouseError::BadQuery(_))] if none.trim() == "0"),
            "{filter}: {answers:?}"
        );
    }
    Ok(())
}

/// A watchlist may hold patterns and ranges, and is held against no index either: how much is read
/// for one does not tell which classes the events of others have.
#[tokio::test]
async fn as_much_is_read_for_a_watchlist_whatever_others_have() -> TestResult {
    let tables = ["SecurityEventItemV1"];
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let rows = [("p1", "Badge Read"), ("p2", "Door Opened")].map(|(project, class)| {
        let row = json!({
            "_id": project, "projectId": project, "primaryEntityId": "s1",
            "time": "2026-05-14 10:00:00", "className": class,
            "retentionDate": "2099-01-01 00:00:00",
        });
        format!("{row}\n")
    });
    client
        .insert_json_each_row_bytes(tables[0], rows.concat().as_bytes())
        .await?;

    let table = find_ch_table(tables[0]).ok_or("no security events")?;
    let mut answers = Vec::new();
    for (asked, pattern) in [
        ("SELECT", "badge*"),
        ("EXPLAIN ESTIMATE SELECT", "door*"),
        ("EXPLAIN ESTIMATE SELECT", "gate*"),
    ] {
        let watchlist = json!({ "_type": BOUND_WATCHLIST_OP_TYPE, "patterns": [pattern] });
        let query = json!({ "projectId": "p1", "className": watchlist });
        let query = query.as_object().ok_or("no query")?;
        let mut statement = Statement::from_sql(format!(
            "{asked} count(message) FROM SecurityEventItemV1 WHERE TRUE"
        ));
        statement.append(&StatementGenerator::new(table, "db").to_where_statement(query, None)?);
        let settings = QuerySettings::interactive();
        answers.push(client.execute_statement(&statement, &settings).await?);
    }
    let [found, right, wrong] = &answers[..] else {
        return Err("three were asked".into());
    };
    assert_eq!(found.trim(), "1");
    assert_eq!(right.split('\t').nth(3), Some("2"), "{right}");
    assert_eq!(right, wrong);
    Ok(())
}
