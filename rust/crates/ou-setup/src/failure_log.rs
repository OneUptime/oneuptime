//! The failures of migrations, where OneUptime Health lists them
//! (`MigrationFailure`), and what an error says before it is written
//! anywhere (`Server/Utils/Database/MigrationFailureLog.ts`).

use crate::{regex, Pattern, JS_SPACE};
use chrono::Utc;
use ou_config::js;
use regex_automata::meta::Regex;
use sqlx::PgPool;

/// The longest error message a failure keeps.
const MAX_ERROR_MESSAGE_LENGTH: usize = crate::MAX_ERROR_MESSAGE_LENGTH;

static CONNECTION_STRING: Pattern = Pattern::new();
static KEYWORD: Pattern = Pattern::new();

/// What kind of migration failed (`MigrationFailureType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MigrationFailureType {
    /// A TypeORM migration.
    PostgresSchema,
    /// A data migration.
    DataMigration,
    /// A startup migration.
    StartupMigration,
}

impl MigrationFailureType {
    /// As the column holds it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PostgresSchema => "PostgresSchema",
            Self::DataMigration => "DataMigration",
            Self::StartupMigration => "StartupMigration",
        }
    }
}

/// `scheme://user:password@`, whose password is taken out.
fn connection_string_pattern() -> Option<&'static Regex> {
    regex(
        &CONNECTION_STRING,
        &format!(r"(?i)([a-z][a-z0-9+.-]*://[^:@{JS_SPACE}/]+):[^{JS_SPACE}/]+@"),
    )
}

/// `password=...`, `token: "..."` and the like, whose value is taken out.
fn keyword_pattern() -> Option<&'static Regex> {
    regex(
        &KEYWORD,
        &format!(
            r#"(?i)(password|secret|token|api[_-]?key|apikey|credential|private[_-]?key|auth[_-]?token|access[_-]?key)([{JS_SPACE}]*[:=][{JS_SPACE}]*)('(?:[^']|'')*'|"[^"]*"|[^{JS_SPACE},)]+)"#
        ),
    )
}

/// `text` with every match of `pattern` written as `replace` says, from the
/// match's first two groups.
fn replace_all(text: &str, pattern: &Regex, replace: fn(&str, &str) -> String) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in pattern.captures_iter(text) {
        // Every match has its first group: each pattern's starts it.
        if let (Some(whole), Some(first)) = (caps.get_match(), caps.get_group(1)) {
            let second = caps
                .get_group(2)
                .map_or("", |span| &text[span.start..span.end]);
            out.push_str(&text[last..whole.start()]);
            out.push_str(&replace(&text[first.start..first.end], second));
            last = whole.end();
        }
    }
    out.push_str(&text[last..]);
    out
}

fn redact_connection_string(prefix: &str, _: &str) -> String {
    format!("{prefix}:***REDACTED***@")
}

fn redact_keyword(keyword: &str, separator: &str) -> String {
    format!("{keyword}{separator}***REDACTED***")
}

/// `text` without the credentials an error can carry: a connection
/// string's password and a `password=`, `token:` or `api_key=` value
/// (`scrubMigrationErrorText`).
pub fn scrub_migration_error_text(text: &str) -> String {
    let mut scrubbed = text.to_string();
    if let Some(pattern) = connection_string_pattern() {
        scrubbed = replace_all(&scrubbed, pattern, redact_connection_string);
    }
    if let Some(pattern) = keyword_pattern() {
        scrubbed = replace_all(&scrubbed, pattern, redact_keyword);
    }
    scrubbed
}

/// What an error says in a record: scrubbed, and cut to `max` characters.
pub fn describe_error(message: &str, max: usize) -> String {
    js::substring(&scrub_migration_error_text(message), max)
}

/// Records that the migration `name` failed with `message`, as
/// `recordMigrationFailure` does; a failure to record is logged, never
/// returned. Whether it was recorded.
pub async fn record_migration_failure(
    pool: &PgPool,
    name: &str,
    kind: MigrationFailureType,
    message: &str,
    app_version: &str,
) -> bool {
    let written = sqlx::query(
        "INSERT INTO \"MigrationFailure\" \
           (\"migrationName\", \"migrationType\", \"errorMessage\", \"errorStack\", \"attemptedAt\", \"hostName\", \"appVersion\", \"version\", \"createdAt\", \"updatedAt\") \
         VALUES ($1, $2, $3, $4, $5, $6, $7, 1, now(), now())",
    )
    .bind(name)
    .bind(kind.as_str())
    .bind(describe_error(message, MAX_ERROR_MESSAGE_LENGTH))
    .bind(None::<String>)
    .bind(Utc::now())
    .bind(crate::host_name())
    .bind(app_version)
    .execute(pool)
    .await;
    match written {
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(
                "Could not record migration failure for \"{name}\" ({}); continuing. {err}",
                kind.as_str()
            );
            false
        }
    }
}

/// Forgets the recorded failures of the migration `name`, which has now run
/// (`clearMigrationFailures`); a failure is logged, never returned.
pub async fn clear_migration_failures(pool: &PgPool, name: &str, kind: MigrationFailureType) {
    let cleared = sqlx::query(
        "DELETE FROM \"MigrationFailure\" WHERE \"migrationType\" = $1 AND \"migrationName\" = $2",
    )
    .bind(kind.as_str())
    .bind(name)
    .execute(pool)
    .await;
    if let Err(err) = cleared {
        tracing::debug!(
            "Could not clear the recorded failures of \"{name}\" ({}); continuing. {err}",
            kind.as_str()
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_are_taken_out_of_errors_as_the_node_release_takes_them() {
        assert_eq!(
            scrub_migration_error_text(
                "connect to postgres://oneuptime:hunter2@db:5432/oneuptimedb failed"
            ),
            "connect to postgres://oneuptime:***REDACTED***@db:5432/oneuptimedb failed"
        );
        assert_eq!(
            scrub_migration_error_text(
                "Code: 516. Authentication failed: password=hunter2 is incorrect"
            ),
            "Code: 516. Authentication failed: password=***REDACTED*** is incorrect"
        );
        assert_eq!(
            scrub_migration_error_text("API_KEY : 'a b''c', Token=\"x y\", secret=z)"),
            "API_KEY : ***REDACTED***, Token=***REDACTED***, secret=***REDACTED***)"
        );
        assert_eq!(scrub_migration_error_text(""), "");
        assert_eq!(
            scrub_migration_error_text("nothing to hide"),
            "nothing to hide"
        );
        assert_eq!(describe_error("password=x yz", 12), "password=***");
        assert_eq!(
            MigrationFailureType::PostgresSchema.as_str(),
            "PostgresSchema"
        );
        assert_eq!(
            MigrationFailureType::DataMigration.as_str(),
            "DataMigration"
        );
    }
}
