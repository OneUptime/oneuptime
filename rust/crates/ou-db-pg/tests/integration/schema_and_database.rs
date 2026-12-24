//! The migrated database has the columns that the schema describes, as it describes them
//! (#18339, #15169). Where the two differ, a page or a save fails that reads or writes the column.

use std::collections::BTreeMap;

use ou_db_pg::is_virtual_column;
use ou_schema_ir::{pg_tables, PgColumnDescriptor};
use ou_testkit::schema_differences;
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The columns that every table has. The server fills them itself, so the schema says that a
/// request may leave them out, and the database that none may be empty.
const FILLED_BY_THE_SERVER: [&str; 4] = ["_id", "createdAt", "updatedAt", "version"];

/// What the server notes on a record for itself. No request reads or writes these, so the schema
/// does not have them. The migration that made one says what it is for.
const ONLY_IN_THE_DATABASE: [&str; 8] = [
    "CloudCostView.groupsMadeFor",
    "DataSecurityIssue.openedAt",
    "DataStore.nameAtSource",
    "InventoryItem.autoArchivedAt",
    "LogScrubRule.deletedServiceName",
    "Monitor.whileAlertPolicyIsOff",
    "Probe.setByItsEnvironment",
    "TraceScrubRule.deletedServiceName",
];

/// The columns of the tables `$1`.
const STORED: &str = r#"
    SELECT t.relname || '.' || c.attname,
           format_type(c.atttypid, c.atttypmod) || CASE WHEN c.attnotnull THEN ' NOT NULL' ELSE '' END
    FROM pg_class t JOIN pg_attribute c ON c.attrelid = t.oid
    WHERE t.relnamespace = 'public'::regnamespace AND t.relname = ANY($1)
      AND c.attnum > 0 AND NOT c.attisdropped"#;

/// What PostgreSQL calls a column that is as the schema describes it.
fn described_as(column: &PgColumnDescriptor) -> String {
    let kind = match (column.sql_type, column.length) {
        ("varchar", Some(length)) => format!("character varying({length})"),
        ("varchar", None) => "character varying".to_string(),
        ("timestamptz", _) => "timestamp with time zone".to_string(),
        ("int4", _) => "integer".to_string(),
        ("decimal", _) => "numeric".to_string(),
        (kind, _) => kind.to_string(),
    };
    if column.nullable && !FILLED_BY_THE_SERVER.contains(&column.name) {
        kind
    } else {
        kind + " NOT NULL"
    }
}

/// Where the database of `pool` is otherwise than the schema describes it.
async fn differences(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    let tables: Vec<&str> = pg_tables().iter().map(|table| table.table_name).collect();
    let stored: Vec<(String, String)> = sqlx::query_as(STORED).bind(tables).fetch_all(pool).await?;
    let stored: BTreeMap<String, String> = stored.into_iter().collect();

    let mut described = BTreeMap::new();
    for name in ONLY_IN_THE_DATABASE {
        described.insert(
            name.to_string(),
            stored.get(name).cloned().unwrap_or_default(),
        );
    }
    for table in pg_tables() {
        for column in table.columns() {
            // A virtual column is worked out as it is read.
            if !is_virtual_column(table.table_name, column.name) {
                let name = format!("{}.{}", table.table_name, column.name);
                described.insert(name, described_as(column));
            }
        }
    }
    Ok(schema_differences(&described, &stored))
}

#[tokio::test]
async fn the_database_has_the_columns_that_the_schema_describes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let found = differences(&pool).await?;
    assert!(
        found.is_empty(),
        "rust/schema-ir/schema-ir.json.gz and the migrated database differ: {found:#?}. A column \
         that the database lacks needs a migration, one that the schema lacks a place in it \
         (Docs/migrations/README.md, \"Making a PostgreSQL schema change\"). One that only the \
         server itself uses is added to ONLY_IN_THE_DATABASE."
    );

    // Each kind of difference is named.
    sqlx::raw_sql(
        r#"ALTER TABLE "Label" DROP COLUMN "color", ADD "shade" text,
               ALTER COLUMN "description" TYPE text, ALTER COLUMN "isArchived" DROP NOT NULL;
           ALTER TABLE "Probe" DROP COLUMN "setByItsEnvironment";"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        differences(&pool).await?,
        [
            "the database has no Label.color",
            "Label.description is character varying(500) in the schema and text in the database",
            "Label.isArchived is boolean NOT NULL in the schema and boolean in the database",
            "the schema has no Label.shade",
            "the database has no Probe.setByItsEnvironment",
        ]
    );
    Ok(())
}
