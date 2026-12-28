//! The notifications PostgreSQL sends (`LISTEN`).

use crate::pool::PgPool;
use sqlx_driver::Error;
use std::ops::{Deref, DerefMut};

/// sqlx's listener, over a connection of a [`PgPool`]. The pool's limit does not reach it: it
/// waits for news, and no news is no failure. Whoever needs to know that PostgreSQL still hears
/// it asks it something.
#[derive(Debug)]
pub struct PgListener(sqlx_driver::postgres::PgListener);

impl PgListener {
    /// One on a connection of `pool`'s, which it keeps.
    pub async fn connect_with(pool: &PgPool) -> Result<Self, Error> {
        sqlx_driver::postgres::PgListener::connect_with(pool.driver())
            .await
            .map(Self)
    }
}

impl Deref for PgListener {
    type Target = sqlx_driver::postgres::PgListener;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for PgListener {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
