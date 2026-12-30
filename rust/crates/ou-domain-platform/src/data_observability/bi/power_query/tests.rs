//! The tables a Power BI dataset's Power Query (M) reads (Node's `PowerQuery.test.ts`, at
//! `9d77202ce4e`): every connector Power BI Desktop writes, navigation with and without Kind, SQL
//! in a connector's Query option and in Value.NativeQuery, parameters, and the shared queries a
//! table reads from; then where JavaScript's way of reading a string differs from Rust's.

use super::*;
use crate::data_observability::bi::tables::{
    bi_table_key, bi_table_name, read_qualified_name, read_sql_tables, BiTableDefaults, BiTableRef,
};

/// The tables a Power Query expression reads (`readPowerQueryTables`).
fn read_power_query_tables(expression: &str, context: &PowerQueryContext) -> Vec<BiTableRef> {
    read_power_query(expression, context).tables
}

fn none() -> PowerQueryContext {
    PowerQueryContext::default()
}

fn tables_of(expression: &str) -> Vec<BiTableRef> {
    read_power_query_tables(expression, &none())
}

fn names(tables: &[BiTableRef]) -> Vec<String> {
    tables.iter().map(bi_table_name).collect()
}

fn text(value: &str) -> Option<String> {
    Some(value.to_string())
}

/// What a template literal writes of a value that may be null.
fn or_null(value: Option<&str>) -> &str {
    value.unwrap_or("null")
}

/// A table, its database not exact.
fn table(
    database: Option<&str>,
    schema: Option<&str>,
    name: &str,
    engine: Option<&str>,
    host: Option<&str>,
) -> BiTableRef {
    BiTableRef {
        database: database.map(str::to_string),
        schema: schema.map(str::to_string),
        table: name.to_string(),
        engine: engine.map(str::to_string),
        host: host.map(str::to_string),
        is_database_exact: false,
        is_entity_set: false,
    }
}

fn exact(found: BiTableRef) -> BiTableRef {
    BiTableRef {
        is_database_exact: true,
        ..found
    }
}

/// A table's database, schema, name, engine and host.
fn parts(found: &BiTableRef) -> (Option<&str>, Option<&str>, &str, Option<&str>, Option<&str>) {
    (
        found.database.as_deref(),
        found.schema.as_deref(),
        found.table.as_str(),
        found.engine.as_deref(),
        found.host.as_deref(),
    )
}

fn source(engine: &str, host: Option<&str>, database: Option<&str>) -> PowerQuerySource {
    PowerQuerySource {
        engine: engine.to_string(),
        host: host.map(str::to_string),
        database: database.map(str::to_string),
    }
}

fn entity(
    workspace_id: Option<&str>,
    workspace_name: Option<&str>,
    dataflow_id: Option<&str>,
    dataflow_name: Option<&str>,
    name: &str,
) -> PowerQueryDataflowEntity {
    PowerQueryDataflowEntity {
        workspace_id: workspace_id.map(str::to_string),
        workspace_name: workspace_name.map(str::to_string),
        dataflow_id: dataflow_id.map(str::to_string),
        dataflow_name: dataflow_name.map(str::to_string),
        entity: name.to_string(),
    }
}

fn dataset(tables: &[(&str, &[&str])], expressions: &[(&str, &str)]) -> PowerQueryDataset {
    PowerQueryDataset {
        tables: tables
            .iter()
            .map(|(name, sources)| PowerQueryTable {
                name: (*name).to_string(),
                sources: sources.iter().map(|source| (*source).to_string()).collect(),
            })
            .collect(),
        expressions: expressions
            .iter()
            .map(|(name, expression)| PowerQueryExpression {
                name: (*name).to_string(),
                expression: (*expression).to_string(),
            })
            .collect(),
    }
}

/// A text parameter's expression, as Power BI Desktop writes it.
fn parameter(value: &str) -> String {
    format!(r#""{value}" meta [IsParameterQuery=true, Type="Text", IsParameterQueryRequired=true]"#)
}

fn member(name: &str, expression: &str) -> PowerQueryExpression {
    PowerQueryExpression {
        name: name.to_string(),
        expression: expression.to_string(),
    }
}

fn kind_name(kind: TokenKind) -> &'static str {
    match kind {
        TokenKind::String => "string",
        TokenKind::Name => "name",
        TokenKind::Punct => "punct",
        TokenKind::Number => "number",
    }
}

/// Each token as `kind:value`.
fn words(expression: &str) -> Vec<String> {
    tokenize_power_query(expression)
        .iter()
        .map(|token| format!("{}:{}", kind_name(token.kind), token.value))
        .collect()
}

// Reading SQL a query hands its database.

#[test]
fn an_old_style_joins_tables_after_the_commas_with_their_aliases() {
    assert_eq!(
        names(&read_sql_tables(
            "SELECT * FROM dbo.Orders o, dbo.Customers AS c, dbo.Refunds WHERE o.id = c.id GROUP BY a, b ORDER BY a, b",
            &BiTableDefaults::default(),
        )),
        ["dbo.Orders", "dbo.Customers", "dbo.Refunds"]
    );
}

#[test]
fn a_list_ends_where_the_next_clause_starts_and_a_lateral_join_is_no_table() {
    assert_eq!(
        names(&read_sql_tables(
            "SELECT * FROM orders o, LATERAL FLATTEN(o.items) WHERE x IN (1, 2)",
            &BiTableDefaults::default(),
        )),
        ["orders"]
    );
}

#[test]
fn a_linked_servers_four_part_name_keeps_its_database_schema_and_table() {
    assert_eq!(
        read_qualified_name(
            "[LINKED].[Sales].[dbo].[Orders]",
            &BiTableDefaults::default()
        )
        .map(|found| (
            found.database,
            found.schema,
            found.table,
            found.is_database_exact
        )),
        Some((text("Sales"), text("dbo"), "Orders".to_string(), true))
    );
}

#[test]
fn a_database_the_query_names_is_exact_one_a_tools_connection_labels_is_not() {
    let production = BiTableDefaults {
        database: text("Production"),
        ..BiTableDefaults::default()
    };
    let is_exact = |name: &str, defaults: &BiTableDefaults| {
        read_qualified_name(name, defaults).map(|found| found.is_database_exact)
    };
    assert_eq!(is_exact("Sales.dbo.Orders", &production), Some(true));
    assert_eq!(is_exact("dbo.Orders", &production), Some(false));
    let sales = BiTableDefaults {
        database: text("Sales"),
        is_database_exact: true,
        ..BiTableDefaults::default()
    };
    assert_eq!(is_exact("dbo.Orders", &sales), Some(true));
}

// Reading M's words.

#[test]
fn strings_with_doubled_quotes_and_escapes_quoted_names_comments() {
    assert_eq!(
        words(
            r##"let // a comment
 #"Changed Type" = "say ""hi""#(cr,lf)#(tab)x#(0041)" /* block */ in #"Changed Type""##
        ),
        [
            "name:let",
            "name:Changed Type",
            "punct:=",
            "string:say \"hi\"\r\n\txA",
            "name:in",
            "name:Changed Type",
        ]
    );
}

#[test]
fn a_url_in_a_string_is_no_comment() {
    assert_eq!(
        tokenize_power_query(r#"Web.Contents("https://acme.sharepoint.com/x")"#).get(2),
        Some(&Token {
            kind: TokenKind::String,
            value: "https://acme.sharepoint.com/x".to_string(),
            is_quoted: false,
        })
    );
}

#[test]
fn a_text_parameters_value_anything_else_is_no_parameter() {
    assert_eq!(
        read_power_query_parameter(
            r#""sql01.acme.com" meta [IsParameterQuery=true, Type="Text", IsParameterQueryRequired=true]"#
        ),
        text("sql01.acme.com")
    );
    assert_eq!(
        read_power_query_parameter(
            r#""revenues param value" meta [IsParameterQuery=true, Type="Text", IsParameterQueryRequired=true]"#
        ),
        text("revenues param value")
    );
    assert_eq!(
        read_power_query_parameter(r#""x" meta [IsParameterQuery=false]"#),
        None
    );
    assert_eq!(
        read_power_query_parameter("42 meta [IsParameterQuery=true]"),
        None
    );
    assert_eq!(
        read_power_query_parameter(r#"let Source = Sql.Database("a", "b") in Source"#),
        None
    );
}

#[test]
fn the_names_an_expression_uses_that_it_does_not_define() {
    assert_eq!(
        read_power_query_references(
            "let\n    Source = Revenues,\n    Param = RevenuesParam,\n    Rows = fnClean(Source)\nin\n    Source"
        ),
        ["Revenues", "RevenuesParam", "fnClean"]
    );
}

// Each connector Power BI Desktop writes.

#[test]
fn sql_server_the_schema_and_table_in_one_step_the_database_from_the_call() {
    assert_eq!(
        tables_of(
            r##"let
    Source = Sql.Database("orders-db.database.windows.net", "orders"),
    dbo_Orders = Source{[Schema="dbo",Item="Orders"]}[Data]
in
    dbo_Orders"##
        ),
        [exact(table(
            Some("orders"),
            Some("dbo"),
            "Orders",
            Some("sqlserver"),
            Some("orders-db.database.windows.net"),
        ))]
    );
}

#[test]
fn sql_servers_query_option_the_sqls_tables_in_the_calls_database() {
    let read = tables_of(
        r##"let
    Source = Sql.Database("sql01", "Sales", [Query="SELECT o.*, c.name#(lf)FROM dbo.Orders o#(lf)JOIN [dbo].[Customers] c ON c.id = o.customer_id#(lf)JOIN Archive.dbo.Refunds r ON r.order_id = o.id"])
in
    Source"##,
    );
    assert_eq!(
        read.iter()
            .map(|found| format!(
                "{} @{} ({})",
                bi_table_name(found),
                or_null(found.host.as_deref()),
                or_null(found.engine.as_deref())
            ))
            .collect::<Vec<_>>(),
        [
            "Sales.dbo.Orders @sql01 (sqlserver)",
            "Sales.dbo.Customers @sql01 (sqlserver)",
            "Archive.dbo.Refunds @sql01 (sqlserver)",
        ]
    );
}

#[test]
fn sql_servers_server_wide_connector_a_name_with_no_kind_is_the_database() {
    assert_eq!(
        names(&tables_of(
            r##"let Source = Sql.Databases("sql01\\FINANCE"), Sales = Source{[Name="Sales"]}[Data], dbo_Orders = Sales{[Schema="dbo",Item="Orders"]}[Data] in dbo_Orders"##
        )),
        ["Sales.dbo.Orders"]
    );
}

#[test]
fn sql_server_and_oracle_navigated_a_level_at_a_time() {
    assert_eq!(
        names(&tables_of(
            r##"let Source = Sql.Database("sql01", "Sales", [HierarchicalNavigation=true]), dbo = Source{[Schema="dbo"]}[Data], Orders = dbo{[Name="Orders"]}[Data] in Orders"##
        )),
        ["Sales.dbo.Orders"]
    );
    assert_eq!(
        tables_of(
            r##"let Source = Oracle.Database("ora01:1521/FIN", [HierarchicalNavigation=true]), HR = Source{[Schema="HR"]}[Data], EMPLOYEES = HR{[Name="EMPLOYEES"]}[Data] in EMPLOYEES"##
        ),
        [table(
            None,
            Some("HR"),
            "EMPLOYEES",
            Some("oracle"),
            Some("ora01:1521/FIN"),
        )]
    );
}

#[test]
fn postgresql_and_mysql_mysqls_schema_is_its_database() {
    let postgres = tables_of(
        r##"let Source = PostgreSQL.Database("pg.acme.com:5432", "shop"), public_orders = Source{[Schema="public",Item="orders"]}[Data] in public_orders"##,
    );
    assert_eq!(
        postgres.first().map(parts),
        Some((
            Some("shop"),
            Some("public"),
            "orders",
            Some("postgresql"),
            Some("pg.acme.com:5432")
        ))
    );
    let mysql = tables_of(
        r##"let Source = MySQL.Database("mysql01", "shop", [ReturnSingleDatabase=true]), crm_contacts = Source{[Schema="crm",Item="contacts"]}[Data] in crm_contacts"##,
    );
    assert_eq!(
        mysql.first().map(|found| {
            let (database, schema, name, engine, _) = parts(found);
            (database, schema, name, engine)
        }),
        Some((Some("crm"), Some("crm"), "contacts", Some("mysql")))
    );
}

#[test]
fn redshift_a_name_with_no_kind_is_the_schema_then_the_table() {
    assert_eq!(
        names(&tables_of(
            r##"let
    Source = AmazonRedshift.Database("acme.redshift.amazonaws.com:5439", "dev"),
    public = Source{[Name="public"]}[Data],
    orders = public{[Name="orders"]}[Data],
    refunds = public{[Name="refunds"]}[Data]
in
    Table.Combine({orders, refunds})"##
        )),
        ["dev.public.orders", "dev.public.refunds"]
    );
}

#[test]
fn snowflake_database_schema_and_table_each_a_step_with_its_kind_the_warehouse_is_no_database() {
    let read = tables_of(
        r##"let
    Source = Snowflake.Databases("acme.snowflakecomputing.com", "COMPUTE_WH", [Role="ANALYST"]),
    ANALYTICS_Database = Source{[Name="ANALYTICS",Kind="Database"]}[Data],
    PUBLIC_Schema = ANALYTICS_Database{[Name="PUBLIC",Kind="Schema"]}[Data],
    ORDERS_Table = PUBLIC_Schema{[Name="ORDERS",Kind="Table"]}[Data],
    REVENUE_View = PUBLIC_Schema{[Name="REVENUE",Kind="View"]}[Data]
in
    ORDERS_Table"##,
    );
    assert_eq!(
        read.iter()
            .map(|found| format!(
                "{} @{}",
                bi_table_name(found),
                or_null(found.host.as_deref())
            ))
            .collect::<Vec<_>>(),
        [
            "ANALYTICS.PUBLIC.ORDERS @acme.snowflakecomputing.com",
            "ANALYTICS.PUBLIC.REVENUE @acme.snowflakecomputing.com",
        ]
    );
}

#[test]
fn bigquery_the_project_is_a_name_with_no_kind() {
    assert_eq!(
        tables_of(
            r##"let Source = GoogleBigQuery.Database([BillingProject="billing-123"]), #"acme-data" = Source{[Name="acme-data"]}[Data], sales_Schema = #"acme-data"{[Name="sales",Kind="Schema"]}[Data], orders_Table = sales_Schema{[Name="orders",Kind="Table"]}[Data] in orders_Table"##
        ),
        [exact(table(
            Some("acme-data"),
            Some("sales"),
            "orders",
            Some("bigquery"),
            None,
        ))]
    );
}

#[test]
fn databricks_the_catalog_as_the_database_and_a_default_catalog_and_schema_in_the_options() {
    assert_eq!(
        names(&tables_of(
            r##"let
    Source = Databricks.Catalogs("adb-123.4.azuredatabricks.net", "/sql/1.0/warehouses/abc", [Catalog=null, Database=null, EnableAutomaticProxyDiscovery=null, Implementation="2.0"]),
    powerbi_Database = Source{[Name="powerbi",Kind="Database"]}[Data],
    default_Schema = powerbi_Database{[Name="default",Kind="Schema"]}[Data],
    dashboard_data_Table = default_Schema{[Name="dashboard_data",Kind="Table"]}[Data]
in
    dashboard_data_Table"##
        )),
        ["powerbi.default.dashboard_data"]
    );
    assert_eq!(
        names(&tables_of(
            r##"let Source = Databricks.Catalogs("adb-1.azuredatabricks.net", "/sql/1.0/warehouses/abc", [Catalog="main", Database="sales"]), orders = Source{[Name="orders",Kind="Table"]}[Data] in orders"##
        )),
        ["main.sales.orders"]
    );
}

#[test]
fn athena_power_querys_data_catalog_is_no_database_oneuptime_names() {
    let read = tables_of(
        r##"let Source = AmazonAthena.Databases("athena-dsn"), AwsDataCatalog_Database = Source{[Name="AwsDataCatalog",Kind="Database"]}[Data], web_Schema = AwsDataCatalog_Database{[Name="web",Kind="Schema"]}[Data], visits_Table = web_Schema{[Name="visits",Kind="Table"]}[Data] in visits_Table"##,
    );
    assert_eq!(
        read.first().map(|found| {
            let (database, schema, name, engine, _) = parts(found);
            (database, schema, name, engine)
        }),
        Some((None, Some("web"), "visits", Some("athena")))
    );
}

#[test]
fn dataverse_its_tables_in_the_dbo_schema() {
    let read = tables_of(
        r##"let Source = CommonDataService.Database("acme.crm.dynamics.com"), dbo_account = Source{[Schema="dbo",Item="account"]}[Data] in dbo_account"##,
    );
    assert_eq!(
        read.first().map(|found| {
            let (_, schema, name, engine, host) = parts(found);
            (schema, name, engine, host)
        }),
        Some((
            Some("dbo"),
            "account",
            Some("dataverse"),
            Some("acme.crm.dynamics.com")
        ))
    );
}

// Dataverse's OData connectors: Power BI on Dynamics 365 and Power Apps often reads Dataverse
// through them (#9554), which pick a table by its entity set - accounts - not by the logical name
// OneUptime keeps it under. They read as Dataverse, at the environment URL's host, each table
// marked as an entity set, so it is matched through the environment's own names.

/// Microsoft's own example, from Dynamics 365 Human Resources' guide to its virtual tables in
/// Power BI.
const MICROSOFT_EXAMPLE: &str = r##"let
  Source = Cds.Entities("https://contoso.crm.dynamics.com/", [ReorderColumns=null, UseFormattedValue=null]),
  entities = Source{[Group="entities"]}[Data],
  mshr_hcmworkerbaseentities = entities{[EntitySetName="mshr_hcmworkerbaseentities"]}[Data],
  selectedWorkerBaseEntityColumns=Table.SelectColumns(mshr_hcmworkerbaseentities,{"mshr_name","mshr_partynumber", "mshr_professionaltitle","mshr_birthdate"})
in
  selectedWorkerBaseEntityColumns"##;

#[test]
fn common_data_service_legacy_the_entity_set_at_the_environment_urls_host() {
    assert_eq!(
        read_power_query(MICROSOFT_EXAMPLE, &none()),
        PowerQueryRead {
            tables: vec![BiTableRef {
                is_entity_set: true,
                ..table(
                    None,
                    None,
                    "mshr_hcmworkerbaseentities",
                    Some("dataverse"),
                    Some("contoso.crm.dynamics.com"),
                )
            }],
            sources: vec![source("dataverse", Some("contoso.crm.dynamics.com"), None)],
            dataflow_entities: vec![],
        }
    );
}

#[test]
fn dataverse_contents_its_url_a_parameter_and_each_entity_set_a_datasets_tables_read() {
    let read = read_power_query_dataset(&dataset(
        &[
            (
                "Accounts",
                &[
                    r##"let Source = Dataverse.Contents(EnvironmentUrl), entities = Source{[Group="entities"]}[Data], accounts = entities{[EntitySetName="accounts"]}[Data], #"Removed Columns" = Table.RemoveColumns(accounts, {"address1_line3"}) in #"Removed Columns""##,
                ],
            ),
            (
                "Opportunities",
                &[
                    r##"let Source = Dataverse.Contents(EnvironmentUrl), opportunities = Source{[Group="entities"]}[Data]{[EntitySetName="opportunities"]}[Data] in opportunities"##,
                ],
            ),
        ],
        &[(
            "EnvironmentUrl",
            &parameter("https://fabrikam.crm4.dynamics.com"),
        )],
    ));
    assert_eq!(
        read.tables
            .iter()
            .map(|found| format!(
                "{} @ {} ({})",
                found.table,
                or_null(found.host.as_deref()),
                if found.is_entity_set {
                    "entity set"
                } else {
                    "logical name"
                }
            ))
            .collect::<Vec<_>>(),
        [
            "accounts @ fabrikam.crm4.dynamics.com (entity set)",
            "opportunities @ fabrikam.crm4.dynamics.com (entity set)",
        ]
    );
}

#[test]
fn an_environment_written_without_its_scheme_is_still_its_host() {
    let read = tables_of(
        r##"let Source = Cds.Entities("contoso.crm.dynamics.com"), contacts = Source{[Group="entities"]}[Data]{[EntitySetName="contacts"]}[Data] in contacts"##,
    );
    assert_eq!(
        read.first().map(|found| (
            found.table.as_str(),
            found.host.as_deref(),
            found.is_entity_set
        )),
        Some(("contacts", Some("contoso.crm.dynamics.com"), true))
    );
}

#[test]
fn only_an_entity_set_picks_a_table_a_group_or_a_name_with_no_meaning_known_picks_none() {
    assert_eq!(
        tables_of(
            r##"let Source = Cds.Entities("https://contoso.crm.dynamics.com/"), entities = Source{[Group="entities"]}[Data] in entities"##
        ),
        []
    );
    assert_eq!(
        tables_of(
            r##"let Source = Dataverse.Contents("https://contoso.crm.dynamics.com/"), x = Source{[Name="account"]}[Data] in x"##
        ),
        []
    );
}

#[test]
fn a_schema_and_a_table_in_one_step_names_the_logical_name_as_the_sql_connector_does() {
    assert_eq!(
        tables_of(
            r##"let Source = Dataverse.Contents("https://contoso.crm.dynamics.com"), dbo_account = Source{[Schema="dbo",Item="account"]}[Data] in dbo_account"##
        ),
        [table(
            None,
            Some("dbo"),
            "account",
            Some("dataverse"),
            Some("contoso.crm.dynamics.com"),
        )]
    );
}

#[test]
fn another_cds_or_dataverse_function_is_no_database_and_navigation_after_it_is_not_read() {
    assert_eq!(
        tables_of(
            r##"let Source = Cds.Entities("https://contoso.crm.dynamics.com/"), Other = Cds.Metadata("https://contoso.crm.dynamics.com/"), x = Other{[EntitySetName="accounts"]}[Data] in x"##
        ),
        []
    );
}

#[test]
fn an_entity_set_keys_apart_from_a_table_of_the_same_letters() {
    let entity_set = BiTableRef {
        is_entity_set: true,
        ..table(None, None, "accounts", Some("dataverse"), None)
    };
    assert_ne!(
        bi_table_key(&entity_set),
        bi_table_key(&table(None, None, "accounts", None, None))
    );
}

// SQL handed to a source.

#[test]
fn value_nativequery_whose_source_has_commas_of_its_own_reads_the_sql_in_the_database_navigated_to()
{
    let read = tables_of(
        r##"let
    Source = Value.NativeQuery(Snowflake.Databases("acme.snowflakecomputing.com","COMPUTE_WH"){[Name="ANALYTICS"]}[Data], "SELECT * FROM PUBLIC.ORDERS o JOIN PUBLIC.CUSTOMERS c ON c.ID = o.CUSTOMER_ID", null, [EnableFolding=true])
in
    Source"##,
    );
    assert_eq!(
        read.iter()
            .map(|found| format!(
                "{} ({}, {})",
                bi_table_name(found),
                or_null(found.engine.as_deref()),
                if found.is_database_exact {
                    "exact"
                } else {
                    "label"
                }
            ))
            .collect::<Vec<_>>(),
        [
            "ANALYTICS.PUBLIC.ORDERS (snowflake, exact)",
            "ANALYTICS.PUBLIC.CUSTOMERS (snowflake, exact)",
        ]
    );
}

#[test]
fn value_nativequery_on_redshift_and_postgresql() {
    assert_eq!(
        names(&tables_of(
            r##"let Source = Value.NativeQuery(AmazonRedshift.Database("acme:5439","snowconvert"), "SELECT * FROM authors LIMIT 5", null, [EnableFolding=true]) in Source"##
        )),
        ["snowconvert.authors"]
    );
    assert_eq!(
        names(&tables_of(
            r##"let Source = PostgreSQL.Database("pg", "shop"), Query = Value.NativeQuery(Source, "select * from public.orders -- every order", null, [EnableFolding=true]) in Query"##
        )),
        ["shop.public.orders"]
    );
}

#[test]
fn odbcs_own_sql_with_no_database_known() {
    assert_eq!(
        tables_of(
            r##"let Source = Odbc.Query("dsn=Warehouse", "SELECT * FROM sales.orders") in Source"##
        ),
        [table(None, Some("sales"), "orders", None, None)]
    );
}

// What is no database table.

#[test]
fn excel_on_sharepoint_a_csv_a_folder_and_a_web_api_read_no_table() {
    assert_eq!(
        read_power_query(
            r##"let
    Source = Excel.Workbook(Web.Contents("https://acme.sharepoint.com/sites/ops/Shared Documents/15 29 EMG NUO Master Checklist- GANTT View.xlsx"), null, true),
    Sheet1_Sheet = Source{[Item="Sheet1",Kind="Sheet"]}[Data],
    Promoted = Table.PromoteHeaders(Sheet1_Sheet, [PromoteAllScalars=true])
in
    Promoted"##,
            &none()
        ),
        PowerQueryRead::default()
    );
    assert_eq!(
        tables_of(
            r##"let Source = Csv.Document(File.Contents("C:\\data\\orders.csv"),[Delimiter=","]) in Source"##
        ),
        []
    );
    assert_eq!(
        tables_of(
            r##"let Source = SharePoint.Files("https://acme.sharepoint.com/sites/ops", [ApiVersion = 15]), F = Source{[Name="report.xlsx",#"Folder Path"="https://acme.sharepoint.com/sites/ops/Shared Documents/"]}[Content] in F"##
        ),
        []
    );
}

#[test]
fn navigation_after_a_file_is_not_read_as_a_databases_even_after_a_database_was_read() {
    assert_eq!(
        names(&tables_of(
            r##"let Orders = Sql.Database("sql01", "Sales"){[Schema="dbo",Item="Orders"]}[Data], Targets = Excel.Workbook(File.Contents("C:\\t.xlsx")){[Name="Targets"]}[Data] in Table.NestedJoin(Orders, {"id"}, Targets, {"id"}, "t")"##
        )),
        ["Sales.dbo.Orders"]
    );
}

#[test]
fn a_dataflows_entities_and_a_power_bi_semantic_model_are_no_database_table() {
    assert_eq!(
        tables_of(
            r##"let Source = PowerPlatform.Dataflows(null), Workspaces = Source{[Id="Workspaces"]}[Data], ws = Workspaces{[workspaceId="9a1c"]}[Data], df = ws{[dataflowId="3b2e"]}[Data], Orders = df{[entity="Orders",version=""]}[Data] in Orders"##
        ),
        []
    );
    assert_eq!(
        tables_of(
            r##"let Source = AnalysisServices.Database("powerbi://api.powerbi.com/v1.0/myorg/Finance", "Sales Model"), Model = Source{[Id="Model"]}[Data] in Model"##
        ),
        []
    );
}

#[test]
fn a_list_of_records_is_no_navigation() {
    assert_eq!(
        tables_of(
            r##"let Source = Sql.Database("sql01", "Sales"), Extra = Table.FromRecords({[Name="x"], [Name="y"]}) in Extra"##
        ),
        []
    );
}

// A dataset's parameters and shared queries.

#[test]
fn microsofts_scan_sample_a_table_reads_a_shared_query_which_reads_sql_server() {
    // As GetScanResult's sample response returns dataset ExportB.
    let read = read_power_query_dataset(&dataset(
        &[(
            "DW_Revenues",
            &["let\n    Source = Revenues,\n    Param = RevenuesParam\nin\n    Source"],
        )],
        &[
            (
                "Revenues",
                r##"let
    Source = Sql.Database("sqlserver.database.windows.net", "DB"),
    RevenuesTable = Source{[Schema="DB_SCHEMA",Item="DB_SCHEMA_ITEM"]}[Data]
in
    RevenuesTable"##,
            ),
            ("RevenuesParam", &parameter("revenues param value")),
        ],
    ));
    assert_eq!(
        read.tables,
        [exact(table(
            Some("DB"),
            Some("DB_SCHEMA"),
            "DB_SCHEMA_ITEM",
            Some("sqlserver"),
            Some("sqlserver.database.windows.net"),
        ))]
    );
    assert_eq!(
        read.sources,
        [source(
            "sqlserver",
            Some("sqlserver.database.windows.net"),
            Some("DB")
        )]
    );
}

#[test]
fn parameters_stand_for_a_connectors_server_and_database_and_a_navigation_steps_names() {
    let read = read_power_query_dataset(&dataset(
        &[
            (
                "Authors",
                &[r##"let
    Source = Snowflake.Databases(SF_SERVER_LINK, SF_WAREHOUSE_NAME),
    SourceSfDb = Source{[Name=SF_DB_NAME, Kind="Database"]}[Data],
    SourceSfSchema = SourceSfDb{[Name="public", Kind="Schema"]}[Data],
    SourceSfTbl = SourceSfSchema{[Name="AUTHORS", Kind="Table"]}[Data]
in
    SourceSfTbl"##],
            ),
            (
                "Orders",
                &[
                    r##"let Source = Sql.Database(#"Server Name", DatabaseName & "_prod"), T = Source{[Schema="dbo",Item="Orders"]}[Data] in T"##,
                ],
            ),
        ],
        &[
            ("SF_SERVER_LINK", &parameter("acme.snowflakecomputing.com")),
            ("SF_WAREHOUSE_NAME", &parameter("WH")),
            ("SF_DB_NAME", &parameter("SNOWCONVERT")),
            ("Server Name", &parameter("sql01.corp.acme.com")),
            ("DatabaseName", &parameter("Sales")),
        ],
    ));
    assert_eq!(
        names(&read.tables),
        ["SNOWCONVERT.public.AUTHORS", "Sales_prod.dbo.Orders"]
    );
}

#[test]
fn a_staging_query_read_by_several_tables_through_another_is_read_once() {
    let read = read_power_query_dataset(&dataset(
        &[
            ("Orders", &[r##"let Source = #"Staging Orders" in Source"##]),
            (
                "Late Orders",
                &[r##"let Source = Table.SelectRows(#"Staging Orders", each [late]) in Source"##],
            ),
        ],
        &[
            (
                "Staging Orders",
                r##"let Source = Connection, T = Source{[Schema="dbo",Item="Orders"]}[Data] in T"##,
            ),
            ("Connection", r##"Sql.Database("sql01", "Sales")"##),
            (
                "Unused",
                r##"let Source = Sql.Database("sql02", "Other"), T = Source{[Schema="dbo",Item="Nope"]}[Data] in T"##,
            ),
        ],
    ));
    // The navigation reads the database the staging query's connection names.
    assert_eq!(names(&read.tables), ["Sales.dbo.Orders"]);
    assert_eq!(
        read.tables.first().map(|found| (
            found.engine.as_deref(),
            found.host.as_deref(),
            found.is_database_exact
        )),
        Some((Some("sqlserver"), Some("sql01"), true))
    );
    assert_eq!(
        read.sources,
        [source("sqlserver", Some("sql01"), Some("Sales"))]
    );
}

#[test]
fn a_query_that_reads_itself_is_read_once_not_forever() {
    let read = read_power_query_dataset(&dataset(
        &[("T", &["A"])],
        &[
            ("A", "let Source = B in Source"),
            (
                "B",
                r##"let Source = A, X = Sql.Database("s", "d"){[Schema="dbo",Item="X"]}[Data] in X"##,
            ),
        ],
    ));
    assert_eq!(names(&read.tables), ["d.dbo.X"]);
}

// A dataflow's entity a query reads (#9551): the entity is no table, but which one it is - its
// workspace, dataflow and entity, by id or by name - says where to read the tables from: the
// dataflow's own query of that name.

#[test]
fn powerplatform_dataflows_as_power_bi_desktop_writes_it_the_workspace_the_dataflow_and_the_entity_by_id(
) {
    assert_eq!(
        read_power_query(
            r##"let
    Source = PowerPlatform.Dataflows(null),
    Workspaces = Source{[Id="Workspaces"]}[Data],
    #"9A1C2B3D-0000-4000-8000-000000000001" = Workspaces{[workspaceId="9A1C2B3D-0000-4000-8000-000000000001"]}[Data],
    #"3b2e0000-0000-4000-8000-000000000002" = #"9A1C2B3D-0000-4000-8000-000000000001"{[dataflowId="3b2e0000-0000-4000-8000-000000000002"]}[Data],
    Orders_ = #"3b2e0000-0000-4000-8000-000000000002"{[entity="Orders",version=""]}[Data],
    #"Filtered Rows" = Table.SelectRows(Orders_, each [Status] <> "void")
in
    #"Filtered Rows""##,
            &none()
        ),
        PowerQueryRead {
            tables: vec![],
            sources: vec![],
            dataflow_entities: vec![entity(
                Some("9a1c2b3d-0000-4000-8000-000000000001"),
                None,
                Some("3b2e0000-0000-4000-8000-000000000002"),
                None,
                "Orders",
            )],
        }
    );
}

#[test]
fn powerbi_dataflows_the_older_connector_with_no_workspaces_step() {
    assert_eq!(
        read_power_query(
            r##"let Source = PowerBI.Dataflows(null), ws = Source{[workspaceId="w1"]}[Data], df = ws{[dataflowId="d1"]}[Data], Customers = df{[entity="Customers"]}[Data] in Customers"##,
            &none()
        )
        .dataflow_entities,
        [entity(Some("w1"), None, Some("d1"), None, "Customers")]
    );
}

#[test]
fn by_name_as_parameters_let_a_dataset_move_between_workspaces() {
    let read = read_power_query_dataset(&dataset(
        &[(
            "Orders",
            &[
                r##"let Source = PowerPlatform.Dataflows(null), Workspaces = Source{[Id="Workspaces"]}[Data], ws = Workspaces{[workspaceName=pWorkspace]}[Data], df = ws{[dataflowName=pDataflow]}[Data], Orders = df{[entity="Orders",version=""]}[Data] in Orders"##,
            ],
        )],
        &[
            ("pWorkspace", &parameter("Sales Analytics")),
            ("pDataflow", &parameter("Sales Staging")),
        ],
    ));
    assert_eq!(
        read.dataflow_entities,
        [entity(
            None,
            Some("Sales Analytics"),
            None,
            Some("Sales Staging"),
            "Orders"
        )]
    );
}

#[test]
fn through_a_shared_query_a_table_reads_each_entity_once() {
    let read = read_power_query_dataset(&dataset(
        &[
            ("Orders", &[r##"let Source = #"Staged Orders" in Source"##]),
            (
                "Orders (copy)",
                &[r##"let Source = #"Staged Orders" in Source"##],
            ),
        ],
        &[(
            "Staged Orders",
            r##"let Source = PowerPlatform.Dataflows(null), ws = Source{[Id="Workspaces"]}[Data]{[workspaceId="w1"]}[Data], df = ws{[dataflowId="d1"]}[Data], e = df{[entity="Orders",version=""]}[Data] in e"##,
        )],
    ));
    assert_eq!(
        read.dataflow_entities,
        [entity(Some("w1"), None, Some("d1"), None, "Orders")]
    );
}

#[test]
fn an_entity_with_no_dataflow_picked_names_nothing_and_a_database_after_a_dataflow_is_read_as_one()
{
    assert_eq!(
        read_power_query(
            r##"let Source = PowerPlatform.Dataflows(null), e = Source{[entity="Orders"]}[Data] in e"##,
            &none()
        )
        .dataflow_entities,
        []
    );
    let read = read_power_query(
        r##"let Flow = PowerPlatform.Dataflows(null){[Id="Workspaces"]}[Data]{[workspaceId="w1"]}[Data]{[dataflowId="d1"]}[Data]{[entity="Orders"]}[Data], Sales = Sql.Database("sql01", "Sales"){[Schema="dbo",Item="Targets"]}[Data] in Table.NestedJoin(Flow, {"id"}, Sales, {"id"}, "t")"##,
        &none(),
    );
    assert_eq!(
        read.tables
            .iter()
            .map(|found| (found.database.as_deref(), found.table.as_str()))
            .collect::<Vec<_>>(),
        [(Some("Sales"), "Targets")]
    );
    assert_eq!(
        read.dataflow_entities
            .iter()
            .map(|found| found.entity.as_str())
            .collect::<Vec<_>>(),
        ["Orders"]
    );
}

// A section document's queries: a dataflow's definition keeps them as one section document - its
// model.json's pbi:mashup document - read as its members, each a name and an expression.

#[test]
fn each_shared_member_quoted_names_too_in_order_a_semicolon_in_a_string_a_comment_or_brackets_ends_none(
) {
    // The document's lines end in CR LF, as the dataflow's definition writes them.
    let document = r##"section Section1;
shared #"Staging Orders" = let
    Source = Sql.Database(ServerName, "Sales", [Query="SELECT * FROM dbo.Orders; -- a semicolon"]),
    // a comment; with a semicolon
    Rows = Table.SelectRows(Source, each [Total] > 0)
in
    Rows;
shared Orders = let Source = #"Staging Orders", Typed = Table.TransformColumnTypes(Source, {{"Total", type number}}) in Typed;
/* shared Ignored = 1; */
shared ServerName = "sql01.corp.acme.com" meta [IsParameterQuery=true, Type="Text", IsParameterQueryRequired=true];
"##
    .replace('\n', "\r\n");
    let staging = r##"let
    Source = Sql.Database(ServerName, "Sales", [Query="SELECT * FROM dbo.Orders; -- a semicolon"]),
    // a comment; with a semicolon
    Rows = Table.SelectRows(Source, each [Total] > 0)
in
    Rows"##
        .replace('\n', "\r\n");
    assert_eq!(
        read_power_query_section(&document),
        [
            member("Staging Orders", &staging),
            member(
                "Orders",
                r##"let Source = #"Staging Orders", Typed = Table.TransformColumnTypes(Source, {{"Total", type number}}) in Typed"##
            ),
            member(
                "ServerName",
                r#""sql01.corp.acme.com" meta [IsParameterQuery=true, Type="Text", IsParameterQueryRequired=true]"#
            ),
        ]
    );
}

#[test]
fn a_members_attributes_and_anything_that_is_no_member_are_passed_over() {
    assert_eq!(
        read_power_query_section(
            "section Section1;\n[ Description = \"A staging query; read first\" ]\nshared Staging = 1;\nnot a member;\nshared Final = Staging + 1;"
        ),
        [member("Staging", "1"), member("Final", "Staging + 1")]
    );
    assert_eq!(read_power_query_section(""), []);
}

// Where JavaScript reads a string otherwise than Rust: by UTF-16 units, with its own white space,
// case and URLs.

#[test]
fn an_environments_host_is_its_urls_however_it_is_written() {
    assert_eq!(host_of_url(None), None);
    assert_eq!(host_of_url(Some(" \u{FEFF} ")), None);
    assert_eq!(
        host_of_url(Some("https://contoso.crm.dynamics.com/")),
        text("contoso.crm.dynamics.com")
    );
    // The scheme in any case, the host in lower case, and no port.
    assert_eq!(
        host_of_url(Some(
            "\u{FEFF}HTTPS://Contoso.CRM.Dynamics.com:443/api\u{FEFF}"
        )),
        text("contoso.crm.dynamics.com")
    );
    assert_eq!(
        host_of_url(Some("org.crm4.dynamics.com/")),
        text("org.crm4.dynamics.com")
    );
    // What is no URL, or one with no host, has none.
    assert_eq!(host_of_url(Some("https://exa mple.com")), None);
    assert_eq!(host_of_url(Some("mailto:x")), None);
    assert_eq!(host_of_url(Some("foo://")), None);
}

#[test]
fn a_character_outside_the_basic_multilingual_plane_is_two_tokens_outside_a_string_and_one_inside()
{
    assert_eq!(
        words("a \u{1F600} \"\u{1F600}\""),
        [
            "name:a",
            "punct:\u{FFFD}",
            "punct:\u{FFFD}",
            "string:\u{1F600}",
        ]
    );
    // So 25,000 of them are the 50,000 tokens read, and a call after them is never reached.
    let after = |count: usize| {
        names(&tables_of(&format!(
            "{} Sql.Database(\"s\", \"d\"){{[Schema=\"dbo\",Item=\"T\"]}}[Data]",
            "\u{1F600}".repeat(count)
        )))
    };
    assert_eq!(after(24_000), ["d.dbo.T"]);
    assert_eq!(after(25_000), Vec::<String>::new());
}

#[test]
fn escapes_are_utf16_units_so_a_surrogate_pairs_halves_make_their_character() {
    let string = |expression: &str| {
        tokenize_power_query(expression)
            .first()
            .map(|token| token.value.clone())
    };
    assert_eq!(string(r##""#(D83D)#(DE00)""##), text("\u{1F600}"));
    assert_eq!(string(r##""#(d83d,de00)""##), text("\u{1F600}"));
    assert_eq!(string(r##""#(0001F600)""##), text("\u{1F600}"));
    // A half alone is written as U+FFFD, as JavaScript writes it in UTF-8.
    assert_eq!(string(r##""#(D800)x""##), text("\u{FFFD}x"));
    // So halves in two strings joined with & are each U+FFFD, where JavaScript joins them into
    // their character: the one way this reading differs from Node's, as a Rust string holds no
    // half alone. No real expression escapes half a character.
    assert_eq!(
        read_power_query(
            r##"Sql.Database("#(D83D)" & "#(DE00)", "d")"##,
            &PowerQueryContext::default()
        )
        .sources
        .first()
        .and_then(|source| source.host.clone()),
        Some("\u{FFFD}\u{FFFD}".to_string())
    );
    // Past U+10FFFF, or no four or eight digits, is no escape.
    assert_eq!(string(r##""#(00110000)""##), text("#(00110000)"));
    assert_eq!(string(r##""#(041)""##), text("#(041)"));
    // Each part trimmed of JavaScript's white space, in any case.
    assert_eq!(string("\"#( CR ,\u{00A0}Lf\u{FEFF})\""), text("\r\n"));
    assert_eq!(string(r##""#(c r)#()#(cr,)""##), text("#(c r)#()#(cr,)"));
    // An escape with no closing parenthesis is its own text.
    assert_eq!(string(r##""a#(lf""##), text("a#(lf"));
    // A parenthesis far on is still the escape's, but the text between is no code.
    assert_eq!(
        string(r##""#(#(#(#(#(#(#(#(#(tab)""##),
        text("#(#(#(#(#(#(#(#(\t")
    );
}

#[test]
fn an_expression_is_read_to_its_first_200000_utf16_units() {
    // The cut falls between the halves of the last character: JavaScript keeps the first half
    // alone, written as U+FFFD.
    let expression = format!("{}\"{}\u{1F600}\"", " ".repeat(199_990), "a".repeat(8));
    assert_eq!(
        tokenize_power_query(&expression),
        [Token::new(TokenKind::String, "aaaaaaaa\u{FFFD}")]
    );
    // A character of two bytes in UTF-8 is one unit: 200,000 units hold the name after the
    // string, and 200,001 do not.
    let expression = format!("\"{}\"x", "\u{00E9}".repeat(199_997));
    assert_eq!(
        tokenize_power_query(&expression)
            .iter()
            .map(|token| token.kind)
            .collect::<Vec<_>>(),
        [TokenKind::String, TokenKind::Name]
    );
    let expression = format!("\"{}\"x", "\u{00E9}".repeat(199_998));
    assert_eq!(tokenize_power_query(&expression).len(), 1);
}

#[test]
fn at_most_50000_tokens_are_read_counting_each_half_of_a_character() {
    assert_eq!(tokenize_power_query(&"a ".repeat(60_000)).len(), 50_000);
    let tokens = tokenize_power_query(&format!("{}\u{1F600}", "a ".repeat(49_999)));
    assert_eq!(tokens.len(), 50_000);
    assert_eq!(
        tokens.last(),
        Some(&Token::new(TokenKind::Punct, "\u{FFFD}"))
    );
}

#[test]
fn a_name_is_read_500_characters_at_a_time_and_a_number_100() {
    let name = format!("{}.b", "a".repeat(499));
    assert_eq!(
        words(&name),
        [
            format!("name:{}", "a".repeat(499)),
            "punct:.".to_string(),
            "name:b".to_string(),
        ]
    );
    assert_eq!(
        words(&"a".repeat(600)),
        [
            format!("name:{}", "a".repeat(500)),
            format!("name:{}", "a".repeat(100)),
        ]
    );
    assert_eq!(
        words(&format!("{} 0x1F 0xg 1.5e+3 1.e5", "9".repeat(150))),
        [
            format!("number:{}", "9".repeat(100)),
            format!("number:{}", "9".repeat(50)),
            "number:0x1F".to_string(),
            "number:0".to_string(),
            "name:xg".to_string(),
            "number:1.5e+3".to_string(),
            "number:1".to_string(),
            "punct:.".to_string(),
            "name:e5".to_string(),
        ]
    );
}

#[test]
fn white_space_is_javascripts_a_byte_order_mark_is_and_a_next_line_is_not() {
    assert_eq!(
        words("a\u{FEFF}b\u{2028}c\u{0085}d ..=>.. ?? ..."),
        [
            "name:a",
            "name:b",
            "name:c",
            "punct:\u{0085}",
            "name:d",
            "punct:..",
            "punct:=>",
            "punct:..",
            "punct:??",
            "punct:..",
            "punct:.",
        ]
    );
}

#[test]
fn a_parameter_is_looked_up_as_written_then_in_any_case_the_first_set_first() {
    let mut context = PowerQueryContext::default();
    context.set_parameter("server", "one".to_string());
    context.set_parameter("SERVER", "two".to_string());
    let host = |expression: &str| {
        read_power_query(expression, &context)
            .sources
            .first()
            .and_then(|found| found.host.clone())
    };
    assert_eq!(host(r#"Sql.Database(SERVER, "d")"#), text("two"));
    assert_eq!(host(r#"Sql.Database(Server, "d")"#), text("one"));
    // A dataset's parameter set again keeps its place and takes its last value, as a Map's does.
    let read = read_power_query_dataset(&dataset(
        &[("T", &[r#"Sql.Database(SERVER, "d")"#])],
        &[
            ("Server", &parameter("first")),
            ("server", &parameter("second")),
            ("Server", &parameter("third")),
        ],
    ));
    assert_eq!(
        read.sources,
        [source("sqlserver", Some("third"), Some("d"))]
    );
}

#[test]
fn a_call_is_named_in_unicodes_lower_case_as_javascript_lowers_it() {
    // The Kelvin sign is a K whose lower case is ASCII's k.
    assert_eq!(
        names(&tables_of(
            "#\"SNOWFLA\u{212A}E.DATABASES\"(\"acct\", \"wh\"){[Name=\"DB\"]}[Data]{[Name=\"S\"]}[Data]{[Name=\"T\"]}[Data]"
        )),
        ["DB.S.T"]
    );
}

#[test]
fn a_name_is_trimmed_of_javascripts_white_space_and_cut_to_240_utf16_units_a_tables_only_cut() {
    let read = tables_of(
        "Sql.Database(\"\u{FEFF}sql01\u{2029}\", \" Sales \"){[Schema=\"\u{00A0}dbo\",Item=\" Orders\"]}[Data]",
    );
    assert_eq!(
        read,
        [exact(table(
            Some("Sales"),
            Some("dbo"),
            " Orders",
            Some("sqlserver"),
            Some("sql01"),
        ))]
    );
    let long = |item: &str| {
        tables_of(&format!(
            "Sql.Database(\"s\", \"d\"){{[Schema=\"dbo\",Item=\"{item}\"]}}[Data]"
        ))
        .first()
        .map(|found| found.table.clone())
    };
    assert_eq!(
        long(&"\u{1F600}".repeat(121)),
        Some("\u{1F600}".repeat(120))
    );
    // A cut between a character's halves keeps the first alone, written as U+FFFD.
    assert_eq!(
        long(&format!("a{}", "\u{1F600}".repeat(120))),
        Some(format!("a{}\u{FFFD}", "\u{1F600}".repeat(119)))
    );
}

#[test]
fn a_dataflows_entities_are_each_kept_once_in_any_case() {
    let entities = vec![
        entity(Some("w1"), None, Some("d1"), None, "Orders"),
        entity(Some("W1"), None, Some("D1"), None, "ORDERS"),
        entity(Some("w1"), None, Some("d1"), None, "Customers"),
    ];
    assert_eq!(
        get_power_query_dataflow_entity_key(&entities[0]),
        "w1\u{0}\u{0}d1\u{0}\u{0}orders"
    );
    assert_eq!(
        unique_dataflow_entities(entities),
        [
            entity(Some("w1"), None, Some("d1"), None, "Orders"),
            entity(Some("w1"), None, Some("d1"), None, "Customers"),
        ]
    );
}

#[test]
fn a_section_document_is_read_to_its_two_thousandth_member() {
    let document: String = (0..2_001)
        .map(|at| format!("shared Q{at} = {at};"))
        .collect();
    let members = read_power_query_section(&format!("section Section1;{document}"));
    assert_eq!(members.len(), 2_000);
    assert_eq!(members.last(), Some(&member("Q1999", "1999")));
}

#[test]
fn reads_nested_past_any_real_expressions_depth_stop_rather_than_run_out_of_stack() {
    // Value.NativeQuery inside itself, far deeper than one read follows: the SQL of each level
    // it follows is read, with no database, as the connector inside them is never reached.
    // Node follows every level until its stack runs out, which throws (past 3,125 levels).
    let nested = |depth: usize| {
        names(&tables_of(&format!(
            "{}Sql.Database(\"s\", \"d\"){}",
            "Value.NativeQuery(".repeat(depth),
            ", \"SELECT * FROM dbo.T\")".repeat(depth)
        )))
    };
    assert_eq!(nested(MAX_READ_DEPTH), vec!["d.dbo.T"; MAX_READ_DEPTH]);
    assert_eq!(nested(1_000), vec!["dbo.T"; MAX_READ_DEPTH + 1]);
    // 5,000 levels are past the 200,000 units read, so the outer calls are never closed and no
    // level's SQL is read: the read still ends.
    assert_eq!(nested(5_000), Vec::<String>::new());
    // A chain of shared queries, each named as the next one's value: followed to where a read
    // stops, and no further.
    let chain = |length: usize| {
        let mut context = PowerQueryContext::default();
        context
            .queries
            .insert("Q0".to_string(), "Sql.Database(\"s\", \"d\")".to_string());
        for at in 1..=length {
            context
                .queries
                .insert(format!("Q{at}"), format!("Q{}", at - 1));
        }
        names(&read_power_query_tables(
            &format!("let T = Q{length}{{[Schema=\"dbo\",Item=\"T\"]}}[Data] in T"),
            &context,
        ))
    };
    assert_eq!(chain(MAX_READ_DEPTH - 1), ["d.dbo.T"]);
    assert_eq!(chain(5_000), Vec::<String>::new());
}
