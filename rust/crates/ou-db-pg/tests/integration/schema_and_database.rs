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
const ONLY_IN_THE_DATABASE: [&str; 13] = [
    "CloudCostView.groupsMadeFor",
    "CodeRepository.codeHostRepositoryId",
    "DataCheck.healthChangedAt",
    "DataSecurityIssue.openedAt",
    "DataStore.nameAtSource",
    "InstanceHealthFindingPeriod.fixSince",
    "InventoryItem.autoArchivedAt",
    "LogScrubRule.deletedServiceName",
    "Monitor.whileAlertPolicyIsOff",
    "Probe.setByItsEnvironment",
    "TraceScrubRule.deletedServiceName",
    "User.isEmailUnproved",
    "Workflow.workedAgainAt",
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
    let mut stored: BTreeMap<String, String> = stored.into_iter().collect();
    // One that the server uses and the database lacks is found by `statements.rs`.
    for name in ONLY_IN_THE_DATABASE {
        stored.remove(name);
    }

    let mut described = BTreeMap::new();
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
        "rust/schema-ir/ and the migrated database differ: {found:#?}. A column \
         that the database lacks needs a migration, one that the schema lacks a place in it \
         (Docs/migrations/README.md, \"Making a PostgreSQL schema change\"). One that only the \
         server itself uses is added to ONLY_IN_THE_DATABASE."
    );

    // Each kind of difference is named.
    sqlx::raw_sql(
        r#"ALTER TABLE "Label" DROP COLUMN "color", ADD "shade" text,
               ALTER COLUMN "description" TYPE text, ALTER COLUMN "isArchived" DROP NOT NULL"#,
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
        ]
    );
    Ok(())
}

/// Plain non-unique btree indexes in `public` whose key columns, operator classes, collations,
/// sort options, and predicate are already covered by a wider (or unique/primary-key) btree
/// index on the same table (`#21831`).
const REDUNDANT_INDEXES: &str = r#"
    SELECT t.relname::text || '.' || ci.relname::text || ' (covered by ' || cj.relname::text || ')'
    FROM pg_index i
    JOIN pg_index j
      ON j.indrelid = i.indrelid
     AND j.indexrelid <> i.indexrelid
    JOIN pg_class t ON t.oid = i.indrelid
    JOIN pg_class ci ON ci.oid = i.indexrelid
    JOIN pg_class cj ON cj.oid = j.indexrelid
    JOIN pg_am am ON am.oid = ci.relam
    WHERE t.relnamespace = 'public'::regnamespace
      AND am.amname = 'btree'
      AND cj.relam = ci.relam
      AND NOT i.indisunique
      AND NOT i.indisprimary
      AND i.indisvalid AND i.indisready
      AND j.indisvalid AND j.indisready
      AND pg_get_expr(i.indpred, i.indrelid) IS NOT DISTINCT FROM pg_get_expr(j.indpred, j.indrelid)
      AND i.indnkeyatts <= j.indnkeyatts
      AND NOT ('0' = ANY((string_to_array(i.indkey::text, ' '))[1:i.indnkeyatts]))
      AND (string_to_array(i.indkey::text, ' '))[1:i.indnkeyatts]
        = (string_to_array(j.indkey::text, ' '))[1:i.indnkeyatts]
      AND (string_to_array(i.indclass::text, ' '))[1:i.indnkeyatts]
        = (string_to_array(j.indclass::text, ' '))[1:i.indnkeyatts]
      AND (string_to_array(i.indcollation::text, ' '))[1:i.indnkeyatts]
        = (string_to_array(j.indcollation::text, ' '))[1:i.indnkeyatts]
      AND (string_to_array(i.indoption::text, ' '))[1:i.indnkeyatts]
        = (string_to_array(j.indoption::text, ' '))[1:i.indnkeyatts]
      AND (
        i.indnkeyatts < j.indnkeyatts
        OR j.indisunique
        OR j.indisprimary
        OR ci.relname < cj.relname
      )
    ORDER BY t.relname, ci.relname, cj.relname"#;

async fn redundant_indexes(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(REDUNDANT_INDEXES).fetch_all(pool).await
}

/// No plain btree index in the migrated database may be covered by another btree index on the
/// same table with the same predicate, leading columns, operator classes, collations, and sort
/// order (#21831).
#[tokio::test]
async fn the_database_has_no_redundant_covered_indexes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let found = redundant_indexes(&pool).await?;
    assert!(
        found.is_empty(),
        "migrated database contains redundant btree indexes covered by another index: {found:#?}"
    );

    // Verify the guard catches a newly-added covered leading-column index and ignores an index
    // with a distinct predicate.
    sqlx::raw_sql(
        r#"CREATE INDEX "IDX_test_redundant_leading" ON public."AIAgentLabel" ("aiAgentId");
           CREATE INDEX "IDX_test_distinct_predicate" ON public."AIAgentLabel" ("aiAgentId")
               WHERE "labelId" IS NOT NULL;"#,
    )
    .execute(&pool)
    .await?;
    let caught = redundant_indexes(&pool).await?;
    assert_eq!(
        caught.len(),
        1,
        "expected exactly 1 redundant index: {caught:?}"
    );
    assert!(
        caught[0].starts_with("AIAgentLabel.IDX_test_redundant_leading (covered by PK_"),
        "{caught:?}"
    );

    // Verify the online drop migration covers both link-table prefixes and multi-column prefixes.
    let drop_migration = ou_db_pg::rust_schema_migrations()
        .into_iter()
        .find(|m| m.name == "DropRedundantLeadingIndexes")
        .ok_or("DropRedundantLeadingIndexes migration missing")?;
    assert!(drop_migration.non_transactional);
    assert!(drop_migration
        .sql
        .contains(r#"DROP INDEX CONCURRENTLY IF EXISTS public."IDX_6939139a0104e1b331c19f7ea6";"#));
    assert!(drop_migration
        .sql
        .contains(r#"DROP INDEX CONCURRENTLY IF EXISTS public."IDX_c3c061a924f368e2cc68a23308";"#));
    Ok(())
}
