//! A table's lineage, a pipeline's, and drawing more of either, asked over HTTP of a platform on
//! a database copied from Node's baseline: what each answers, read from the project's own rows as
//! the caller may read them.

use crate::common::{api_key_headers, bearer, resolver, TestResult};
use crate::support::{refused, Caller, Platform};
use axum::http::StatusCode;
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use uuid::Uuid;

/// The project's tables, its pipeline, an open alert and a dashboard.
struct Seeded {
    raw: Uuid,
    orders: Uuid,
    revenue: Uuid,
    report: Uuid,
    load: Uuid,
    sync: Uuid,
    dashboard: Uuid,
    private_alert: Uuid,
}

/// raw -(load)-> orders -> revenue -> report; a sync loads raw from outside; revenue has an open
/// alert and a private one; a dashboard reads revenue.
async fn seed(platform: &Platform) -> TestResult<Seeded> {
    let of = Seeded {
        raw: Uuid::new_v4(),
        orders: Uuid::new_v4(),
        revenue: Uuid::new_v4(),
        report: Uuid::new_v4(),
        load: Uuid::new_v4(),
        sync: Uuid::new_v4(),
        dashboard: Uuid::new_v4(),
        private_alert: Uuid::new_v4(),
    };
    let Seeded {
        raw,
        orders,
        revenue,
        report,
        load,
        sync,
        dashboard,
        private_alert,
    } = &of;
    let (store, connection, open, resolved, severity, monitor, status) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (alert, closed) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind")
                   VALUES ('{store}', 1, '{{project}}', 'Shop', 'manual:1', 'PostgreSQL')"#
            ),
            &format!(
                r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "dataStoreName", "assetKey",
                                            "schemaName", "name", "assetKind", "lastChangedAt", "updateIntervalInSeconds",
                                            "isDropped", "columns", "deletedAt")
                   VALUES ('{raw}', 1, '{{project}}', '{store}', 'Shop', 'raw.orders', 'raw', 'orders', 'Table',
                           now() - interval '30 minutes', 3600, false, NULL, NULL),
                          ('{orders}', 1, '{{project}}', '{store}', 'Shop', 'public.orders', 'public', 'orders', 'Table',
                           now() - interval '30 minutes', 3600, false,
                           '[{{"name": "id", "type": "uuid"}}, {{"name": "amount", "type": "numeric"}}]', NULL),
                          ('{revenue}', 1, '{{project}}', '{store}', 'Shop', 'public.revenue', 'public', 'revenue', 'Table',
                           now() - interval '1 day', 3600, false, NULL, NULL),
                          ('{report}', 1, '{{project}}', '{store}', 'Shop', 'public.report', 'public', 'report', 'View',
                           NULL, NULL, false, NULL, NULL),
                          ('{}', 1, '{{project}}', '{store}', 'Shop', 'public.gone', 'public', 'gone', 'Table',
                           now(), 3600, false, NULL, now())"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataPipeline" ("_id", "version", "projectId", "jobNamespace", "jobName", "pipelineKey",
                                               "lastRunState", "lastRunStartedAt", "lastErrorMessage")
                   VALUES ('{load}', 1, '{{project}}', 'airflow', 'load_orders', 'airflow/load_orders',
                           'FAIL', '2026-12-17T10:00:00Z', 'relation does not exist'),
                          ('{sync}', 1, '{{project}}', 'fivetran', 'shopify_sync', 'fivetran/shopify_sync',
                           'COMPLETE', '2026-12-17T09:00:00Z', NULL)"#
            ),
            // The load's run: it wrote orders, reading raw; the sync wrote raw from outside.
            &format!(
                r#"INSERT INTO "DataAssetLineage" ("version", "projectId", "upstreamDataAssetId", "downstreamDataAssetId",
                                                   "dataPipelineId", "edgeKey", "firstSeenAt", "lastSeenAt", "source",
                                                   "columnMappings")
                   VALUES (1, '{{project}}', NULL, '{orders}', '{load}', 'w1', now(), '2026-12-17T10:30:00Z', 'Pipeline', NULL),
                          (1, '{{project}}', '{raw}', '{orders}', '{load}', 'e1', now(), '2026-12-17T10:30:00Z', 'Pipeline',
                           '[{{"upstreamColumn": "id", "downstreamColumn": "id"}}, {{"upstreamColumn": "total", "downstreamColumn": "amount"}}]'),
                          (1, '{{project}}', NULL, '{raw}', '{sync}', 'w2', now(), '2026-12-17T09:30:00Z', 'Pipeline', NULL),
                          (1, '{{project}}', '{orders}', '{revenue}', NULL, 'e2', now(), '2026-12-17T11:00:00Z', 'Query History', NULL),
                          (1, '{{project}}', '{orders}', '{revenue}', NULL, 'e5', now(), '2026-12-17T08:00:00Z', 'Telepathy', NULL),
                          (1, '{{project}}', '{revenue}', '{report}', NULL, 'e3', now(), '2026-12-17T11:00:00Z', 'View Definition', NULL),
                          (1, '{{project}}', '{revenue}', '{}', NULL, 'e4', now(), '2026-12-17T11:00:00Z', 'Telepathy', NULL)"#,
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "DataBiConnection" ("_id", "version", "projectId", "name", "tool")
                   VALUES ('{connection}', 1, '{{project}}', 'BI', 'Metabase')"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboard" ("_id", "version", "projectId", "dataBiConnectionId", "tool", "externalId",
                                                "name", "url")
                   VALUES ('{dashboard}', 1, '{{project}}', '{connection}', 'Metabase', '1', 'Revenue today',
                           'https://metabase.example.com/dashboard/1')"#
            ),
            &format!(
                r#"INSERT INTO "DataDashboardDataAsset" ("dataDashboardId", "dataAssetId")
                   VALUES ('{dashboard}', '{revenue}')"#
            ),
            &format!(
                r##"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
                   VALUES ('{status}', 1, '{{project}}', 'Operational', 'operational', '#00ff00', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                                          "currentMonitorStatusId")
                   VALUES ('{monitor}', 1, '{{project}}', 'Revenue fresh', '{monitor}', 'Metrics', '{status}')"#
            ),
            &format!(
                r##"INSERT INTO "AlertState" ("_id", "version", "projectId", "name", "color", "order",
                                              "isCreatedState", "isAcknowledgedState", "isResolvedState")
                   VALUES ('{open}', 1, '{{project}}', 'Identified', '#ff0000', 1, true, false, false),
                          ('{resolved}', 1, '{{project}}', 'Resolved', '#00ff00', 3, false, false, true)"##
            ),
            &format!(
                r##"INSERT INTO "AlertSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
                   VALUES ('{severity}', 1, '{{project}}', 'Critical', 'critical', '#ff0000', 1)"##
            ),
            &format!(
                r#"INSERT INTO "Alert" ("_id", "version", "projectId", "title", "alertNumberWithPrefix",
                                        "currentAlertStateId", "alertSeverityId", "monitorId", "isPrivate")
                   VALUES ('{alert}', 1, '{{project}}', 'Revenue is late', 'ALT-1', '{open}', '{severity}', '{monitor}', false),
                          ('{closed}', 1, '{{project}}', 'Revenue was late', 'ALT-2', '{resolved}', '{severity}', '{monitor}', false),
                          ('{private_alert}', 1, '{{project}}', 'Someone else''s', 'ALT-3', '{open}', '{severity}', '{monitor}', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataAlert" ("version", "projectId", "alertId", "dataAssetId", "dataStoreId")
                   VALUES (1, '{{project}}', '{alert}', '{revenue}', '{store}'),
                          (1, '{{project}}', '{closed}', '{revenue}', '{store}'),
                          (1, '{{project}}', '{private_alert}', '{revenue}', '{store}')"#
            ),
        ])
        .await?;
    Ok(of)
}

fn node<'a>(answer: &'a Value, id: &str) -> &'a Value {
    answer["nodes"]
        .as_array()
        .and_then(|nodes| nodes.iter().find(|node| node["id"] == id))
        .unwrap_or(&Value::Null)
}

fn edge<'a>(answer: &'a Value, source: &str, target: &str) -> &'a Value {
    answer["edges"]
        .as_array()
        .and_then(|edges| {
            edges
                .iter()
                .find(|edge| edge["source"] == source && edge["target"] == target)
        })
        .unwrap_or(&Value::Null)
}

fn table(id: &Uuid) -> String {
    format!("table:{id}")
}

fn pipeline(id: &Uuid) -> String {
    format!("pipeline:{id}")
}

#[tokio::test]
async fn a_tables_lineage_is_drawn_from_the_projects_rows_as_its_reader_may_see_them() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let of = seed(&platform).await?;
    let lineage = platform
        .ask(
            &ada,
            "/tables/lineage",
            json!({ "dataAssetId": of.orders, "depth": "2" }),
        )
        .await?;
    assert_eq!(lineage["focusNodeId"], table(&of.orders));
    assert_eq!(lineage["depth"], 2);
    assert_eq!(lineage["isTruncated"], false);
    assert_eq!(
        node(&lineage, &table(&of.orders)),
        &json!({
            "id": table(&of.orders),
            "kind": "Table",
            "side": "Focus",
            "depth": 0,
            "name": "public.orders",
            "dataAssetId": of.orders.to_string(),
            "database": "Shop",
            "assetKind": "Table",
            "freshness": "Fresh",
            "lateBySeconds": 0,
            "isDropped": false,
            "openAlertCount": 0,
            "hiddenUpstreamCount": 0,
            "hiddenDownstreamCount": 0,
        })
    );
    assert_eq!(node(&lineage, &table(&of.raw))["depth"], -1);
    assert_eq!(node(&lineage, &table(&of.revenue))["depth"], 1);
    assert_eq!(node(&lineage, &table(&of.revenue))["freshness"], "Late");
    // Its open alerts as the member may see them: not the resolved one, nor the private one.
    assert_eq!(node(&lineage, &table(&of.revenue))["openAlertCount"], 1);
    assert_eq!(node(&lineage, &table(&of.report))["freshness"], "Not Applicable");
    // A table deleted from the project is neither drawn nor counted.
    assert_eq!(
        node(&lineage, &table(&of.revenue))["hiddenDownstreamCount"],
        0
    );
    assert_eq!(lineage["nodes"].as_array().map(Vec::len), Some(6));
    // The load builds orders from a watched table: told on that arrow, its failed run named.
    assert_eq!(
        edge(&lineage, &table(&of.raw), &table(&of.orders)),
        &json!({
            "id": format!("Feeds:{}>{}", table(&of.raw), table(&of.orders)),
            "source": table(&of.raw),
            "target": table(&of.orders),
            "kind": "Feeds",
            "seenIn": ["Pipeline"],
            "pipelines": [{ "dataPipelineId": of.load.to_string(), "name": "load_orders", "lastRunState": "FAIL" }],
            "lastSeenAt": "2026-12-17T10:30:00.000Z",
        })
    );
    // Every row of an arrow together, a source the column does not know read as a run's.
    assert_eq!(
        edge(&lineage, &table(&of.orders), &table(&of.revenue))["seenIn"],
        json!(["Pipeline", "Query History"])
    );
    assert_eq!(
        edge(&lineage, &table(&of.orders), &table(&of.revenue))["lastSeenAt"],
        "2026-12-17T11:00:00.000Z"
    );
    // The sync loads raw from outside, a step before it.
    assert_eq!(
        node(&lineage, &pipeline(&of.sync)),
        &json!({
            "id": pipeline(&of.sync),
            "kind": "Pipeline",
            "side": "Upstream",
            "depth": -2,
            "name": "shopify_sync",
            "dataPipelineId": of.sync.to_string(),
            "jobNamespace": "fivetran",
            "lastRunState": "COMPLETE",
            "lastRunStartedAt": "2026-12-17T09:00:00.000Z",
            "lastErrorMessage": null,
        })
    );
    assert_eq!(
        edge(&lineage, &pipeline(&of.sync), &table(&of.raw))["lastSeenAt"],
        "2026-12-17T09:30:00.000Z"
    );
    assert!(node(&lineage, &pipeline(&of.load)).is_null());
    // The dashboard on revenue, a step after it.
    assert_eq!(
        node(&lineage, &format!("dashboard:{}", of.dashboard)),
        &json!({
            "id": format!("dashboard:{}", of.dashboard),
            "kind": "Dashboard",
            "side": "Downstream",
            "depth": 2,
            "name": "Revenue today",
            "dataDashboardId": of.dashboard.to_string(),
            "tool": "Metabase",
            "url": "https://metabase.example.com/dashboard/1",
        })
    );
    assert_eq!(lineage["hiddenDashboardCount"], 0);
    // The edges in one order: by their ids.
    let ids: Vec<&str> = lineage["edges"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|edge| edge["id"].as_str())
        .collect();
    let mut sorted = ids.clone();
    sorted.sort();
    assert_eq!(ids, sorted);
    // No arrow carries its columns unless asked.
    assert!(edge(&lineage, &table(&of.raw), &table(&of.orders))
        .get("columnMappings")
        .is_none());

    // Asked with its columns, the arrow carries what its rows named.
    let lineage = platform
        .ask(
            &ada,
            "/tables/lineage",
            json!({ "dataAssetId": of.orders, "withColumns": true }),
        )
        .await?;
    assert_eq!(
        edge(&lineage, &table(&of.raw), &table(&of.orders))["columnMappings"],
        json!([
            { "upstreamColumn": "id", "downstreamColumn": "id" },
            { "upstreamColumn": "total", "downstreamColumn": "amount" },
        ])
    );
    assert_eq!(lineage["depth"], 3);

    // A build in CI asks with a project API key.
    let key: Caller = api_key_headers(platform.project);
    let by_key = platform
        .ask(&key, "/tables/lineage", json!({ "dataAssetId": of.orders }))
        .await?;
    assert_eq!(by_key["focusNodeId"], table(&of.orders));

    for (body, why) in [
        (json!({}), "Name the table by its ID."),
        (json!({ "dataAssetId": "orders" }), "Name the table by its ID."),
        (json!({ "dataAssetId": Uuid::new_v4() }), "Table not found."),
    ] {
        let (status, answer) = platform.post(&ada, "/tables/lineage", body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    Ok(())
}

#[tokio::test]
async fn a_pipelines_lineage_is_the_tables_it_reads_and_writes() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let of = seed(&platform).await?;
    let lineage = platform
        .ask(
            &ada,
            "/pipelines/lineage",
            json!({ "dataPipelineId": of.load, "withColumns": true }),
        )
        .await?;
    assert_eq!(lineage["focusNodeId"], pipeline(&of.load));
    // A step each way unless asked for more.
    assert_eq!(lineage["depth"], 1);
    let own = node(&lineage, &pipeline(&of.load));
    assert_eq!(own["side"], "Focus");
    assert_eq!(own["lastErrorMessage"], "relation does not exist");
    assert_eq!(own["hiddenUpstreamCount"], 0);
    assert_eq!(own["hiddenDownstreamCount"], 0);
    assert_eq!(node(&lineage, &table(&of.raw))["side"], "Upstream");
    assert_eq!(node(&lineage, &table(&of.orders))["side"], "Downstream");
    // What lies beyond its tables is counted.
    assert_eq!(
        node(&lineage, &table(&of.orders))["hiddenDownstreamCount"],
        1
    );
    let read = edge(&lineage, &table(&of.raw), &pipeline(&of.load));
    assert_eq!(read["kind"], "Reads");
    assert_eq!(read["pipelines"], json!([]));
    assert_eq!(
        read["columnMappings"],
        json!([
            { "upstreamColumn": "id", "downstreamColumn": "id" },
            { "upstreamColumn": "total", "downstreamColumn": "amount" },
        ])
    );
    let write = edge(&lineage, &pipeline(&of.load), &table(&of.orders));
    assert_eq!(write["kind"], "Writes");
    assert_eq!(write["pipelines"][0]["lastRunState"], "FAIL");
    assert_eq!(
        write["columnMappings"],
        json!([
            { "upstreamColumn": "amount", "downstreamColumn": "amount" },
            { "upstreamColumn": "id", "downstreamColumn": "id" },
        ])
    );
    // The picker offers the columns in the order of the first table it writes.
    assert_eq!(lineage["columnOrder"], json!(["id", "amount"]));
    for (body, why) in [
        (json!({}), "Name the pipeline by its ID."),
        (json!({ "dataPipelineId": Uuid::new_v4() }), "Pipeline not found."),
    ] {
        let (status, answer) = platform.post(&ada, "/pipelines/lineage", body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    Ok(())
}

#[tokio::test]
async fn pressing_a_cards_count_draws_the_next_tables_where_they_are() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = platform.member("ProjectMember").await?;
    let of = seed(&platform).await?;
    // Drawn a step each way from orders, revenue's way down is pressed.
    let more = platform
        .ask(
            &ada,
            "/lineage/expand",
            json!({
                "focusNodeId": table(&of.orders),
                "nodeId": table(&of.revenue),
                "side": "Downstream",
                "tables": [
                    { "dataAssetId": of.orders, "side": "Focus", "depth": 0 },
                    { "dataAssetId": of.raw, "side": "Upstream", "depth": -1 },
                    { "dataAssetId": of.revenue, "side": "Downstream", "depth": 1 },
                ],
                "dataDashboardIds": [of.dashboard],
            }),
        )
        .await?;
    assert_eq!(more["nodeId"], table(&of.revenue));
    assert_eq!(more["side"], "Downstream");
    assert_eq!(more["hiddenCount"], 0);
    assert_eq!(more["nodes"].as_array().map(Vec::len), Some(1));
    assert_eq!(node(&more, &table(&of.report))["depth"], 2);
    assert_eq!(
        edge(&more, &table(&of.revenue), &table(&of.report))["seenIn"],
        json!(["View Definition"])
    );
    // The dashboard on revenue is drawn already, and no other is built on what is drawn now.
    assert_eq!(more["hiddenDashboardCount"], 0);
    assert_eq!(more["isTruncated"], false);

    let pipeline_card = platform
        .ask(
            &ada,
            "/lineage/expand",
            json!({
                "focusNodeId": pipeline(&of.load),
                "nodeId": pipeline(&of.load),
                "side": "Upstream",
                "tables": [],
            }),
        )
        .await?;
    assert_eq!(
        edge(&pipeline_card, &table(&of.raw), &pipeline(&of.load))["kind"],
        "Reads"
    );

    for (body, why) in [
        (json!({}), "Name the card the drawing is about: focusNodeId, as table:<table ID> or pipeline:<pipeline ID>."),
        (
            json!({ "focusNodeId": table(&Uuid::new_v4()), "nodeId": table(&Uuid::new_v4()),
                    "side": "Upstream", "tables": [] }),
            "The card to draw more of is not on the drawing: name it among the tables drawn.",
        ),
    ] {
        let (status, answer) = platform.post(&ada, "/lineage/expand", body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    let gone = Uuid::new_v4();
    for (body, why) in [
        (
            json!({ "focusNodeId": table(&gone), "nodeId": table(&gone), "side": "Upstream", "tables": [] }),
            "Table not found.",
        ),
        (
            json!({ "focusNodeId": pipeline(&gone), "nodeId": pipeline(&gone), "side": "Upstream", "tables": [] }),
            "Pipeline not found.",
        ),
    ] {
        let (status, answer) = platform.post(&ada, "/lineage/expand", body).await?;
        assert_eq!((status, answer), (StatusCode::BAD_REQUEST, refused(why)));
    }
    Ok(())
}

/// A member whose role reaches only the records labelled `label`.
async fn labelled_member(platform: &Platform, label: Uuid) -> TestResult<Caller> {
    // Registers the project with the resolver.
    platform.member("ProjectMember").await?;
    let user: &'static str = Box::leak(Uuid::new_v4().to_string().into_boxed_str());
    platform
        .run(&[&format!(
            r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
               VALUES ('{user}', 1, '{user}@example.com', 'Bo', '{user}')"#
        )])
        .await?;
    resolver().set_user_tenant_permissions(
        user,
        platform.project,
        UserTenantAccessPermission {
            permissions: vec![UserPermission {
                label_ids: vec![label.to_string()],
                ..UserPermission::allow("ProjectMember")
            }],
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    Ok(vec![("authorization", bearer(user)), ("tenantid", platform.project)])
}

#[tokio::test]
async fn a_member_limited_to_some_tables_is_never_told_of_the_others() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let of = seed(&platform).await?;
    let label = Uuid::new_v4();
    platform
        .run(&[
            &format!(
                r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'Finance', 'finance', '#000000')"##
            ),
            &format!(
                r#"INSERT INTO "DataAssetLabel" ("dataAssetId", "labelId")
                   VALUES ('{}', '{label}'), ('{}', '{label}')"#,
                of.orders, of.revenue
            ),
        ])
        .await?;
    let bo = labelled_member(&platform, label).await?;
    let lineage = platform
        .ask(&bo, "/tables/lineage", json!({ "dataAssetId": of.orders }))
        .await?;
    let mut drawn: Vec<String> = lineage["nodes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|node| node["kind"] == "Table")
        .filter_map(|node| node["dataAssetId"].as_str().map(str::to_string))
        .collect();
    drawn.sort();
    let mut theirs = vec![of.orders.to_string(), of.revenue.to_string()];
    theirs.sort();
    assert_eq!(drawn, theirs);
    // Not raw, not report, not the sync that loads raw, not counted on any card.
    assert!(node(&lineage, &pipeline(&of.sync)).is_null());
    assert_eq!(node(&lineage, &table(&of.orders))["hiddenUpstreamCount"], 0);
    assert_eq!(node(&lineage, &table(&of.revenue))["hiddenDownstreamCount"], 0);
    assert_eq!(lineage["hiddenUpstreamTotal"], 0);
    // A table they may not read is no drawing at all.
    let (status, answer) = platform
        .post(&bo, "/tables/lineage", json!({ "dataAssetId": of.raw }))
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Table not found."))
    );
    // Drawing more from one of theirs never places one of the others.
    let (status, answer) = platform
        .post(
            &bo,
            "/lineage/expand",
            json!({
                "focusNodeId": table(&of.orders),
                "nodeId": table(&of.raw),
                "side": "Upstream",
                "tables": [{ "dataAssetId": of.raw, "side": "Upstream", "depth": -1 }],
            }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (StatusCode::BAD_REQUEST, refused("Table not found."))
    );
    Ok(())
}
