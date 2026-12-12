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
//! - the version the database is migrated to ([`migrated_version`]).
//!
//! Each writes what the Node code it ports writes, in the same columns and
//! formats, so the Node release and this one can run against the same
//! database in either order.

pub mod change_event;
pub mod clickhouse_sync;
pub mod failure_log;
pub mod key_check;
pub mod migrated_version;
pub mod run_record;

use ou_config::js;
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

/// The longest error message a record keeps (`MAX_ERROR_MESSAGE_LENGTH`).
pub const MAX_ERROR_MESSAGE_LENGTH: usize = 10_000;

/// The longest short text a record keeps: an app version, a host name
/// (`ColumnLength.ShortText`).
pub const MAX_SHORT_TEXT_LENGTH: usize = 100;

/// `name` as PostgreSQL reads a quoted identifier.
pub(crate) fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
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
    fn short_texts_are_cut_and_never_empty() {
        assert_eq!(short_text_or("18.8.0", 100, "unknown"), "18.8.0");
        assert_eq!(short_text_or("", 100, "unknown"), "unknown");
        assert_eq!(short_text_or(&"x".repeat(150), 100, "unknown").len(), 100);
    }
}
