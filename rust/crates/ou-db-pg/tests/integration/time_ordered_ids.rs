//! Direct SQL inserts into `@TimeOrderedIds()` PostgreSQL tables must generate RFC 9562 UUIDv7
//! primary keys rather than random UUIDv4 values or PostgreSQL's `DEFAULT uuid_generate_v4()`
//! (`#21045`).
//!
//! `PgService::create` stamps `Uuid::now_v7()` when `table.has_time_ordered_ids` is true. Any
//! hand-written `INSERT INTO "<Table>"` targeting one of those tables must explicitly populate
//! `"_id"`, must not call SQL `gen_random_uuid()` / `uuid_generate_v4()`, and must not bind an
//! `_id` minted with `Uuid::new_v4()`.

use super::sources::{items_of, sources};
use ou_schema_ir::find_pg_table;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Crates whose direct SQL writes are historical migrations or test fixtures, not runtime paths.
const SKIPPED_PREFIXES: &[&str] = &["crates/ou-setup/", "crates/ou-testkit/"];

/// `text` from its next word on. A string split across lines with `\` leaves a backslash there.
fn from_next_word(text: &str) -> &str {
    text.trim_start_matches([' ', '\\'])
}

/// Whether `table` is a `@TimeOrderedIds()` PostgreSQL table in the schema IR.
fn is_time_ordered_table(table: &str) -> bool {
    find_pg_table(table).is_some_and(|descriptor| descriptor.has_time_ordered_ids)
}

/// Whether `code` mentions a quoted `@TimeOrderedIds()` table name (for dynamic `INSERT INTO "{t}"`).
fn mentions_time_ordered_table(code: &str) -> bool {
    let mut rest = code;
    while let Some(open) = rest.find('"') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('"') else {
            break;
        };
        let name = &after[..close];
        if !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric())
            && is_time_ordered_table(name)
        {
            return true;
        }
        rest = &after[close + 1..];
    }
    false
}

/// Splits `list` on top-level commas (outside nested parentheses and single-quoted strings).
fn split_top_level(list: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth: usize = 0;
    let mut in_single = false;
    let mut start = 0;
    let bytes = list.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\'' {
            in_single = !in_single;
            continue;
        }
        if in_single {
            continue;
        }
        match b {
            b'(' => depth += 1,
            b')' => depth = depth.saturating_sub(1),
            b',' if depth == 0 => {
                parts.push(list[start..idx].trim());
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = list[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

/// Returns the substring inside the balanced `(...)` starting at index 0 of `text`, plus the rest.
fn balanced_parens(text: &str) -> Option<(&str, &str)> {
    let inner = text.strip_prefix('(')?;
    let mut depth: usize = 1;
    let mut in_single = false;
    for (idx, b) in inner.bytes().enumerate() {
        if b == b'\'' {
            in_single = !in_single;
            continue;
        }
        if in_single {
            continue;
        }
        match b {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some((&inner[..idx], &inner[idx + 1..]));
                }
            }
            _ => {}
        }
    }
    None
}

/// Finds the 1-based `$N` parameter index supplying column position `col_idx` in `sql_tail`,
/// which begins right after the column list `(...)`.
fn id_bind_param(sql_tail: &str, col_idx: usize) -> Option<usize> {
    let upper = sql_tail.to_ascii_uppercase();
    let expr = if let Some(pos) = upper.find("VALUES") {
        let after_values = from_next_word(&sql_tail[pos + "VALUES".len()..]);
        let (tuple, _) = balanced_parens(after_values)?;
        split_top_level(tuple).get(col_idx).copied()
    } else if let Some(pos) = upper.find("SELECT ") {
        let after_select = &sql_tail[pos + "SELECT ".len()..];
        let upper_after = after_select.to_ascii_uppercase();
        let end = upper_after
            .find(" FROM ")
            .or_else(|| upper_after.find(" WHERE "))
            .unwrap_or(after_select.len());
        split_top_level(&after_select[..end]).get(col_idx).copied()
    } else {
        None
    }?;
    let digits: String = expr
        .trim()
        .strip_prefix('$')?
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse::<usize>().ok().filter(|&n| n >= 1)
}

/// Extracts the `nth` (1-based) `.bind(...)` argument following a SQL statement in `after_sql`.
fn nth_bind_arg(after_sql: &str, nth: usize) -> Option<&str> {
    let mut rest = after_sql;
    let mut seen = 0;
    while let Some(pos) = rest.find(".bind(") {
        // Stop if we ran past the end of this query call.
        let before = &rest[..pos];
        if before.contains(';') {
            return None;
        }
        let from_paren = &rest[pos + ".bind".len()..];
        let (arg, tail) = balanced_parens(from_paren)?;
        seen += 1;
        if seen == nth {
            return Some(arg.trim());
        }
        rest = tail;
    }
    None
}

/// Whether `ident` is a local variable in `before_insert` initialized with `Uuid::new_v4`.
fn local_var_uses_v4(before_insert: &str, ident: &str) -> bool {
    if ident.is_empty()
        || !ident
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_')
    {
        return false;
    }
    // Search backwards through `let ` bindings for this identifier.
    for chunk in before_insert.rsplit("let ") {
        let trimmed = chunk.trim_start();
        let after_mut = trimmed.strip_prefix("mut ").unwrap_or(trimmed);
        let matches_binding = after_mut
            .strip_prefix(ident)
            .is_some_and(|rest| rest.starts_with([' ', ':', '=']))
            || after_mut
                .strip_prefix('(')
                .and_then(|rest| rest.split_once(')'))
                .is_some_and(|(tuple, _)| {
                    tuple
                        .split(',')
                        .any(|part| part.trim().trim_start_matches("mut ") == ident)
                });
        if matches_binding {
            let stmt = after_mut.split(';').next().unwrap_or(after_mut);
            return stmt.contains("Uuid::new_v4");
        }
    }
    false
}

/// Checks one source file and returns `(item_name, table, reason)` for every violation.
fn violations_in(source: &str) -> Vec<(String, String, String)> {
    let mut found = Vec::new();
    for (name, code) in items_of(source) {
        let mut cursor = 0;
        while let Some(rel) = code[cursor..].find("INSERT INTO ") {
            let insert_at = cursor + rel;
            let before_insert = &code[..insert_at];
            let statement = &code[insert_at + "INSERT INTO ".len()..];
            cursor = insert_at + "INSERT INTO ".len();

            let stmt = from_next_word(statement);
            let stmt = stmt.strip_prefix("public.").unwrap_or(stmt);
            let Some((table, after_table)) = (match stmt.strip_prefix('"') {
                Some(quoted) => quoted.split_once('"'),
                None => stmt.split_once(' '),
            }) else {
                continue;
            };
            let is_dynamic = table.contains('{');
            let is_target = if is_dynamic {
                mentions_time_ordered_table(&code)
            } else {
                is_time_ordered_table(table)
            };
            if !is_target {
                continue;
            }

            let mut rest = from_next_word(after_table);
            if let Some(named) = rest.strip_prefix("AS ") {
                let Some((_, after_alias)) = named.split_once(' ') else {
                    continue;
                };
                rest = from_next_word(after_alias);
            }
            let Some((columns_str, after_cols)) = balanced_parens(rest) else {
                continue;
            };
            let cols: Vec<&str> = columns_str
                .split(',')
                .map(|c| c.trim().trim_matches('"'))
                .collect();
            let id_col_idx = cols.iter().position(|&c| c == "_id");

            // Narrow the SQL segment to the end of this query literal / call.
            let sql_end = after_cols
                .find(".bind(")
                .or_else(|| after_cols.find(".execute("))
                .or_else(|| after_cols.find(".fetch_"))
                .or_else(|| after_cols.find(';'))
                .unwrap_or(after_cols.len());
            let sql_tail = &after_cols[..sql_end];
            let sql_lower = sql_tail.to_ascii_lowercase();

            if id_col_idx.is_none() {
                // Dynamic inserts in files that happen to mention a time-ordered table only count
                // when the statement writes a full model row (`version`).
                if !is_dynamic || cols.contains(&"version") {
                    found.push((
                        name.to_string(),
                        table.to_string(),
                        "omits \"_id\" column (falls back to PostgreSQL UUIDv4 default)"
                            .to_string(),
                    ));
                }
                continue;
            }

            if sql_lower.contains("gen_random_uuid(") || sql_lower.contains("uuid_generate_v4(") {
                found.push((
                    name.to_string(),
                    table.to_string(),
                    "uses SQL gen_random_uuid()/uuid_generate_v4() instead of bound Uuid::now_v7()"
                        .to_string(),
                ));
                continue;
            }

            if let Some(col_idx) = id_col_idx {
                if let Some(bind_num) = id_bind_param(sql_tail, col_idx) {
                    if let Some(arg) = nth_bind_arg(&after_cols[sql_end..], bind_num) {
                        if arg.contains("Uuid::new_v4") || local_var_uses_v4(before_insert, arg) {
                            found.push((
                                name.to_string(),
                                table.to_string(),
                                format!(
                                    "binds \"_id\" (${bind_num}) from Uuid::new_v4() instead of Uuid::now_v7()"
                                ),
                            ));
                        }
                    }
                }
            }
        }
    }
    found
}

#[test]
fn every_direct_insert_to_a_time_ordered_table_uses_uuid_v7() -> TestResult {
    let mut violations = Vec::new();
    for (place, source) in sources()? {
        if SKIPPED_PREFIXES
            .iter()
            .any(|prefix| place.starts_with(prefix))
        {
            continue;
        }
        for (item, table, reason) in violations_in(&source) {
            violations.push(format!("{place}::{item} ({table}): {reason}"));
        }
    }
    assert!(
        violations.is_empty(),
        "Direct SQL inserts into @TimeOrderedIds() tables must bind explicit Uuid::now_v7() _id \
         values (#21045):\n{}",
        violations.join("\n")
    );
    Ok(())
}

#[test]
fn time_ordered_ids_guard_catches_omitted_id_sql_v4_and_rust_v4_without_false_positives() {
    let source = r##"
async fn omits_id() {
    sqlx::query(
        r#"INSERT INTO "IncidentFeed" ("projectId", "incidentId", "version")
           VALUES ($1, $2, 1)"#,
    )
    .bind(project_id)
    .bind(incident_id)
    .execute(pool)
    .await;
}

async fn sql_gen_random() {
    sqlx::query(
        r#"INSERT INTO "AIRunEvent" ("_id", "version", "projectId")
           SELECT gen_random_uuid(), 1, $1 FROM "AIRunEvent""#,
    )
    .bind(project_id)
    .execute(pool)
    .await;
}

async fn inline_v4() {
    sqlx::query(
        r#"INSERT INTO "ProjectSCIMLog" (_id, version, "projectId")
           VALUES ($1, 1, $2)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(pool)
    .await;
}

async fn local_var_v4() {
    let log_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WebhookLog" ("_id", "version", "projectId")
           VALUES ($1, 1, $2)"#,
    )
    .bind(log_id)
    .bind(project_id)
    .execute(pool)
    .await;
}

async fn mixed_non_time_ordered_and_v7_is_allowed() {
    let incident_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId")
           VALUES ($1, 1, $2)"#,
    )
    .bind(incident_id)
    .bind(project_id)
    .execute(pool)
    .await;
    sqlx::query(
        r#"INSERT INTO "IncidentStateTimeline" ("_id", "version", "projectId", "incidentId")
           VALUES ($1, 1, $2, $3)"#,
    )
    .bind(Uuid::now_v7())
    .bind(project_id)
    .bind(incident_id)
    .execute(pool)
    .await;
}

async fn dynamic_feed_omitting_id() {
    let table = "XcpNgPoolFeed";
    let sql = format!(
        r#"INSERT INTO "{table}" ("projectId", "version") VALUES ($1, 1)"#
    );
    sqlx::query(&sql).bind(project_id).execute(pool).await;
}
"##;

    let found: Vec<(String, String)> = violations_in(source)
        .into_iter()
        .map(|(item, table, _)| (item, table))
        .collect();
    assert_eq!(
        found,
        vec![
            ("omits_id".to_string(), "IncidentFeed".to_string()),
            ("sql_gen_random".to_string(), "AIRunEvent".to_string()),
            ("inline_v4".to_string(), "ProjectSCIMLog".to_string()),
            ("local_var_v4".to_string(), "WebhookLog".to_string()),
            (
                "dynamic_feed_omitting_id".to_string(),
                "{table}".to_string()
            ),
        ]
    );
}
