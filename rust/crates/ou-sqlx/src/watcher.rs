//! Who is told of what a pool's connections are asked, and of the connections it could not lend.

use futures::stream::{BoxStream, Stream};
use sqlx_driver::Error;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

/// Is told of every statement over the connections of its pool
/// ([`PgPoolOptions::watched_by`](crate::pool::PgPoolOptions::watched_by)), `BEGIN` and `COMMIT`
/// too, and of every connection the pool could not lend.
pub trait StatementWatcher: Send + Sync {
    /// `sql` is asked now, if need be as soon as a connection is free.
    fn asked(&self, sql: &str) -> Box<dyn WatchedStatement>;

    /// The pool lent no connection, for `error`.
    fn not_lent(&self, error: &Error);
}

/// A statement that a [`StatementWatcher`] was told of.
pub trait WatchedStatement: Send {
    /// It ended, as `end` says.
    fn ended(self: Box<Self>, end: StatementEnd<'_>);
}

/// How a statement ended.
#[derive(Debug, Clone, Copy)]
pub enum StatementEnd<'a> {
    /// PostgreSQL answered it.
    Answered,
    /// It failed with this error.
    Failed(&'a Error),
    /// Whoever asked it stopped waiting before PostgreSQL said anything.
    GivenUp,
}

/// A statement whose watcher is told once how it ended.
pub(crate) struct Watched {
    statement: Option<Box<dyn WatchedStatement>>,
    /// Whether PostgreSQL has said anything yet.
    is_heard: bool,
}

impl Watched {
    /// `sql`, which is asked now. Without a `watcher` nobody is told.
    pub(crate) fn by(watcher: Option<&Arc<dyn StatementWatcher>>, sql: &str) -> Self {
        Self {
            statement: watcher.map(|watcher| watcher.asked(sql)),
            is_heard: false,
        }
    }

    fn ended(&mut self, end: StatementEnd<'_>) {
        if let Some(statement) = self.statement.take() {
            statement.ended(end);
        }
    }

    /// Its one `answer`.
    pub(crate) async fn answered<T>(
        mut self,
        answer: impl Future<Output = Result<T, Error>>,
    ) -> Result<T, Error> {
        let answer = answer.await;
        self.ended(match &answer {
            Ok(_) => StatementEnd::Answered,
            Err(error) => StatementEnd::Failed(error),
        });
        answer
    }

    /// Its `answers`, one after the other.
    pub(crate) fn answers<'c, T: 'c>(
        self,
        answers: BoxStream<'c, Result<T, Error>>,
    ) -> BoxStream<'c, Result<T, Error>> {
        if self.statement.is_none() {
            return answers;
        }
        Box::pin(WatchedAnswers {
            answers,
            statement: self,
        })
    }
}

impl Drop for Watched {
    /// Whoever needs no further row stops as well, after an answer.
    fn drop(&mut self) {
        self.ended(if self.is_heard {
            StatementEnd::Answered
        } else {
            StatementEnd::GivenUp
        });
    }
}

struct WatchedAnswers<'c, T> {
    answers: BoxStream<'c, Result<T, Error>>,
    statement: Watched,
}

impl<T> Stream for WatchedAnswers<'_, T> {
    type Item = Result<T, Error>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let answer = this.answers.as_mut().poll_next(cx);
        match &answer {
            Poll::Ready(Some(Ok(_))) => this.statement.is_heard = true,
            Poll::Ready(Some(Err(error))) => this.statement.ended(StatementEnd::Failed(error)),
            Poll::Ready(None) => this.statement.ended(StatementEnd::Answered),
            Poll::Pending => {}
        }
        answer
    }
}
