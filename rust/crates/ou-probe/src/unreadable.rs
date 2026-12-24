//! What a target sent that the probe's own code fails on.
//!
//! A damaged answer can make a database driver or a parser panic. It is an answer that the check
//! cannot use, so the attempt has failed: it is tried again as any failed one is, and then
//! reported with a cause. A monitor that kept its status while none of its checks came to an end
//! would look healthy. The cause says whose answer could not be read. What panicked, and where,
//! is for the probe's log alone.

use ou_runtime::faults;
use std::fmt;
use std::future::Future;

tokio::task_local! {
    /// What the task reads the answers of, as the log calls it.
    static CHECKED: String;
}

/// Runs `work`, which checks `what`: the log calls it that.
pub(crate) async fn checking<F: Future>(what: String, work: F) -> F::Output {
    CHECKED.scope(what, work).await
}

/// Why an attempt failed when the probe could not read what its target sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Unreadable {
    /// Who sent it, such as "The database server".
    sender: &'static str,
}

impl fmt::Display for Unreadable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sender = self.sender;
        write!(f, "{sender} sent an answer that the probe could not read.")
    }
}

impl From<Unreadable> for String {
    fn from(unreadable: Unreadable) -> Self {
        unreadable.to_string()
    }
}

/// One attempt, which reads what `sender` answers. It fails as [`Unreadable`] when the probe's
/// own code does.
pub(crate) async fn attempt<T, E: From<Unreadable>>(
    sender: &'static str,
    attempt: impl Future<Output = Result<T, E>>,
) -> Result<T, E> {
    match part(attempt).await {
        Some(ended) => ended,
        None => Err(Unreadable { sender }.into()),
    }
}

/// Work that others do not need to go on. Nothing when the probe's own code failed in it.
pub(crate) async fn part<T>(part: impl Future<Output = T>) -> Option<T> {
    match faults::caught(part).await {
        Ok(ended) => Some(ended),
        Err(panicked) => {
            note(&panicked.with_place());
            None
        }
    }
}

/// Why a collection from `target`, such as "this host", or a test of it has no result when the
/// probe's own code failed in it.
pub(crate) fn not_read(target: &str) -> String {
    format!("The probe could not read what {target} answered. The probe's log says why.")
}

/// Logs `why` the probe's own code could not go on, by what it was checking.
pub(crate) fn note(why: &str) {
    let what = CHECKED
        .try_with(Clone::clone)
        .unwrap_or_else(|_| "A check".to_string());
    tracing::error!("{what}: {why}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::capture_logs;
    use std::panic;

    #[tokio::test]
    async fn an_answer_that_cannot_be_read_fails_the_attempt_and_is_explained_in_the_log() {
        let (logs, _guard) = capture_logs();
        let read = |answer: Result<u8, String>| async move {
            tokio::task::yield_now().await;
            answer
        };
        // What an attempt gives is left as it is.
        assert_eq!(attempt("The server", read(Ok(7))).await, Ok(7));
        let refused = attempt("The server", read(Err("Refused.".to_string()))).await;
        assert_eq!(refused, Err("Refused.".to_string()));
        assert_eq!(part(async { 7 }).await, Some(7));
        assert_eq!(logs.count(""), 0, "{logs:?}");

        let damaged = async { panic::resume_unwind(Box::new("index 4 of 3")) };
        let failed: Result<u8, String> = checking(
            "Monitor mon-1".to_string(),
            attempt("The time server", damaged),
        )
        .await;
        let words = "The time server sent an answer that the probe could not read.";
        assert_eq!(failed, Err(words.to_string()));
        let optional = async { panic::resume_unwind(Box::new("index 9 of 8")) };
        assert_eq!(part::<u8>(optional).await, None);
        for line in [
            "Monitor mon-1: an error in OneUptime's code: index 4 of 3",
            "A check: an error in OneUptime's code: index 9 of 8",
        ] {
            assert_eq!(logs.count(line), 1, "{line}: {logs:?}");
        }
    }
}
