//! The schema step on a real ClickHouse that refuses a part of it, or whose tables and views are
//! others than the release's (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_ch::schema::SchemaIssueKind::{
    ColumnNotAdded, ColumnType, ViewFailed, ViewLeftAsItIs, ViewLeftOut,
};
use ou_db_ch::schema::{SchemaIssue, SchemaIssueKind};
use ou_db_ch::testing::{client_for, TEST_CLUSTER};
use ou_db_ch::{
    apply_clickhouse_baseline, ClickHouseBaseline, ClickHouseClient, ClickHouseError,
    ClickHouseSchemaReport, ClusterTarget,
};
use ou_testkit::TestClickHouseDatabase;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A storage table with these lines between its brackets.
fn table(name: &str, lines: &str) -> String {
    format!(
        "-- ou:statement {name}\nCREATE TABLE __OU_DATABASE__.{name}\n(\n{lines}\n)\nENGINE = ReplicatedAggregatingMergeTree('/clickhouse/tables/{{uuid}}/{{shard}}', '{{replica}}')\nORDER BY projectId\n\n"
    )
}

fn distributed(name: &str, lines: &str) -> String {
    format!(
        "-- ou:statement {name}\nCREATE TABLE __OU_DATABASE__.{name}\n(\n{lines}\n)\nENGINE = Distributed('__OU_CLUSTER__', '__OU_DATABASE__', '{name}Local', rand())\n\n"
    )
}

/// A view of `reads` that fills `fills` with one `column` for each project.
fn view(name: &str, reads: &str, fills: &str, column: &str, value: &str) -> String {
    let named = column.split_whitespace().next().unwrap_or_default();
    format!(
        "-- ou:statement {name}\nCREATE MATERIALIZED VIEW __OU_DATABASE__.{name} TO __OU_DATABASE__.{fills}\n(\n    `projectId` String,\n    {column}\n)\nAS SELECT\n    projectId,\n    {value} AS {named}\nFROM __OU_DATABASE__.{reads}\nGROUP BY projectId\n\n"
    )
}

/// What the step makes of the tables and views of `statements`.
async fn bring(
    db: &TestClickHouseDatabase,
    client: &ClickHouseClient,
    statements: &[String],
) -> Result<ClickHouseSchemaReport, ClickHouseError> {
    let baseline = ClickHouseBaseline::parse(&statements.concat())?;
    let target = ClusterTarget::new(db.database(), TEST_CLUSTER, None)?;
    apply_clickhouse_baseline(client, &baseline, &target).await
}

/// The one issue of a kind, which there has to be.
fn issue(
    report: &ClickHouseSchemaReport,
    kind: SchemaIssueKind,
) -> Result<&SchemaIssue, Box<dyn std::error::Error>> {
    let mut of_kind = report.issues.iter().filter(|issue| issue.kind == kind);
    match (of_kind.next(), of_kind.next()) {
        (Some(issue), None) => Ok(issue),
        _ => Err(format!("one {kind:?}: {:?}", report.issues).into()),
    }
}

async fn definition(client: &ClickHouseClient, view: &str) -> Result<String, ClickHouseError> {
    client
        .execute(&format!(
            "SELECT create_table_query FROM system.tables WHERE database = currentDatabase() AND name = '{view}'"
        ))
        .await
}

#[tokio::test]
async fn what_clickhouse_refuses_is_left_out_and_the_rest_is_done() -> TestResult {
    let db = ou_testkit::or_skip!(TestClickHouseDatabase::reserve()?);
    let client = client_for(&db)?;
    bring(
        &db,
        &client,
        &[
            table("EventsLocal", "    `projectId` String"),
            distributed("Events", "    `projectId` String"),
            table(
                "Counts",
                "    `projectId` String,\n    `events` AggregateFunction(count)",
            ),
        ],
    )
    .await?;

    let columns = "    `projectId` String,\n    `broken` NoSuchType,\n    `note` String";
    let report = bring(
        &db,
        &client,
        &[
            table(
                "EventsLocal",
                &format!("{columns},\n    INDEX idx_broken nowhere TYPE minmax GRANULARITY 1,\n    INDEX idx_note note TYPE minmax GRANULARITY 1,\n    PROJECTION proj_broken\n    (\n        SELECT nowhere, count()\n        GROUP BY nowhere\n    )"),
            ),
            table(
                "LogItemV3Local",
                "    `projectId` String,\n    `severityText` String,\n    `severityNumber` Int32",
            ),
            table(
                "Counts",
                "    `projectId` String,\n    `events` AggregateFunction(count)",
            ),
            distributed("Events", columns),
            view("Broken_mv", "EventsLocal", "Counts", "`events` AggregateFunction(count)", "countState(nowhere)"),
            view("Counts_mv", "EventsLocal", "Counts", "`events` AggregateFunction(count)", "countState()"),
        ],
    )
    .await?;

    // Of the four, the page lists the column, once by the name of the table people know, and the
    // view.
    assert_eq!(report.issues.len(), 2, "{:?}", report.issues);
    let column = issue(&report, ColumnNotAdded)?;
    assert_eq!(column.table, "Events");
    assert_eq!(column.column.as_deref(), Some("broken"));
    assert!(column
        .reason
        .as_deref()
        .is_some_and(|reason| reason.starts_with("Code: ") && reason.contains("NoSuchType")));
    let failed = issue(&report, ViewFailed)?;
    assert_eq!(failed.view.as_deref(), Some("Broken_mv"));
    assert_eq!(failed.table, "Counts");
    // The log says all four, in one line.
    assert_eq!(report.other_refusals.len(), 2);
    let undone = report.undone().ok_or("four things were refused")?;
    for refused in [
        "adding the column broken to Events failed: Code: ",
        "creating the view Broken_mv failed: Code: ",
        "adding the index idx_broken to EventsLocal failed: Code: ",
        "adding the projection proj_broken to EventsLocal failed: Code: ",
    ] {
        assert!(undone.contains(refused), "{refused}: {undone}");
    }
    assert!(!undone.contains('\n'));

    // Everything else is there, and the migrations have run.
    assert_eq!(report.added_columns["EventsLocal"], ["note"]);
    assert_eq!(report.added_columns["Events"], ["note"]);
    assert_eq!(report.added_indexes["EventsLocal"], ["idx_note"]);
    assert_eq!(report.created, ["LogItemV3Local", "Counts_mv"]);
    assert_eq!(report.applied_migrations.len(), 1);
    client
        .execute("INSERT INTO EventsLocal (projectId, note) VALUES ('p', 'a')")
        .await?;
    let counted = client
        .execute("SELECT countMerge(events) FROM Counts")
        .await?;
    assert_eq!(counted.trim(), "1");
    Ok(())
}

#[tokio::test]
async fn a_view_that_differs_is_made_anew() -> TestResult {
    let db = ou_testkit::or_skip!(TestClickHouseDatabase::reserve()?);
    let client = client_for(&db)?;
    let events = "    `projectId` String,\n    `value` Float64";
    let counts = "    `projectId` String,\n    `events` AggregateFunction(count)";
    let tables = [
        table("OldEventsLocal", events),
        table("EventsLocal", events),
        table("OldCounts", counts),
        table("Counts", counts),
        table("Totals", counts),
        table(
            "Peaks",
            "    `projectId` String,\n    `peak` SimpleAggregateFunction(max, Float64)",
        ),
    ];
    let peak = "`peak` SimpleAggregateFunction(max, Float64)";
    let events = "`events` AggregateFunction(count)";
    let with_views = |views: [String; 3]| [tables.to_vec(), views.to_vec()].concat();
    bring(
        &db,
        &client,
        &with_views([
            view(
                "Reads_mv",
                "OldEventsLocal",
                "Counts",
                events,
                "countState()",
            ),
            view(
                "Fills_mv",
                "EventsLocal",
                "OldCounts",
                events,
                "countState()",
            ),
            view("Peaks_mv", "EventsLocal", "Peaks", peak, "max(value)"),
        ]),
    )
    .await?;

    let release = with_views([
        view("Reads_mv", "EventsLocal", "Counts", events, "countState()"),
        view("Fills_mv", "EventsLocal", "Totals", events, "countState()"),
        view(
            "Peaks_mv",
            "EventsLocal",
            "Peaks",
            peak,
            "maxSimpleState(value)",
        ),
    ]);
    let report = bring(&db, &client, &release).await?;
    assert_eq!(report.undone(), None);
    assert_eq!(report.views_made_anew, ["Reads_mv", "Fills_mv", "Peaks_mv"]);
    client
        .execute("INSERT INTO EventsLocal VALUES ('p', 7)")
        .await?;
    let read = client
        .execute(
            "SELECT (SELECT countMerge(events) FROM Counts), (SELECT countMerge(events) FROM Totals), (SELECT countMerge(events) FROM OldCounts), (SELECT max(peak) FROM Peaks) FORMAT TSV",
        )
        .await?;
    assert_eq!(read.trim(), "1\t1\t0\t7");

    // As in the release now: nothing is left to do.
    let again = bring(&db, &client, &release).await?;
    assert!(again.views_made_anew.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_view_that_could_not_be_made_again_is_left_and_listed() -> TestResult {
    let db = ou_testkit::or_skip!(TestClickHouseDatabase::reserve()?);
    let client = client_for(&db)?;
    let counts = "    `projectId` String,\n    `events` AggregateFunction(count)";
    let events = "`events` AggregateFunction(count)";
    let sum = |kind: &str| format!("`total` AggregateFunction(sum, {kind})");
    let tables = |note: &str, kind: &str, more: &str| {
        [
            table(
                "OldEventsLocal",
                "    `projectId` String,\n    `value` Float32",
            ),
            table(
                "EventsLocal",
                &format!("    `projectId` String,\n    `value` Float32,\n    `note` {note}{more}"),
            ),
            table("Counts", counts),
            table(
                "Sums",
                &format!("    `projectId` String,\n    {}", sum(kind)),
            ),
        ]
    };
    let stale_sum = view(
        "Sums_mv",
        "OldEventsLocal",
        "Sums",
        &sum("Float32"),
        "sumState(value)",
    );
    let stale_count = view(
        "Counts_mv",
        "OldEventsLocal",
        "Counts",
        events,
        "countState()",
    );
    let first = [
        tables("String", "Float32", "").to_vec(),
        vec![stale_sum, stale_count],
    ];
    bring(&db, &client, &first.concat()).await?;
    let sums_before = definition(&client, "Sums_mv").await?;
    let counts_before = definition(&client, "Counts_mv").await?;

    // The release sums wider numbers, and counts a column that this ClickHouse does not take.
    let to_wide = "sumState(toFloat64(value))";
    let release = [
        tables(
            "LowCardinality(String)",
            "Float64",
            ",\n    `broken` NoSuchType",
        )
        .to_vec(),
        vec![
            view("Sums_mv", "EventsLocal", "Sums", &sum("Float64"), to_wide),
            view(
                "Counts_mv",
                "EventsLocal",
                "Counts",
                events,
                "countState(broken)",
            ),
            view(
                "MoreSums_mv",
                "EventsLocal",
                "Sums",
                &sum("Float64"),
                to_wide,
            ),
        ],
    ];
    let report = bring(&db, &client, &release.concat()).await?;

    // Neither was dropped, and the missing one was not made: it could not fill its table.
    assert!(report.views_made_anew.is_empty());
    assert_eq!(definition(&client, "Sums_mv").await?, sums_before);
    assert_eq!(definition(&client, "Counts_mv").await?, counts_before);
    assert_eq!(definition(&client, "MoreSums_mv").await?.trim(), "");
    let left: Vec<(Option<&str>, &str)> = report
        .issues
        .iter()
        .filter(|issue| issue.kind == ViewLeftAsItIs)
        .map(|issue| {
            (
                issue.view.as_deref(),
                issue.reason.as_deref().unwrap_or_default(),
            )
        })
        .collect();
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(
        left[0],
        (
            Some("Sums_mv"),
            "aggregate columns of Sums, which it fills, are of another type"
        )
    );
    assert_eq!(left[1].0, Some("Counts_mv"));
    assert!(left[1].1.contains("broken"), "{}", left[1].1);
    let missing = issue(&report, ViewLeftOut)?;
    assert_eq!(missing.view.as_deref(), Some("MoreSums_mv"));
    assert!(missing.is_aggregate);

    // Both columns of another type are named, with what they are.
    let types: Vec<(&str, Option<&str>, Option<&str>, bool)> = report
        .issues
        .iter()
        .filter(|issue| issue.kind == ColumnType)
        .map(|issue| {
            (
                issue.table.as_str(),
                issue.expected_type.as_deref(),
                issue.actual_type.as_deref(),
                issue.is_aggregate,
            )
        })
        .collect();
    assert_eq!(
        types,
        [
            (
                "Events",
                Some("LowCardinality(String)"),
                Some("String"),
                false
            ),
            (
                "Sums",
                Some("AggregateFunction(sum, Float64)"),
                Some("AggregateFunction(sum, Float32)"),
                true
            ),
        ]
    );
    Ok(())
}
