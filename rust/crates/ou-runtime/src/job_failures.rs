//! What the run of a scheduled job could not do, told from where it failed.
//!
//! A job that goes through many things does not stop at the one that fails. Its run ends as failed
//! all the same: how it ended is what OneUptime Health and the master admins hear of it, and a line
//! in the log is read by nobody. What goes on past a failure tells of it here ([`one_failed`]), and
//! what runs the job hears it ([`heard`]).
//!
//! A step that waits for its next try, and somebody else's system that does not answer, are no
//! failures of the run.

use parking_lot::Mutex;
use std::fmt::Display;
use std::future::Future;

tokio::task_local! {
    /// What failed in the run this task works for.
    static OF_THIS_RUN: Mutex<Vec<Failures>>;
}

/// The things of one kind that failed in a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failures {
    /// What they are, as in "3 schedules failed".
    pub what: &'static str,
    pub count: u64,
    /// What the first of them failed with.
    pub first_error: String,
}

/// Runs a job, and answers beside it what it told of ([`one_failed`]), by kind in the order they
/// were first told of.
pub async fn heard<F: Future>(run: F) -> (F::Output, Vec<Failures>) {
    let listened_to = async {
        let answer = run.await;
        let failures = OF_THIS_RUN.with(|failures| std::mem::take(&mut *failures.lock()));
        (answer, failures)
    };
    OF_THIS_RUN.scope(Mutex::default(), listened_to).await
}

/// Tells the run under way that one of the `what` it goes through failed with `error`. The caller
/// logs which one. Nothing hears it outside a run, and in a task of its own (`tokio::spawn`).
pub fn one_failed(what: &'static str, error: &dyn Display) {
    // Outside a run, whoever asked for the work is told by what the function answers.
    let _ = OF_THIS_RUN.try_with(|failures| {
        let mut failures = failures.lock();
        if let Some(earlier) = failures.iter_mut().find(|earlier| earlier.what == what) {
            earlier.count += 1;
            return;
        }
        failures.push(Failures {
            what,
            count: 1,
            first_error: error.to_string(),
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn whoever_runs_a_job_hears_what_failed_in_it_by_kind() {
        let (answer, failures) = heard(async {
            one_failed("schedules", &"the database is gone");
            tokio::task::yield_now().await;
            one_failed("people", &"no such person");
            one_failed("schedules", &"another reason");
            7
        })
        .await;
        assert_eq!(answer, 7);
        assert_eq!(
            failures,
            [
                Failures {
                    what: "schedules",
                    count: 2,
                    first_error: "the database is gone".to_string(),
                },
                Failures {
                    what: "people",
                    count: 1,
                    first_error: "no such person".to_string(),
                },
            ]
        );
    }

    #[tokio::test]
    async fn each_run_hears_its_own_failures() {
        one_failed("schedules", &"told outside a run");
        let (_, failures) = heard(async {}).await;
        assert_eq!(failures, []);
        let ((_, inner), outer) = heard(heard(async { one_failed("pages", &"no") })).await;
        assert_eq!((inner.len(), outer.len()), (1, 0));
    }
}
