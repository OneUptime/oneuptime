//! Value sampling, batch-transactional ciphertext rotation, optimistic-concurrency
//! row retries, and per-table tally reporting for `rotate-encryption-secret`
//! (Node's `EncryptionSecretRotation.ts` & `KeyOfCiphertext.ts`, `#16154`).

use ou_crypto::{
    decrypt_strict, encrypt, is_plausible_text, legacy_hash_bare, unwrap_hashed_string_envelope,
    ENCRYPTED_VALUE_PREFIX,
};
use serde_json::Value;
use sqlx::{Executor, PgPool, Postgres, Row};

use super::{quote_ident, EncryptedTableSpec, BATCH_SIZE, PREVIOUS_SETTING, SETTING};
use crate::console::Console;

const SAMPLE_SIZE: usize = 24;
const SAMPLE_PER_COLUMN: i64 = 3;
const SAMPLE_STATEMENT_TIMEOUT_MS: i64 = 5_000;
const MOST_TRIES_OF_A_ROW: usize = 3;

/// Classification of a stored ciphertext under `(current_secret, previous_secret)`
/// (Node's `KeyOfCiphertext.read`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum CipherDecision {
    /// Decrypts under `current_secret` (or is plaintext without `enc:v1:` prefix).
    AlreadyCurrent,
    /// Decrypts under `previous_secret` and needs re-encryption with `current_secret`.
    Rotated,
    /// Decrypts plausibly (or implausibly) under both keys; left untouched.
    Ambiguous,
    /// Decrypts under neither key; left untouched.
    Unreadable,
}

/// Counts collected while sampling encrypted scalar columns before rotating.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct SampleTally {
    pub(super) current: usize,
    pub(super) previous: usize,
    pub(super) both: usize,
    pub(super) neither: usize,
}

/// Full per-table rotation counts (Node's `TableTally`).
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct TableTally {
    pub(super) rotated: usize,
    pub(super) current: usize,
    pub(super) unreadable: usize,
    pub(super) ambiguous: usize,
    pub(super) lookup_hashes: usize,
    pub(super) changed_meanwhile: usize,
}

impl TableTally {
    fn add_row(&mut self, other: &Self) {
        self.rotated += other.rotated;
        self.current += other.current;
        self.unreadable += other.unreadable;
        self.ambiguous += other.ambiguous;
        self.lookup_hashes += other.lookup_hashes;
    }

    /// Number of items still requiring another walk (`rotated + changed_meanwhile`).
    pub(super) fn work_left(&self) -> usize {
        self.rotated + self.changed_meanwhile
    }

    /// Whether anything noteworthy happened on this table during a walk.
    pub(super) fn has_activity(&self) -> bool {
        self.rotated
            + self.lookup_hashes
            + self.unreadable
            + self.ambiguous
            + self.changed_meanwhile
            > 0
    }
}

fn plural(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Exact Rust port of Node's `KeyOfCiphertext.read`: identifies which key wrote
/// `ciphertext` and returns `(plaintext, decision)`.
pub(super) fn read_ciphertext_key(
    ciphertext: &str,
    current_secret: &str,
    previous_secret: &str,
) -> (Option<String>, CipherDecision) {
    if !ciphertext.starts_with(ENCRYPTED_VALUE_PREFIX) {
        return (None, CipherDecision::AlreadyCurrent);
    }
    let cur = decrypt_strict(ciphertext, current_secret);
    let prev = decrypt_strict(ciphertext, previous_secret);
    match (cur, prev) {
        (None, None) => (None, CipherDecision::Unreadable),
        (Some(c), None) => (Some(c), CipherDecision::AlreadyCurrent),
        (None, Some(p)) => (Some(p), CipherDecision::Rotated),
        (Some(c), Some(p)) => {
            let cur_text = is_plausible_text(&c);
            let prev_text = is_plausible_text(&p);
            if cur_text != prev_text {
                if cur_text {
                    (Some(c), CipherDecision::AlreadyCurrent)
                } else {
                    (Some(p), CipherDecision::Rotated)
                }
            } else {
                (Some(c), CipherDecision::Ambiguous)
            }
        }
    }
}

/// Walks a JSON value, re-encrypting every `enc:v1:` string encrypted under
/// `previous_secret` and recording every ciphertext decision in `tally`.
pub(super) fn rotate_json_value(
    value: &Value,
    current_secret: &str,
    previous_secret: &str,
    tally: &mut TableTally,
) -> Option<Value> {
    match value {
        Value::String(text) if text.starts_with(ENCRYPTED_VALUE_PREFIX) => {
            let (plaintext, decision) = read_ciphertext_key(text, current_secret, previous_secret);
            match decision {
                CipherDecision::Rotated => {
                    tally.rotated += 1;
                    let plain = plaintext.unwrap_or_default();
                    Some(Value::String(encrypt(&plain, current_secret)))
                }
                CipherDecision::AlreadyCurrent => {
                    tally.current += 1;
                    None
                }
                CipherDecision::Ambiguous => {
                    tally.ambiguous += 1;
                    None
                }
                CipherDecision::Unreadable => {
                    tally.unreadable += 1;
                    None
                }
            }
        }
        Value::Array(items) => {
            let mut changed = false;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if let Some(updated) =
                    rotate_json_value(item, current_secret, previous_secret, tally)
                {
                    out.push(updated);
                    changed = true;
                } else {
                    out.push(item.clone());
                }
            }
            changed.then_some(Value::Array(out))
        }
        Value::Object(map) => {
            let mut changed = false;
            let mut out = serde_json::Map::with_capacity(map.len());
            for (k, v) in map {
                if let Some(updated) = rotate_json_value(v, current_secret, previous_secret, tally)
                {
                    out.insert(k.clone(), updated);
                    changed = true;
                } else {
                    out.insert(k.clone(), v.clone());
                }
            }
            changed.then_some(Value::Object(out))
        }
        _ => None,
    }
}

/// Samples up to `SAMPLE_SIZE` encrypted scalar values across `tables` to verify
/// the supplied key(s) match the database before mutating anything (Node's
/// `EncryptionSecretRotation.sample`).
pub(super) async fn sample_encrypted_values(
    pool: &PgPool,
    tables: &[EncryptedTableSpec],
    current_secret: &str,
    previous_secret: Option<&str>,
) -> Option<SampleTally> {
    let mut tally = SampleTally::default();
    let mut sampled = 0usize;

    for table in tables {
        for col in &table.columns {
            if sampled >= SAMPLE_SIZE {
                break;
            }
            if col.is_json {
                continue;
            }
            let quoted_col = quote_ident(&col.column);
            let quoted_table = quote_ident(&table.table);
            let sql = format!(
                r#"SELECT {quoted_col}::text AS "value" FROM {quoted_table} WHERE {quoted_col}::text LIKE '{ENCRYPTED_VALUE_PREFIX}%' LIMIT {SAMPLE_PER_COLUMN}"#
            );
            let rows = sample_column_rows(pool, &sql).await;
            for value in rows {
                sampled += 1;
                match previous_secret {
                    None => {
                        if decrypt_strict(&value, current_secret).is_some() {
                            tally.current += 1;
                        } else {
                            tally.neither += 1;
                        }
                    }
                    Some(prev) => match read_ciphertext_key(&value, current_secret, prev).1 {
                        CipherDecision::AlreadyCurrent => tally.current += 1,
                        CipherDecision::Rotated => tally.previous += 1,
                        CipherDecision::Ambiguous => tally.both += 1,
                        CipherDecision::Unreadable => tally.neither += 1,
                    },
                }
                if sampled >= SAMPLE_SIZE {
                    break;
                }
            }
        }
    }

    (sampled > 0).then_some(tally)
}

async fn sample_column_rows(pool: &PgPool, sql: &str) -> Vec<String> {
    let Ok(mut tx) = pool.begin().await else {
        return Vec::new();
    };
    let timeout_sql = format!("SET LOCAL statement_timeout = {SAMPLE_STATEMENT_TIMEOUT_MS}");
    if sqlx::query(sqlx::AssertSqlSafe(timeout_sql.as_str()))
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return Vec::new();
    }
    let rows = match sqlx::query(sqlx::AssertSqlSafe(sql))
        .fetch_all(&mut *tx)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return Vec::new(),
    };
    let _ = tx.commit().await;
    rows.into_iter()
        .filter_map(|row| row.try_get::<Option<String>, _>("value").ok().flatten())
        .collect()
}

/// Evaluates the sampled encrypted values against the supplied key(s) and refuses
/// when `InstanceEncryptionKeyCheck` is absent (legacy database) and no sampled
/// value decrypts with the old key (Node's `EncryptionSecretRotation.checkKeys`).
pub(super) async fn check_sampled_keys(
    pool: &PgPool,
    tables: &[EncryptedTableSpec],
    current_secret: &str,
    previous_secret: Option<&str>,
    has_key_check: bool,
    console: &mut Console<'_>,
) -> bool {
    let Some(sample) = sample_encrypted_values(pool, tables, current_secret, previous_secret).await
    else {
        console.say("No stored value was sampled: none is encrypted yet.");
        return true;
    };

    let current = sample.current;
    let previous = sample.previous + sample.both;
    let neither = sample.neither;
    let total = current + previous + neither;
    let reads_old = if previous_secret.is_none() {
        current
    } else {
        previous
    };
    let old_key_name = if previous_secret.is_none() {
        SETTING
    } else {
        PREVIOUS_SETTING
    };

    if previous_secret.is_none() {
        console.say(&format!(
            "Of {} sampled, {} with {SETTING}.",
            plural(total, "stored value", "stored values"),
            plural(reads_old, "decrypts", "decrypt"),
        ));
    } else {
        console.say(&format!(
            "Of {} sampled, {} with {PREVIOUS_SETTING} and {} already encrypted with {SETTING}.",
            plural(total, "stored value", "stored values"),
            plural(previous, "decrypts", "decrypt"),
            plural(current, "is", "are"),
        ));
    }

    let not_yet_rotated = total.saturating_sub(if previous_secret.is_some() {
        current
    } else {
        0
    });
    if not_yet_rotated > 0 && reads_old == 0 && !has_key_check {
        console.say(&format!(
            "None of them decrypts with {old_key_name}: it is not the key this database was encrypted with. Set it to the value it had when the data was written (your config.env backup or your secret store). Nothing was changed."
        ));
        return false;
    }

    if neither > 0 {
        let key_words = if previous_secret.is_none() {
            "no key"
        } else {
            "neither key"
        };
        console.say(&format!(
            "{} with {key_words}: such values already read as empty, and stay as they are.",
            plural(neither, "value sampled decrypts", "values sampled decrypt"),
        ));
    }

    true
}

/// Formats Node's per-table rotation summary line (`EncryptionSecretRotation.walk`).
pub(super) fn format_table_tally_line(table_name: &str, tally: &TableTally) -> Option<String> {
    if !tally.has_activity() {
        return None;
    }
    let mut parts = vec![format!(
        "{} re-encrypted",
        plural(tally.rotated, "value", "values")
    )];
    if tally.lookup_hashes > 0 {
        parts.push(format!(
            "{} made again",
            plural(tally.lookup_hashes, "lookup hash", "lookup hashes")
        ));
    }
    if tally.unreadable > 0 {
        let (stay, pron) = if tally.unreadable == 1 {
            ("stays", "it is")
        } else {
            ("stay", "they are")
        };
        parts.push(format!(
            "{} with neither key and {stay} as {pron}",
            plural(tally.unreadable, "value decrypts", "values decrypt")
        ));
    }
    if tally.ambiguous > 0 {
        let (stay, pron) = if tally.ambiguous == 1 {
            ("stays", "it is")
        } else {
            ("stay", "they are")
        };
        parts.push(format!(
            "{} with both keys and {stay} as {pron}",
            plural(tally.ambiguous, "value decrypts", "values decrypt")
        ));
    }
    if tally.changed_meanwhile > 0 {
        parts.push(format!(
            "{} changed while being re-encrypted, left for the next walk",
            plural(tally.changed_meanwhile, "row", "rows")
        ));
    }
    Some(format!("  {table_name}: {}", parts.join(", ")))
}

/// Replaces `"value"` inside a stored `HashedString` JSON envelope while preserving its
/// surrounding fields (Node's `EncryptedColumnValue.mapCiphertexts`).
fn replace_hashed_string_envelope_value(stored: &str, replacement: String) -> Option<String> {
    let mut parsed: Value = serde_json::from_str(stored).ok()?;
    let obj = parsed.as_object_mut()?;
    obj.insert("value".to_string(), Value::String(replacement));
    serde_json::to_string(&parsed).ok()
}

fn select_list_of(table: &EncryptedTableSpec) -> String {
    let pk_ident = quote_ident(&table.pk_column);
    let mut select_cols = vec![
        format!(r#"{pk_ident}::text AS "__id""#),
        r#"xmin::text AS "__xmin""#.to_string(),
    ];
    for col in &table.columns {
        select_cols.push(format!(
            "{}::text AS {}",
            quote_ident(&col.column),
            quote_ident(&col.column)
        ));
        if let Some(hash_col) = &col.lookup_hash_column {
            select_cols.push(format!(
                "{}::text AS {}",
                quote_ident(hash_col),
                quote_ident(hash_col)
            ));
        }
    }
    select_cols.join(", ")
}

async fn rotate_row<'e, E>(
    executor: E,
    table: &EncryptedTableSpec,
    row: &sqlx::postgres::PgRow,
    current_secret: &str,
    prev_secret: &str,
    tally: &mut TableTally,
) -> Result<bool, sqlx::Error>
where
    E: Executor<'e, Database = Postgres>,
{
    let row_id: String = row.try_get("__id").unwrap_or_default();
    let row_xmin: String = row.try_get("__xmin").unwrap_or_default();

    let mut updates: Vec<(String, String, bool)> = Vec::new();
    let mut counts = TableTally::default();

    for col in &table.columns {
        let stored: Option<String> = row.try_get(col.column.as_str()).ok().flatten();
        let Some(stored_text) = stored else {
            continue;
        };
        if col.is_json {
            if let Ok(parsed) = serde_json::from_str::<Value>(&stored_text) {
                if let Some(updated_val) =
                    rotate_json_value(&parsed, current_secret, prev_secret, &mut counts)
                {
                    if let Ok(serialized) = serde_json::to_string(&updated_val) {
                        updates.push((col.column.clone(), serialized, true));
                    }
                }
            }
        } else {
            let unwrapped = unwrap_hashed_string_envelope(&stored_text);
            let candidate = unwrapped.as_deref().unwrap_or(&stored_text);
            let (plaintext, decision) = read_ciphertext_key(candidate, current_secret, prev_secret);
            match decision {
                CipherDecision::Rotated => {
                    counts.rotated += 1;
                    let plain = plaintext.as_deref().unwrap_or_default();
                    let new_cipher = encrypt(plain, current_secret);
                    let next_stored = if unwrapped.is_some() {
                        replace_hashed_string_envelope_value(&stored_text, new_cipher.clone())
                            .unwrap_or(new_cipher)
                    } else {
                        new_cipher
                    };
                    updates.push((col.column.clone(), next_stored, false));
                }
                CipherDecision::AlreadyCurrent => {
                    if candidate.starts_with(ENCRYPTED_VALUE_PREFIX) {
                        counts.current += 1;
                    }
                }
                CipherDecision::Ambiguous => {
                    counts.ambiguous += 1;
                }
                CipherDecision::Unreadable => {
                    counts.unreadable += 1;
                }
            }
            if let Some(hash_col) = &col.lookup_hash_column {
                let key_text: Option<&str> = match decision {
                    CipherDecision::Rotated | CipherDecision::AlreadyCurrent => {
                        match plaintext.as_deref() {
                            Some(plain) => Some(plain),
                            None if !candidate.starts_with(ENCRYPTED_VALUE_PREFIX) => {
                                Some(candidate)
                            }
                            None => None,
                        }
                    }
                    CipherDecision::Ambiguous | CipherDecision::Unreadable => None,
                };
                if let Some(plain) = key_text {
                    let normalized = if col.is_object_id {
                        plain.trim().to_ascii_lowercase()
                    } else {
                        plain.to_string()
                    };
                    if !normalized.is_empty() {
                        let expected_hash = legacy_hash_bare(&normalized, current_secret);
                        let stored_hash: Option<String> =
                            row.try_get(hash_col.as_str()).ok().flatten();
                        if stored_hash
                            .as_deref()
                            .is_some_and(|h| !h.is_empty() && h != expected_hash)
                        {
                            counts.lookup_hashes += 1;
                            updates.push((hash_col.clone(), expected_hash, false));
                        }
                    }
                }
            }
        }
    }

    if !updates.is_empty() {
        let mut set_clauses = Vec::with_capacity(updates.len());
        for (idx, (col_name, _, is_json)) in updates.iter().enumerate() {
            let cast = if *is_json { "::jsonb" } else { "" };
            set_clauses.push(format!("{} = ${}{cast}", quote_ident(col_name), idx + 1));
        }
        let id_param = updates.len() + 1;
        let xmin_param = updates.len() + 2;
        let pk_ident = quote_ident(&table.pk_column);
        let pk_cast = table.pk_cast();
        let update_sql = format!(
            "UPDATE {} SET {} WHERE {pk_ident} = ${id_param}{pk_cast} AND xmin::text = ${xmin_param}",
            quote_ident(&table.table),
            set_clauses.join(", ")
        );
        let mut query = sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()));
        for (_, val, _) in &updates {
            query = query.bind(val);
        }
        query = query.bind(&row_id).bind(&row_xmin);
        let res = query.execute(executor).await?;
        if res.rows_affected() == 0 {
            return Ok(false);
        }
    }

    tally.add_row(&counts);
    Ok(true)
}

/// Immediately retries a single row that conflicted on `xmin` during a batch
/// transaction (Node's `EncryptionSecretRotation.rotateRowAgain`).
async fn rotate_row_again(
    pool: &PgPool,
    table: &EncryptedTableSpec,
    select_list: &str,
    row_id: &str,
    current_secret: &str,
    prev_secret: &str,
    tally: &mut TableTally,
) -> Result<(), sqlx::Error> {
    let pk_ident = quote_ident(&table.pk_column);
    let pk_cast = table.pk_cast();
    let sql = format!(
        "SELECT {select_list} FROM {} WHERE {pk_ident} = $1{pk_cast}",
        quote_ident(&table.table)
    );
    for _ in 0..MOST_TRIES_OF_A_ROW {
        let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(row_id)
            .fetch_optional(pool)
            .await?
        else {
            // Deleted concurrently: nothing left to re-encrypt.
            return Ok(());
        };
        if rotate_row(pool, table, &row, current_secret, prev_secret, tally).await? {
            return Ok(());
        }
    }
    tally.changed_meanwhile += 1;
    Ok(())
}

/// Walks all batches of `table`, wrapping each batch in a PostgreSQL transaction
/// and immediately retrying `xmin`-conflicting rows (Node's `rotateTable`).
pub(super) async fn rotate_encrypted_table_pass(
    pool: &PgPool,
    table: &EncryptedTableSpec,
    current_secret: &str,
    prev_secret: &str,
    console: &mut Console<'_>,
) -> Option<TableTally> {
    let mut tally = TableTally::default();
    let mut after_id: Option<String> = None;
    let row_filter = table.row_filter_sql();
    let pk_ident = quote_ident(&table.pk_column);
    let pk_cast = table.pk_cast();
    let select_list = select_list_of(table);

    loop {
        let rows = match if let Some(cursor) = after_id.as_deref() {
            let sql = format!(
                "SELECT {select_list} FROM {} WHERE {pk_ident} > $1{pk_cast} AND ({row_filter}) ORDER BY {pk_ident} LIMIT {BATCH_SIZE}",
                quote_ident(&table.table)
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(cursor)
                .fetch_all(pool)
                .await
        } else {
            let sql = format!(
                "SELECT {select_list} FROM {} WHERE ({row_filter}) ORDER BY {pk_ident} LIMIT {BATCH_SIZE}",
                quote_ident(&table.table)
            );
            sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(pool)
                .await
        } {
            Ok(rows) => rows,
            Err(err) => {
                console.warn(&format!("Error reading {}: {err}", table.table));
                return None;
            }
        };
        if rows.is_empty() {
            break;
        }
        if let Some(last) = rows.last() {
            after_id = last.try_get::<String, _>("__id").ok();
        }

        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(err) => {
                console.warn(&format!(
                    "Error starting transaction for {}: {err}",
                    table.table
                ));
                return None;
            }
        };
        let mut changed_ids: Vec<String> = Vec::new();
        for row in &rows {
            let row_id: String = row.try_get("__id").unwrap_or_default();
            match rotate_row(
                &mut *tx,
                table,
                row,
                current_secret,
                prev_secret,
                &mut tally,
            )
            .await
            {
                Ok(true) => {}
                Ok(false) => changed_ids.push(row_id),
                Err(err) => {
                    console.warn(&format!(
                        "Error updating {} row {row_id}: {err}",
                        table.table
                    ));
                    return None;
                }
            }
        }
        if let Err(err) = tx.commit().await {
            console.warn(&format!(
                "Error committing batch for {}: {err}",
                table.table
            ));
            return None;
        }

        for row_id in changed_ids {
            if let Err(err) = rotate_row_again(
                pool,
                table,
                &select_list,
                &row_id,
                current_secret,
                prev_secret,
                &mut tally,
            )
            .await
            {
                console.warn(&format!(
                    "Error retrying {} row {row_id}: {err}",
                    table.table
                ));
                return None;
            }
        }
    }

    Some(tally)
}
