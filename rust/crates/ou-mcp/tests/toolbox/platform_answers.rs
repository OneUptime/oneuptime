//! What OneUptime AI reads that the platform answers as it answers the Dashboard - whether a data
//! table is fresh, its lineage, what the threat feeds list - and how active a value was in the
//! security events: what the model is told, and what stands under the answer.

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_ai::shared_tool_reads::{PlatformAnswers, TableAnswer, TablesAsked, ThreatListing};
use ou_db_ch::testing::fresh_clickhouse;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::server_products::ServerProducts;
use ou_db_pg::{DbError, ReadAudience, UserPermission};
use ou_mcp::SharedToolReads;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::harness::{insert, iso, TestResult, PAYMENTS, PROJECT_A, PROJECT_B, USER};
use crate::security::event;
use crate::shared_reads::{member, person, Server};
use crate::shared_telemetry::fields;
use crate::shown::shown_to;

const ORDERS: &str = "00000000-0000-4000-8000-0000000000d1";
const RAW_ORDERS: &str = "00000000-0000-4000-8000-0000000000d2";
const REVENUE: &str = "00000000-0000-4000-8000-0000000000d3";

/// A platform that watches three tables of project A for [`USER`], two of them called orders, and
/// whose one feed lists one network.
#[derive(Debug)]
struct Watched;

impl Watched {
    fn tables(asked: &TablesAsked<'_>, say: impl Fn(&str) -> String) -> Vec<TableAnswer> {
        assert_eq!(asked.project_id.to_string(), PROJECT_A);
        assert_eq!(asked.props.user_id.as_deref(), Some(USER));
        let name = format!(".{}", asked.reference);
        [
            (ORDERS, "public.orders"),
            (RAW_ORDERS, "raw.orders"),
            (REVENUE, "public.revenue"),
        ]
        .into_iter()
        .filter(|(_, table)| *table == asked.reference || table.ends_with(&name))
        .map(|(id, table)| TableAnswer {
            data_asset_id: id.to_owned(),
            table: table.to_owned(),
            answer: say(table),
        })
        .collect()
    }
}

#[async_trait]
impl PlatformAnswers for Watched {
    async fn listed_by_threat_feeds(
        &self,
        _: &ClickHouseClient,
        project_id: Uuid,
        values: &[String],
        _: DateTime<Utc>,
    ) -> Result<Vec<ThreatListing>, String> {
        assert_eq!(project_id.to_string(), PROJECT_A);
        let listed = values.iter().filter(|value| value.starts_with("198.51."));
        Ok(listed
            .map(|value| ThreatListing {
                value: value.clone(),
                feed: "Networks".to_owned(),
                indicator: "ipv4-addr".to_owned(),
                confidence: 80.0,
                range: Some("198.51.100.0/24".to_owned()),
            })
            .collect())
    }

    async fn table_freshness(&self, asked: TablesAsked<'_>) -> Result<Vec<TableAnswer>, DbError> {
        Ok(Self::tables(&asked, |table| {
            format!("{table} (Shop) is fresh.")
        }))
    }

    async fn table_lineage(
        &self,
        asked: TablesAsked<'_>,
        depth: Option<&Value>,
    ) -> Result<Vec<TableAnswer>, DbError> {
        let steps = depth.map_or_else(|| "3".to_owned(), Value::to_string);
        Ok(Self::tables(&asked, |table| {
            format!("{table} (Shop): fresh. Its lineage, {steps} steps each way.")
        }))
    }
}

#[tokio::test]
async fn a_data_table_is_told_as_the_platform_tells_it() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    server.reads = SharedToolReads::default().with_platform(Arc::new(Watched));

    let one = server
        .answer(
            &member(),
            "get_data_table_freshness",
            json!({ "table": "public.revenue" }),
        )
        .await??;
    assert_eq!(
        one.text,
        "Data table public.revenue\npublic.revenue (Shop) is fresh."
    );
    assert_eq!(one.row_count, Some(1));
    let source = one.details.ok_or("no source")?;
    assert_eq!(
        source.words,
        Some(json!({
            "template": "Data table {{table}}", "values": { "table": "public.revenue" },
        }))
    );
    let page = json!({ "type": "DataTableView", "params": { "dataAssetId": REVENUE } });
    assert_eq!(source.target, Some(page));
    assert_eq!(source.widget, None);

    // Each table of a name is told of, and none of them is the page.
    let both = server
        .answer(
            &member(),
            "get_data_table_freshness",
            json!({ "table": "orders" }),
        )
        .await??;
    assert_eq!(
        both.text,
        "Data tables called \"orders\" - 2 found\n2 watched tables are called \"orders\":\n- public.orders (Shop) is fresh.\n- raw.orders (Shop) is fresh."
    );
    assert_eq!(both.details.ok_or("no source")?.target, None);

    let lineage = server
        .answer(
            &member(),
            "get_data_table_lineage",
            json!({ "table": "public.revenue", "depth": 2 }),
        )
        .await??;
    assert_eq!(
        lineage.text,
        "Lineage of public.revenue\npublic.revenue (Shop): fresh. Its lineage, 2 steps each way."
    );
    let page = json!({ "type": "DataTableLineageView", "params": { "dataAssetId": REVENUE } });
    assert_eq!(lineage.details.ok_or("no source")?.target, Some(page));
    let both = server
        .told(
            &member(),
            "get_data_table_lineage",
            json!({ "table": "orders" }),
        )
        .await?;
    assert_eq!(
        both,
        "Lineage of tables called \"orders\" - 2 found\n2 watched tables are called \"orders\". The lineage of each:\n\npublic.orders (Shop): fresh. Its lineage, 3 steps each way.\n\nraw.orders (Shop): fresh. Its lineage, 3 steps each way."
    );

    for tool in ["get_data_table_freshness", "get_data_table_lineage"] {
        let none = server
            .told(&member(), tool, json!({ "table": "nothing" }))
            .await?;
        assert!(
            none.starts_with("No table Data Observability watches is called \"nothing\"."),
            "{none}"
        );
        let unnamed = server.answer(&member(), tool, json!({})).await?;
        assert_eq!(
            unnamed.err().as_deref(),
            Some("table is required: a table's schema.table key, its name, or its ID.")
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_data_table_is_told_of_to_nobody_who_may_not_read_one() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let asked = json!({ "table": "public.revenue" });
    let tools = ["get_data_table_freshness", "get_data_table_lineage"];

    // A server without the platform's answers says so, and tells nothing.
    for tool in tools {
        let nothing = server.answer(&member(), tool, asked.clone()).await?;
        assert_eq!(
            nothing.err().as_deref(),
            Some("This server cannot read that. Nothing was read.")
        );
    }

    server.reads = SharedToolReads::default().with_platform(Arc::new(Watched));
    let guard = person(vec![UserPermission::allow("SecurityViewer")]);
    for tool in tools {
        let refused = server.answer(&guard, tool, asked.clone()).await??;
        assert!(!refused.success, "{refused:?}");
        assert_eq!(
            refused.error_message,
            Some(format!("Permission denied for tool: {tool}"))
        );
    }

    let only_alerts = ServerProducts::new(Arc::clone(&server.service), "alerts", false);
    server.reads = SharedToolReads::of(only_alerts).with_platform(Arc::new(Watched));
    for tool in tools {
        let off = server.answer(&member(), tool, asked.clone()).await??;
        assert!(!off.success, "{off:?}");
        assert!(
            off.text
                .starts_with("Not done: Data Observability is switched off on this server."),
            "{}",
            off.text
        );
    }
    Ok(())
}

#[tokio::test]
async fn what_a_threat_feed_lists_is_told_with_its_range() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    server.clickhouse = Some(client);
    server.reads = SharedToolReads::default().with_platform(Arc::new(Watched));
    let owner = person(vec![UserPermission::allow("ProjectOwner")]);
    // The feeds are kept in lower case, and a value asked for twice is looked up once.
    let asked = json!({
        "values": ["198.51.100.7", "Shop.example.com", "shop.example.com"],
        "value": "198.51.100.7",
    });

    let found = server
        .answer(&owner, "lookup_threat_intel", asked.clone())
        .await??;
    assert_eq!(
        found.text,
        "Threat intel lookup of 2 values: 1 known-bad\n- value=198.51.100.7 | match=known-bad | feed=Networks | indicator=ipv4-addr | confidence=80 | range=198.51.100.0/24\n- value=shop.example.com | match=no match"
    );
    assert_eq!(found.row_count, Some(1));
    let source = found.details.ok_or("no source")?;
    assert_eq!(source.target, Some(json!({ "type": "ThreatIntel" })));

    let table = shown_to(&owner, &server, "lookup_threat_intel", asked).await?;
    assert_eq!(table["title"], "Threat intel (1 of 2 known-bad)");
    assert_eq!(
        table["data"]["rows"],
        json!([
            { "value": "198.51.100.7", "match": "Known-bad", "feed": "Networks", "confidence": 80 },
            { "value": "shop.example.com", "match": "No match" },
        ])
    );

    // A member of the project does not read its security data.
    let refused = server
        .answer(
            &member(),
            "lookup_threat_intel",
            json!({ "values": ["198.51.100.7"] }),
        )
        .await??;
    assert_eq!(
        refused.error_message.as_deref(),
        Some("Permission denied for tool: lookup_threat_intel")
    );
    let nothing = server
        .answer(&owner, "lookup_threat_intel", json!({ "values": [" "] }))
        .await?;
    assert_eq!(
        nothing.err().as_deref(),
        Some("values is required: the IP addresses, domains, URLs or file hashes to look up.")
    );
    Ok(())
}

#[tokio::test]
async fn how_active_a_value_was_is_counted_over_every_event_its_reader_sees() -> TestResult {
    let mut server = ou_testkit::or_skip!(Server::new().await?);
    let (_ch, client) = ou_testkit::or_skip!(fresh_clickhouse().await?);
    let now = Utc::now();
    let of = |project: &str, minutes: i64, more: Value| {
        event(project, now - Duration::minutes(minutes), more)
    };
    let alice = json!({ "observables": ["alice", "198.51.100.7"], "severityId": 2 });
    // More than the newest two thousand events, which a list would stop at.
    let mut events: Vec<Value> = (0..2_100).map(|_| of(PROJECT_A, 5, json!({}))).collect();
    events.extend((0..3).map(|_| of(PROJECT_A, 90, alice.clone())));
    let mut finding = alice.clone();
    finding["severityId"] = json!(5);
    finding["classUid"] = json!(2004);
    events.push(of(PROJECT_A, 30 * 60, finding));
    let mut of_payments = alice.clone();
    of_payments["primaryEntityId"] = json!(PAYMENTS);
    events.push(of(PROJECT_A, 90, of_payments));
    events.push(of(PROJECT_A, 10 * 24 * 60, alice.clone()));
    events.push(of(PROJECT_B, 90, alice));
    insert(&client, "SecurityEventItemV1", &events).await?;
    server.clickhouse = Some(client);

    let owner = person(vec![UserPermission::allow("ProjectOwner")]);
    let for_all_readers = ReadAudience {
        telemetry_blocked_ids: vec![PAYMENTS.to_owned()],
        ..ReadAudience::of_project(Uuid::parse_str(PROJECT_A)?)
    };
    let asked = json!({ "values": ["alice", "Alice"] });
    for (who, props, count) in [
        ("an owner", owner.clone(), "5"),
        ("a run for all readers", for_all_readers.read_props(), "4"),
    ] {
        let told = server
            .told(&props, "security_entity_activity", asked.clone())
            .await?;
        assert!(
            told.starts_with(
                "Security activity of 2 values over 168 hours\nWindow: the last 168 hour(s), "
            ),
            "{who}: {told}"
        );
        assert_eq!(fields(&told, "value"), ["alice", "Alice"], "{who}: {told}");
        assert_eq!(fields(&told, "events"), [count, "0"], "{who}: {told}");
        assert_eq!(fields(&told, "findings"), ["1", "0"], "{who}: {told}");
        assert_eq!(
            fields(&told, "worstSeverity"),
            ["Critical"],
            "{who}: {told}"
        );
        assert_eq!(
            fields(&told, "firstSeen"),
            [iso(now - Duration::minutes(30 * 60))],
            "{who}: {told}"
        );
        assert_eq!(
            fields(&told, "note"),
            ["not seen in window, spelled exactly so (case counts)"],
            "{who}: {told}"
        );
    }

    // Over a day, the finding is not in it.
    let day = json!({ "values": ["alice"], "hours": 24 });
    let told = server
        .told(&owner, "security_entity_activity", day.clone())
        .await?;
    assert_eq!(fields(&told, "events"), ["4"], "{told}");
    assert_eq!(fields(&told, "worstSeverity"), ["Low"], "{told}");
    let table = shown_to(&owner, &server, "security_entity_activity", day).await?;
    assert_eq!(table["title"], "Entity activity");
    assert_eq!(table["description"], "The last 24 hours");
    assert_eq!(table["data"]["rows"][0]["events"], json!(4));
    Ok(())
}
