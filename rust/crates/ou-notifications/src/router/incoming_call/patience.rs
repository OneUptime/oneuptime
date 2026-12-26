//! The database calls of a phone call. A caller is on the line and nobody asks again for them, so
//! one that fails is made again.

use std::future::Future;
use std::time::Duration;

use ou_db_pg::DbError;
use tokio::time::{sleep, timeout_at, Instant};

/// For how long a caller waits for the database in all: Twilio gives an answer 15 seconds, and
/// the SIP voice gateway 12.
const LASTS: Duration = Duration::from_secs(10);
/// The pause before a call is made again.
const PAUSE: Duration = Duration::from_millis(250);

/// How long one request about a phone call still waits for the database.
#[derive(Debug, Clone, Copy)]
pub(super) struct Patience {
    until: Instant,
}

impl Patience {
    pub(super) fn from_now() -> Self {
        Self {
            until: Instant::now() + LASTS,
        }
    }

    /// What `step` gives. It is taken again while the database fails, so it has to be safe to
    /// take twice.
    pub(super) async fn again<T, F>(self, step: impl Fn() -> F) -> Result<T, DbError>
    where
        F: Future<Output = Result<T, DbError>>,
    {
        let mut last = DbError::ServiceUnavailable("The database did not answer in time.".into());
        loop {
            match timeout_at(self.until, step()).await {
                Ok(Err(error)) if error.http_status() >= 500 => last = error,
                Ok(done) => return done,
                Err(_) => return Err(last),
            }
            if self.until.saturating_duration_since(Instant::now()) <= PAUSE {
                return Err(last);
            }
            tracing::warn!("A phone call waits, because the database does not answer: {last}");
            sleep(PAUSE).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[tokio::test(start_paused = true)]
    async fn a_step_the_database_fails_is_taken_again_until_the_patience_is_over() {
        let begun = Instant::now();
        let patience = Patience::from_now();
        let taken = Cell::new(0);
        let away = || {
            taken.set(taken.get() + 1);
            let answer = if taken.get() < 4 {
                Err(DbError::Database("the server is starting".into()))
            } else {
                Ok(taken.get())
            };
            async move { answer }
        };
        assert_eq!(patience.again(away).await.ok(), Some(4));
        assert_eq!(begun.elapsed(), PAUSE * 3);

        // One that is refused is not taken again.
        let refused = || async { Err::<(), _>(DbError::BadData("no such day".into())) };
        assert!(matches!(
            patience.again(refused).await,
            Err(DbError::BadData(_))
        ));
        assert_eq!(begun.elapsed(), PAUSE * 3);

        // One that never ends is given up when the time is over, and so is the next.
        let hangs = std::future::pending::<Result<(), DbError>>;
        assert!(patience.again(hangs).await.is_err());
        assert_eq!(begun.elapsed(), LASTS);
        assert!(patience.again(hangs).await.is_err());
        assert_eq!(begun.elapsed(), LASTS);
    }
}
