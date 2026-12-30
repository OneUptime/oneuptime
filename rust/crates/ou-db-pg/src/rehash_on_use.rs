//! Credentials kept only as their hash under the secret `ENCRYPTION_SECRET`
//! was before it was rotated (#12875), hashed again under the current one
//! as they are presented (Node's `RehashOnUse`).
//!
//! A rotation lists such credentials in `EncryptionSecretPendingRehash`, and
//! can end once none is left. A credential presented is taken off the list
//! ([`RehashOnUse::mark_presented`]); one found under the previous secret is
//! stored again as its hash under the current one
//! ([`RehashOnUse::replace_hash`]). Neither ever refuses the credential: a
//! write that fails is logged, and made again the next time the credential
//! is presented.
//!
//! A process keeps one, which everything that checks a credential shares,
//! so that what it remembers of the credentials it took off the list lately
//! is the process's, as Node's static map is.

use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The table a rotation lists the credentials still to hash again in
/// (`PENDING_REHASH_TABLE`).
pub const PENDING_REHASH_TABLE: &str = "EncryptionSecretPendingRehash";

/// How long a credential taken off the list is not taken off again
/// (`MARKED_FOR_MS`).
pub const MARKED_FOR_MS: i64 = 10 * 60 * 1000;

/// How many credentials a process remembers taking off the list before it
/// forgets them all (`MOST_MARKED`).
pub const MOST_MARKED: usize = 10_000;

/// A clock, in milliseconds since the epoch.
pub type NowMs = Arc<dyn Fn() -> i64 + Send + Sync>;

/// Node's `RehashOnUse`, over one database, for the secrets a server runs
/// with.
pub struct RehashOnUse {
    pool: PgPool,
    previous_secret: Option<String>,
    marked: Mutex<Marked>,
    now_ms: NowMs,
}

/// The secret is not printed.
impl std::fmt::Debug for RehashOnUse {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RehashOnUse")
            .field("is_rotating", &self.previous_secret.is_some())
            .finish_non_exhaustive()
    }
}

impl RehashOnUse {
    /// For the database `pool` reaches, while `ENCRYPTION_SECRET` is
    /// `encryption_secret` (the one the server runs with: Node's
    /// `ENCRYPTION_SECRET || "secret"`) and `ENCRYPTION_SECRET_PREVIOUS` is
    /// `previous_secret`. A rotation is on only while that is set and is
    /// another secret (`PreviousEncryptionSecret.get`).
    pub fn new(pool: PgPool, encryption_secret: &str, previous_secret: Option<&str>) -> Self {
        Self {
            pool,
            previous_secret: previous_secret
                .filter(|previous| !previous.is_empty() && *previous != encryption_secret)
                .map(ToString::to_string),
            marked: Mutex::new(Marked::default()),
            now_ms: Arc::new(system_now_ms),
        }
    }

    /// This one, reading the time it remembers credentials by from `now_ms`.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_clock(mut self, now_ms: NowMs) -> Self {
        self.now_ms = now_ms;
        self
    }

    /// The secret `ENCRYPTION_SECRET` was before it was rotated, while it is
    /// (`getPreviousSecret`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn previous_secret(&self) -> Option<&str> {
        self.previous_secret.as_deref()
    }

    /// Takes the credential kept in `table`'s `column`, in the row whose ID
    /// is `record_id`, off the list of those still to hash again, while a
    /// rotation is on, and not again for ten minutes (`markPresented`). A
    /// failure is logged, and the credential is taken off when it is
    /// presented again.
    pub async fn mark_presented(&self, table: &str, column: &str, record_id: &str) {
        if self.previous_secret.is_none() {
            return;
        }
        let key = format!("{table}.{column}.{record_id}");
        if self.marked.lock().is_marked(&key, (self.now_ms)()) {
            return;
        }
        let statement = format!(
            r#"DELETE FROM {} WHERE "credentialTable" = $1 AND "credentialColumn" = $2 AND "credentialId" = $3::uuid"#,
            quote_identifier(PENDING_REHASH_TABLE)
        );
        let taken_off = sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(table)
            .bind(column)
            .bind(record_id)
            .execute(&self.pool)
            .await;
        match taken_off {
            Ok(_) => self.marked.lock().remember(key, (self.now_ms)()),
            Err(error) => tracing::warn!(
                %error,
                "Could not take {table}.{column} {record_id} off the credentials still to hash again with ENCRYPTION_SECRET: it is taken off when it is presented again."
            ),
        }
    }

    /// Stores the credential kept in `table`'s `column`, in the row whose ID
    /// is `record_id`, found as `previous_hash` (its hash under the previous
    /// secret), as `current_hash`, its hash under the current one - unless
    /// it has changed since - and takes it off the list (`replaceHash`). A
    /// failure is logged, nothing is taken off, and the credential is hashed
    /// again when it is presented again.
    pub async fn replace_hash(
        &self,
        table: &str,
        column: &str,
        record_id: &str,
        previous_hash: &str,
        current_hash: &str,
    ) {
        let quoted = quote_identifier(column);
        let statement = format!(
            r#"UPDATE {} SET {quoted} = $1 WHERE "_id" = $2::uuid AND {quoted} = $3"#,
            quote_identifier(table)
        );
        let replaced = sqlx::query(sqlx::AssertSqlSafe(statement))
            .bind(current_hash)
            .bind(record_id)
            .bind(previous_hash)
            .execute(&self.pool)
            .await;
        if let Err(error) = replaced {
            tracing::warn!(
                %error,
                "Could not hash {table}.{column} {record_id} again with ENCRYPTION_SECRET: it is hashed again when it is presented again."
            );
            return;
        }
        self.mark_presented(table, column, record_id).await;
    }
}

/// What a process remembers of the credentials it took off the list lately:
/// until when each is not taken off again.
#[derive(Debug, Default)]
struct Marked {
    until: HashMap<String, i64>,
}

impl Marked {
    /// Whether `key` was taken off the list less than ten minutes before
    /// `now_ms`.
    fn is_marked(&self, key: &str, now_ms: i64) -> bool {
        self.until.get(key).is_some_and(|until| *until > now_ms)
    }

    /// Remembers `key` as taken off the list at `now_ms`, once everything
    /// else is forgotten if `MOST_MARKED` are remembered already.
    fn remember(&mut self, key: String, now_ms: i64) {
        if self.until.len() >= MOST_MARKED {
            self.until.clear();
        }
        self.until.insert(key, now_ms.saturating_add(MARKED_FOR_MS));
    }
}

/// `name` as a quoted SQL identifier (`quoteIdentifier`).
fn quote_identifier(name: &str) -> String {
    format!("\"{}\"", name.replace('"', "\"\""))
}

/// The system clock, in milliseconds since the epoch.
fn system_now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| {
            i64::try_from(since.as_millis()).unwrap_or(i64::MAX)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_credential_is_remembered_for_ten_minutes() {
        let mut marked = Marked::default();
        assert!(!marked.is_marked("User.password.a", 1_000));
        marked.remember("User.password.a".to_string(), 1_000);
        assert!(marked.is_marked("User.password.a", 1_000 + MARKED_FOR_MS - 1));
        assert!(!marked.is_marked("User.password.a", 1_000 + MARKED_FOR_MS));
        assert!(!marked.is_marked("User.password.b", 1_000));
    }

    #[test]
    fn once_it_remembers_the_most_it_forgets_them_all() {
        let mut marked = Marked::default();
        for at in 0..MOST_MARKED {
            marked.remember(format!("User.password.{at}"), 0);
        }
        assert_eq!(marked.until.len(), MOST_MARKED);
        assert!(marked.is_marked("User.password.0", 0));
        marked.remember("ApiKey.apiKey.a".to_string(), 0);
        assert_eq!(marked.until.len(), 1);
        assert!(!marked.is_marked("User.password.0", 0));
        assert!(marked.is_marked("ApiKey.apiKey.a", 0));
    }

    #[test]
    fn a_name_is_quoted_as_node_quotes_it() {
        assert_eq!(quote_identifier("User"), "\"User\"");
        assert_eq!(quote_identifier("Odd\"Name"), "\"Odd\"\"Name\"");
    }

    #[test]
    fn the_system_clock_is_read_in_milliseconds() {
        assert!(system_now_ms() > 1_700_000_000_000);
    }
}
