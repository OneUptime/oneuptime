//! `oneuptime rotate-encryption-secret` (`Scripts/Install/RotateEncryptionSecret.js`
//! & `packages/App/RotateEncryptionSecret.ts`) and `oneuptime adopt-encryption-secret`
//! (`Scripts/Install/AdoptEncryptionSecret.js` & `packages/App/AdoptEncryptionSecret.ts`).
//!
//! Each command operates in two modes:
//! - **Host Compose mode** (default): manages `config.env` backup/rotation,
//!   confirmation prompt (`rotate` / `adopt` or `--yes`), restarts Compose with
//!   both keys, and invokes the database step inside the `app` service.
//! - **Direct database mode** (`--database-only` or `--database-url <URL>`):
//!   connects directly to PostgreSQL via `sqlx`, walks all encrypted columns
//!   declared in `ou_schema_ir::PG_TABLES`, and re-encrypts values or adopts
//!   the active `ENCRYPTION_SECRET` on `InstanceEncryptionKeyCheck`.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use chrono::{DateTime, Utc};
use clap::Args;
use ou_crypto::{
    decrypt_strict, encrypt, is_plausible_text, legacy_hash_bare, ENCRYPTED_VALUE_PREFIX,
};
use ou_schema_ir::PG_TABLES;
use rand::RngCore;
use serde::Serialize;
use serde_json::Value;
use sqlx::{PgPool, Row};

use crate::compose::compose;
use crate::console::Console;
use crate::files::{
    not_written_fix_of, not_written_reason_of, write_file_atomically, PRIVATE_MODE,
};
use crate::install::{Context, Install};
use crate::runner::Output;
use crate::settings::{assigned_key_of, split_line_ending, Settings};
use crate::CONFIG_FILE;

const SETTING: &str = "ENCRYPTION_SECRET";
const PREVIOUS_SETTING: &str = "ENCRYPTION_SECRET_PREVIOUS";
const FILE_SETTING: &str = "ENCRYPTION_SECRET_FILE";
const PREVIOUS_FILE_SETTING: &str = "ENCRYPTION_SECRET_PREVIOUS_FILE";
const ALLOW_SETTING: &str = "ALLOW_ENCRYPTION_SECRET_MISMATCH";
const UNSET_SECRET: &str = "secret";

/// Fixed row ID of `InstanceEncryptionKeyCheck`.
pub const KEY_CHECK_ROW_ID: &str = "00000000-0000-0000-0000-000000000000";
/// Known plaintext stored encrypted in `InstanceEncryptionKeyCheck.keyCheck`.
pub const ENCRYPTION_KEY_CHECK_TEXT: &str = "oneuptime-encryption-key-check";

const BATCH_SIZE: i64 = 200;
const MOST_WALKS: usize = 3;
const MOST_LISTED: usize = 50;

/// Exit code when rotation/adoption is refused due to key state (nothing changed).
pub const EXIT_REFUSED: i32 = 3;
/// Exit code when concurrent writers still wrote under the previous key after 3 walks.
pub const EXIT_RUN_AGAIN: i32 = 4;

const WHAT_ROTATING_BREAKS: &str = "Rotating ENCRYPTION_SECRET signs every user out and voids every two-factor backup code: users sign in again and make new backup codes. Password reset and verification links already sent stop working. Passwords, API keys and SCIM tokens keep working while ENCRYPTION_SECRET_PREVIOUS is set, and each is hashed again with the new key the first time it is used. Backups made before the rotation restore only with the previous key: keep it with them.";

const WHAT_ADOPTING_DOES: &str = "Adopting ENCRYPTION_SECRET makes it the key this database is encrypted with: OneUptime then starts with it without ALLOW_ENCRYPTION_SECRET_MISMATCH, and stops with any other. Do this only when the key the data was written with is lost for good: what that key encrypted stays unreadable, and is listed for you to enter again. If you can still find that key, in a backup of config.env or your secret store, set ENCRYPTION_SECRET back to it instead.";

const ADOPTION_REFUSED_WHILE_ROTATING: &str = "ENCRYPTION_SECRET_PREVIOUS is set: a rotation is under way, and once it has encrypted every value again, it makes the new key the database's itself. Finish the rotation first, or take ENCRYPTION_SECRET_PREVIOUS out, then run this again. Nothing was changed.";

/// `oneuptime rotate-encryption-secret` CLI options.
#[derive(Debug, Clone, Default, Args)]
pub struct RotateEncryptionSecretArgs {
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Apply the rotation (without --apply, performs a dry run changing nothing).
    #[arg(long)]
    pub apply: bool,
    /// Skip interactive confirmation prompt (requires --apply).
    #[arg(long)]
    pub yes: bool,
    /// Run directly against PostgreSQL (using DATABASE_* or --database-url) without editing config.env or restarting Docker Compose.
    #[arg(long)]
    pub database_only: bool,
    /// Explicit PostgreSQL connection URL (implies --database-only).
    #[arg(long, value_name = "URL")]
    pub database_url: Option<String>,
}

/// `oneuptime adopt-encryption-secret` CLI options.
#[derive(Debug, Clone, Default, Args)]
pub struct AdoptEncryptionSecretArgs {
    /// The install's folder, where config.env is.
    #[arg(long, default_value = ".")]
    pub folder: PathBuf,
    /// Write the new key check to the database (without --apply, performs a dry run).
    #[arg(long)]
    pub apply: bool,
    /// Skip interactive confirmation prompt (requires --apply).
    #[arg(long)]
    pub yes: bool,
    /// Run directly against PostgreSQL (using DATABASE_* or --database-url) without invoking Docker Compose.
    #[arg(long)]
    pub database_only: bool,
    /// Explicit PostgreSQL connection URL (implies --database-only).
    #[arg(long, value_name = "URL")]
    pub database_url: Option<String>,
}

/// Generates a 256-bit random secret encoded as 64 lowercase hex characters.
pub fn generate_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Sets `name=value` on its last line, or inserts it immediately after `after`,
/// or appends it at the end (`RotateEncryptionSecret.js::withSetting`).
pub fn with_setting(contents: &str, name: &str, value: &str, after: Option<&str>) -> String {
    let mut lines: Vec<String> = contents.split('\n').map(str::to_string).collect();
    let mut index: Option<usize> = None;
    let mut after_index: Option<usize> = None;
    for (idx, line) in lines.iter().enumerate() {
        let key = assigned_key_of(split_line_ending(line).0);
        if key.as_deref() == Some(name) {
            index = Some(idx);
        }
        if let Some(after_key) = after {
            if key.as_deref() == Some(after_key) {
                after_index = Some(idx);
            }
        }
    }
    let assignment = format!("{name}={value}");
    if let Some(idx) = index {
        lines[idx] = assignment;
        return lines.join("\n");
    }
    if let Some(idx) = after_index {
        lines.insert(idx + 1, assignment);
        return lines.join("\n");
    }
    let ending = if contents.is_empty() || contents.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    format!("{contents}{ending}{assignment}\n")
}

/// Where a Compose rotation stands based on `config.env`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RotationState {
    /// No previous key configured: starting a brand-new rotation.
    Start {
        /// Current secret value (or `"secret"` fallback).
        current: String,
    },
    /// Both keys already configured: continuing an in-progress rotation.
    Continue,
    /// Invalid configuration (identical keys or identical key files).
    Problem(String),
}

/// Inspects `config.env` settings to determine rotation state.
pub fn rotation_state_of(settings: &Settings) -> RotationState {
    let current = {
        let v = settings.trimmed(SETTING);
        if v.is_empty() {
            UNSET_SECRET.to_string()
        } else {
            v
        }
    };
    let previous = settings.trimmed(PREVIOUS_SETTING);
    let key_file = settings.trimmed(FILE_SETTING);
    let previous_file = settings.trimmed(PREVIOUS_FILE_SETTING);

    if previous.is_empty() && previous_file.is_empty() {
        return RotationState::Start { current };
    }
    if !key_file.is_empty() && !previous_file.is_empty() && key_file == previous_file {
        return RotationState::Problem(format!(
            "{PREVIOUS_FILE_SETTING} in {CONFIG_FILE} is the same file as {FILE_SETTING} ({key_file}). Point {PREVIOUS_FILE_SETTING} at a file holding the previous key, or take {PREVIOUS_FILE_SETTING} out."
        ));
    }
    if key_file.is_empty() && previous_file.is_empty() && previous == current {
        return RotationState::Problem(format!(
            "{PREVIOUS_SETTING} in {CONFIG_FILE} is the same as {SETTING}. Set {SETTING} to the new key, or take {PREVIOUS_SETTING} out."
        ));
    }
    RotationState::Continue
}

fn rotation_backup_path(config_path: &Path, now: DateTime<Utc>) -> PathBuf {
    let stamp = now.format("%Y%m%dT%H%M%SZ");
    PathBuf::from(format!(
        "{}.before-encryption-secret-rotation-{stamp}",
        config_path.display()
    ))
}

fn secret_from_env(install: &Install, key: &str, file_key: &str) -> Option<String> {
    let file_path = install.env.or(file_key, "");
    if !file_path.trim().is_empty() {
        if let Ok(contents) = fs::read_to_string(file_path.trim()) {
            let trimmed = contents.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    // As it is set, as the server reads the key (`EnvSource::encryption_secret`):
    // the key that encrypted the data, spaces and all.
    install
        .env
        .get(key)
        .filter(|v| !v.is_empty())
        .map(str::to_string)
}

fn database_url_from_install(install: &Install, explicit: Option<&str>) -> Result<String, String> {
    if let Some(url) = explicit.filter(|u| !u.trim().is_empty()) {
        return Ok(url.trim().to_string());
    }
    if let Some(url) = install
        .env
        .get("DATABASE_URL")
        .filter(|u| !u.trim().is_empty())
    {
        return Ok(url.trim().to_string());
    }
    let host = install.env.or("DATABASE_HOST", "localhost");
    let port = install.env.or("DATABASE_PORT", "5432");
    let user = install.env.or("DATABASE_USERNAME", "postgres");
    // From the file DATABASE_PASSWORD_FILE names when it is set, as the
    // server reads it: the standalone quickstart's app has its password
    // only there (compose.quickstart.yml).
    let pass =
        secret_from_env(install, "DATABASE_PASSWORD", "DATABASE_PASSWORD_FILE").unwrap_or_default();
    let name = install.env.or("DATABASE_NAME", "oneuptimedb");
    let mut url = url::Url::parse(&format!("postgres://{host}:{port}/{name}"))
        .map_err(|e| format!("Invalid PostgreSQL connection settings: {e}"))?;
    let _ = url.set_username(&user);
    if !pass.is_empty() {
        let _ = url.set_password(Some(&pass));
    }
    Ok(url.into())
}

// ============================================================================
// Direct PostgreSQL Rotation & Adoption Engine (ou_schema_ir + ou_crypto + sqlx)
// ============================================================================

#[derive(Debug, Clone)]
struct EncryptedColumnSpec {
    column: String,
    is_json: bool,
    is_object_id: bool,
    lookup_hash_column: Option<String>,
}

#[derive(Debug, Clone)]
struct EncryptedTableSpec {
    table: String,
    columns: Vec<EncryptedColumnSpec>,
    has_name: bool,
    has_project_id: bool,
}

fn quote_ident(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

fn reads_check(check_value: Option<&str>, secret: &str) -> bool {
    check_value
        .filter(|v| !v.is_empty())
        .and_then(|v| decrypt_strict(v, secret))
        .is_some_and(|plain| plain == ENCRYPTION_KEY_CHECK_TEXT)
}

/// The exact encrypted columns whose sibling lookup hash column is keyed by
/// `ENCRYPTION_SECRET` (`TableColumnMetadata.lookupHashColumn` / `PresentedKey.hash`).
///
/// Unkeyed SHA-256 hash columns (such as the four Calendar Feed tables'
/// `token`/`tokenHash`) are intentionally excluded so rotation never overwrites
/// calendar subscription links with keyed hashes (`#14269`).
pub const KEYED_LOOKUP_HASH_COLUMNS: &[(&str, &str, &str)] = &[
    (
        "Monitor",
        "serverMonitorSecretKey",
        "serverMonitorSecretKeyHash",
    ),
    (
        "Monitor",
        "incomingRequestSecretKey",
        "incomingRequestSecretKeyHash",
    ),
    (
        "Monitor",
        "incomingEmailSecretKey",
        "incomingEmailSecretKeyHash",
    ),
    ("TelemetryIngestionKey", "secretKey", "secretKeyHash"),
    ("Workflow", "webhookSecretKey", "webhookSecretKeyHash"),
    (
        "Workflow",
        "incomingEmailSecretKey",
        "incomingEmailSecretKeyHash",
    ),
];

/// Table tracking credentials kept only as hashes keyed by the previous secret
/// that have not been presented and rehashed yet.
pub const PENDING_REHASH_TABLE: &str = "EncryptionSecretPendingRehash";

/// Maximum rows listed per credential column on dry-run (matching Node's `MOST_LISTED`).
const MOST_LISTED_REHASH: i64 = 50;

/// Returns the keyed lookup hash column name for `(table, column)`, if any.
pub fn keyed_lookup_hash_column(table: &str, column: &str) -> Option<&'static str> {
    KEYED_LOOKUP_HASH_COLUMNS
        .iter()
        .find(|&&(t, c, _)| t == table && c == column)
        .map(|&(_, _, hash_col)| hash_col)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RehashedOnUseKind {
    Password,
    ApiKey,
    Token,
    Secret,
}

#[derive(Debug, Clone)]
struct RehashedOnUseColumn {
    table: String,
    column: String,
    kind: RehashedOnUseKind,
    has_name: bool,
    has_project_id: bool,
    has_deleted_at: bool,
}

/// Static list of credential columns kept only as a hash keyed by
/// `ENCRYPTION_SECRET`, matching `RotationTables.findRehashedOnUse`.
const REHASHED_ON_USE_SPECS: &[(&str, &str, RehashedOnUseKind)] = &[
    ("ApiKey", "apiKey", RehashedOnUseKind::ApiKey),
    ("Dashboard", "masterPassword", RehashedOnUseKind::Password),
    (
        "DashboardPrivateUser",
        "password",
        RehashedOnUseKind::Password,
    ),
    ("FormPrivateUser", "password", RehashedOnUseKind::Password),
    ("GlobalConfig", "masterApiKey", RehashedOnUseKind::ApiKey),
    ("ProjectSCIM", "bearerToken", RehashedOnUseKind::Token),
    ("SecurityBlocklistFeed", "secret", RehashedOnUseKind::Secret),
    ("StatusPage", "masterPassword", RehashedOnUseKind::Password),
    (
        "StatusPagePrivateUser",
        "password",
        RehashedOnUseKind::Password,
    ),
    ("StatusPageSCIM", "bearerToken", RehashedOnUseKind::Token),
    ("User", "password", RehashedOnUseKind::Password),
];

fn stored_as_hash_sql(kind: RehashedOnUseKind, quoted_col: &str) -> String {
    match kind {
        RehashedOnUseKind::ApiKey | RehashedOnUseKind::Secret => {
            format!("{quoted_col} ~ '^[0-9a-f]{{64}}$'")
        }
        RehashedOnUseKind::Token => format!("{quoted_col} ~ '^sha256\\$[0-9a-f]{{64}}$'"),
        RehashedOnUseKind::Password => {
            format!("{quoted_col} IS NOT NULL AND {quoted_col} <> ''")
        }
    }
}

fn describe_rehash_count(col: &RehashedOnUseColumn, count: i64) -> String {
    let where_col = format!("{}.{}", col.table, col.column);
    let plural = |one: &str, many: &str| {
        if count == 1 {
            format!("{count} {one}")
        } else {
            format!("{count} {many}")
        }
    };
    match col.kind {
        RehashedOnUseKind::Password => format!(
            "{} ({where_col}): a user whose password this is signs in with it, or must reset it once ENCRYPTION_SECRET_PREVIOUS is taken out",
            plural("password", "passwords")
        ),
        RehashedOnUseKind::ApiKey => format!("{} ({where_col})", plural("API key", "API keys")),
        RehashedOnUseKind::Secret => format!(
            "{} ({where_col})",
            plural("blocklist feed secret", "blocklist feed secrets")
        ),
        RehashedOnUseKind::Token => format!("{} ({where_col})", plural("token", "tokens")),
    }
}

fn discover_rehashed_on_use_columns(
    existing: &HashMap<String, HashSet<String>>,
) -> Vec<RehashedOnUseColumn> {
    let mut columns = Vec::new();
    for &(table, column, kind) in REHASHED_ON_USE_SPECS {
        let Some(db_cols) = existing.get(table) else {
            continue;
        };
        if !db_cols.contains("_id") || !db_cols.contains(column) {
            continue;
        }
        columns.push(RehashedOnUseColumn {
            table: table.to_string(),
            column: column.to_string(),
            kind,
            has_name: db_cols.contains("name"),
            has_project_id: db_cols.contains("projectId"),
            has_deleted_at: db_cols.contains("deletedAt"),
        });
    }
    columns
}

async fn read_public_schema(pool: &PgPool) -> Result<HashMap<String, HashSet<String>>, String> {
    let rows = sqlx::query(
        "SELECT table_name, column_name FROM information_schema.columns WHERE table_schema = 'public'",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| format!("Could not read PostgreSQL schema: {e}"))?;

    let mut existing: HashMap<String, HashSet<String>> = HashMap::new();
    for row in rows {
        let table: String = row.try_get("table_name").unwrap_or_default();
        let column: String = row.try_get("column_name").unwrap_or_default();
        existing.entry(table).or_default().insert(column);
    }
    Ok(existing)
}

/// Discovers encrypted tables/columns declared in `ou_schema_ir::PG_TABLES` that
/// actually exist in the connected PostgreSQL database.
fn discover_encrypted_tables_in(
    existing: &HashMap<String, HashSet<String>>,
) -> Vec<EncryptedTableSpec> {
    let mut specs = Vec::new();
    for table in PG_TABLES {
        let Some(db_cols) = existing.get(table.table_name) else {
            continue;
        };
        if !db_cols.contains("_id") {
            continue;
        }
        let mut cols = Vec::new();
        for col in table.columns() {
            if !col.encrypted || !db_cols.contains(col.name) {
                continue;
            }
            let lookup_hash_column = keyed_lookup_hash_column(table.table_name, col.name)
                .filter(|hash_col| {
                    table.find_column(hash_col).is_some() && db_cols.contains(*hash_col)
                })
                .map(str::to_string);
            let is_json = col.sql_type.eq_ignore_ascii_case("json")
                || col.sql_type.eq_ignore_ascii_case("jsonb")
                || col.column_type == Some("JSON");
            // ou-schema-ir stores TableColumnType.ObjectID as `"Object ID"`.
            let is_object_id = matches!(col.column_type, Some("Object ID" | "ObjectID"));
            cols.push(EncryptedColumnSpec {
                column: col.name.to_string(),
                is_json,
                is_object_id,
                lookup_hash_column,
            });
        }
        if !cols.is_empty() {
            specs.push(EncryptedTableSpec {
                table: table.table_name.to_string(),
                columns: cols,
                has_name: db_cols.contains("name"),
                has_project_id: db_cols.contains("projectId"),
            });
        }
    }
    specs.sort_by(|a, b| a.table.cmp(&b.table));
    specs
}

async fn discover_encrypted_tables(pool: &PgPool) -> Result<Vec<EncryptedTableSpec>, String> {
    let existing = read_public_schema(pool).await?;
    Ok(discover_encrypted_tables_in(&existing))
}

async fn report_rehashed_on_use(
    pool: &PgPool,
    rehashed_columns: &[RehashedOnUseColumn],
    has_begun: bool,
    console: &mut Console<'_>,
) {
    console.say("");
    console.say(if has_begun {
        "Kept only as a hash of ENCRYPTION_SECRET_PREVIOUS, and not presented since the rotation began (each is hashed again with ENCRYPTION_SECRET the first time it is, while ENCRYPTION_SECRET_PREVIOUS is set):"
    } else {
        "Kept only as a hash of the key, so they cannot be re-encrypted: while ENCRYPTION_SECRET_PREVIOUS is set, each is hashed again with the new key the first time it is presented."
    });

    let mut total_pending: i64 = 0;
    for col in rehashed_columns {
        let quoted_table = quote_ident(&col.table);
        let quoted_col = quote_ident(&col.column);
        let deleted_clause = if col.has_deleted_at {
            r#""row"."deletedAt" IS NULL AND "#
        } else {
            ""
        };
        let predicate = if has_begun {
            format!(
                r#"EXISTS (SELECT 1 FROM {pending} AS "pending" WHERE "pending"."credentialTable" = $1 AND "pending"."credentialColumn" = $2 AND "pending"."credentialId" = "row"."_id")"#,
                pending = quote_ident(PENDING_REHASH_TABLE)
            )
        } else {
            stored_as_hash_sql(col.kind, &format!(r#""row".{quoted_col}"#))
        };
        let count_sql = format!(
            r#"SELECT count(*)::bigint FROM {quoted_table} AS "row" WHERE {deleted_clause}({predicate})"#
        );
        let count: i64 = if has_begun {
            sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql.as_str()))
                .bind(&col.table)
                .bind(&col.column)
                .fetch_one(pool)
                .await
                .unwrap_or(0)
        } else {
            sqlx::query_scalar(sqlx::AssertSqlSafe(count_sql.as_str()))
                .fetch_one(pool)
                .await
                .unwrap_or(0)
        };
        if count == 0 {
            continue;
        }
        total_pending += count;
        console.say(&format!("  {}", describe_rehash_count(col, count)));
        if has_begun {
            let name_expr = if col.has_name {
                r#""row"."name"::text AS "name""#
            } else {
                r#"NULL::text AS "name""#
            };
            let project_expr = if col.has_project_id {
                r#""row"."projectId"::text AS "projectId""#
            } else {
                r#"NULL::text AS "projectId""#
            };
            let list_sql = format!(
                r#"SELECT "row"."_id"::text AS "id", {name_expr}, {project_expr} FROM {quoted_table} AS "row" WHERE {deleted_clause}({predicate}) ORDER BY "row"."_id" LIMIT {MOST_LISTED_REHASH}"#
            );
            if let Ok(rows) = sqlx::query(sqlx::AssertSqlSafe(list_sql.as_str()))
                .bind(&col.table)
                .bind(&col.column)
                .fetch_all(pool)
                .await
            {
                let shown = i64::try_from(rows.len()).unwrap_or(0);
                for row in rows {
                    let id: String = row.try_get("id").unwrap_or_default();
                    let name: Option<String> = row.try_get("name").ok().flatten();
                    let project_id: Option<String> = row.try_get("projectId").ok().flatten();
                    let name_prefix = name
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!("{s} "))
                        .unwrap_or_default();
                    let project_suffix = project_id
                        .as_deref()
                        .filter(|s| !s.is_empty())
                        .map(|s| format!(", project {s}"))
                        .unwrap_or_default();
                    console.say(&format!("    - {name_prefix}(id {id}{project_suffix})"));
                }
                if count > shown {
                    console.say(&format!("    - and {} more", count - shown));
                }
            }
        }
    }

    if total_pending == 0 {
        console.say("  None.");
    }
    if has_begun {
        console.say(if total_pending == 0 {
            "Every one has been hashed again: ENCRYPTION_SECRET_PREVIOUS can be taken out once the rotation has finished."
        } else {
            "Take ENCRYPTION_SECRET_PREVIOUS out once the rotation has finished and these are presented or reissued: after that, an API key or token listed is refused, and a user listed signs in only after resetting their password."
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CipherDecision {
    AlreadyCurrent,
    Rotated,
    Unreadable,
}

fn rotate_single_ciphertext(
    ciphertext: &str,
    current_secret: &str,
    previous_secret: &str,
) -> (Option<String>, Option<String>, CipherDecision) {
    if !ciphertext.starts_with(ENCRYPTED_VALUE_PREFIX) {
        return (None, None, CipherDecision::AlreadyCurrent);
    }
    let cur_plain = decrypt_strict(ciphertext, current_secret);
    let prev_plain = decrypt_strict(ciphertext, previous_secret);
    match (cur_plain, prev_plain) {
        (Some(cur), None) => (None, Some(cur), CipherDecision::AlreadyCurrent),
        (Some(cur), Some(_)) if is_plausible_text(&cur) => {
            (None, Some(cur), CipherDecision::AlreadyCurrent)
        }
        (_, Some(prev)) => {
            let re_encrypted = encrypt(&prev, current_secret);
            (Some(re_encrypted), Some(prev), CipherDecision::Rotated)
        }
        (None, None) => (None, None, CipherDecision::Unreadable),
    }
}

fn rotate_json_value(
    value: &Value,
    current_secret: &str,
    previous_secret: &str,
    rotated_count: &mut usize,
    unreadable_count: &mut usize,
) -> Option<Value> {
    match value {
        Value::String(text) if text.starts_with(ENCRYPTED_VALUE_PREFIX) => {
            let (replacement, _, decision) =
                rotate_single_ciphertext(text, current_secret, previous_secret);
            match decision {
                CipherDecision::Rotated => {
                    *rotated_count += 1;
                    replacement.map(Value::String)
                }
                CipherDecision::Unreadable => {
                    *unreadable_count += 1;
                    None
                }
                CipherDecision::AlreadyCurrent => None,
            }
        }
        Value::Array(items) => {
            let mut changed = false;
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                if let Some(updated) = rotate_json_value(
                    item,
                    current_secret,
                    previous_secret,
                    rotated_count,
                    unreadable_count,
                ) {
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
                if let Some(updated) = rotate_json_value(
                    v,
                    current_secret,
                    previous_secret,
                    rotated_count,
                    unreadable_count,
                ) {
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

fn json_has_undecryptable(value: &Value, secret: &str) -> bool {
    match value {
        Value::String(text) if text.starts_with(ENCRYPTED_VALUE_PREFIX) => {
            decrypt_strict(text, secret).is_none()
        }
        Value::Array(items) => items
            .iter()
            .any(|item| json_has_undecryptable(item, secret)),
        Value::Object(map) => map.values().any(|v| json_has_undecryptable(v, secret)),
        _ => false,
    }
}

async fn read_key_check_row(
    pool: &PgPool,
) -> Result<Option<(Option<String>, Option<String>)>, String> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM information_schema.tables WHERE table_schema = 'public' AND table_name = 'InstanceEncryptionKeyCheck')",
    )
    .fetch_one(pool)
    .await
    .map_err(|e| format!("Could not check InstanceEncryptionKeyCheck table: {e}"))?;
    if !exists {
        return Ok(None);
    }
    let row = sqlx::query(
        r#"SELECT "keyCheck", "rotationKeyCheck" FROM "InstanceEncryptionKeyCheck" WHERE "_id" = $1::uuid"#,
    )
    .bind(KEY_CHECK_ROW_ID)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("Could not read InstanceEncryptionKeyCheck: {e}"))?;
    Ok(row.map(|r| {
        let kc: Option<String> = r.try_get("keyCheck").ok().flatten();
        let rkc: Option<String> = r.try_get("rotationKeyCheck").ok().flatten();
        (kc, rkc)
    }))
}

/// Runs `EncryptionSecretRotation` directly against a PostgreSQL pool.
/// Returns exit code: `0` (Done), `3` (Refused), `4` (RunAgain), `1` (Error).
pub async fn rotate_database(
    pool: &PgPool,
    current_secret: &str,
    previous_secret: Option<&str>,
    apply: bool,
    console: &mut Console<'_>,
) -> i32 {
    if previous_secret.is_some_and(|prev| prev == current_secret) {
        console.say("ENCRYPTION_SECRET_PREVIOUS is the same as ENCRYPTION_SECRET: there is nothing to rotate. Nothing was changed.");
        return EXIT_REFUSED;
    }
    if apply && previous_secret.is_none() {
        console.say("ENCRYPTION_SECRET_PREVIOUS is not set. Set ENCRYPTION_SECRET to the new key and ENCRYPTION_SECRET_PREVIOUS to the key it replaces, restart OneUptime with both, then run this again. Nothing was changed.");
        return EXIT_REFUSED;
    }

    console.say(if apply {
        "Rotating ENCRYPTION_SECRET: every value ENCRYPTION_SECRET_PREVIOUS encrypted is encrypted again with ENCRYPTION_SECRET."
    } else {
        "Dry run: no stored value is changed."
    });
    console.say("");

    let key_check = match read_key_check_row(pool).await {
        Ok(row) => row,
        Err(err) => {
            console.warn(&err);
            return 1;
        }
    };
    let current_check = key_check.as_ref().and_then(|(kc, _)| kc.as_deref());
    let rotation_check = key_check.as_ref().and_then(|(_, rkc)| rkc.as_deref());
    let is_finished = reads_check(current_check, current_secret);

    let old_key = previous_secret.unwrap_or(current_secret);
    let old_key_name = if previous_secret.is_none() {
        SETTING
    } else {
        PREVIOUS_SETTING
    };

    if let Some(kc) = current_check {
        if is_finished && previous_secret.is_some() {
            console.say("The database is already marked as encrypted with ENCRYPTION_SECRET.");
        } else if !reads_check(Some(kc), old_key) {
            console.warn(&format!(
                "{old_key_name} does not match the database's key check: nothing was changed."
            ));
            return EXIT_REFUSED;
        }
    }

    let existing = match read_public_schema(pool).await {
        Ok(schema) => schema,
        Err(err) => {
            console.warn(&err);
            return 1;
        }
    };
    let tables = discover_encrypted_tables_in(&existing);
    let rehashed_on_use = discover_rehashed_on_use_columns(&existing);
    let has_pending_table = existing.contains_key(PENDING_REHASH_TABLE);

    if !apply {
        let mut total_rows: i64 = 0;
        for table in &tables {
            let any_non_null = table
                .columns
                .iter()
                .map(|c| format!("{} IS NOT NULL", quote_ident(&c.column)))
                .collect::<Vec<_>>()
                .join(" OR ");
            let sql = format!(
                "SELECT count(*)::bigint FROM {} WHERE ({any_non_null})",
                quote_ident(&table.table)
            );
            let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_one(pool)
                .await
                .unwrap_or(0);
            if count > 0 {
                console.say(&format!(
                    "  {}: {} rows with encrypted columns",
                    table.table, count
                ));
                total_rows += count;
            }
        }
        console.say(&format!(
            "Checked {} tables: {total_rows} rows hold encrypted values.",
            tables.len()
        ));
        let has_begun = previous_secret.is_some()
            && reads_check(rotation_check, current_secret)
            && has_pending_table;
        report_rehashed_on_use(pool, &rehashed_on_use, has_begun, console).await;
        console.say("");
        console.say(WHAT_ROTATING_BREAKS);
        return 0;
    }

    let Some(prev_secret) = previous_secret else {
        return EXIT_REFUSED;
    };

    // Record rotationKeyCheck and populate EncryptionSecretPendingRehash once at rotation start
    if !is_finished && !reads_check(rotation_check, current_secret) {
        let new_check = encrypt(ENCRYPTION_KEY_CHECK_TEXT, current_secret);
        let mut tx = match pool.begin().await {
            Ok(tx) => tx,
            Err(err) => {
                console.warn(&format!("Could not begin rotation transaction: {err}"));
                return 1;
            }
        };
        if has_pending_table {
            let clear_sql = format!("DELETE FROM {}", quote_ident(PENDING_REHASH_TABLE));
            if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(clear_sql.as_str()))
                .execute(&mut *tx)
                .await
            {
                console.warn(&format!(
                    "Could not reset {PENDING_REHASH_TABLE} before rotation: {err}"
                ));
                return 1;
            }
            for col in &rehashed_on_use {
                let deleted_clause = if col.has_deleted_at {
                    r#""row"."deletedAt" IS NULL AND "#
                } else {
                    ""
                };
                let predicate =
                    stored_as_hash_sql(col.kind, &format!(r#""row".{}"#, quote_ident(&col.column)));
                let insert_sql = format!(
                    r#"INSERT INTO {pending} ("credentialTable", "credentialColumn", "credentialId", "version") SELECT $1, $2, "row"."_id", 1 FROM {table} AS "row" WHERE {deleted_clause}({predicate})"#,
                    pending = quote_ident(PENDING_REHASH_TABLE),
                    table = quote_ident(&col.table)
                );
                if let Err(err) = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
                    .bind(&col.table)
                    .bind(&col.column)
                    .execute(&mut *tx)
                    .await
                {
                    console.warn(&format!(
                        "Could not record pending rehash entries for {}.{}: {err}",
                        col.table, col.column
                    ));
                    return 1;
                }
            }
        }
        let begin_res = sqlx::query(
            r#"INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "rotationKeyCheck", "version")
               VALUES ($1::uuid, $2, $3, 1)
               ON CONFLICT ("_id") DO UPDATE SET "rotationKeyCheck" = EXCLUDED."rotationKeyCheck""#,
        )
        .bind(KEY_CHECK_ROW_ID)
        .bind(
            current_check
                .map(str::to_string)
                .unwrap_or_else(|| encrypt(ENCRYPTION_KEY_CHECK_TEXT, prev_secret)),
        )
        .bind(&new_check)
        .execute(&mut *tx)
        .await;
        if let Err(err) = begin_res {
            console.warn(&format!(
                "Could not mark rotation start on InstanceEncryptionKeyCheck: {err}"
            ));
            return 1;
        }
        if let Err(err) = tx.commit().await {
            console.warn(&format!(
                "Could not commit rotation start transaction: {err}"
            ));
            return 1;
        }
    }

    // Walk all encrypted tables up to MOST_WALKS times until a walk finds 0 rows needing rotation
    for walk in 1..=MOST_WALKS {
        let mut rotated_this_walk = 0usize;
        let mut changed_meanwhile = 0usize;
        for table in &tables {
            let mut after_id: Option<String> = None;
            let any_non_null = table
                .columns
                .iter()
                .map(|c| format!("{} IS NOT NULL", quote_ident(&c.column)))
                .collect::<Vec<_>>()
                .join(" OR ");
            let mut select_cols = vec![
                r#""_id"::text AS "__id""#.to_string(),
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
            let select_list = select_cols.join(", ");

            loop {
                let cmp = if after_id.is_none() { ">=" } else { ">" };
                let cursor = after_id
                    .as_deref()
                    .unwrap_or("00000000-0000-0000-0000-000000000000");
                let sql = format!(
                    "SELECT {select_list} FROM {} WHERE \"_id\" {cmp} $1::uuid AND ({any_non_null}) ORDER BY \"_id\" LIMIT {BATCH_SIZE}",
                    quote_ident(&table.table)
                );
                let rows = match sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                    .bind(cursor)
                    .fetch_all(pool)
                    .await
                {
                    Ok(rows) => rows,
                    Err(err) => {
                        console.warn(&format!("Error reading {}: {err}", table.table));
                        return 1;
                    }
                };
                if rows.is_empty() {
                    break;
                }
                for row in &rows {
                    let row_id: String = row.try_get("__id").unwrap_or_default();
                    let row_xmin: String = row.try_get("__xmin").unwrap_or_default();
                    after_id = Some(row_id.clone());

                    let mut updates: Vec<(String, String, bool)> = Vec::new();
                    for col in &table.columns {
                        let stored: Option<String> =
                            row.try_get(col.column.as_str()).ok().flatten();
                        let Some(stored_text) = stored else {
                            continue;
                        };
                        if col.is_json {
                            if let Ok(parsed) = serde_json::from_str::<Value>(&stored_text) {
                                let mut r_cnt = 0;
                                let mut u_cnt = 0;
                                if let Some(updated_val) = rotate_json_value(
                                    &parsed,
                                    current_secret,
                                    prev_secret,
                                    &mut r_cnt,
                                    &mut u_cnt,
                                ) {
                                    if let Ok(serialized) = serde_json::to_string(&updated_val) {
                                        updates.push((col.column.clone(), serialized, true));
                                    }
                                }
                            }
                        } else {
                            let (replacement, plaintext, decision) =
                                rotate_single_ciphertext(&stored_text, current_secret, prev_secret);
                            if decision == CipherDecision::Rotated {
                                if let Some(new_ct) = replacement {
                                    updates.push((col.column.clone(), new_ct, false));
                                }
                            }
                            if let Some(hash_col) = &col.lookup_hash_column {
                                let key_text: Option<&str> = match plaintext.as_deref() {
                                    Some(plain) => Some(plain),
                                    None if !stored_text.starts_with(ENCRYPTED_VALUE_PREFIX) => {
                                        Some(stored_text.as_str())
                                    }
                                    None => None,
                                };
                                if let Some(plain) = key_text {
                                    let normalized = if col.is_object_id {
                                        plain.trim().to_ascii_lowercase()
                                    } else {
                                        plain.to_string()
                                    };
                                    if !normalized.is_empty() {
                                        let expected_hash =
                                            legacy_hash_bare(&normalized, current_secret);
                                        let stored_hash: Option<String> =
                                            row.try_get(hash_col.as_str()).ok().flatten();
                                        if stored_hash
                                            .as_deref()
                                            .is_some_and(|h| !h.is_empty() && h != expected_hash)
                                        {
                                            updates.push((hash_col.clone(), expected_hash, false));
                                        }
                                    }
                                }
                            }
                        }
                    }

                    if updates.is_empty() {
                        continue;
                    }
                    let mut set_clauses = Vec::with_capacity(updates.len());
                    for (idx, (col_name, _, is_json)) in updates.iter().enumerate() {
                        let cast = if *is_json { "::jsonb" } else { "" };
                        set_clauses.push(format!("{} = ${}{cast}", quote_ident(col_name), idx + 1));
                    }
                    let id_param = updates.len() + 1;
                    let xmin_param = updates.len() + 2;
                    let update_sql = format!(
                        "UPDATE {} SET {} WHERE \"_id\" = ${id_param}::uuid AND xmin::text = ${xmin_param}",
                        quote_ident(&table.table),
                        set_clauses.join(", ")
                    );
                    let mut query = sqlx::query(sqlx::AssertSqlSafe(update_sql.as_str()));
                    for (_, val, _) in &updates {
                        query = query.bind(val);
                    }
                    query = query.bind(&row_id).bind(&row_xmin);
                    match query.execute(pool).await {
                        Ok(res) if res.rows_affected() == 1 => {
                            rotated_this_walk += 1;
                        }
                        Ok(_) => {
                            changed_meanwhile += 1;
                        }
                        Err(err) => {
                            console.warn(&format!(
                                "Error updating {} row {row_id}: {err}",
                                table.table
                            ));
                            return 1;
                        }
                    }
                }
            }
        }

        console.say(&format!(
            "Pass {walk}: re-encrypted {rotated_this_walk} rows ({changed_meanwhile} changed concurrently)."
        ));
        if rotated_this_walk == 0 && changed_meanwhile == 0 {
            let final_check = encrypt(ENCRYPTION_KEY_CHECK_TEXT, current_secret);
            // Keep rotationKeyCheck intact so subsequent dry-runs while ENCRYPTION_SECRET_PREVIOUS
            // remains set continue listing EncryptionSecretPendingRehash (RotationEnd clears it
            // once OneUptime restarts without ENCRYPTION_SECRET_PREVIOUS).
            let finish_res = sqlx::query(
                r#"INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "version")
                   VALUES ($1::uuid, $2, 1)
                   ON CONFLICT ("_id") DO UPDATE SET "keyCheck" = EXCLUDED."keyCheck""#,
            )
            .bind(KEY_CHECK_ROW_ID)
            .bind(&final_check)
            .execute(pool)
            .await;
            if let Err(err) = finish_res {
                console.warn(&format!(
                    "Could not finalize InstanceEncryptionKeyCheck: {err}"
                ));
                return 1;
            }
            console.say("Database key check updated to ENCRYPTION_SECRET.");
            return 0;
        }
    }

    console.say("Values encrypted with ENCRYPTION_SECRET_PREVIOUS were still being written, or changed while they were re-encrypted, so the database is not marked as encrypted with ENCRYPTION_SECRET yet: some OneUptime process may still run with only the previous key. Restart every OneUptime process with both keys, then run this again.");
    EXIT_RUN_AGAIN
}

/// A row holding a stored value that does not decrypt with ENCRYPTION_SECRET
/// (`UndecryptableRow`): its id, and its name and project where its table
/// has them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UndecryptableRow {
    /// The row's `_id`.
    pub id: String,
    /// Its `name`, when its table has one (at most 200 characters).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Its `projectId`, when its table has one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// The stored values of one column that do not decrypt, and the first of
/// their rows (`UndecryptableColumn`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UndecryptableColumn {
    /// The table.
    pub table: String,
    /// The column.
    pub column: String,
    /// How many rows hold a value of it that does not decrypt.
    pub count: u64,
    /// The first of them, by id: at most [`ADOPTION_MOST_LISTED`].
    pub rows: Vec<UndecryptableRow>,
}

/// The most rows of a column an adoption lists
/// (`ENCRYPTION_SECRET_ADOPTION_MOST_LISTED`).
pub const ADOPTION_MOST_LISTED: usize = MOST_LISTED;

/// What adopting ENCRYPTION_SECRET did (`AdoptionResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdoptionResult {
    /// Why it was refused (ENCRYPTION_SECRET_PREVIOUS is set), in English;
    /// `None` when it ran.
    pub refusal: Option<String>,
    /// Whether ENCRYPTION_SECRET already was the database's key.
    pub was_the_key: bool,
    /// Whether the database held a key check before this run.
    pub had_key_check: bool,
    /// Whether this run wrote the key check: never on a dry run, nor when
    /// ENCRYPTION_SECRET already was the database's key.
    pub is_written: bool,
    /// The stored values that do not decrypt with ENCRYPTION_SECRET.
    pub undecryptable: Vec<UndecryptableColumn>,
    /// Whether every table was read: false when the reading stopped at the
    /// time it was given.
    pub is_complete: bool,
}

/// Why an adoption that is refused is ([`AdoptionResult::refusal`]): a
/// rotation is under way.
pub const ADOPTION_REFUSED_WHILE_ROTATING_MESSAGE: &str = ADOPTION_REFUSED_WHILE_ROTATING;

/// Makes `current_secret` the key the database `pool` connects to is
/// encrypted with, when the key the data was written with is lost for good
/// (Node's `EncryptionSecretAdoption.run`, #13026): the key check written
/// with it, and the rotation's half of it cleared (with `apply`; a dry run
/// without), then every encrypted column read with it, and what does not
/// decrypt listed. For at most `read_for` when it is given (OneUptime
/// Health's button answers within its time), between batches; every table
/// otherwise. Nothing stored is changed but the key check.
///
/// Refused, changing nothing, while `previous_secret` is set: a rotation is
/// under way, and it marks the database as the new key's itself.
pub async fn adopt_encryption_secret(
    pool: &PgPool,
    current_secret: &str,
    previous_secret: Option<&str>,
    apply: bool,
    read_for: Option<std::time::Duration>,
) -> Result<AdoptionResult, String> {
    if previous_secret.is_some() {
        return Ok(AdoptionResult {
            refusal: Some(ADOPTION_REFUSED_WHILE_ROTATING.to_string()),
            was_the_key: false,
            had_key_check: false,
            is_written: false,
            undecryptable: Vec::new(),
            is_complete: true,
        });
    }
    let stop_at = read_for.map(|budget| std::time::Instant::now() + budget);

    let key_check = read_key_check_row(pool)
        .await?
        .and_then(|(kc, _)| kc)
        .filter(|kc| !kc.is_empty());
    let had_key_check = key_check.is_some();
    let was_the_key = reads_check(key_check.as_deref(), current_secret);
    let mut is_written = false;
    if !was_the_key && apply {
        let encrypted_check = encrypt(ENCRYPTION_KEY_CHECK_TEXT, current_secret);
        sqlx::query(
            r#"INSERT INTO "InstanceEncryptionKeyCheck" ("_id", "keyCheck", "rotationKeyCheck", "version")
               VALUES ($1::uuid, $2, NULL, 1)
               ON CONFLICT ("_id") DO UPDATE SET "keyCheck" = EXCLUDED."keyCheck", "rotationKeyCheck" = NULL"#,
        )
        .bind(KEY_CHECK_ROW_ID)
        .bind(&encrypted_check)
        .execute(pool)
        .await
        .map_err(|err| format!("Could not write InstanceEncryptionKeyCheck: {err}"))?;
        is_written = true;
    }

    let tables = discover_encrypted_tables(pool).await?;
    let mut undecryptable: Vec<UndecryptableColumn> = Vec::new();
    for table in &tables {
        let mut by_column: Vec<UndecryptableColumn> = Vec::new();
        let any_non_null = table
            .columns
            .iter()
            .map(|c| format!("{} IS NOT NULL", quote_ident(&c.column)))
            .collect::<Vec<_>>()
            .join(" OR ");
        let mut select_cols = vec![r#""_id"::text AS "__id""#.to_string()];
        if table.has_name {
            select_cols.push(r#""name"::text AS "__name""#.to_string());
        }
        if table.has_project_id {
            select_cols.push(r#""projectId"::text AS "__projectId""#.to_string());
        }
        for col in &table.columns {
            select_cols.push(format!(
                "{}::text AS {}",
                quote_ident(&col.column),
                quote_ident(&col.column)
            ));
        }
        let select_list = select_cols.join(", ");
        let mut after_id: Option<String> = None;

        loop {
            if stop_at.is_some_and(|stop_at| std::time::Instant::now() > stop_at) {
                undecryptable.extend(by_column);
                return Ok(AdoptionResult {
                    refusal: None,
                    was_the_key,
                    had_key_check,
                    is_written,
                    undecryptable,
                    is_complete: false,
                });
            }
            let cmp = if after_id.is_none() { ">=" } else { ">" };
            let cursor = after_id
                .as_deref()
                .unwrap_or("00000000-0000-0000-0000-000000000000");
            let sql = format!(
                "SELECT {select_list} FROM {} WHERE \"_id\" {cmp} $1::uuid AND ({any_non_null}) ORDER BY \"_id\" LIMIT {BATCH_SIZE}",
                quote_ident(&table.table)
            );
            let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(cursor)
                .fetch_all(pool)
                .await
                .map_err(|err| format!("Error scanning {}: {err}", table.table))?;
            if rows.is_empty() {
                break;
            }
            for row in &rows {
                let row_id: String = row.try_get("__id").unwrap_or_default();
                after_id = Some(row_id.clone());
                for col in &table.columns {
                    let stored: Option<String> = row.try_get(col.column.as_str()).ok().flatten();
                    let Some(stored_text) = stored else {
                        continue;
                    };
                    let unreadable = if col.is_json {
                        serde_json::from_str::<Value>(&stored_text)
                            .is_ok_and(|val| json_has_undecryptable(&val, current_secret))
                    } else {
                        stored_text.starts_with(ENCRYPTED_VALUE_PREFIX)
                            && decrypt_strict(&stored_text, current_secret).is_none()
                    };
                    if !unreadable {
                        continue;
                    }
                    let index = match by_column.iter().position(|c| c.column == col.column) {
                        Some(index) => index,
                        None => {
                            by_column.push(UndecryptableColumn {
                                table: table.table.clone(),
                                column: col.column.clone(),
                                count: 0,
                                rows: Vec::new(),
                            });
                            by_column.len() - 1
                        }
                    };
                    let Some(entry) = by_column.get_mut(index) else {
                        continue;
                    };
                    entry.count += 1;
                    if entry.rows.len() < MOST_LISTED {
                        entry.rows.push(undecryptable_row_of(row, &row_id));
                    }
                }
            }
        }
        undecryptable.extend(by_column);
    }

    Ok(AdoptionResult {
        refusal: None,
        was_the_key,
        had_key_check,
        is_written,
        undecryptable,
        is_complete: true,
    })
}

/// A row as an adoption lists it (`rowOf`): its id, its name (at most 200
/// characters) and its project, when its table has them.
fn undecryptable_row_of(row: &sqlx::postgres::PgRow, id: &str) -> UndecryptableRow {
    let name: Option<String> = row
        .try_get::<Option<String>, _>("__name")
        .ok()
        .flatten()
        .filter(|name| !name.is_empty())
        .map(|name| name.chars().take(200).collect());
    let project_id: Option<String> = row
        .try_get::<Option<String>, _>("__projectId")
        .ok()
        .flatten()
        .filter(|project| !project.is_empty());
    UndecryptableRow {
        id: id.to_string(),
        name,
        project_id,
    }
}

/// `count` of `one` or `many`, as Node's adoption counts them (`plural`).
fn count_of(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// What an adoption says once it read the stored values (`report`).
const ADOPTION_ALL_DECRYPT: &str = "Every stored value decrypts with it.";
const ADOPTION_LISTED: &str = "These stored values do not decrypt with it, so OneUptime reads them as empty: enter each again, or make a new one.";
const ADOPTION_HASHED_ONLY: &str = "Passwords, API keys, the master API key, SCIM bearer tokens and blocklist feed secrets are kept only as a hash made with the key, so none of them is listed: those made before ENCRYPTION_SECRET changed no longer match. Users whose password is refused reset it, and you make new keys, tokens and feed secrets.";

/// Runs `EncryptionSecretAdoption` directly against a PostgreSQL pool, and
/// says what it did, a line at a time, as Node's terminal run does.
/// Returns exit code: `0` (Done), `3` (Refused while previous key set), `1` (Error).
pub async fn adopt_database(
    pool: &PgPool,
    current_secret: &str,
    previous_secret: Option<&str>,
    apply: bool,
    console: &mut Console<'_>,
) -> i32 {
    let result =
        match adopt_encryption_secret(pool, current_secret, previous_secret, apply, None).await {
            Ok(result) => result,
            Err(err) => {
                console.warn(&err);
                return 1;
            }
        };
    if let Some(refusal) = &result.refusal {
        console.say(refusal);
        return EXIT_REFUSED;
    }

    if result.was_the_key {
        console.say("ENCRYPTION_SECRET already is the key this database is encrypted with: there is nothing to adopt, and nothing was changed.");
    } else if result.is_written {
        console.say("ENCRYPTION_SECRET is now the key this database is encrypted with: OneUptime checks it at every start from now on, and a OneUptime started with any other key stops.");
    } else if result.had_key_check {
        console.say("Dry run: nothing is changed. ENCRYPTION_SECRET is not the key this database is encrypted with. With --apply, it is made the database's key.");
    } else {
        console.say("Dry run: nothing is changed. The database has no key check yet. With --apply, ENCRYPTION_SECRET is made its key.");
    }

    console.say("");
    if result.undecryptable.is_empty() {
        console.say(if result.is_complete {
            ADOPTION_ALL_DECRYPT
        } else {
            "Every stored value read decrypts with it."
        });
    } else {
        console.say(ADOPTION_LISTED);
        for column in &result.undecryptable {
            console.say(&format!(
                "  {}.{}: {}",
                column.table,
                column.column,
                count_of(column.count, "value", "values")
            ));
            for row in &column.rows {
                let name = row
                    .name
                    .as_ref()
                    .map_or(String::new(), |name| format!("\"{name}\" "));
                let project = row
                    .project_id
                    .as_ref()
                    .map_or(String::new(), |project| format!(", project {project}"));
                console.say(&format!("    - {name}(id {}{project})", row.id));
            }
            let listed = u64::try_from(column.rows.len()).unwrap_or(u64::MAX);
            if column.count > listed {
                console.say(&format!(
                    "    - and {}",
                    count_of(column.count - listed, "more", "more")
                ));
            }
        }
    }
    if !result.is_complete {
        console.say("The reading stopped at its time, so there may be more: the dry run in a terminal reads them all.");
    }
    console.say("");
    console.say(ADOPTION_HASHED_ONLY);
    0
}

// ============================================================================
// CLI Entry Points (Compose orchestration + direct DB dispatch)
// ============================================================================

/// Runs `oneuptime rotate-encryption-secret`.
pub async fn run_rotate(
    args: &RotateEncryptionSecretArgs,
    context: &Context<'_>,
    console: &mut Console<'_>,
) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());

    if args.database_only || args.database_url.is_some() {
        let db_url = match database_url_from_install(&install, args.database_url.as_deref()) {
            Ok(url) => url,
            Err(err) => {
                console.warn(&err);
                return 1;
            }
        };
        let current = secret_from_env(&install, SETTING, FILE_SETTING)
            .unwrap_or_else(|| UNSET_SECRET.to_string());
        let previous = secret_from_env(&install, PREVIOUS_SETTING, PREVIOUS_FILE_SETTING);
        let pool = match PgPool::connect(&db_url).await {
            Ok(pool) => pool,
            Err(err) => {
                console.warn(&format!("Could not connect to PostgreSQL: {err}"));
                return 1;
            }
        };
        let code = rotate_database(&pool, &current, previous.as_deref(), args.apply, console).await;
        pool.close().await;
        return code;
    }

    let config_path = install.folder.join(CONFIG_FILE);
    if !config_path.is_file() {
        console.warn(&format!(
            "There is no {CONFIG_FILE} here. Run oneuptime rotate-encryption-secret from the folder OneUptime was installed in."
        ));
        return 1;
    }
    let contents = match fs::read_to_string(&config_path) {
        Ok(raw) => raw,
        Err(err) => {
            console.warn(&format!("Could not read {CONFIG_FILE}: {err}"));
            return 1;
        }
    };
    let settings = Settings::parse(&contents);
    let state = rotation_state_of(&settings);
    let key_file = settings.trimmed(FILE_SETTING);
    let prev_key_file = settings.trimmed(PREVIOUS_FILE_SETTING);

    if let RotationState::Problem(problem) = state {
        console.warn(&problem);
        return 1;
    }

    let dry_run_cmd = |inst: &Install| {
        compose(
            &inst.folder,
            &inst.env,
            &[
                "run".to_string(),
                "--rm".to_string(),
                "app".to_string(),
                "rotate-encryption-secret".to_string(),
                "--database-only".to_string(),
            ],
        )
        .stdout(Output::Inherit)
    };

    if !args.apply {
        let res = context.runner.run(&dry_run_cmd(&install));
        return res.code();
    }

    if let RotationState::Start { current } = state {
        if !key_file.is_empty() {
            console.warn(&format!(
                "{SETTING} is read from {key_file}, the file {FILE_SETTING} in {CONFIG_FILE} names, and this command writes only {CONFIG_FILE}: nothing was changed."
            ));
            console.warn("");
            console.warn(WHAT_ROTATING_BREAKS);
            console.warn("");
            console.warn(&format!(
                "To rotate it: copy the key that file holds now into a second secret file and set {PREVIOUS_FILE_SETTING} in {CONFIG_FILE} to its path (or set {PREVIOUS_SETTING} in {CONFIG_FILE} to the key), put a new key in the file {FILE_SETTING} names (openssl rand -hex 32 makes one), then run oneuptime rotate-encryption-secret --apply again."
            ));
            return 1;
        }

        console.say(&format!(
            "Checking that {SETTING} in {CONFIG_FILE} is the key the database was encrypted with (a dry run, which changes nothing):"
        ));
        let checked = context.runner.run(&dry_run_cmd(&install));
        if !checked.succeeded() {
            console.warn(&format!(
                "The dry run did not pass, so {SETTING} was not rotated and nothing was changed."
            ));
            return if checked.code() == 0 {
                1
            } else {
                checked.code()
            };
        }

        console.say("");
        console.say(WHAT_ROTATING_BREAKS);

        if !args.yes {
            let answer = console
                .ask(&format!("Type rotate to rotate {SETTING}: "))
                .unwrap_or_default();
            if !answer.trim().eq_ignore_ascii_case("rotate") {
                console.warn(&format!("Nothing was changed: {SETTING} was not rotated."));
                return 1;
            }
        }

        let backup_path = rotation_backup_path(&config_path, context.now);
        let new_secret = generate_secret();
        let rotated = with_setting(
            &with_setting(&contents, SETTING, &new_secret, None),
            PREVIOUS_SETTING,
            &current,
            Some(SETTING),
        );
        if let Err(err) = write_file_atomically(&backup_path, &contents, PRIVATE_MODE)
            .and_then(|()| write_file_atomically(&config_path, &rotated, PRIVATE_MODE))
        {
            console.warn(&format!(
                "{CONFIG_FILE} could not be changed, so it is as it was and {SETTING} was not rotated: {}. {}",
                not_written_reason_of(&err),
                not_written_fix_of(&err, "oneuptime rotate-encryption-secret --apply")
            ));
            return 1;
        }
        console.say("");
        console.say(&format!(
            "{CONFIG_FILE} now holds a new {SETTING}, and {PREVIOUS_SETTING} holds the one it replaces. The config.env from before is {}: keep it with your backups.",
            backup_path.display()
        ));
    } else {
        console.say(&format!(
            "{CONFIG_FILE} already holds both keys: carrying on with the rotation they began."
        ));
    }

    let reloaded = Install::load(&install.folder, context.process.clone());
    console.say("");
    console.say("Restarting OneUptime with both keys:");
    let restarted = context.runner.run(
        &compose(
            &reloaded.folder,
            &reloaded.env,
            &[
                "up".to_string(),
                "--remove-orphans".to_string(),
                "-d".to_string(),
            ],
        )
        .stdout(Output::Inherit),
    );
    if !restarted.succeeded() {
        console.warn(&format!(
            "OneUptime did not restart (docker compose up -d exited {}). Fix what it says, then run oneuptime rotate-encryption-secret --apply again: it carries on from here.",
            restarted.code()
        ));
        return if restarted.code() == 0 {
            1
        } else {
            restarted.code()
        };
    }

    console.say("");
    console.say("Encrypting every stored value again with the new key:");
    let applied = context.runner.run(
        &compose(
            &reloaded.folder,
            &reloaded.env,
            &[
                "run".to_string(),
                "--rm".to_string(),
                "app".to_string(),
                "rotate-encryption-secret".to_string(),
                "--database-only".to_string(),
                "--apply".to_string(),
            ],
        )
        .stdout(Output::Inherit),
    );
    console.say("");
    if applied.succeeded() {
        if !prev_key_file.is_empty() {
            console.say(&format!(
                "{SETTING} is rotated. Keep {PREVIOUS_FILE_SETTING} in {CONFIG_FILE} (and the file {prev_key_file}) until oneuptime rotate-encryption-secret lists nothing left to hash again, then remove it and restart OneUptime."
            ));
        } else {
            console.say(&format!(
                "{SETTING} is rotated. Keep {PREVIOUS_SETTING} in {CONFIG_FILE} until oneuptime rotate-encryption-secret lists nothing left to hash again, then take it out and restart OneUptime."
            ));
        }
        0
    } else {
        console.warn("The rotation did not finish. OneUptime reads both keys meanwhile, so nothing is lost: run oneuptime rotate-encryption-secret --apply again to carry on.");
        if applied.code() == 0 {
            1
        } else {
            applied.code()
        }
    }
}

/// Runs `oneuptime adopt-encryption-secret`.
pub async fn run_adopt(
    args: &AdoptEncryptionSecretArgs,
    context: &Context<'_>,
    console: &mut Console<'_>,
) -> i32 {
    let install = Install::load(&args.folder, context.process.clone());

    if args.database_only || args.database_url.is_some() {
        let db_url = match database_url_from_install(&install, args.database_url.as_deref()) {
            Ok(url) => url,
            Err(err) => {
                console.warn(&err);
                return 1;
            }
        };
        let current = secret_from_env(&install, SETTING, FILE_SETTING)
            .unwrap_or_else(|| UNSET_SECRET.to_string());
        let previous = secret_from_env(&install, PREVIOUS_SETTING, PREVIOUS_FILE_SETTING);
        let pool = match PgPool::connect(&db_url).await {
            Ok(pool) => pool,
            Err(err) => {
                console.warn(&format!("Could not connect to PostgreSQL: {err}"));
                return 1;
            }
        };
        let code = adopt_database(&pool, &current, previous.as_deref(), args.apply, console).await;
        pool.close().await;
        return code;
    }

    let config_path = install.folder.join(CONFIG_FILE);
    if !config_path.is_file() {
        console.warn(&format!(
            "There is no {CONFIG_FILE} here. Run oneuptime adopt-encryption-secret from the folder OneUptime was installed in."
        ));
        return 1;
    }

    if !args.apply {
        let res = context.runner.run(
            &compose(
                &install.folder,
                &install.env,
                &[
                    "run".to_string(),
                    "--rm".to_string(),
                    "app".to_string(),
                    "adopt-encryption-secret".to_string(),
                    "--database-only".to_string(),
                ],
            )
            .stdout(Output::Inherit),
        );
        if !res.succeeded() {
            console.warn(&format!(
                "The dry run did not finish (the app image exited {}): read what it said above. Nothing was changed.",
                res.code()
            ));
            return res.code();
        }
        console.say("");
        console.say(&format!(
            "To make {SETTING} the database's key: oneuptime adopt-encryption-secret --apply"
        ));
        return 0;
    }

    console.say(WHAT_ADOPTING_DOES);
    if !args.yes {
        let answer = console
            .ask(&format!(
                "Type adopt to make {SETTING} the database's key: "
            ))
            .unwrap_or_default();
        if !answer.trim().eq_ignore_ascii_case("adopt") {
            console.warn(&format!("Nothing was changed: {SETTING} was not adopted."));
            return 1;
        }
    }

    console.say("");
    let res = context.runner.run(
        &compose(
            &install.folder,
            &install.env,
            &[
                "run".to_string(),
                "--rm".to_string(),
                "app".to_string(),
                "adopt-encryption-secret".to_string(),
                "--database-only".to_string(),
                "--apply".to_string(),
            ],
        )
        .stdout(Output::Inherit),
    );
    if !res.succeeded() {
        console.warn(&format!(
            "{SETTING} was not adopted (the app image exited {}): read what it said above.",
            res.code()
        ));
        return if res.code() == 0 { 1 } else { res.code() };
    }

    let allows_mismatch = fs::read_to_string(&config_path).ok().is_some_and(|raw| {
        Settings::parse(&raw)
            .trimmed(ALLOW_SETTING)
            .eq_ignore_ascii_case("true")
    });
    console.say("");
    if allows_mismatch {
        console.say(&format!(
            "Take {ALLOW_SETTING} out of {CONFIG_FILE} and restart OneUptime: OneUptime then checks {SETTING} at every start again, and OneUptime Health no longer warns about it."
        ));
    } else {
        console.say(&format!(
            "OneUptime checks {SETTING} at every start again, and OneUptime Health no longer warns about it."
        ));
    }
    0
}

/// Runs `oneuptime rotate-encryption-secret` on this server's terminal.
pub async fn main_rotate(args: &RotateEncryptionSecretArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run_rotate(args, &Context::of_this_server(), &mut console).await
}

/// Runs `oneuptime adopt-encryption-secret` on this server's terminal.
pub async fn main_adopt(args: &AdoptEncryptionSecretArgs) -> i32 {
    let (mut out, mut err) = (std::io::stdout(), std::io::stderr());
    let mut input = std::io::stdin().lock();
    let mut console = Console::new(&mut out, &mut err, &mut input);
    run_adopt(args, &Context::of_this_server(), &mut console).await
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The password a command in the standalone quickstart's app reads: the
    /// file DATABASE_PASSWORD_FILE names, as the server reads it, before
    /// DATABASE_PASSWORD.
    #[test]
    fn the_database_password_is_read_from_the_file_its_setting_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let folder =
            std::env::temp_dir().join(format!("ou-ops-database-password-{}", std::process::id()));
        fs::create_dir_all(&folder)?;
        let file = folder.join("DATABASE_PASSWORD");
        fs::write(&file, "from-the-file\n")?;
        let process = |extra: &[(&str, &str)]| {
            let env: HashMap<String, String> = [
                ("DATABASE_HOST", "postgres"),
                ("DATABASE_PORT", "5432"),
                ("DATABASE_USERNAME", "postgres"),
                ("DATABASE_NAME", "oneuptimedb"),
            ]
            .iter()
            .chain(extra)
            .map(|(name, value)| (name.to_string(), value.to_string()))
            .collect();
            Install::load(&folder, env)
        };
        let file_path = file.display().to_string();
        let from_file = process(&[
            ("DATABASE_PASSWORD_FILE", file_path.as_str()),
            ("DATABASE_PASSWORD", "from-the-setting"),
        ]);
        assert_eq!(
            database_url_from_install(&from_file, None)?,
            "postgres://postgres:from-the-file@postgres:5432/oneuptimedb"
        );
        let from_setting = process(&[("DATABASE_PASSWORD", "from-the-setting")]);
        assert_eq!(
            database_url_from_install(&from_setting, None)?,
            "postgres://postgres:from-the-setting@postgres:5432/oneuptimedb"
        );
        let without = process(&[]);
        assert_eq!(
            database_url_from_install(&without, None)?,
            "postgres://postgres@postgres:5432/oneuptimedb"
        );
        fs::remove_dir_all(&folder)?;
        Ok(())
    }
}
