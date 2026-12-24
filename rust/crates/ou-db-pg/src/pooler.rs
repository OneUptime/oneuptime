//! What a connection pooler in front of PostgreSQL has to let through.
//!
//! This server prepares each statement under a name in one trip and runs it by that name in the
//! next. A pooler that hands out PostgreSQL's connections by transaction may send the two trips to
//! two connections, and two clients' equal names to one: unless it keeps the statements itself,
//! as PgBouncer does from 1.21 on with `max_prepared_statements` above 0, one of them fails.

use sqlx::postgres::PgConnectOptions;
use sqlx::{Connection, PgConnection};

/// What to do about a pooler that does not keep prepared statements.
pub const KEEPS_NO_PREPARED_STATEMENTS: &str = "The connection pooler in front of PostgreSQL does not keep prepared statements. Set max_prepared_statements in PgBouncer (1.21 or later), or connect to PostgreSQL directly.";

/// Asks the PostgreSQL that `options` lead to as the server will: two sessions that each prepare
/// the same names, in turn. Fails as the server's own statements would.
pub async fn ask_as_the_server_does(options: &PgConnectOptions) -> Result<(), sqlx::Error> {
    let mut one = PgConnection::connect_with(options).await?;
    let mut other = PgConnection::connect_with(options).await?;
    // Each statement gets its session's next name. On a busy pooler the first may pass by chance.
    for statement in ["SELECT 1", "SELECT 2", "SELECT 3", "SELECT 4", "SELECT 5"] {
        sqlx::query(statement).execute(&mut one).await?;
        sqlx::query(statement).execute(&mut other).await?;
    }
    one.close().await?;
    other.close().await
}

/// Whether PostgreSQL's SQLSTATE `code` says that a prepared statement is not there, or already
/// is: what a pooler that keeps none answers this server.
pub fn is_prepared_statement_lost(code: &str) -> bool {
    matches!(code, "26000" | "42P05")
}
