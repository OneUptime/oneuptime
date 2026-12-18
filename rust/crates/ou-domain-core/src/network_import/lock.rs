//! The locks an import holds, as PostgreSQL advisory locks: one import of a project at a time,
//! and one monitor being given to a device at a time (Node's `Semaphore` locks).

use sqlx::pool::PoolConnection;
use sqlx::{Connection, PgConnection, PgPool, Postgres};
use std::time::Duration;

/// What a lock is held on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockSpace {
    /// A project's discovery imports (`NetworkDeviceDiscoveryImport`).
    ProjectImports,
    /// The monitors made for a device (`NetworkDeviceMonitor:Device:<id>`).
    DeviceMonitors,
    /// The auto import rules at work (`NetworkDeviceDiscovery:ProcessAutoImportRules`).
    AutoImportSweep,
}

impl LockSpace {
    /// The advisory locks' first key: each space's own.
    fn key(self) -> i32 {
        match self {
            Self::ProjectImports => 0x4e44_4949,
            Self::DeviceMonitors => 0x4e44_4d4e,
            Self::AutoImportSweep => 0x4e44_4152,
        }
    }
}

/// The database session a lock is held by.
enum Session {
    /// One of the pool's, given back when the lock is.
    Pooled(PoolConnection<Postgres>),
    /// One of its own, so a lock held for long takes none of the pool's.
    Own(PgConnection),
}

impl Session {
    fn conn(&mut self) -> &mut PgConnection {
        match self {
            Self::Pooled(conn) => conn,
            Self::Own(conn) => conn,
        }
    }
}

/// A lock held until it is released, or until its session ends with the process.
pub struct AdvisoryLock {
    session: Session,
    space: LockSpace,
    name: String,
}

impl std::fmt::Debug for AdvisoryLock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AdvisoryLock")
            .field("space", &self.space)
            .field("name", &self.name)
            .finish_non_exhaustive()
    }
}

impl AdvisoryLock {
    /// The lock, on a session of its own, or `None` while another holds it: for work that may
    /// take long.
    pub async fn try_hold(
        pool: &PgPool,
        space: LockSpace,
        name: &str,
    ) -> Result<Option<Self>, sqlx::Error> {
        let mut conn = pool.acquire().await?.detach();
        let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
            .bind(space.key())
            .bind(name)
            .fetch_one(&mut conn)
            .await?;
        if !taken {
            let _ = conn.close().await;
            return Ok(None);
        }
        // Idle while the import works: PostgreSQL must not end the session, and free the
        // lock, before the import is done (#14725).
        ou_db_pg::session::keep_while_idle(&mut conn).await?;
        Ok(Some(Self {
            session: Session::Own(conn),
            space,
            name: name.to_string(),
        }))
    }

    /// The lock, waited for up to `wait`, or `None` when another held it all that time.
    pub async fn wait_for(
        pool: &PgPool,
        space: LockSpace,
        name: &str,
        wait: Duration,
    ) -> Result<Option<Self>, sqlx::Error> {
        let mut conn = pool.acquire().await?;
        let give_up_at = tokio::time::Instant::now() + wait;
        loop {
            let taken: bool = sqlx::query_scalar("SELECT pg_try_advisory_lock($1, hashtext($2))")
                .bind(space.key())
                .bind(name)
                .fetch_one(&mut *conn)
                .await?;
            if taken {
                if let Err(error) = ou_db_pg::session::keep_while_idle(&mut conn).await {
                    // Not back to the pool with the lock: closed, it frees it.
                    conn.close_on_drop();
                    return Err(error);
                }
                return Ok(Some(Self {
                    session: Session::Pooled(conn),
                    space,
                    name: name.to_string(),
                }));
            }
            if tokio::time::Instant::now() >= give_up_at {
                return Ok(None);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }

    /// Frees the lock. One that cannot be freed is freed with its session.
    pub async fn release(mut self) {
        let freed = sqlx::query("SELECT pg_advisory_unlock($1, hashtext($2))")
            .bind(self.space.key())
            .bind(&self.name)
            .execute(self.session.conn())
            .await;
        match self.session {
            Session::Own(conn) => {
                let _ = conn.close().await;
            }
            Session::Pooled(mut conn) if freed.is_err() => conn.close_on_drop(),
            // Back to the pool with the idle session timeout it opened with.
            Session::Pooled(mut conn) => {
                if ou_db_pg::session::stop_keeping_while_idle(&mut conn)
                    .await
                    .is_err()
                {
                    conn.close_on_drop();
                }
            }
        }
    }
}
