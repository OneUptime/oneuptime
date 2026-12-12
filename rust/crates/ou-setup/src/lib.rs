//! What `oneuptime migrate` does after the schema, as the Node release's
//! migrate job does it (`packages/App/Migrate.ts`), so the Rust release can
//! set up and upgrade an installation on its own and leave the database as
//! the Node release would:
//!
//! - the records OneUptime Health and the instance's change log read: the
//!   run (`MigrationRun`, [`run_record`]), the schema migrations that ran
//!   (`InstanceChangeEvent`, [`change_event`]) and the ClickHouse schema
//!   sync (`ClickhouseSchemaSync`, [`clickhouse_sync`]);
//! - the ENCRYPTION_SECRET check (`InstanceEncryptionKeyCheck`, [`key_check`]);
//! - the data migration `UpdateGlobalConfigFromEnv` and the version records
//!   of the data migration step ([`global_config`], [`data_migrations`]);
//! - the startup migrations, in the Node release's order and under its lock
//!   ([`startup`]): the global LLM provider, the bundled global Runner, help
//!   and support, and the first admin.
//!
//! Each writes what the Node code it ports writes, in the same columns and
//! formats: values encrypted as `Encryption.encrypt` encrypts them
//! (`ou-crypto`), passwords hashed as `PasswordHash.hash` hashes them, so
//! the Node release and this one can run against the same database in
//! either order. `fixtures/node_migrate.json` holds what the Node release
//! wrote, for the tests to compare with
//! (`Scripts/RustCodegen/GenerateMigrateFixtures.js`).

pub mod change_event;
pub mod clickhouse_sync;
pub mod data_migrations;
pub mod failure_log;
pub mod first_admin;
pub mod global_config;
pub mod global_runner;
pub mod key_check;
pub mod llm_provider;
pub mod migrated_version;
pub mod node_values;
pub mod password_rule;
pub mod run_record;
pub mod startup;

use ou_config::js;
use ou_db_pg::migration_lock::{advisory_lock_parts, AdvisoryLockError};
use regex_automata::meta::Regex;
use std::sync::OnceLock;

/// JavaScript's `\s`, which the Node release's patterns use.
pub(crate) const JS_SPACE: &str = r"\t\n\x0B\x0C\r \x{A0}\x{1680}\x{2000}-\x{200A}\x{2028}\x{2029}\x{202F}\x{205F}\x{3000}\x{FEFF}";

/// A regular expression, compiled the first time it is used.
#[derive(Debug)]
pub(crate) struct Pattern(OnceLock<Option<Regex>>);

impl Pattern {
    /// Not compiled yet.
    pub(crate) const fn new() -> Self {
        Self(OnceLock::new())
    }
}

/// `pattern`, compiled from `source` the first time.
pub(crate) fn regex(pattern: &'static Pattern, source: &str) -> Option<&'static Regex> {
    pattern.0.get_or_init(|| Regex::new(source).ok()).as_ref()
}

/// `text` without what `pattern` matches (`text.replace(pattern, "")`).
pub(crate) fn remove_matches(text: &str, pattern: &Regex) -> String {
    let mut kept = String::with_capacity(text.len());
    let mut last = 0;
    for found in pattern.find_iter(text) {
        kept.push_str(&text[last..found.start()]);
        last = found.end();
    }
    kept.push_str(&text[last..]);
    kept
}

/// The longest error message a record keeps (`MAX_ERROR_MESSAGE_LENGTH`).
pub const MAX_ERROR_MESSAGE_LENGTH: usize = 10_000;

/// The longest short text a record keeps: an app version, a host name
/// (`ColumnLength.ShortText`).
pub const MAX_SHORT_TEXT_LENGTH: usize = 100;

/// `name` as PostgreSQL reads a quoted identifier.
pub(crate) fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// What a database error says, for a report or a record.
pub(crate) fn db_error(err: sqlx::Error) -> String {
    err.to_string()
}

/// `value` encrypted with `secret` for the column `column`, as
/// `DatabaseService` encrypts what it writes: nothing stays nothing, and a
/// value longer than the column holds before it is encrypted is refused
/// (`assertFitsBeforeEncrypted`).
pub(crate) fn encrypt_column(
    column: &str,
    value: &str,
    max_length: usize,
    secret: &str,
) -> Result<String, String> {
    if js::utf16_len(value) > max_length {
        return Err(format!(
            "The value of {column} can be at most {max_length} characters long. Shorten it and try again."
        ));
    }
    Ok(ou_crypto::encrypt(value, secret))
}

/// What a stored encrypted value reads as, as `DatabaseService` reads it:
/// with ENCRYPTION_SECRET, or the key it replaces while a rotation is
/// under way; nothing when it reads as nothing.
pub(crate) fn decrypt_stored(
    stored: Option<&str>,
    encryption: &ou_config::setup::EncryptionSettings,
) -> String {
    stored
        .map(|stored| {
            ou_crypto::decrypt_with_rotation(
                stored,
                &encryption.secret,
                encryption.previous.as_deref(),
            )
            .unwrap_or_default()
        })
        .unwrap_or_default()
}

/// Why `lock` could not be taken for `work`, as the Node release says it
/// (`PostgresAdvisoryLockTimeoutError`); a database error in its own words.
pub(crate) fn lock_error_message(err: &AdvisoryLockError, lock: &str, work: &str) -> String {
    match err {
        AdvisoryLockError::Timeout(timeout) => {
            let (class_id, obj_id) = advisory_lock_parts(timeout.lock_id);
            let holder = timeout
                .holder
                .as_deref()
                .map_or(String::new(), |holder| format!(" ({holder})"));
            format!(
                "Gave up after {} s waiting for another OneUptime process to finish {work}: it still holds {lock}{holder}. Processes that run {work} take turns at them, so that two never run the same one at once; look at that process's log. pg_locks lists the lock as an advisory lock with classid {class_id} and objid {obj_id}.",
                (timeout.waited.as_secs_f64()).round()
            )
        }
        AdvisoryLockError::Sqlx(err) => err.to_string(),
    }
}

/// The name of this machine, as Node's `os.hostname()` gives it: the kernel's
/// host name, else `HOSTNAME`, else nothing.
pub fn host_name() -> String {
    host_name_from(
        std::fs::read_to_string("/proc/sys/kernel/hostname").ok(),
        std::env::var("HOSTNAME").ok(),
    )
}

/// [`host_name`] from what the kernel and the environment say.
fn host_name_from(kernel: Option<String>, environment: Option<String>) -> String {
    [kernel, environment]
        .into_iter()
        .flatten()
        .map(|name| name.trim_end_matches(['\n', '\r']).to_string())
        .find(|name| !name.is_empty())
        .unwrap_or_default()
}

/// `value.substring(0, max)`, or `fallback` when that is empty, as the
/// records write an app version (`|| "unknown"`).
pub fn short_text_or(value: &str, max: usize, fallback: &str) -> String {
    let cut = js::substring(value, max);
    if cut.is_empty() {
        fallback.to_string()
    } else {
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_name_is_the_kernels_then_the_environments() {
        assert_eq!(
            host_name_from(Some("box-1\n".into()), Some("env".into())),
            "box-1"
        );
        assert_eq!(host_name_from(Some("\n".into()), Some("env".into())), "env");
        assert_eq!(host_name_from(None, Some("env".into())), "env");
        assert_eq!(host_name_from(None, None), "");
        // Whatever this machine is called, it is read without its newline.
        assert!(!host_name().ends_with('\n'));
    }

    #[test]
    fn lock_errors_are_said_as_the_node_release_says_them() {
        let timeout = |holder: Option<&str>| {
            AdvisoryLockError::Timeout(ou_db_pg::AdvisoryLockTimeout {
                lock_id: 8_029_466_109_966_647_297,
                waited: std::time::Duration::from_millis(300_499),
                holder: holder.map(str::to_string),
            })
        };
        assert_eq!(
            lock_error_message(&timeout(None), "the data migration lock", "the data migrations"),
            "Gave up after 300 s waiting for another OneUptime process to finish the data migrations: it still holds the data migration lock. Processes that run the data migrations take turns at them, so that two never run the same one at once; look at that process's log. pg_locks lists the lock as an advisory lock with classid 1869505762 and objid 2493087745."
        );
        assert!(lock_error_message(
            &timeout(Some("Postgres session 7 from 10.0.0.5")),
            "the startup migration lock",
            "the startup migrations"
        )
        .contains("it still holds the startup migration lock (Postgres session 7 from 10.0.0.5)."));
        assert_eq!(
            lock_error_message(
                &AdvisoryLockError::Sqlx(sqlx::Error::PoolClosed),
                "the data migration lock",
                "the data migrations"
            ),
            sqlx::Error::PoolClosed.to_string()
        );
    }

    #[test]
    fn short_texts_are_cut_and_never_empty() {
        assert_eq!(short_text_or("18.8.0", 100, "unknown"), "18.8.0");
        assert_eq!(short_text_or("", 100, "unknown"), "unknown");
        assert_eq!(short_text_or(&"x".repeat(150), 100, "unknown").len(), 100);
    }
}
