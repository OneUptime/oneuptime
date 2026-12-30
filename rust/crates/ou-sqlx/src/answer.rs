//! How long OneUptime waits for PostgreSQL's next answer, and what it does then.

use futures::stream::{BoxStream, Stream};
use sqlx_driver::{Connection, Error, PgPool, SqlStr};
use std::future::Future;
use std::pin::{pin, Pin};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::time::Sleep;

/// What a statement fails with that PostgreSQL did not answer in time, as on the Node release.
pub const QUERY_READ_TIMEOUT_MESSAGE: &str = "Query read timeout";

/// How long PostgreSQL has to answer once it is asked to stop a statement, and to answer a
/// connection that is given back.
const LAST_ANSWER_WAIT: Duration = Duration::from_secs(5);

/// How much of a statement the log shows.
const SHOWN_STATEMENT_CHARS: usize = 300;

/// Stops a statement by its text. Its process is not known here (sqlx keeps it to itself), and
/// behind a pooler that lends connections by transaction it may work for somebody else by now.
/// The same statement of another server is stopped only when it has run as long as this one:
/// past its own limit. `pg_stat_activity` shows the beginning of a long text.
const STOP_STATEMENT_SQL: &str = "SELECT count(pg_cancel_backend(pid)) FROM pg_stat_activity \
    WHERE state = 'active' AND pid <> pg_backend_pid() \
    AND datname = current_database() AND usename = current_user \
    AND query <> '' AND starts_with($1, query) \
    AND clock_timestamp() - query_start >= make_interval(secs => $2)";

/// The error of a statement PostgreSQL did not answer in time.
pub fn query_read_timeout() -> Error {
    Error::Io(std::io::Error::new(
        std::io::ErrorKind::TimedOut,
        QUERY_READ_TIMEOUT_MESSAGE,
    ))
}

/// Why nothing is asked any more over a connection that is given up.
fn not_sent() -> Error {
    Error::Io(std::io::Error::other(
        "The statement was not sent: its database connection is being closed, because PostgreSQL did not answer an earlier statement on it in time.",
    ))
}

/// `within`, and no longer than [`LAST_ANSWER_WAIT`].
pub(crate) fn last_answer_wait(within: Duration) -> Duration {
    within.min(LAST_ANSWER_WAIT)
}

/// How long PostgreSQL has for its next answer.
#[derive(Clone, Debug)]
pub(crate) struct Limit {
    pub(crate) within: Duration,
    /// The pool whose server is asked to stop a statement it does not answer.
    pub(crate) server: Option<PgPool>,
}

impl Limit {
    /// Asks PostgreSQL over another connection to stop `statement`: it holds its locks for as
    /// long as it runs, and nobody waits for it any more.
    fn stop(&self, statement: &SqlStr) {
        let waited_seconds = self.within.as_secs_f64();
        tracing::warn!(
            statement = shown(statement.as_str()),
            waited_seconds,
            "PostgreSQL does not answer a statement. OneUptime stops waiting for it and closes its connection."
        );
        let Some(server) = &self.server else {
            return;
        };
        let options = server.connect_options();
        let statement = statement.clone();
        let stopping = async move {
            let mut connection = sqlx_driver::ConnectOptions::connect(options.as_ref()).await?;
            let stopped: i64 = sqlx_driver::query_scalar(STOP_STATEMENT_SQL)
                .bind(statement.as_str())
                .bind((waited_seconds - 1.0).max(waited_seconds / 2.0))
                .fetch_one(&mut connection)
                .await?;
            connection.close().await?;
            Ok::<_, Error>(stopped)
        };
        tokio::spawn(async move {
            match tokio::time::timeout(LAST_ANSWER_WAIT, stopping).await {
                Ok(Ok(stopped)) => {
                    tracing::debug!(stopped, "asked PostgreSQL to stop a statement");
                }
                Ok(Err(error)) => {
                    tracing::warn!(%error, "could not ask PostgreSQL to stop a statement");
                }
                Err(_) => {
                    tracing::warn!("PostgreSQL does not answer the request to stop a statement");
                }
            }
        });
    }
}

/// The beginning of `statement`, for the log.
fn shown(statement: &str) -> String {
    let mut chars = statement.chars();
    let mut shown: String = chars.by_ref().take(SHOWN_STATEMENT_CHARS).collect();
    if chars.next().is_some() {
        shown.push_str("...");
    }
    shown
}

/// What a connection knows of its last statement.
#[derive(Debug, Default)]
pub(crate) struct Watch {
    /// Since when PostgreSQL owes an answer.
    waiting_since: Option<Instant>,
    /// PostgreSQL did not answer in time: nothing more is asked over this connection.
    given_up: bool,
}

impl Watch {
    pub(crate) fn is_given_up(&self) -> bool {
        self.given_up
    }

    pub(crate) fn may_ask(&self) -> Result<(), Error> {
        if self.given_up {
            Err(not_sent())
        } else {
            Ok(())
        }
    }

    /// How long PostgreSQL still has for the answer it owes when the connection is given back:
    /// what is left of `within`, and [`LAST_ANSWER_WAIT`].
    pub(crate) fn time_left(&self, within: Duration) -> Duration {
        let left = self.waiting_since.map_or(Duration::ZERO, |since| {
            within.saturating_sub(since.elapsed())
        });
        left + last_answer_wait(within)
    }
}

/// The wait for the answers to one statement.
#[derive(Debug)]
pub(crate) struct Wait<'c> {
    watch: &'c mut Watch,
    limit: Limit,
    statement: SqlStr,
    /// The end of the time for the next answer: set once PostgreSQL has said nothing.
    end: Option<Pin<Box<Sleep>>>,
    is_being_stopped: bool,
}

impl<'c> Wait<'c> {
    pub(crate) fn new(watch: &'c mut Watch, limit: Limit, statement: SqlStr) -> Self {
        Self {
            watch,
            limit,
            statement,
            end: None,
            is_being_stopped: false,
        }
    }

    /// PostgreSQL has said nothing: is its time over? At the end of the limit the statement is
    /// stopped, and PostgreSQL has [`LAST_ANSWER_WAIT`] more: to say that it stopped it, or
    /// what it had just finished.
    fn poll_is_over(&mut self, cx: &mut Context<'_>) -> Poll<()> {
        loop {
            let (watch, limit) = (&mut *self.watch, &self.limit);
            let is_being_stopped = self.is_being_stopped;
            let end = self.end.get_or_insert_with(|| {
                watch.waiting_since = Some(Instant::now());
                Box::pin(tokio::time::sleep(if is_being_stopped {
                    last_answer_wait(limit.within)
                } else {
                    limit.within
                }))
            });
            if end.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            self.end = None;
            if self.is_being_stopped {
                return Poll::Ready(());
            }
            self.is_being_stopped = true;
            self.watch.given_up = true;
            self.limit.stop(&self.statement);
        }
    }

    /// PostgreSQL said something: it has its whole time for what comes next.
    fn heard(&mut self) {
        self.end = None;
    }

    /// PostgreSQL has said all it had to say.
    fn ended(&mut self) {
        self.end = None;
        self.watch.waiting_since = None;
    }
}

/// `answer`, or [`query_read_timeout`] when PostgreSQL does not give it in time.
pub(crate) async fn answered<T>(
    mut wait: Wait<'_>,
    answer: impl Future<Output = Result<T, Error>>,
) -> Result<T, Error> {
    let mut answer = pin!(answer);
    std::future::poll_fn(|cx| match answer.as_mut().poll(cx) {
        Poll::Ready(answer) => {
            wait.ended();
            Poll::Ready(answer)
        }
        Poll::Pending => wait.poll_is_over(cx).map(|()| Err(query_read_timeout())),
    })
    .await
}

/// A statement's answers, and [`query_read_timeout`] as the last one when PostgreSQL falls
/// silent in between.
pub(crate) struct Answers<'e, T> {
    answers: BoxStream<'e, Result<T, Error>>,
    wait: Wait<'e>,
    is_over: bool,
}

impl<'e, T> Answers<'e, T> {
    pub(crate) fn new(answers: BoxStream<'e, Result<T, Error>>, wait: Wait<'e>) -> Self {
        Self {
            answers,
            wait,
            is_over: false,
        }
    }
}

impl<T> Stream for Answers<'_, T> {
    type Item = Result<T, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        if this.is_over {
            return Poll::Ready(None);
        }
        match this.answers.as_mut().poll_next(cx) {
            Poll::Ready(Some(Ok(answer))) => {
                this.wait.heard();
                Poll::Ready(Some(Ok(answer)))
            }
            Poll::Ready(last) => {
                this.wait.ended();
                this.is_over = true;
                Poll::Ready(last)
            }
            Poll::Pending => this.wait.poll_is_over(cx).map(|()| {
                this.is_over = true;
                Some(Err(query_read_timeout()))
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_shows_the_beginning_of_a_long_statement() {
        assert_eq!(shown("SELECT 1"), "SELECT 1");
        let long = "é".repeat(SHOWN_STATEMENT_CHARS + 1);
        assert_eq!(
            shown(&long),
            format!("{}...", "é".repeat(SHOWN_STATEMENT_CHARS))
        );
    }

    #[test]
    fn a_connection_given_back_has_what_is_left_of_its_time_and_a_little_more() {
        let within = Duration::from_secs(35);
        let mut watch = Watch::default();
        assert_eq!(watch.time_left(within), LAST_ANSWER_WAIT);
        watch.waiting_since = Some(Instant::now());
        let left = watch.time_left(within);
        assert!(
            left > within && left <= within + LAST_ANSWER_WAIT,
            "{left:?}"
        );
        let short = Duration::from_millis(200);
        watch.waiting_since = None;
        assert_eq!(watch.time_left(short), short);
    }
}
