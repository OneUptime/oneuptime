//! Rows of other projects whose JSON cannot be read, for the tests of what goes over the rows of
//! all projects: it goes on past them, and leaves what it cannot read as it is.

use ou_testkit::quote_pg_ident;
use ou_wire::{SERDE_JSON_KEY, STORED_JSON_LEVELS};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

/// Copies of the rows that a test made, in copies of their projects. Each has something in its
/// JSON that a `serde_json::Value` is not read with, and comes before every row of the test in the
/// order of the ids.
#[derive(Debug)]
#[must_use]
pub struct UnreadableRows(Vec<Held>);

/// What a column of one of them holds that nobody reads whole.
#[derive(Debug)]
struct Held {
    table: String,
    column: String,
    id: Uuid,
    json: String,
}

/// JSON that is not read as a `serde_json::Value`.
#[derive(Debug, Clone)]
struct Unreadable {
    /// As PostgreSQL writes it.
    json: String,
    /// How much of it [`crate::StoredJson`] reads.
    read: Read,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Read {
    Whole,
    InPart,
    Nothing,
}

/// Each kind of it: a key that serde_json keeps for itself, more levels than it reads, more than
/// anybody reads, and a number that is too large for everybody.
fn kinds() -> [Unreadable; 4] {
    let nested = |levels: usize| format!("{}{}", "[".repeat(levels), "]".repeat(levels));
    [
        (format!(r#"{{"{SERDE_JSON_KEY}": 5}}"#), Read::Whole),
        (nested(STORED_JSON_LEVELS - 50), Read::Whole),
        (nested(STORED_JSON_LEVELS + 50), Read::InPart),
        (format!("1{}", "0".repeat(400)), Read::Nothing),
    ]
    .map(|(json, read)| Unreadable { json, read })
}

impl UnreadableRows {
    /// Copies every row that holds JSON, once for each kind.
    pub async fn beside(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Self::of(pool, |_| true).await
    }

    /// The same, of the kinds that nobody reads whole: what writes JSON back leaves them out.
    pub async fn that_nobody_reads_whole(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Self::of(pool, |read| read != Read::Whole).await
    }

    /// The same, of the kind that nobody reads at all: everything leaves it out.
    pub async fn that_nobody_reads(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Self::of(pool, |read| read == Read::Nothing).await
    }

    async fn of(pool: &PgPool, is_wanted: fn(Read) -> bool) -> Result<Self, sqlx::Error> {
        let tables = filled_tables(pool).await?;
        let mut held = Vec::new();
        let mut copying = pool.begin().await?;
        // Nothing refuses or changes a copy, as of a row without the records it belongs to.
        sqlx::query("SET LOCAL session_replication_role = replica")
            .execute(&mut *copying)
            .await?;
        for (kind, unreadable) in kinds().iter().enumerate() {
            if !is_wanted(unreadable.read) {
                continue;
            }
            let ids = format!("0000000{kind}");
            for (table, columns) in &tables {
                sqlx::query(AssertSqlSafe(copies(table, columns)))
                    .bind(&unreadable.json)
                    .bind(&ids)
                    .execute(&mut *copying)
                    .await?;
                if unreadable.read == Read::Whole {
                    // It may be changed as any other row is.
                    continue;
                }
                for column in columns {
                    let sql = format!(
                        r#"SELECT "_id" FROM {} WHERE substr("_id"::text, 1, 8) = $1
                           AND strpos({}::text, $2) > 0"#,
                        quote_pg_ident(table),
                        quote_pg_ident(column)
                    );
                    let rows: Vec<Uuid> = sqlx::query_scalar(AssertSqlSafe(sql))
                        .bind(&ids)
                        .bind(&unreadable.json)
                        .fetch_all(&mut *copying)
                        .await?;
                    held.extend(rows.into_iter().map(|id| Held {
                        table: table.clone(),
                        column: column.clone(),
                        id,
                        json: unreadable.json.clone(),
                    }));
                }
            }
        }
        copying.commit().await?;
        if held.is_empty() {
            return Err(sqlx::Error::RowNotFound);
        }
        Ok(Self(held))
    }

    /// Those that nobody reads whole and that lost what they held, as `Table.column of id`:
    /// somebody wrote back what was read of it.
    pub async fn lost(&self, pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
        let mut lost = Vec::new();
        for held in &self.0 {
            let sql = format!(
                r#"SELECT {}::text FROM {} WHERE "_id" = $1"#,
                quote_pg_ident(&held.column),
                quote_pg_ident(&held.table)
            );
            let now: Option<Option<String>> = sqlx::query_scalar(AssertSqlSafe(sql))
                .bind(held.id)
                .fetch_optional(pool)
                .await?;
            let is_lost = now.is_some_and(|now| !now.unwrap_or_default().contains(&held.json));
            if is_lost {
                lost.push(format!("{}.{} of {}", held.table, held.column, held.id));
            }
        }
        Ok(lost)
    }
}

/// The tables that hold rows, each with its columns of JSON, and the projects first: the copies of
/// the others name them.
async fn filled_tables(pool: &PgPool) -> Result<Vec<(String, Vec<String>)>, sqlx::Error> {
    let mut tables: Vec<(String, Vec<String>)> = sqlx::query_as(
        r#"SELECT "table".relname::text, array_agg(held.attname::text)
           FROM pg_class AS "table" JOIN pg_attribute AS held ON held.attrelid = "table".oid
           WHERE "table".relnamespace = 'public'::regnamespace AND "table".relkind = 'r'
             AND "table".relname NOT IN ('DataMigrations', 'GlobalConfig')
             AND held.atttypid = 'jsonb'::regtype AND NOT held.attisdropped
             AND EXISTS (SELECT 1 FROM pg_attribute AS id WHERE id.attrelid = "table".oid
                 AND id.attname = '_id' AND id.atttypid = 'uuid'::regtype)
           GROUP BY "table".relname ORDER BY "table".relname <> 'Project', "table".relname"#,
    )
    .fetch_all(pool)
    .await?;
    let holds_rows = |(table, _): &(String, Vec<String>)| {
        let rows = quote_pg_ident(table);
        format!("SELECT '{table}'::text WHERE EXISTS (SELECT 1 FROM {rows})")
    };
    let holds_rows: Vec<String> = tables.iter().map(holds_rows).collect();
    let filled: Vec<String> = sqlx::query_scalar(AssertSqlSafe(holds_rows.join(" UNION ALL ")))
        .fetch_all(pool)
        .await?;
    tables.retain(|(table, _)| filled.contains(table));
    Ok(tables)
}

/// Copies the rows of `table` that hold JSON in one of `columns`, with `$1` in each list and object
/// there, and with `$2` for the first digits of their ids. `jsonb_populate_record` passes over what
/// a table has no column for. A row stays alone where the table takes no second one like it.
fn copies(table: &str, columns: &[String]) -> String {
    let (mut holds_json, mut with_more) = (Vec::new(), String::new());
    for column in columns {
        let held = format!("kept.{}", quote_pg_ident(column));
        holds_json.push(format!("jsonb_typeof({held}) IN ('object', 'array')"));
        with_more.push_str(&format!(
            r#", '{column}', CASE jsonb_typeof({held})
                 WHEN 'object' THEN {held} || jsonb_build_object('unreadable', $1::jsonb)
                 WHEN 'array' THEN {held} || jsonb_build_array($1::jsonb)
                 ELSE {held} END"#
        ));
    }
    if table == "Project" {
        // What belongs to it may hold some.
        holds_json.push("TRUE".to_string());
    }
    let (table, holds_json) = (quote_pg_ident(table), holds_json.join(" OR "));
    format!(
        r#"INSERT INTO {table} SELECT copy.* FROM {table} AS kept,
             jsonb_populate_record(kept, jsonb_build_object(
               '_id', $2::text || substr(kept."_id"::text, 9),
               'slug', $2::text || substr(kept."_id"::text, 9),
               'shareKey', $2::text || substr(kept."_id"::text, 9),
               'projectId', $2::text || substr(to_jsonb(kept) ->> 'projectId', 9){with_more})) AS copy
           WHERE ({holds_json}) AND substr(kept."_id"::text, 1, 7) <> '0000000'
           ON CONFLICT DO NOTHING"#
    )
}
