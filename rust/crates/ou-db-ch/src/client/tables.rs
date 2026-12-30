//! Whether ClickHouse's tables are this release's (#17777).
//!
//! A server that starts while ClickHouse is away goes on without it, and brings the tables to its
//! release once ClickHouse answers. Until then its client is answered as it is while ClickHouse
//! is away: what is sent in is kept or refused, what is read is asked for again later, and nothing
//! is written to the tables of an older release. ClickHouse's own tables (`system.*`) can be read
//! all the while: they say what is wrong with it.

use std::sync::Arc;

use parking_lot::Mutex;

use super::{is_read_statement, reads_server_state, ClickHouseClient, ClickHouseError};

/// Whether ClickHouse's tables are this release's, as all who share it see it. They are, unless
/// somebody says why they are not.
#[derive(Debug, Clone, Default)]
pub struct ReleaseTables {
    missing: Arc<Mutex<Option<String>>>,
}

impl ReleaseTables {
    /// They are not, or not yet, for this reason.
    pub fn are_missing(&self, why: impl Into<String>) {
        *self.missing.lock() = Some(why.into());
    }

    /// They are.
    pub fn are_there(&self) {
        *self.missing.lock() = None;
    }

    /// Why they are not.
    pub fn why_missing(&self) -> Option<String> {
        self.missing.lock().clone()
    }

    fn check(&self) -> Result<(), ClickHouseError> {
        match self.why_missing() {
            Some(why) => Err(ClickHouseError::Away(why)),
            None => Ok(()),
        }
    }
}

impl ClickHouseClient {
    /// This client, which uses OneUptime's tables once `tables` says that they are there.
    #[must_use]
    pub fn needing(mut self, tables: ReleaseTables) -> Self {
        self.tables = tables;
        self
    }

    /// Whether the tables this client uses are this release's.
    pub fn tables(&self) -> &ReleaseTables {
        &self.tables
    }

    /// An error while `sql` has to wait for the tables: not when it only reads, and none of
    /// OneUptime's.
    pub(super) fn may_run(&self, sql: &str) -> Result<(), ClickHouseError> {
        let reads_none = || reads_server_state(sql) || !sql.to_ascii_lowercase().contains("from");
        match self.tables.check() {
            Err(_) if is_read_statement(sql) && reads_none() => Ok(()),
            checked => checked,
        }
    }

    /// An error while rows have to wait for the tables.
    pub(super) fn may_insert(&self) -> Result<(), ClickHouseError> {
        self.tables.check()
    }
}
