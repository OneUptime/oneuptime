//! Node's `PowerBiDataflows.test.ts`, with its inputs and expectations.

use super::*;
use crate::data_observability::bi::tables::bi_table_name;
use chrono::{Duration, TimeZone};
use parking_lot::Mutex;

const SALES_STAGING: &str = "3b2e7a90-5c1d-4f8e-9a6b-0c1d2e3f4a5b";
const FINANCE_SHARED: &str = "7f1c4e55-544b-403f-b132-da0d3a024674";
const SALES_WORKSPACE: &str = "9a1c2b3d-4e5f-4a6b-8c7d-0e1f2a3b4c5d";

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 11, 19, 12, 0, 0)
        .single()
        .unwrap_or_default()
}

fn hours(count: i64) -> Duration {
    Duration::hours(count)
}

/// A dataflow's export, shaped as Power BI's model.json: its queries in the `pbi:mashup`
/// document - a parameter, a staging query loaded from SQL Server, an entity computed from it, one
/// from native SQL, and one linked from another dataflow - and its loaded entities.
fn sales_staging_export() -> Value {
    json!({
        "name": "Sales Staging",
        "description": "",
        "version": "1.0",
        "culture": "en-US",
        "modifiedTime": "2026-11-18T16:12:45.1188371+00:00",
        "pbi:mashup": {
            "fastCombine": false,
            "allowNativeQueries": false,
            "queriesMetadata": {
                "ServerName": {"queryId": "1d6f0a3e-1111-4c2a-9d1e-6f7a8b9c0d1e", "queryName": "ServerName"},
                "Staging Orders": {"queryId": "1d6f0a3e-2222-4c2a-9d1e-6f7a8b9c0d1e", "queryName": "Staging Orders", "loadEnabled": false},
                "Orders": {"queryId": "1d6f0a3e-3333-4c2a-9d1e-6f7a8b9c0d1e", "queryName": "Orders", "loadEnabled": true},
                "Returns": {"queryId": "1d6f0a3e-4444-4c2a-9d1e-6f7a8b9c0d1e", "queryName": "Returns", "loadEnabled": true},
                "Exchange Rates": {"queryId": "1d6f0a3e-5555-4c2a-9d1e-6f7a8b9c0d1e", "queryName": "Exchange Rates", "loadEnabled": true},
            },
            "document": format!("section Section1;\r\nshared ServerName = \"sql01.corp.acme.com\" meta [IsParameterQuery = true, IsParameterQueryRequired = true, Type = type text];\r\nshared #\"Staging Orders\" = let\r\n  Source = Sql.Database(ServerName, \"Sales\"),\r\n  #\"Navigation 1\" = Source{{[Schema = \"dbo\", Item = \"Orders\"]}}[Data]\r\nin\r\n  #\"Navigation 1\";\r\nshared Orders = let\r\n  Source = #\"Staging Orders\",\r\n  #\"Changed column type\" = Table.TransformColumnTypes(Source, {{{{\"Total\", type number}}}})\r\nin\r\n  #\"Changed column type\";\r\nshared Returns = let\r\n  Source = Value.NativeQuery(Sql.Database(ServerName, \"Sales\"), \"SELECT r.* FROM dbo.Returns r JOIN dbo.Orders o ON o.Id = r.OrderId\", null, [EnableFolding = true])\r\nin\r\n  Source;\r\nshared #\"Exchange Rates\" = let\r\n  Source = PowerPlatform.Dataflows(null),\r\n  Workspaces = Source{{[Id = \"Workspaces\"]}}[Data],\r\n  ws = Workspaces{{[workspaceId = \"{SALES_WORKSPACE}\"]}}[Data],\r\n  df = ws{{[dataflowId = \"{FINANCE_SHARED}\"]}}[Data],\r\n  Rates = df{{[entity = \"Rates\", version = \"\"]}}[Data]\r\nin\r\n  Rates;\r\n"),
        },
        "annotations": [],
        "entities": [{
            "$type": "LocalEntity",
            "name": "Orders",
            "description": "",
            "attributes": [{"name": "Total", "dataType": "double"}],
        }],
    })
}

fn finance_shared_export() -> Value {
    json!({
        "name": "Finance Shared",
        "version": "1.0",
        "pbi:mashup": {
            "fastCombine": false,
            "allowNativeQueries": false,
            "queriesMetadata": {"Rates": {"queryName": "Rates", "loadEnabled": true}},
            "document": "section Section1;\nshared Rates = let Source = Snowflake.Databases(\"acme.snowflakecomputing.com\", \"COMPUTE_WH\"), DB = Source{[Name=\"FINANCE\",Kind=\"Database\"]}[Data], S = DB{[Name=\"PUBLIC\",Kind=\"Schema\"]}[Data], T = S{[Name=\"FX_RATES\",Kind=\"Table\"]}[Data] in T;",
        },
    })
}

fn names(refs: &[BiTableRef]) -> Vec<String> {
    refs.iter()
        .map(|found| {
            format!(
                "{} ({}@{})",
                bi_table_name(found),
                found.engine.as_deref().unwrap_or("null"),
                found.host.as_deref().unwrap_or("null")
            )
        })
        .collect()
}

fn dataflow(
    id: &str,
    name: &str,
    workspace_id: &str,
    modified_at: Option<&str>,
) -> PowerBiDataflowName {
    PowerBiDataflowName {
        id: id.to_string(),
        name: name.to_string(),
        workspace_id: workspace_id.to_string(),
        modified_at: modified_at.map(str::to_string),
    }
}

fn index() -> PowerBiDataflowIndex {
    index_power_bi_dataflows(&[
        dataflow(
            SALES_STAGING,
            "Sales Staging",
            SALES_WORKSPACE,
            Some("2026-11-18T16:12:45.000Z"),
        ),
        dataflow(
            FINANCE_SHARED,
            "Finance Shared",
            SALES_WORKSPACE,
            Some("2026-11-01T09:00:00.000Z"),
        ),
        // Two dataflows of one name, in two workspaces.
        dataflow("dup-1", "Customers", "ws-a", None),
        dataflow("dup-2", "Customers", "ws-b", None),
    ])
}

/// A definition read now from `exported`, or refused when there is none.
fn definition(exported: Option<&Value>) -> PowerBiDataflowDefinition {
    PowerBiDataflowDefinition {
        modified_at: None,
        read_at: iso(now()),
        entities: exported.and_then(read_power_bi_dataflow_export),
        error: match exported {
            Some(_) => None,
            None => Some("Power BI answered 403: Forbidden".to_string()),
        },
        version: POWER_BI_DATAFLOW_READER_VERSION,
    }
}

fn entity(
    dataflow_id: Option<&str>,
    dataflow_name: Option<&str>,
    name: &str,
) -> PowerQueryDataflowEntity {
    PowerQueryDataflowEntity {
        workspace_id: None,
        workspace_name: None,
        dataflow_id: dataflow_id.map(str::to_string),
        dataflow_name: dataflow_name.map(str::to_string),
        entity: name.to_string(),
    }
}

fn definitions() -> HashMap<String, PowerBiDataflowDefinition> {
    HashMap::from([
        (
            SALES_STAGING.to_string(),
            definition(Some(&sales_staging_export())),
        ),
        (
            FINANCE_SHARED.to_string(),
            definition(Some(&finance_shared_export())),
        ),
    ])
}

fn source(engine: &str, host: &str, database: &str) -> PowerQuerySource {
    PowerQuerySource {
        engine: engine.to_string(),
        host: Some(host.to_string()),
        database: Some(database.to_string()),
    }
}

#[test]
fn each_query_an_entity_a_staging_querys_table_through_a_computed_entity_native_sql_a_parameter_for_the_server(
) {
    let entities = read_power_bi_dataflow_export(&sales_staging_export()).unwrap_or_default();
    assert_eq!(
        entities.names(),
        [
            "ServerName",
            "Staging Orders",
            "Orders",
            "Returns",
            "Exchange Rates"
        ]
    );
    let read = |name: &str| entities.get(name).cloned().unwrap_or_default();
    // The entity reads the staging query, which reads SQL Server through the parameter.
    assert_eq!(
        names(&read("Orders").tables),
        ["Sales.dbo.Orders (sqlserver@sql01.corp.acme.com)"]
    );
    assert_eq!(
        read("Orders").sources,
        [source("sqlserver", "sql01.corp.acme.com", "Sales")]
    );
    assert_eq!(
        names(&read("Returns").tables),
        [
            "Sales.dbo.Returns (sqlserver@sql01.corp.acme.com)",
            "Sales.dbo.Orders (sqlserver@sql01.corp.acme.com)",
        ]
    );
    // A linked entity names the other dataflow's entity, not a table.
    assert_eq!(
        read("Exchange Rates"),
        PowerBiDataflowEntityRead {
            tables: Vec::new(),
            sources: Vec::new(),
            dataflow_entities: vec![PowerQueryDataflowEntity {
                workspace_id: Some(SALES_WORKSPACE.to_string()),
                workspace_name: None,
                dataflow_id: Some(FINANCE_SHARED.to_string()),
                dataflow_name: None,
                entity: "Rates".to_string(),
            }],
        }
    );
}

#[test]
fn an_export_with_no_document_holds_no_entities() {
    assert_eq!(
        read_power_bi_dataflow_export(&json!({"name": "x", "entities": []})),
        None
    );
    assert_eq!(
        read_power_bi_dataflow_export(&json!({"pbi:mashup": {"document": "  "}})),
        None
    );
    assert_eq!(read_power_bi_dataflow_export(&json!("not json")), None);
}

#[test]
fn by_the_dataflows_id_the_entitys_tables_and_the_databases_they_come_from() {
    let resolution = resolve_dataflow_entities(
        &[entity(Some(SALES_STAGING), None, "Orders")],
        &definitions(),
        &index(),
    );
    assert_eq!(
        names(&resolution.tables),
        ["Sales.dbo.Orders (sqlserver@sql01.corp.acme.com)"]
    );
    assert_eq!(
        resolution
            .sources
            .iter()
            .map(BiSource::to_json)
            .collect::<Vec<_>>(),
        [json!({
            "type": "SQL Server",
            "engine": "sqlserver",
            "server": "sql01.corp.acme.com",
            "database": "Sales",
            "location": null,
        })]
    );
    assert!(!resolution.is_pending);
    assert!(resolution.unread_reasons.is_empty());
}

#[test]
fn by_its_name_when_one_dataflow_alone_has_it_an_entitys_name_in_any_case() {
    assert_eq!(
        names(
            &resolve_dataflow_entities(
                &[entity(None, Some("Sales Staging"), "returns")],
                &definitions(),
                &index(),
            )
            .tables
        ),
        [
            "Sales.dbo.Returns (sqlserver@sql01.corp.acme.com)",
            "Sales.dbo.Orders (sqlserver@sql01.corp.acme.com)",
        ]
    );
    let ambiguous = resolve_dataflow_entities(
        &[entity(None, Some("Customers"), "Customers")],
        &definitions(),
        &index(),
    );
    assert!(ambiguous.tables.is_empty());
    assert_eq!(
        ambiguous.unread_reasons,
        ["OneUptime found no one dataflow named Customers."]
    );
}

#[test]
fn a_linked_entity_reads_the_other_dataflows_entity_in_turn() {
    assert_eq!(
        names(
            &resolve_dataflow_entities(
                &[entity(Some(SALES_STAGING), None, "Exchange Rates")],
                &definitions(),
                &index(),
            )
            .tables
        ),
        ["FINANCE.PUBLIC.FX_RATES (snowflake@acme.snowflakecomputing.com)"]
    );
}

#[test]
fn a_definition_not_read_yet_waits_one_power_bi_would_not_give_or_with_no_such_entity_says_why() {
    let pending = resolve_dataflow_entities(
        &[entity(Some("not-read-yet"), None, "Orders")],
        &definitions(),
        &index(),
    );
    assert!(pending.is_pending);
    assert!(pending.unread_reasons.is_empty());
    let refused = resolve_dataflow_entities(
        &[entity(Some("refused"), None, "Orders")],
        &HashMap::from([("refused".to_string(), definition(None))]),
        &index(),
    );
    assert_eq!(
        refused.unread_reasons,
        ["Power BI answered 403: Forbidden."]
    );
    let missing = resolve_dataflow_entities(
        &[entity(Some(SALES_STAGING), None, "Invoices")],
        &definitions(),
        &index(),
    );
    assert_eq!(
        missing.unread_reasons,
        ["Its dataflow has no query named Invoices."]
    );
}

#[test]
fn a_dataflow_whose_entity_links_back_to_itself_is_read_once_not_forever() {
    let looping = json!({
        "pbi:mashup": {
            "document": "section Section1;\nshared Loop = let S = PowerPlatform.Dataflows(null), d = S{[Id=\"Workspaces\"]}[Data]{[workspaceId=\"w\"]}[Data]{[dataflowId=\"loop\"]}[Data], e = d{[entity=\"Loop\"]}[Data] in e;",
        },
    });
    assert_eq!(
        resolve_dataflow_entities(
            &[entity(Some("loop"), None, "Loop")],
            &HashMap::from([("loop".to_string(), definition(Some(&looping)))]),
            &index(),
        ),
        PowerBiDataflowResolution::default()
    );
}

#[test]
fn the_dataflows_to_read_those_named_then_those_their_linked_entities_name() {
    assert_eq!(
        get_needed_dataflow_ids(
            &[
                entity(Some(SALES_STAGING), None, "Exchange Rates"),
                entity(None, Some("Customers"), "Customers"),
            ],
            &HashMap::new(),
            &index(),
        ),
        [SALES_STAGING]
    );
    assert_eq!(
        get_needed_dataflow_ids(
            &[entity(Some(SALES_STAGING), None, "Exchange Rates")],
            &definitions(),
            &index(),
        ),
        [SALES_STAGING, FINANCE_SHARED]
    );
}

#[test]
fn never_read_its_dataflow_changed_or_read_by_an_older_reader_not_while_it_stands() {
    let read = PowerBiDataflowDefinition {
        modified_at: Some("2026-11-18T16:12:45.000Z".to_string()),
        read_at: iso(now() - hours(3)),
        ..definition(Some(&sales_staging_export()))
    };
    assert!(is_dataflow_definition_stale(None, None, now()));
    assert!(!is_dataflow_definition_stale(
        Some(&read),
        Some("2026-11-18T16:12:45.000Z"),
        now()
    ));
    assert!(is_dataflow_definition_stale(
        Some(&read),
        Some("2026-11-19T11:00:00.000Z"),
        now()
    ));
    let older = PowerBiDataflowDefinition {
        version: 0.0,
        ..read.clone()
    };
    assert!(is_dataflow_definition_stale(
        Some(&older),
        Some("2026-11-18T16:12:45.000Z"),
        now()
    ));
}

#[test]
fn one_power_bi_would_not_give_a_day_later_one_the_scan_gives_no_time_for_daily() {
    let refused = PowerBiDataflowDefinition {
        read_at: iso(now() - hours(2)),
        ..definition(None)
    };
    assert!(!is_dataflow_definition_stale(
        Some(&refused),
        Some("2026-11-19T11:00:00.000Z"),
        now()
    ));
    assert!(is_dataflow_definition_stale(
        Some(&refused),
        None,
        now() + Duration::milliseconds(DATAFLOW_RETRY_AFTER_IN_MS)
    ));
    let day_old = PowerBiDataflowDefinition {
        read_at: iso(now() - hours(25)),
        ..definition(Some(&sales_staging_export()))
    };
    assert!(is_dataflow_definition_stale(Some(&day_old), None, now()));
    // A time no date reads is never old enough.
    let unread_time = PowerBiDataflowDefinition {
        read_at: "yesterday".to_string(),
        ..definition(Some(&sales_staging_export()))
    };
    assert!(!is_dataflow_definition_stale(
        Some(&unread_time),
        None,
        now()
    ));
}

#[test]
fn a_read_spends_at_most_its_own_share_and_what_the_last_hour_left() {
    assert_eq!(
        get_dataflow_export_room(&[], now()),
        MAX_DATAFLOW_EXPORTS_PER_READ
    );
    let recent = vec![iso(now() - Duration::minutes(30)); POWER_BI_DATAFLOW_EXPORTS_PER_HOUR - 10];
    assert_eq!(get_dataflow_export_room(&recent, now()), 10);
    // An hour on, they no longer count.
    assert_eq!(
        get_dataflow_export_room(&recent, now() + hours(1)),
        MAX_DATAFLOW_EXPORTS_PER_READ
    );
    // Past the limit there is no room, and none less than none.
    let spent = vec![iso(now()); POWER_BI_DATAFLOW_EXPORTS_PER_HOUR + 5];
    assert_eq!(get_dataflow_export_room(&spent, now()), 0);
    assert_eq!(
        keep_recent_exports(&["not a time".to_string(), iso(now())], now()),
        [iso(now())]
    );
}

/// Power BI's exports as a test's: each dataflow's answer, and every dataflow asked for.
#[derive(Default)]
struct Exporter {
    answers: HashMap<String, Result<Value, BiRequestError>>,
    asked: Mutex<Vec<String>>,
}

impl Exporter {
    fn answering(answers: Vec<(&str, Result<Value, BiRequestError>)>) -> Self {
        Self {
            answers: answers
                .into_iter()
                .map(|(id, answer)| (id.to_string(), answer))
                .collect(),
            asked: Mutex::new(Vec::new()),
        }
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }
}

#[async_trait]
impl DataflowExporter for Exporter {
    async fn export_definition(&self, dataflow_id: &str) -> Result<Value, BiRequestError> {
        self.asked.lock().push(dataflow_id.to_string());
        self.answers
            .get(dataflow_id)
            .cloned()
            .unwrap_or_else(|| Ok(json!({})))
    }
}

async fn read_with(
    entities: &[PowerQueryDataflowEntity],
    kept: &HashMap<String, PowerBiDataflowDefinition>,
    exported_at: &[String],
    exporter: &Exporter,
) -> PowerBiDataflowsRead {
    read_power_bi_dataflows(
        &DataflowsToRead {
            entities,
            index: &index(),
            kept,
            exported_at,
            now: now(),
        },
        exporter,
    )
    .await
}

fn kept_ids(read: &PowerBiDataflowsRead) -> Vec<&str> {
    read.kept.iter().map(|(id, _)| id.as_str()).collect()
}

#[tokio::test]
async fn exports_the_dataflows_the_charted_datasets_read_then_those_their_linked_entities_read() {
    let exporting = Exporter::answering(vec![
        (SALES_STAGING, Ok(sales_staging_export())),
        (FINANCE_SHARED, Ok(finance_shared_export())),
    ]);
    let read = read_with(
        &[entity(Some(SALES_STAGING), None, "Exchange Rates")],
        &HashMap::new(),
        &[],
        &exporting,
    )
    .await;
    assert_eq!(exporting.asked(), [SALES_STAGING, FINANCE_SHARED]);
    assert_eq!(kept_ids(&read), [SALES_STAGING, FINANCE_SHARED]);
    let sales = read.kept.first().map(|(_, definition)| definition.clone());
    assert_eq!(
        sales.map(|definition| (definition.modified_at, definition.read_at, definition.error)),
        Some((
            Some("2026-11-18T16:12:45.000Z".to_string()),
            "2026-11-19T12:00:00.000Z".to_string(),
            None
        ))
    );
    assert_eq!(read.exported_at, [iso(now()), iso(now())]);
}

#[tokio::test]
async fn a_definition_kept_while_its_dataflow_is_unchanged_is_not_exported_again_a_dataflow_no_dataset_reads_is_let_go(
) {
    let exporting = Exporter::default();
    let kept = HashMap::from([
        (
            SALES_STAGING.to_string(),
            PowerBiDataflowDefinition {
                modified_at: Some("2026-11-18T16:12:45.000Z".to_string()),
                ..definition(Some(&sales_staging_export()))
            },
        ),
        (
            "no-longer-read".to_string(),
            definition(Some(&finance_shared_export())),
        ),
    ]);
    let read = read_with(
        &[entity(Some(SALES_STAGING), None, "Orders")],
        &kept,
        &[],
        &exporting,
    )
    .await;
    assert!(exporting.asked().is_empty());
    assert_eq!(kept_ids(&read), [SALES_STAGING]);
}

#[tokio::test]
async fn power_bis_refusal_is_kept_as_why_a_429_stops_the_reads_exports_and_keeps_what_stood() {
    let refusing = Exporter::answering(vec![(
        SALES_STAGING,
        Err(BiRequestError::answered(
            "Power BI answered 403: The service principal is not allowed to use admin APIs.",
            403,
            None,
        )),
    )]);
    let refused = read_with(
        &[entity(Some(SALES_STAGING), None, "Orders")],
        &HashMap::new(),
        &[],
        &refusing,
    )
    .await;
    assert_eq!(
        refused
            .kept
            .first()
            .map(|(_, definition)| (definition.entities.clone(), definition.error.clone())),
        Some((
            None,
            Some(
                "Power BI answered 403: The service principal is not allowed to use admin APIs."
                    .to_string()
            )
        ))
    );
    let limiting = Exporter::answering(vec![(
        SALES_STAGING,
        Err(BiRequestError::answered(
            "Power BI answered 429: Too many requests",
            429,
            Some(60 * 60 * 1000),
        )),
    )]);
    let limited = read_with(
        &[
            entity(Some(SALES_STAGING), None, "Orders"),
            entity(Some(FINANCE_SHARED), None, "Rates"),
        ],
        &HashMap::new(),
        &[],
        &limiting,
    )
    .await;
    assert_eq!(limiting.asked(), [SALES_STAGING]);
    assert!(limited.kept.is_empty());
    // A request that got no answer is kept as why too.
    let unreachable = Exporter::answering(vec![(
        SALES_STAGING,
        Err(BiRequestError::unanswered(format!(
            "Power BI could not be reached: {}",
            "x".repeat(400)
        ))),
    )]);
    let unreached = read_with(
        &[entity(Some(SALES_STAGING), None, "Orders")],
        &HashMap::new(),
        &[],
        &unreachable,
    )
    .await;
    assert_eq!(
        unreached
            .kept
            .first()
            .and_then(|(_, definition)| definition.error.as_ref())
            .map(|error| error.encode_utf16().count()),
        Some(300)
    );
}

#[tokio::test]
async fn no_more_than_a_reads_share_at_once_and_none_past_the_hours_limit() {
    let many: Vec<PowerQueryDataflowEntity> = (0..100)
        .map(|at| entity(Some(format!("df-{at}").as_str()), None, "Orders"))
        .collect();
    let exporting = Exporter::default();
    read_with(&many, &HashMap::new(), &[], &exporting).await;
    assert_eq!(exporting.asked().len(), MAX_DATAFLOW_EXPORTS_PER_READ);
    let spent = Exporter::default();
    read_with(
        &many,
        &HashMap::new(),
        &vec![iso(now() - Duration::minutes(10)); POWER_BI_DATAFLOW_EXPORTS_PER_HOUR],
        &spent,
    )
    .await;
    assert!(spent.asked().is_empty());
}

#[test]
fn read_back_strictly_one_that_does_not_fit_is_left_out_and_read_again() {
    let kept = read_dataflow_definitions(&json!({
        SALES_STAGING: definition(Some(&sales_staging_export())).to_json(),
        "refused": definition(None).to_json(),
        "noDate": {"entities": {}},
        "broken": "x",
    }));
    assert_eq!(
        kept.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        [SALES_STAGING, "refused"]
    );
    let orders = kept
        .first()
        .and_then(|(_, definition)| definition.entities.as_ref())
        .and_then(|entities| entities.get("Orders"))
        .map(|read| names(&read.tables));
    assert_eq!(
        orders,
        Some(vec![
            "Sales.dbo.Orders (sqlserver@sql01.corp.acme.com)".to_string()
        ])
    );
    let refused = kept.get(1).map(|(_, definition)| definition.clone());
    assert_eq!(
        refused.map(|definition| (definition.entities, definition.error)),
        Some((None, Some("Power BI answered 403: Forbidden".to_string())))
    );
    // What is kept reads back as it was written: the same entities, in the order the kept
    // object lists them.
    let again = definition(Some(&sales_staging_export()));
    let read_back = read_dataflow_definitions(&json!({ "a": again.to_json() }));
    assert_eq!(
        read_back
            .iter()
            .map(|(id, definition)| (id.as_str(), definition.to_json()))
            .collect::<Vec<_>>(),
        [("a", again.to_json())]
    );
}
