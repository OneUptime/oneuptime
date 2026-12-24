//! Transactions, within the limit of the connection they run on.

use crate::connection::PgConnection;
use crate::pool::PoolConnection;
use futures::future::BoxFuture;
use sqlx_core::transaction::{
    begin_ansi_transaction_sql, commit_ansi_transaction_sql, rollback_ansi_transaction_sql,
    TransactionManager,
};
use sqlx_driver::postgres::PgTransactionManager;
use sqlx_driver::{Error, Postgres};
use std::fmt;
use std::marker::PhantomData;
use std::ops::{Deref, DerefMut};

/// A transaction, or a savepoint in one. It is rolled back when it is dropped without
/// [`commit`](Self::commit).
pub struct Transaction<'c, DB = Postgres> {
    connection: Lent<'c>,
    is_open: bool,
    database: PhantomData<DB>,
}

/// A transaction of PostgreSQL's.
pub type PgTransaction<'c> = Transaction<'c, Postgres>;

/// The connection a transaction runs on.
pub(crate) enum Lent<'c> {
    Borrowed(&'c mut PgConnection),
    Pooled(PoolConnection<Postgres>),
}

impl Lent<'_> {
    fn get(&self) -> &PgConnection {
        match self {
            Self::Borrowed(connection) => connection,
            Self::Pooled(connection) => connection,
        }
    }

    fn get_mut(&mut self) -> &mut PgConnection {
        match self {
            Self::Borrowed(connection) => connection,
            Self::Pooled(connection) => connection,
        }
    }
}

impl<'c> Transaction<'c, Postgres> {
    pub(crate) async fn begin(connection: Lent<'c>) -> Result<Self, Error> {
        // Open from here on: a `BEGIN` that fails half-way is rolled back as well.
        let mut transaction = Self {
            connection,
            is_open: true,
            database: PhantomData,
        };
        let ready = transaction.connection.get_mut().ready()?;
        let statement = begin_ansi_transaction_sql(ready.transaction_depth());
        ready
            .ask_watched(statement, |connection| {
                PgTransactionManager::begin(connection, None)
            })
            .await?;
        Ok(transaction)
    }

    /// Commits what was done in it.
    pub async fn commit(mut self) -> Result<(), Error> {
        let ready = self.connection.get_mut().ready()?;
        let statement = commit_ansi_transaction_sql(ready.transaction_depth().max(1));
        ready
            .ask_watched(statement, PgTransactionManager::commit)
            .await?;
        self.is_open = false;
        Ok(())
    }

    /// Takes back what was done in it.
    pub async fn rollback(mut self) -> Result<(), Error> {
        if self.connection.get().is_given_up() {
            // PostgreSQL rolls back what a closed connection had begun.
            return Ok(());
        }
        let ready = self.connection.get_mut().ready()?;
        let statement = rollback_ansi_transaction_sql(ready.transaction_depth().max(1));
        ready
            .ask_watched(statement, PgTransactionManager::rollback)
            .await?;
        self.is_open = false;
        Ok(())
    }
}

impl<DB> fmt::Debug for Transaction<'_, DB> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Transaction")
            .field("is_open", &self.is_open)
            .finish_non_exhaustive()
    }
}

impl Deref for Transaction<'_, Postgres> {
    type Target = PgConnection;

    fn deref(&self) -> &PgConnection {
        self.connection.get()
    }
}

impl DerefMut for Transaction<'_, Postgres> {
    fn deref_mut(&mut self) -> &mut PgConnection {
        self.connection.get_mut()
    }
}

impl AsMut<PgConnection> for Transaction<'_, Postgres> {
    fn as_mut(&mut self) -> &mut PgConnection {
        self
    }
}

impl<DB> Drop for Transaction<'_, DB> {
    fn drop(&mut self) {
        if !self.is_open {
            return;
        }
        // Sent with the connection's next statement, or when it is given back.
        if let Ok(ready) = self.connection.get_mut().ready() {
            PgTransactionManager::start_rollback(ready.connection());
        }
    }
}

/// Whatever a transaction can begin on (sqlx's `Acquire`).
pub trait Acquire<'c> {
    /// Begins a transaction, or a savepoint in the one there is.
    fn begin(self) -> BoxFuture<'c, Result<Transaction<'c, Postgres>, Error>>;
}

impl<'c> Acquire<'c> for &'c mut PgConnection {
    fn begin(self) -> BoxFuture<'c, Result<Transaction<'c, Postgres>, Error>> {
        Box::pin(Transaction::begin(Lent::Borrowed(self)))
    }
}

impl<'c> Acquire<'c> for &'c mut PoolConnection<Postgres> {
    fn begin(self) -> BoxFuture<'c, Result<Transaction<'c, Postgres>, Error>> {
        Acquire::begin(&mut **self)
    }
}

impl<'c> Acquire<'c> for &'c mut Transaction<'_, Postgres> {
    fn begin(self) -> BoxFuture<'c, Result<Transaction<'c, Postgres>, Error>> {
        Acquire::begin(&mut **self)
    }
}
