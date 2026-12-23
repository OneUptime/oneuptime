//! The columns the hooks name are columns of the schema. One that is not reads as nothing, and a
//! write of it is left out without a word: a check of the on-call rules' working hours never ran,
//! and nothing said so (#16812).

use super::support::TestResult;
use ou_schema_ir::pg_tables;
use sqlx::{AssertSqlSafe, Executor, SqlSafeStr};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// What the hooks call a row, the columns they ask of one, and those they write to one.
const ROWS: [&str; 16] = [
    "created",
    "data",
    "patch",
    "q",
    "query",
    "r",
    "row",
    "row_query",
    "rule_data",
    "sel",
    "select",
    "server_cols",
    "server_set_columns",
    "slo",
    "team",
    "timeline_data",
];

const CALLS: [&str; 6] = [
    "contains_key",
    "entry",
    "get",
    "get_mut",
    "insert",
    "remove",
];

/// Names a write may use that are no column.
const OTHER_NAMES: [&str; 1] = [
    // Another name of `_id`.
    "id",
];

/// The production code of the crate, by its path in it.
fn sources() -> TestResult<Vec<(PathBuf, String)>> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut folders = vec![root.clone()];
    let mut sources = Vec::new();
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder)? {
            let path = entry?.path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "rs") {
                let text = std::fs::read_to_string(&path)?;
                let production = text.split("#[cfg(test)]\nmod tests").next();
                sources.push((
                    path.strip_prefix(&root)?.to_path_buf(),
                    production.unwrap_or_default().to_string(),
                ));
            }
        }
    }
    sources.sort();
    assert!(
        sources.len() > 100,
        "the sources of the hooks are not at {root:?}"
    );
    Ok(sources)
}

/// The names `text` gives a call of `row`: `row.get("name")`.
fn names_given(text: &str, row: &str, call: &str) -> Vec<String> {
    let start = format!("{row}.{call}(\"");
    text.match_indices(&start)
        .filter(|(at, _)| {
            let before = text[..*at].chars().next_back();
            !before.is_some_and(|before| before.is_alphanumeric() || before == '_')
        })
        .filter_map(|(at, _)| text[at + start.len()..].split('"').next())
        .map(str::to_string)
        .collect()
}

#[test]
fn every_column_the_hooks_name_is_in_the_schema() -> TestResult {
    let known: BTreeSet<&str> = pg_tables()
        .iter()
        .flat_map(|table| {
            let columns = table.columns().iter().map(|column| column.name);
            let relations = table
                .relations()
                .iter()
                .map(|relation| relation.property_name);
            columns.chain(relations)
        })
        .chain(OTHER_NAMES)
        .collect();
    let mut named = 0;
    let mut unknown = Vec::new();
    for (path, text) in sources()? {
        // A call may be written over several lines.
        let text: String = text.split_whitespace().collect();
        for (row, call) in ROWS.iter().flat_map(|row| CALLS.map(|call| (row, call))) {
            for name in names_given(&text, row, call) {
                named += 1;
                if !known.contains(name.as_str()) {
                    unknown.push(format!("{}: {row}.{call}(\"{name}\")", path.display()));
                }
            }
        }
    }
    assert!(named > 1_000, "only {named} names were found");
    assert!(
        unknown.is_empty(),
        "no table has these columns: {unknown:#?}"
    );
    Ok(())
}

/// Whether a hook runs this statement as it stands on the tables of the schema: one it fills in
/// or goes on writing as it runs is not whole here, and the queue's table is the workers' own.
fn is_whole(statement: &str) -> bool {
    let words: Vec<&str> = statement.split_whitespace().collect();
    let begins = ["SELECT", "INSERT", "UPDATE", "DELETE", "WITH"];
    let goes_on = ["SET", "(VALUES"];
    words.first().is_some_and(|word| begins.contains(word))
        && !words.last().is_some_and(|word| goes_on.contains(word))
        && !statement.contains('{')
        && !statement.contains("\"ou_jobs\"")
}

/// PostgreSQL finds every table and column of the statements the hooks run.
#[tokio::test]
async fn every_statement_the_hooks_run_is_one_postgresql_can_prepare() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut connection = pool.acquire().await?;
    let mut prepared = 0;
    let mut refused = Vec::new();
    for (path, text) in sources()? {
        for statement in text.split("r#\"").skip(1) {
            let statement = statement.split("\"#").next().unwrap_or_default();
            if !is_whole(statement) {
                continue;
            }
            prepared += 1;
            let sql = AssertSqlSafe(statement.to_string()).into_sql_str();
            if let Err(err) = connection.prepare(sql).await {
                refused.push(format!("{}: {err}\n{statement}", path.display()));
            }
        }
    }
    assert!(prepared > 50, "only {prepared} statements were found");
    assert!(
        refused.is_empty(),
        "PostgreSQL cannot run: {}",
        refused.join("\n\n")
    );
    Ok(())
}
