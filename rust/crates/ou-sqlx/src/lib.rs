//! PostgreSQL's driver as OneUptime's crates use it: sqlx, under its own name, with a limit on
//! how long PostgreSQL may stay silent.
//!
//! sqlx waits for an answer for ever, and has no setting for its sockets' keepalive or
//! `TCP_USER_TIMEOUT`. When PostgreSQL's machine loses its power, a cloud fails over or a
//! firewall forgets a connection, nobody closes it, and what waits on it hangs until OneUptime
//! is restarted (#17633). So a pool can have a limit ([`PgPoolOptions::answer_within`]), as the
//! Node release's had a client class of its own (`CancelOnTimeoutClient`). It holds for all
//! that waits for PostgreSQL over the pool's connections: a statement, each further row of its
//! answer, `BEGIN` and `COMMIT`, and the test of a connection when it is lent and given back.
//!
//! A pool without a limit and a connection opened directly wait as sqlx does: a migration, an
//! index build or a backup takes the time it needs.
//!
//! A pool can also have a watcher ([`PgPoolOptions::watched_by`]), which is told of every statement
//! over its connections, whoever asks it.

mod answer;
mod connection;
mod listener;
#[cfg(feature = "mysql")]
mod mysql_sign_in;
pub mod pool;
mod transaction;
mod watcher;

pub use answer::{query_read_timeout, QUERY_READ_TIMEOUT_MESSAGE};
pub use connection::{ConnectOptions, Connection, PgConnection};
pub use pool::PgPool;
pub use sqlx_driver::*;
pub use transaction::{Acquire, PgTransaction, Transaction};
pub use watcher::{StatementEnd, StatementWatcher, WatchedStatement};

/// PostgreSQL's types, as sqlx has them.
pub mod postgres {
    pub use crate::listener::PgListener;
    pub use crate::pool::{PgPool, PgPoolOptions};
    pub use crate::{PgConnection, PgTransaction};
    pub use sqlx_driver::postgres::*;
}
