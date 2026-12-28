//! The drawings, read from lineage in memory (Node's `DataTableLineage.test.ts`,
//! `DataPipelineLineage.test.ts`, `DataLineageExpansion.test.ts`, `DataLineageColumns.test.ts` and
//! `DataLineageReadScope.test.ts`, at `9d77202ce4e`).

use crate::data_observability::lineage::expand::{read_expand_request, ExpandRequest};
use crate::data_observability::lineage::graph::{
    build_expansion, build_pipeline, build_table, Pins, TableDrawing,
};
use crate::data_observability::lineage::keep_readable_request;
use crate::data_observability::lineage::memory::{
    d, edge_between, feeds_pairs, hours_ago, node_of, now, p, pair, t, table_card, table_ids,
    MemoryGraph,
};
use crate::data_observability::lineage::readable::{Readable, ScopedReader};
use crate::data_observability::lineage::reader::{Direction, MAX_DATA_LINEAGE_EDGE_ROWS};
use crate::data_observability::lineage::types::{
    EdgeKind, LineageSource, NodeDetail, NodeKind, Side, TableLineage, MAX_DATA_LINEAGE_DASHBOARDS,
    MAX_DATA_LINEAGE_DEPTH, MAX_DATA_LINEAGE_ERROR_LENGTH, MAX_DATA_LINEAGE_NEIGHBORS,
    MAX_DATA_LINEAGE_PIPELINES_PER_TABLE, MAX_DATA_LINEAGE_TABLES_PER_SIDE,
};
use async_trait::async_trait;
use ou_db_pg::DbError;
use serde_json::{json, Value};
use std::collections::HashSet;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn drawing(depth: i64) -> TableDrawing {
    TableDrawing {
        depth,
        ..TableDrawing::default()
    }
}

async fn build(graph: &MemoryGraph, focus: Uuid, depth: i64) -> Result<TableLineage, String> {
    build_table(graph, focus, &drawing(depth), now())
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "no drawing".to_string())
}

async fn build_of_pipeline(
    graph: &MemoryGraph,
    pipeline: Uuid,
    depth: i64,
) -> Result<TableLineage, String> {
    build_pipeline(graph, pipeline, &drawing(depth), None, now())
        .await
        .map_err(|error| error.to_string())?
        .ok_or_else(|| "no drawing".to_string())
}

fn card(lineage: &TableLineage, id: Uuid) -> Value {
    table_card(lineage, id).map_or(Value::Null, |node| node.to_json())
}

fn table_node(id: Uuid) -> String {
    format!("table:{id}")
}

fn pipeline_node(id: Uuid) -> String {
    format!("pipeline:{id}")
}

// ---- The table the lineage is about -----------------------------------------------------

#[tokio::test]
async fn a_table_that_is_not_the_projects_is_not_drawn_and_nothing_is_walked() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(2));
    assert_eq!(build_table(&graph, t(1), &drawing(3), now()).await?, None);
    assert!(graph.edge_reads.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_table_with_no_lineage_is_drawn_alone() -> TestResult {
    let mut graph = MemoryGraph::default();
    let orders = graph.table(t(1));
    orders.asset_key = "public.orders".to_string();
    orders.database = Some("Orders DB".to_string());
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(lineage.focus_node_id, table_node(t(1)));
    assert_eq!(lineage.depth, 3);
    assert!(lineage.edges.is_empty());
    assert!(!lineage.is_truncated);
    assert_eq!(lineage.hidden_dashboard_count, 0);
    assert_eq!(
        lineage.to_json()["nodes"],
        json!([{
            "id": table_node(t(1)),
            "kind": "Table",
            "side": "Focus",
            "depth": 0,
            "name": "public.orders",
            "dataAssetId": t(1).to_string(),
            "database": "Orders DB",
            "assetKind": "Table",
            "freshness": "Fresh",
            "lateBySeconds": 0,
            "isDropped": false,
            "openAlertCount": 0,
            "hiddenUpstreamCount": 0,
            "hiddenDownstreamCount": 0,
        }])
    );
    assert_eq!(lineage.to_json()["hiddenUpstreamTotal"], 0);
    assert_eq!(lineage.to_json()["hiddenDownstreamTotal"], 0);
    Ok(())
}

#[tokio::test]
async fn a_table_is_named_by_its_key_else_its_name_else_its_id() -> TestResult {
    let mut graph = MemoryGraph::default();
    let orders = graph.table(t(1));
    orders.asset_key = String::new();
    orders.name = Some("orders".to_string());
    graph.table(t(2)).asset_key = String::new();
    graph.feeds(t(2), t(1));
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(card(&lineage, t(1))["name"], "orders");
    assert_eq!(card(&lineage, t(2))["name"], t(2).to_string());
    Ok(())
}

// ---- Walking the steps -----------------------------------------------------------------

#[tokio::test]
async fn a_chain_is_drawn_both_ways_each_table_at_its_steps() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=5 {
        graph.table(t(index));
    }
    // 1 -> 2 -> 3 (the table) -> 4 -> 5
    for index in 1..5 {
        graph.feeds(t(index), t(index + 1));
    }
    let lineage = build(&graph, t(3), 3).await?;
    let places: Vec<(String, &str, i64)> = lineage
        .nodes
        .iter()
        .map(|node| {
            (
                node.data_asset_id().unwrap_or_default().to_string(),
                node.side.as_str(),
                node.depth,
            )
        })
        .collect();
    assert_eq!(
        places,
        vec![
            (t(3).to_string(), "Focus", 0),
            (t(2).to_string(), "Upstream", -1),
            (t(1).to_string(), "Upstream", -2),
            (t(4).to_string(), "Downstream", 1),
            (t(5).to_string(), "Downstream", 2),
        ]
    );
    let mut expected = vec![
        pair(t(1), t(2)),
        pair(t(2), t(3)),
        pair(t(3), t(4)),
        pair(t(4), t(5)),
    ];
    expected.sort();
    assert_eq!(feeds_pairs(&lineage.edges), expected);
    Ok(())
}

#[tokio::test]
async fn the_walk_goes_no_further_than_asked_and_counts_what_lies_beyond() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=7 {
        graph.table(t(index));
    }
    for index in 1..7 {
        graph.feeds(t(index), t(index + 1));
    }
    let lineage = build(&graph, t(7), 2).await?;
    assert_eq!(
        table_ids(&lineage.nodes, Some(Side::Upstream)),
        vec![t(6), t(5)]
    );
    assert_eq!(card(&lineage, t(5))["hiddenUpstreamCount"], 1);
    assert_eq!(card(&lineage, t(6))["hiddenUpstreamCount"], 0);
    // Two steps, and one more read only to count what lies past the second.
    let upstream: Vec<Vec<Uuid>> = graph
        .edge_reads
        .lock()
        .iter()
        .filter(|(direction, _)| *direction == Direction::Upstream)
        .map(|(_, ids)| ids.clone())
        .collect();
    assert_eq!(upstream, vec![vec![t(7)], vec![t(6)], vec![t(5)]]);
    assert_eq!(lineage.hidden_upstream_total, Some(1));
    Ok(())
}

#[tokio::test]
async fn one_step_draws_the_tables_next_to_it_and_steps_are_held_between_one_and_the_most(
) -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=5 {
        graph.table(t(index));
    }
    for index in 1..5 {
        graph.feeds(t(index), t(index + 1));
    }
    let lineage = build(&graph, t(3), 1).await?;
    let mut drawn = table_ids(&lineage.nodes, None);
    drawn.sort();
    assert_eq!(drawn, vec![t(2), t(3), t(4)]);
    assert_eq!(card(&lineage, t(2))["hiddenUpstreamCount"], 1);
    assert_eq!(card(&lineage, t(4))["hiddenDownstreamCount"], 1);
    for (asked, walked) in [(0, 1), (-4, 1), (99, MAX_DATA_LINEAGE_DEPTH)] {
        assert_eq!(build(&graph, t(1), asked).await?.depth, walked);
    }
    Ok(())
}

#[tokio::test]
async fn a_table_reached_two_ways_is_drawn_once_at_the_fewest_steps_with_both_edges() -> TestResult
{
    let mut graph = MemoryGraph::default();
    for index in 1..=4 {
        graph.table(t(index));
    }
    // A diamond: 1 -> 2 -> 4, 1 -> 3 -> 4 (the table).
    graph.feeds(t(1), t(2));
    graph.feeds(t(1), t(3));
    graph.feeds(t(2), t(4));
    graph.feeds(t(3), t(4));
    let lineage = build(&graph, t(4), 3).await?;
    let ones = table_ids(&lineage.nodes, None)
        .into_iter()
        .filter(|id| *id == t(1))
        .count();
    assert_eq!(ones, 1);
    assert_eq!(card(&lineage, t(1))["depth"], -2);
    let mut expected = vec![
        pair(t(1), t(2)),
        pair(t(1), t(3)),
        pair(t(2), t(4)),
        pair(t(3), t(4)),
    ];
    expected.sort();
    assert_eq!(feeds_pairs(&lineage.edges), expected);
    Ok(())
}

#[tokio::test]
async fn an_edge_between_two_tables_at_the_same_step_is_drawn() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=3 {
        graph.table(t(index));
    }
    graph.feeds(t(1), t(3));
    graph.feeds(t(2), t(3));
    graph.feeds(t(1), t(2));
    let lineage = build(&graph, t(3), 3).await?;
    assert_eq!(card(&lineage, t(1))["depth"], -1);
    assert_eq!(card(&lineage, t(2))["depth"], -1);
    assert!(feeds_pairs(&lineage.edges).contains(&pair(t(1), t(2))));
    Ok(())
}

#[tokio::test]
async fn a_cycle_through_the_table_keeps_the_table_it_meets_upstream() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.table(t(2));
    graph.feeds(t(1), t(2)).source = Some(LineageSource::QueryHistory);
    graph.feeds(t(2), t(1)).source = Some(LineageSource::QueryHistory);
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(table_ids(&lineage.nodes, None), vec![t(1), t(2)]);
    assert_eq!(card(&lineage, t(2))["side"], "Upstream");
    let mut expected = vec![pair(t(1), t(2)), pair(t(2), t(1))];
    expected.sort();
    assert_eq!(feeds_pairs(&lineage.edges), expected);

    // A cycle upstream ends, each table drawn once.
    let mut graph = MemoryGraph::default();
    for index in 1..=3 {
        graph.table(t(index));
    }
    graph.feeds(t(1), t(2));
    graph.feeds(t(2), t(1));
    graph.feeds(t(2), t(3));
    let lineage = build(&graph, t(3), MAX_DATA_LINEAGE_DEPTH).await?;
    let mut drawn = table_ids(&lineage.nodes, None);
    drawn.sort();
    assert_eq!(drawn, vec![t(1), t(2), t(3)]);
    let mut expected = vec![pair(t(1), t(2)), pair(t(2), t(1)), pair(t(2), t(3))];
    expected.sort();
    assert_eq!(feeds_pairs(&lineage.edges), expected);
    Ok(())
}

#[tokio::test]
async fn a_table_is_not_its_own_neighbour_and_a_gone_one_is_neither_drawn_nor_counted() -> TestResult
{
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.feeds(t(1), t(1)).source = Some(LineageSource::QueryHistory);
    graph.feeds(t(9), t(1));
    graph.feeds(t(1), t(8));
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(lineage.nodes.len(), 1);
    assert!(lineage.edges.is_empty());
    assert_eq!(card(&lineage, t(1))["hiddenUpstreamCount"], 0);
    assert_eq!(card(&lineage, t(1))["hiddenDownstreamCount"], 0);
    Ok(())
}

// ---- The most drawn next to each table -------------------------------------------------

#[tokio::test]
async fn past_the_most_the_rest_are_counted_on_the_table() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    for index in 100..115 {
        graph.table(t(index));
        graph.feeds(t(1), t(index));
    }
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(
        table_ids(&lineage.nodes, Some(Side::Downstream)).len(),
        MAX_DATA_LINEAGE_NEIGHBORS
    );
    assert_eq!(
        card(&lineage, t(1))["hiddenDownstreamCount"],
        15 - MAX_DATA_LINEAGE_NEIGHBORS
    );
    // Counted, not cut short.
    assert!(!lineage.is_truncated);
    Ok(())
}

#[tokio::test]
async fn neighbours_are_drawn_problems_first_then_still_there_then_seen_last() -> TestResult {
    let graph_of = |late: &[u32], dropped: &[u32]| {
        let mut graph = MemoryGraph::default();
        graph.table(t(1));
        for index in 0..12 {
            let id = t(100 + index);
            if late.contains(&index) {
                graph.late_table(id);
            } else {
                graph.table(id);
            }
            graph
                .tables
                .entry(id)
                .and_modify(|table| table.is_dropped = dropped.contains(&index));
            graph.feeds(id, t(1)).last_seen_at = Some(hours_ago(i64::from(index) + 1));
        }
        graph
    };
    // The edges seen last are drawn first.
    let lineage = build(&graph_of(&[], &[]), t(1), 1).await?;
    let expected: Vec<Uuid> = (0..10).map(|index| t(100 + index)).collect();
    assert_eq!(table_ids(&lineage.nodes, Some(Side::Upstream)), expected);
    // A late table is drawn first, however long ago its edge was seen.
    let lineage = build(&graph_of(&[10, 11], &[]), t(1), 1).await?;
    let upstream = table_ids(&lineage.nodes, Some(Side::Upstream));
    assert_eq!(upstream[..2], [t(110), t(111)]);
    assert_eq!(upstream.len(), MAX_DATA_LINEAGE_NEIGHBORS);
    // A dropped table is drawn after those still there, late or not.
    let lineage = build(&graph_of(&[11], &[0, 11]), t(1), 1).await?;
    let upstream = table_ids(&lineage.nodes, Some(Side::Upstream));
    assert!(!upstream.contains(&t(100)) && !upstream.contains(&t(111)));
    assert_eq!(card(&lineage, t(1))["hiddenUpstreamCount"], 2);

    // An edge whose pipeline's latest run failed is drawn first.
    let mut graph = graph_of(&[], &[]);
    graph.pipeline(p(1)).last_run_state = Some("FAIL".to_string());
    graph.pipeline(p(2));
    for row in &mut graph.edges {
        row.data_pipeline_id = Some(if row.upstream_data_asset_id == Some(t(111)) {
            p(1)
        } else {
            p(2)
        });
    }
    let lineage = build(&graph, t(1), 1).await?;
    assert_eq!(table_ids(&lineage.nodes, Some(Side::Upstream))[0], t(111));
    Ok(())
}

#[tokio::test]
async fn a_table_left_out_by_one_is_drawn_when_another_reaches_it_with_both_edges() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=4 {
        graph.table(t(index));
    }
    graph.feeds(t(2), t(1));
    graph.feeds(t(4), t(1));
    graph.feeds(t(3), t(4));
    for index in 0..10 {
        graph.table(t(10 + index));
        graph.feeds(t(10 + index), t(2)).last_seen_at = Some(hours_ago(1));
    }
    graph.table(t(50));
    graph.feeds(t(50), t(2)).last_seen_at = Some(hours_ago(100));
    graph.feeds(t(50), t(3));
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(card(&lineage, t(50))["depth"], -3);
    let pairs = feeds_pairs(&lineage.edges);
    assert!(pairs.contains(&pair(t(50), t(2))));
    assert!(pairs.contains(&pair(t(50), t(3))));
    assert_eq!(card(&lineage, t(2))["hiddenUpstreamCount"], 0);
    Ok(())
}

#[tokio::test]
async fn a_side_holds_its_most_tables_and_more_rows_than_read_cut_the_drawing_short() -> TestResult
{
    let mut graph = MemoryGraph::default();
    graph.table(t(0));
    let mut next = 1;
    let mut level = vec![t(0)];
    // Ten tables build each table, three levels up: 10 + 100 + 1000.
    for _ in 0..3 {
        let mut above = Vec::new();
        for below in &level {
            for _ in 0..10 {
                let id = t(next);
                next += 1;
                graph.table(id);
                graph.feeds(id, *below);
                above.push(id);
            }
        }
        level = above;
    }
    let lineage = build(&graph, t(0), 3).await?;
    assert_eq!(
        table_ids(&lineage.nodes, Some(Side::Upstream)).len(),
        MAX_DATA_LINEAGE_TABLES_PER_SIDE
    );
    assert!(lineage.is_truncated);

    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.table(t(2));
    graph.feeds(t(2), t(1));
    graph.overflow = true;
    let lineage = build(&graph, t(1), 1).await?;
    assert!(lineage.is_truncated);
    const { assert!(MAX_DATA_LINEAGE_EDGE_ROWS > MAX_DATA_LINEAGE_NEIGHBORS) };
    Ok(())
}

// ---- An edge ----------------------------------------------------------------------------

fn at(text: &str) -> Option<chrono::DateTime<chrono::Utc>> {
    chrono::DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&chrono::Utc))
}

#[tokio::test]
async fn an_edge_is_every_row_between_two_tables_together() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.table(t(2));
    graph.pipeline(p(1)).job_name = "b_job".to_string();
    graph.pipeline(p(2)).job_name = "a_job".to_string();
    for (pipeline, source, seen) in [
        (Some(p(1)), None, "2026-11-10T08:00:00.000Z"),
        (Some(p(2)), None, "2026-11-10T09:00:00.000Z"),
        (
            None,
            Some(LineageSource::QueryHistory),
            "2026-11-10T11:00:00.000Z",
        ),
        (
            None,
            Some(LineageSource::ViewDefinition),
            "2026-11-10T10:00:00.000Z",
        ),
    ] {
        let row = graph.feeds(t(2), t(1));
        row.data_pipeline_id = pipeline;
        row.source = source;
        row.last_seen_at = at(seen);
    }
    let lineage = build(&graph, t(1), 3).await?;
    let source = table_node(t(2));
    let target = table_node(t(1));
    assert_eq!(
        lineage.to_json()["edges"],
        json!([{
            "id": format!("Feeds:{source}>{target}"),
            "source": source,
            "target": target,
            "kind": "Feeds",
            "seenIn": ["Pipeline", "Query History", "View Definition"],
            "pipelines": [
                { "dataPipelineId": p(2).to_string(), "name": "a_job", "lastRunState": "COMPLETE" },
                { "dataPipelineId": p(1).to_string(), "name": "b_job", "lastRunState": "COMPLETE" },
            ],
            "lastSeenAt": "2026-11-10T11:00:00.000Z",
        }])
    );
    Ok(())
}

#[tokio::test]
async fn an_edge_names_a_failed_pipeline_first_and_leaves_out_one_that_is_gone() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.table(t(2));
    graph.pipeline(p(1)).job_name = "a_job".to_string();
    let failed = graph.pipeline(p(2));
    failed.job_name = "z_job".to_string();
    failed.last_run_state = Some("ABORT".to_string());
    graph.feeds(t(2), t(1)).data_pipeline_id = Some(p(1));
    graph.feeds(t(2), t(1)).data_pipeline_id = Some(p(2));
    graph.feeds(t(2), t(1)).data_pipeline_id = Some(p(7));
    let lineage = build(&graph, t(1), 3).await?;
    let names: Vec<&str> = lineage.edges[0]
        .pipelines
        .iter()
        .map(|pipeline| pipeline.name.as_str())
        .collect();
    assert_eq!(names, vec!["z_job", "a_job"]);
    assert_eq!(lineage.edges[0].seen_in, vec![LineageSource::Pipeline]);
    Ok(())
}

#[tokio::test]
async fn the_edges_come_in_one_order_whatever_order_the_rows_do() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=9 {
        graph.table(t(index));
    }
    for (up, down) in [
        (2, 1),
        (3, 1),
        (4, 2),
        (5, 3),
        (1, 6),
        (1, 7),
        (6, 8),
        (7, 9),
    ] {
        graph.feeds(t(up), t(down));
    }
    let first = build(&graph, t(1), 3).await?;
    graph.edges.reverse();
    let again = build(&graph, t(1), 3).await?;
    assert_eq!(again.edges, first.edges);
    graph.edges.rotate_left(3);
    let again = build(&graph, t(1), 3).await?;
    assert_eq!(again.edges, first.edges);
    Ok(())
}

// ---- How each table is -----------------------------------------------------------------

#[tokio::test]
async fn each_table_says_its_freshness_how_late_it_is_and_its_open_alerts() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.late_table(t(2));
    graph.table(t(3)).asset_kind = Some("View".to_string());
    graph.table(t(4)).is_dropped = true;
    graph.table(t(5)).update_interval_in_seconds = None;
    graph.feeds(t(2), t(1));
    graph.feeds(t(3), t(1));
    graph.feeds(t(1), t(4));
    graph.feeds(t(1), t(5));
    graph.open_alerts.insert(t(2), 2);
    graph.open_alerts.insert(t(4), 1);
    let lineage = build(&graph, t(1), 3).await?;
    assert_eq!(card(&lineage, t(1))["freshness"], "Fresh");
    assert_eq!(card(&lineage, t(2))["freshness"], "Late");
    // A day since it changed, two hours allowed: late by twenty-two hours.
    assert_eq!(card(&lineage, t(2))["lateBySeconds"], 22 * 3600);
    assert_eq!(card(&lineage, t(3))["freshness"], "Not Applicable");
    assert_eq!(card(&lineage, t(4))["isDropped"], true);
    assert_eq!(card(&lineage, t(5))["freshness"], "Unknown");
    assert_eq!(card(&lineage, t(1))["openAlertCount"], 0);
    assert_eq!(card(&lineage, t(2))["openAlertCount"], 2);
    assert_eq!(card(&lineage, t(4))["openAlertCount"], 1);
    // One read for every drawn table together.
    let reads = graph.alert_reads.lock().clone();
    assert_eq!(reads.len(), 1);
    let mut read: Vec<Uuid> = reads[0].clone();
    read.sort();
    assert_eq!(read, vec![t(1), t(2), t(3), t(4), t(5)]);
    Ok(())
}

#[tokio::test]
async fn a_card_counts_what_it_does_not_draw_only_on_its_own_side() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=5 {
        graph.table(t(index));
    }
    // 4 -> 2 -> 1 (the table) -> 3 -> 5, one step each way.
    graph.feeds(t(4), t(2));
    graph.feeds(t(2), t(1));
    graph.feeds(t(1), t(3));
    graph.feeds(t(3), t(5));
    let lineage = build(&graph, t(1), 1).await?;
    assert_eq!(card(&lineage, t(2))["hiddenUpstreamCount"], 1);
    assert_eq!(card(&lineage, t(2))["hiddenDownstreamCount"], 0);
    assert_eq!(card(&lineage, t(3))["hiddenUpstreamCount"], 0);
    assert_eq!(card(&lineage, t(3))["hiddenDownstreamCount"], 1);
    assert_eq!(
        (
            lineage.hidden_upstream_total,
            lineage.hidden_downstream_total
        ),
        (Some(1), Some(1))
    );
    Ok(())
}

// ---- Pipelines that bring data in from outside -----------------------------------------

#[tokio::test]
async fn a_pipeline_writing_the_table_from_outside_is_drawn_before_it() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    let sync = graph.pipeline(p(1));
    sync.job_name = "shopify_sync".to_string();
    sync.job_namespace = Some("fivetran".to_string());
    sync.last_run_state = Some("FAIL".to_string());
    sync.last_error_message = Some("x".repeat(MAX_DATA_LINEAGE_ERROR_LENGTH + 50));
    graph.writes(
        p(1),
        t(1),
        at("2026-11-10T07:00:00.000Z").unwrap_or_default(),
    );
    let lineage = build(&graph, t(1), 3).await?;
    let sync = node_of(&lineage.nodes, &pipeline_node(p(1)))
        .map(|node| node.to_json())
        .unwrap_or_default();
    assert_eq!(sync["kind"], "Pipeline");
    assert_eq!(sync["side"], "Upstream");
    assert_eq!(sync["depth"], -1);
    assert_eq!(sync["name"], "shopify_sync");
    assert_eq!(sync["jobNamespace"], "fivetran");
    assert_eq!(sync["lastRunStartedAt"], "2026-11-10T11:00:00.000Z");
    let error = sync["lastErrorMessage"].as_str().unwrap_or_default();
    assert_eq!(error.chars().count(), MAX_DATA_LINEAGE_ERROR_LENGTH);
    assert!(error.ends_with('\u{2026}'));
    let arrow = edge_between(&lineage.edges, &pipeline_node(p(1)), &table_node(t(1)))
        .map(|edge| edge.to_json())
        .unwrap_or_default();
    assert_eq!(
        arrow,
        json!({
            "id": format!("Writes:{}>{}", pipeline_node(p(1)), table_node(t(1))),
            "source": pipeline_node(p(1)),
            "target": table_node(t(1)),
            "kind": "Writes",
            "seenIn": ["Pipeline"],
            "pipelines": [{ "dataPipelineId": p(1).to_string(), "name": "shopify_sync", "lastRunState": "FAIL" }],
            "lastSeenAt": "2026-11-10T07:00:00.000Z",
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_pipeline_building_from_a_watched_table_is_told_on_that_edge_not_drawn_apart(
) -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.table(t(2));
    graph.pipeline(p(1));
    graph.writes(p(1), t(1), hours_ago(1));
    graph.feeds(t(2), t(1)).data_pipeline_id = Some(p(1));
    let lineage = build(&graph, t(1), 3).await?;
    assert!(node_of(&lineage.nodes, &pipeline_node(p(1))).is_none());
    let kinds: Vec<EdgeKind> = lineage.edges.iter().map(|edge| edge.kind).collect();
    assert_eq!(kinds, vec![EdgeKind::Feeds]);
    assert_eq!(
        lineage.edges[0].pipelines[0].data_pipeline_id,
        p(1).to_string()
    );
    Ok(())
}

#[tokio::test]
async fn one_pipeline_writing_several_tables_is_one_card_before_the_first_it_writes() -> TestResult
{
    let mut graph = MemoryGraph::default();
    for index in 1..=3 {
        graph.table(t(index));
    }
    graph.feeds(t(3), t(2));
    graph.feeds(t(2), t(1));
    graph.pipeline(p(1));
    graph.writes(p(1), t(2), hours_ago(1));
    graph.writes(p(1), t(3), hours_ago(1));
    let lineage = build(&graph, t(1), 3).await?;
    let cards: Vec<i64> = lineage
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Pipeline)
        .map(|node| node.depth)
        .collect();
    assert_eq!(cards, vec![-3]);
    // Drawn at the last step, a table still shows where its data comes in.
    let lineage = build(&graph, t(1), 1).await?;
    assert_eq!(
        node_of(&lineage.nodes, &pipeline_node(p(1))).map(|node| node.depth),
        Some(-2)
    );
    Ok(())
}

#[tokio::test]
async fn at_most_a_few_writers_per_table_a_failed_run_first_and_none_downstream() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    let most = MAX_DATA_LINEAGE_PIPELINES_PER_TABLE as u32;
    for index in 1..=most + 2 {
        if index == most + 2 {
            graph.pipeline(p(index)).last_run_state = Some("FAIL".to_string());
        } else {
            graph.pipeline(p(index));
        }
        graph.writes(p(index), t(1), hours_ago(i64::from(index)));
    }
    let lineage = build(&graph, t(1), 3).await?;
    let cards: Vec<String> = lineage
        .nodes
        .iter()
        .filter_map(|node| node.data_pipeline_id().map(str::to_string))
        .collect();
    let expected: Vec<String> = [most + 2, 1, 2, 3, 4]
        .iter()
        .map(|index| p(*index).to_string())
        .collect();
    assert_eq!(cards, expected);

    // Tables downstream are not given the pipelines that write them; a gone pipeline draws
    // nothing.
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    graph.table(t(2));
    graph.feeds(t(1), t(2));
    graph.pipeline(p(1));
    graph.writes(p(1), t(2), hours_ago(1));
    graph.writes(p(9), t(1), hours_ago(1));
    let lineage = build(&graph, t(1), 3).await?;
    assert!(lineage
        .nodes
        .iter()
        .all(|node| node.kind == NodeKind::Table));
    Ok(())
}

// ---- Dashboards built on it ------------------------------------------------------------

#[tokio::test]
async fn dashboards_on_the_table_and_what_is_built_from_it_come_a_step_after() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=3 {
        graph.table(t(index));
    }
    // 3 -> 1 (the table) -> 2
    graph.feeds(t(3), t(1));
    graph.feeds(t(1), t(2));
    graph.dashboard(d(1), "Revenue", &[t(1), t(2)]).url =
        Some("https://metabase.example.com/dashboard/1".to_string());
    graph.dashboard(d(2), "Upstream only", &[t(3)]).tool = Some("Looker".to_string());
    let lineage = build(&graph, t(1), 3).await?;
    // Only the table and the tables built from it are asked about.
    let mut asked = graph.dashboard_reads.lock()[0].0.clone();
    asked.sort();
    assert_eq!(asked, vec![t(1), t(2)]);
    assert_eq!(
        node_of(&lineage.nodes, &format!("dashboard:{}", d(1))).map(|node| node.to_json()),
        Some(json!({
            "id": format!("dashboard:{}", d(1)),
            "kind": "Dashboard",
            "side": "Downstream",
            "depth": 2,
            "name": "Revenue",
            "dataDashboardId": d(1).to_string(),
            "tool": "Metabase",
            "url": "https://metabase.example.com/dashboard/1",
        }))
    );
    assert!(node_of(&lineage.nodes, &format!("dashboard:{}", d(2))).is_none());
    let mut reads: Vec<String> = lineage
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Reads)
        .map(|edge| edge.source.clone())
        .collect();
    reads.sort();
    let mut expected = vec![table_node(t(1)), table_node(t(2))];
    expected.sort();
    assert_eq!(reads, expected);
    assert_eq!(lineage.hidden_dashboard_count, 0);

    // Past the most dashboards, the rest are counted.
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    for index in 0..(MAX_DATA_LINEAGE_DASHBOARDS as u32 + 4) {
        graph.dashboard(d(index), &format!("Dashboard {index:03}"), &[t(1)]);
    }
    let lineage = build(&graph, t(1), 3).await?;
    let drawn = lineage
        .nodes
        .iter()
        .filter(|node| node.kind == NodeKind::Dashboard)
        .count();
    assert_eq!(drawn, MAX_DATA_LINEAGE_DASHBOARDS);
    assert_eq!(lineage.hidden_dashboard_count, 4);
    Ok(())
}

// ---- A pipeline's drawing --------------------------------------------------------------

#[tokio::test]
async fn a_pipeline_reads_on_the_left_and_writes_on_the_right() -> TestResult {
    let mut graph = MemoryGraph::default();
    assert_eq!(
        build_pipeline(&graph, p(1), &drawing(1), None, now()).await?,
        None
    );
    graph.pipeline(p(1));
    for index in 1..=4 {
        graph.table(t(index));
    }
    graph.runs(p(1), &[t(1), t(2)], &[t(3)], hours_ago(2));
    graph.runs(p(1), &[t(1)], &[t(3)], hours_ago(1));
    // A model built on itself is drawn where it writes.
    graph.runs(p(1), &[t(4)], &[t(4)], hours_ago(1));
    let lineage = build_of_pipeline(&graph, p(1), 1).await?;
    assert_eq!(lineage.focus_node_id, pipeline_node(p(1)));
    assert_eq!(lineage.nodes[0].id, pipeline_node(p(1)));
    assert_eq!(lineage.nodes[0].side, Side::Focus);
    assert!(matches!(
        lineage.nodes[0].detail,
        NodeDetail::Pipeline {
            hidden: Some((0, 0)),
            ..
        }
    ));
    let mut reads = table_ids(&lineage.nodes, Some(Side::Upstream));
    reads.sort();
    assert_eq!(reads, vec![t(1), t(2)]);
    let mut writes = table_ids(&lineage.nodes, Some(Side::Downstream));
    writes.sort();
    assert_eq!(writes, vec![t(3), t(4)]);
    // Each arrow was last seen at the latest of its rows.
    let read = edge_between(&lineage.edges, &table_node(t(1)), &pipeline_node(p(1)));
    assert_eq!(read.map(|edge| edge.kind), Some(EdgeKind::Reads));
    assert_eq!(read.and_then(|edge| edge.last_seen_at), Some(hours_ago(1)));
    assert!(read.is_some_and(|edge| edge.pipelines.is_empty()));
    let write = edge_between(&lineage.edges, &pipeline_node(p(1)), &table_node(t(3)));
    assert_eq!(write.map(|edge| edge.pipelines.len()), Some(1));
    // Another pipeline's rows are never its own.
    graph.pipeline(p(2));
    graph.runs(p(2), &[t(3)], &[t(1)], hours_ago(1));
    let again = build_of_pipeline(&graph, p(1), 1).await?;
    assert!(edge_between(&again.edges, &pipeline_node(p(2)), &table_node(t(1))).is_none());
    Ok(())
}

#[tokio::test]
async fn a_pipelines_nearest_tables_are_drawn_and_the_rest_counted_on_its_card() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.pipeline(p(1));
    let reads: Vec<Uuid> = (100..115).map(t).collect();
    for id in &reads {
        graph.table(*id);
    }
    graph.table(t(1));
    graph.runs(p(1), &reads, &[t(1)], hours_ago(1));
    let lineage = build_of_pipeline(&graph, p(1), 1).await?;
    assert_eq!(
        table_ids(&lineage.nodes, Some(Side::Upstream)).len(),
        MAX_DATA_LINEAGE_NEIGHBORS
    );
    assert!(matches!(
        lineage.nodes[0].detail,
        NodeDetail::Pipeline {
            hidden: Some((5, 0)),
            ..
        }
    ));
    assert_eq!(lineage.hidden_upstream_total, Some(5));
    // A pinned table is drawn first, past the ones that would be.
    let pinned = TableDrawing {
        depth: 1,
        pins: Pins {
            data_asset_ids: HashSet::from([t(114)]),
            ..Pins::default()
        },
        ..TableDrawing::default()
    };
    let lineage = build_pipeline(&graph, p(1), &pinned, None, now())
        .await?
        .ok_or("no drawing")?;
    assert!(table_ids(&lineage.nodes, Some(Side::Upstream)).contains(&t(114)));
    Ok(())
}

#[tokio::test]
async fn a_pipelines_steps_go_on_from_its_tables_with_its_outside_writers_and_dashboards(
) -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=5 {
        graph.table(t(index));
    }
    graph.pipeline(p(1));
    graph.pipeline(p(2)).job_name = "loader".to_string();
    // 5 -> 1 -(p1)-> 2 -> 3; p2 loads 1 from outside.
    graph.feeds(t(5), t(1));
    graph.runs(p(1), &[t(1)], &[t(2)], hours_ago(1));
    graph.feeds(t(2), t(3));
    graph.writes(p(2), t(1), hours_ago(1));
    graph.dashboard(d(1), "On what it writes", &[t(2)]);
    graph.dashboard(d(2), "On what it reads", &[t(1)]);
    graph.open_alerts.insert(t(3), 2);
    let one = build_of_pipeline(&graph, p(1), 1).await?;
    // One step draws its own tables only, and counts what lies beyond each.
    assert_eq!(card(&one, t(1))["hiddenUpstreamCount"], 1);
    assert_eq!(card(&one, t(2))["hiddenDownstreamCount"], 1);
    let two = build_of_pipeline(&graph, p(1), 2).await?;
    assert_eq!(card(&two, t(5))["depth"], -2);
    assert_eq!(card(&two, t(3))["depth"], 2);
    assert_eq!(card(&two, t(3))["openAlertCount"], 2);
    // A pipeline loading a table it reads from outside is drawn before that table.
    assert_eq!(
        node_of(&two.nodes, &pipeline_node(p(2))).map(|node| node.depth),
        Some(-2)
    );
    // Dashboards on what it writes are drawn after it; those on what it reads are not.
    assert!(node_of(&two.nodes, &format!("dashboard:{}", d(1))).is_some());
    assert!(node_of(&two.nodes, &format!("dashboard:{}", d(2))).is_none());
    // The pipeline the drawing is about is never drawn again as a writer.
    let cards = two
        .nodes
        .iter()
        .filter(|node| node.id == pipeline_node(p(1)))
        .count();
    assert_eq!(cards, 1);
    Ok(())
}

#[tokio::test]
async fn a_pipeline_with_more_rows_than_are_read_says_its_drawing_was_cut_short() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.pipeline(p(1));
    graph.table(t(1));
    graph.table(t(2));
    graph.runs(p(1), &[t(1)], &[t(2)], hours_ago(1));
    graph.overflow = true;
    assert!(build_of_pipeline(&graph, p(1), 1).await?.is_truncated);
    Ok(())
}

// ---- Columns ----------------------------------------------------------------------------

#[tokio::test]
async fn asked_with_columns_each_arrow_between_tables_carries_every_sources_together() -> TestResult
{
    let mut graph = MemoryGraph::default();
    for index in 1..=3 {
        graph.table(t(index));
    }
    graph.feeds(t(2), t(1));
    graph.feeds(t(1), t(3));
    graph.columns(t(2), t(1), &[("id", "order_id"), ("total", "amount")], None);
    graph.columns(
        t(2),
        t(1),
        &[("id", "order_id"), ("tax", "tax")],
        Some(p(9)),
    );
    let asked = TableDrawing {
        depth: 3,
        with_columns: true,
        ..TableDrawing::default()
    };
    let lineage = build_table(&graph, t(1), &asked, now())
        .await?
        .ok_or("no drawing")?;
    let arrow = edge_between(&lineage.edges, &table_node(t(2)), &table_node(t(1)))
        .map(|edge| edge.to_json())
        .unwrap_or_default();
    assert_eq!(
        arrow["columnMappings"],
        json!([
            { "upstreamColumn": "id", "downstreamColumn": "order_id" },
            { "upstreamColumn": "tax", "downstreamColumn": "tax" },
            { "upstreamColumn": "total", "downstreamColumn": "amount" },
        ])
    );
    // An arrow no source named columns on says nothing of them.
    let other = edge_between(&lineage.edges, &table_node(t(1)), &table_node(t(3)));
    assert!(other.is_some_and(|edge| edge.column_mappings.is_none()));
    // Read once for every arrow of the drawing; a drawing not asked for them reads none.
    assert_eq!(graph.column_reads.lock().len(), 1);
    build(&graph, t(1), 3).await?;
    assert_eq!(graph.column_reads.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_pipelines_own_arrows_carry_the_columns_its_runs_moved() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=3 {
        graph.table(t(index));
    }
    graph.pipeline(p(1));
    graph.runs(p(1), &[t(1)], &[t(2), t(3)], hours_ago(1));
    graph.columns(
        t(1),
        t(2),
        &[("id", "order_id"), ("total", "amount")],
        Some(p(1)),
    );
    // Another source's columns between the same tables are not on its arrows.
    graph.columns(t(1), t(2), &[("secret", "leak")], None);
    graph
        .column_orders
        .insert(t(2), vec!["amount".to_string(), "order_id".to_string()]);
    let asked = TableDrawing {
        depth: 1,
        with_columns: true,
        ..TableDrawing::default()
    };
    let lineage = build_pipeline(&graph, p(1), &asked, None, now())
        .await?
        .ok_or("no drawing")?;
    let out = edge_between(&lineage.edges, &pipeline_node(p(1)), &table_node(t(2)))
        .map(|edge| edge.to_json())
        .unwrap_or_default();
    assert_eq!(
        out["columnMappings"],
        json!([
            { "upstreamColumn": "amount", "downstreamColumn": "amount" },
            { "upstreamColumn": "order_id", "downstreamColumn": "order_id" },
        ])
    );
    let into = edge_between(&lineage.edges, &table_node(t(1)), &pipeline_node(p(1)))
        .map(|edge| edge.to_json())
        .unwrap_or_default();
    assert_eq!(
        into["columnMappings"],
        json!([
            { "upstreamColumn": "id", "downstreamColumn": "order_id" },
            { "upstreamColumn": "total", "downstreamColumn": "amount" },
        ])
    );
    // A table it writes no column of carries none, and is never the one whose order is said.
    let none = edge_between(&lineage.edges, &pipeline_node(p(1)), &table_node(t(3)));
    assert!(none.is_some_and(|edge| edge.column_mappings.is_none()));
    assert_eq!(
        lineage.column_order,
        Some(vec!["amount".to_string(), "order_id".to_string()])
    );
    assert_eq!(*graph.column_order_reads.lock(), vec![t(2)]);
    // Only its own runs' columns are read.
    assert!(graph
        .column_reads
        .lock()
        .iter()
        .any(|(_, pipeline)| *pipeline == Some(p(1))));
    Ok(())
}

// ---- Drawing more ----------------------------------------------------------------------

fn expand_request(body: Value) -> Result<ExpandRequest, String> {
    read_expand_request(&body)
}

#[tokio::test]
async fn pressing_a_tables_count_draws_its_next_ten_problems_first_and_counts_the_rest(
) -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    for index in 0..25 {
        let id = t(100 + index);
        if index == 24 {
            graph.late_table(id);
        } else {
            graph.table(id);
        }
        graph.feeds(id, t(1)).last_seen_at = Some(hours_ago(i64::from(index) + 1));
    }
    let lineage = build(&graph, t(1), 1).await?;
    let drawn: Vec<Value> = lineage
        .nodes
        .iter()
        .filter_map(|node| {
            node.data_asset_id().map(
                |id| json!({ "dataAssetId": id, "side": node.side.as_str(), "depth": node.depth }),
            )
        })
        .collect();
    assert_eq!(card(&lineage, t(1))["hiddenUpstreamCount"], 15);
    let request = expand_request(json!({
        "focusNodeId": table_node(t(1)),
        "nodeId": table_node(t(1)),
        "side": "Upstream",
        "tables": drawn,
    }))?;
    let more = build_expansion(&graph, &request, now())
        .await?
        .ok_or("nothing found")?;
    assert_eq!(more.node_id, table_node(t(1)));
    assert_eq!(more.nodes.len(), MAX_DATA_LINEAGE_NEIGHBORS);
    assert_eq!(more.hidden_count, 5);
    // Never a table drawn already.
    let already: HashSet<Uuid> = table_ids(&lineage.nodes, None).into_iter().collect();
    assert!(table_ids(&more.nodes, None)
        .iter()
        .all(|id| !already.contains(id)));
    // Each new table is joined to the card, at a step past it.
    for node in &more.nodes {
        assert_eq!(node.depth, -1);
        assert!(edge_between(&more.edges, &node.id, &table_node(t(1))).is_some());
    }
    // Their open alerts are read for them alone.
    let last = graph.alert_reads.lock().last().cloned().unwrap_or_default();
    assert_eq!(last.len(), MAX_DATA_LINEAGE_NEIGHBORS);
    assert_eq!(more.hidden_dashboard_count, None);
    Ok(())
}

#[tokio::test]
async fn drawing_more_never_draws_a_table_twice_and_joins_it_instead() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=4 {
        graph.table(t(index));
    }
    // 2 -> 1 (the table), 3 -> 2, 4 -> 2, and 3 drawn already downstream (round a circle).
    graph.feeds(t(2), t(1));
    graph.feeds(t(3), t(2));
    graph.feeds(t(4), t(2));
    graph.feeds(t(1), t(3));
    let request = expand_request(json!({
        "focusNodeId": table_node(t(1)),
        "nodeId": table_node(t(2)),
        "side": "Upstream",
        "tables": [
            { "dataAssetId": t(1), "side": "Focus", "depth": 0 },
            { "dataAssetId": t(2), "side": "Upstream", "depth": -1 },
            { "dataAssetId": t(3), "side": "Downstream", "depth": 1 },
        ],
        "dataDashboardIds": [],
    }))?;
    let more = build_expansion(&graph, &request, now())
        .await?
        .ok_or("nothing found")?;
    assert_eq!(table_ids(&more.nodes, None), vec![t(4)]);
    assert_eq!(more.nodes[0].depth, -2);
    // The card's own arrow to a table drawn elsewhere is drawn, and that table never counted.
    let pairs = feeds_pairs(&more.edges);
    assert!(pairs.contains(&pair(t(3), t(2))));
    assert!(pairs.contains(&pair(t(4), t(2))));
    assert_eq!(more.hidden_count, 0);
    // A card whose table is not the project's is not found.
    let gone = expand_request(json!({
        "focusNodeId": table_node(t(1)),
        "nodeId": table_node(t(9)),
        "side": "Upstream",
        "tables": [{ "dataAssetId": t(9), "side": "Upstream", "depth": -1 }],
    }))?;
    assert_eq!(build_expansion(&graph, &gone, now()).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_pipelines_own_card_draws_the_rest_of_what_it_reads() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.pipeline(p(1));
    let reads: Vec<Uuid> = (100..112).map(t).collect();
    for id in &reads {
        graph.table(*id);
    }
    graph.table(t(1));
    graph.runs(p(1), &reads, &[t(1)], hours_ago(1));
    let lineage = build_of_pipeline(&graph, p(1), 1).await?;
    let drawn: Vec<Value> = lineage
        .nodes
        .iter()
        .filter_map(|node| {
            node.data_asset_id().map(
                |id| json!({ "dataAssetId": id, "side": node.side.as_str(), "depth": node.depth }),
            )
        })
        .collect();
    let request = expand_request(json!({
        "focusNodeId": pipeline_node(p(1)),
        "nodeId": pipeline_node(p(1)),
        "side": "Upstream",
        "tables": drawn,
    }))?;
    let more = build_expansion(&graph, &request, now())
        .await?
        .ok_or("nothing found")?;
    assert_eq!(more.nodes.len(), 2);
    assert_eq!(more.hidden_count, 0);
    for node in &more.nodes {
        assert!(edge_between(&more.edges, &node.id, &pipeline_node(p(1))).is_some());
    }
    // A pipeline that is not the project's is not found.
    let gone = expand_request(json!({
        "focusNodeId": pipeline_node(p(9)),
        "nodeId": pipeline_node(p(9)),
        "side": "Downstream",
        "tables": [],
    }))?;
    assert_eq!(build_expansion(&graph, &gone, now()).await?, None);
    Ok(())
}

#[tokio::test]
async fn new_dashboards_on_the_tables_drawn_now_are_drawn_and_the_rest_counted() -> TestResult {
    let mut graph = MemoryGraph::default();
    graph.table(t(1));
    for index in 0..12 {
        graph.table(t(100 + index));
        graph.feeds(t(1), t(100 + index)).last_seen_at = Some(hours_ago(i64::from(index) + 1));
    }
    // One on a table drawn now and on one drawn before; one drawn already.
    graph.dashboard(d(1), "A new one", &[t(111), t(100)]);
    graph.dashboard(d(2), "Drawn already", &[t(110), t(101)]);
    let request = expand_request(json!({
        "focusNodeId": table_node(t(1)),
        "nodeId": table_node(t(1)),
        "side": "Downstream",
        "tables": (0..10).map(|index| json!({
            "dataAssetId": t(100 + index), "side": "Downstream", "depth": 1
        })).collect::<Vec<Value>>(),
        "dataDashboardIds": [d(2)],
    }))?;
    let more = build_expansion(&graph, &request, now())
        .await?
        .ok_or("nothing found")?;
    let dashboard = node_of(&more.nodes, &format!("dashboard:{}", d(1)));
    assert_eq!(dashboard.map(|node| node.depth), Some(2));
    // A new one has an arrow from every drawn table it reads; one drawn already only from the
    // tables drawn now.
    let reads: Vec<(String, String)> = more
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Reads)
        .map(|edge| (edge.source.clone(), edge.target.clone()))
        .collect();
    assert!(reads.contains(&(table_node(t(100)), format!("dashboard:{}", d(1)))));
    assert!(reads.contains(&(table_node(t(111)), format!("dashboard:{}", d(1)))));
    assert!(reads.contains(&(table_node(t(110)), format!("dashboard:{}", d(2)))));
    assert!(!reads.contains(&(table_node(t(101)), format!("dashboard:{}", d(2)))));
    assert!(node_of(&more.nodes, &format!("dashboard:{}", d(2))).is_none());
    assert_eq!(more.hidden_dashboard_count, Some(0));
    Ok(())
}

// ---- What a caller limited to some tables reads -----------------------------------------

/// A caller who may read every table and pipeline but HR's.
struct NotHr {
    tables: HashSet<Uuid>,
    pipelines: HashSet<Uuid>,
}

#[async_trait]
impl Readable for NotHr {
    async fn readable_table_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        Ok(ids
            .iter()
            .copied()
            .filter(|id| !self.tables.contains(id))
            .collect())
    }

    async fn readable_pipeline_ids(&self, ids: &[Uuid]) -> Result<HashSet<Uuid>, DbError> {
        Ok(ids
            .iter()
            .copied()
            .filter(|id| !self.pipelines.contains(id))
            .collect())
    }
}

#[tokio::test]
async fn a_limited_caller_is_never_told_of_what_they_may_not_read() -> TestResult {
    let mut graph = MemoryGraph::default();
    for index in 1..=5 {
        graph.table(t(index));
    }
    // HR's table 3 is late and alerting, and lies between theirs; 5 lies only past it.
    graph.late_table(t(3));
    graph.open_alerts.insert(t(3), 4);
    graph.pipeline(p(1));
    graph.pipeline(p(2));
    graph.feeds(t(2), t(1)).data_pipeline_id = Some(p(2));
    graph.feeds(t(3), t(1));
    graph.feeds(t(5), t(3));
    graph.feeds(t(4), t(1));
    graph.writes(p(2), t(4), hours_ago(1));
    graph.dashboard(d(1), "Theirs and HR's", &[t(1), t(3)]);
    graph.dashboard(d(2), "HR's", &[t(3)]);
    let hr = NotHr {
        tables: HashSet::from([t(3), t(5)]),
        pipelines: HashSet::from([p(2)]),
    };
    let scoped = ScopedReader::new(&graph, &hr);
    let lineage = build_table(&scoped, t(1), &drawing(3), now())
        .await?
        .ok_or("no drawing")?;
    let mut drawn = table_ids(&lineage.nodes, None);
    drawn.sort();
    assert_eq!(drawn, vec![t(1), t(2), t(4)]);
    // An arrow between two of theirs is drawn without the pipeline they may not read, which is
    // never drawn writing a table either.
    let arrow = edge_between(&lineage.edges, &table_node(t(2)), &table_node(t(1)));
    assert!(arrow.is_some_and(|edge| edge.pipelines.is_empty()));
    assert!(node_of(&lineage.nodes, &pipeline_node(p(2))).is_none());
    // No card counts a table they may not read.
    assert_eq!(card(&lineage, t(1))["hiddenUpstreamCount"], 0);
    assert_eq!(lineage.hidden_upstream_total, Some(0));
    // The dashboard on both is drawn reading theirs alone; HR's alone is not.
    let reads: Vec<String> = lineage
        .edges
        .iter()
        .filter(|edge| edge.kind == EdgeKind::Reads)
        .map(|edge| edge.source.clone())
        .collect();
    assert_eq!(reads, vec![table_node(t(1))]);
    assert!(node_of(&lineage.nodes, &format!("dashboard:{}", d(2))).is_none());
    // Open alerts are asked of their tables alone.
    assert!(graph
        .alert_reads
        .lock()
        .iter()
        .all(|read| !read.contains(&t(3))));
    // A table they may not read is no drawing at all.
    let scoped = ScopedReader::new(&graph, &hr);
    assert_eq!(build_table(&scoped, t(3), &drawing(3), now()).await?, None);
    // Nor is a pipeline they may not read.
    let scoped = ScopedReader::new(&graph, &hr);
    assert_eq!(
        build_pipeline(&scoped, p(2), &drawing(1), None, now()).await?,
        None
    );
    Ok(())
}

#[tokio::test]
async fn a_limited_callers_request_to_draw_more_keeps_their_tables_alone() -> TestResult {
    let hr = NotHr {
        tables: HashSet::from([t(3)]),
        pipelines: HashSet::new(),
    };
    let request = expand_request(json!({
        "focusNodeId": table_node(t(1)),
        "nodeId": table_node(t(1)),
        "side": "Upstream",
        "tables": [
            { "dataAssetId": t(2), "side": "Upstream", "depth": -1 },
            { "dataAssetId": t(3), "side": "Upstream", "depth": -1 },
        ],
    }))?;
    let kept = keep_readable_request(&request, &hr)
        .await?
        .ok_or("not theirs")?;
    let kept_ids: Vec<Uuid> = kept
        .tables
        .iter()
        .map(|table| table.data_asset_id)
        .collect();
    assert_eq!(kept_ids, vec![t(2), t(1)]);
    // A drawing about a table they may not read, or a card of one pressed, is not theirs.
    let theirs_not = expand_request(json!({
        "focusNodeId": table_node(t(1)),
        "nodeId": table_node(t(3)),
        "side": "Upstream",
        "tables": [{ "dataAssetId": t(3), "side": "Upstream", "depth": -1 }],
    }))?;
    assert_eq!(keep_readable_request(&theirs_not, &hr).await?, None);
    Ok(())
}
