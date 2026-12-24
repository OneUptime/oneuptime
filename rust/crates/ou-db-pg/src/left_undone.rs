//! What a save left undone beside the record it saved, for whoever saved it to be told.
//!
//! A hook may go on once its record is written: saving a data check makes its monitor. When that
//! fails the record is saved all the same, so the failure is no answer to the save. The hook
//! tells of it here ([`tell`]), and what answers the save hears it ([`heard`]): the API says it
//! on its answer, a workflow's step in its log.

use parking_lot::Mutex;
use std::future::Future;

/// The most of them that one answer says; the others are counted.
const MOST_SAID: usize = 20;

tokio::task_local! {
    static HEARD: Mutex<Heard>;
}

#[derive(Debug, Default)]
struct Heard {
    said: Vec<String>,
    more: usize,
}

/// Runs `saves`, and answers beside it what their hooks left undone.
pub async fn heard<F: Future>(saves: F) -> (F::Output, Vec<String>) {
    let listened_to = async {
        let answer = saves.await;
        let Heard { mut said, more } = HEARD.with(|heard| std::mem::take(&mut *heard.lock()));
        if more > 0 {
            said.push(format!("And {more} more."));
        }
        (answer, said)
    };
    HEARD.scope(Mutex::new(Heard::default()), listened_to).await
}

/// Tells whoever saves what was left undone, or the log where nobody hears it.
pub fn tell(left_undone: &str) {
    let told = HEARD.try_with(|heard| {
        let mut heard = heard.lock();
        if heard.said.iter().any(|said| said == left_undone) {
            return;
        }
        if heard.said.len() < MOST_SAID {
            heard.said.push(left_undone.to_string());
        } else {
            heard.more += 1;
        }
    });
    if told.is_err() {
        tracing::warn!("{left_undone}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn whoever_saves_hears_what_was_left_undone_once() {
        let (answer, left_undone) = heard(async {
            tell("Its monitor could not be made.");
            tokio::task::yield_now().await;
            tell("Its monitor could not be made.");
            tell("Its SLO could not be made.");
            7
        })
        .await;
        assert_eq!(answer, 7);
        assert_eq!(
            left_undone,
            [
                "Its monitor could not be made.",
                "Its SLO could not be made."
            ]
        );
        // Nobody hears this one, which is no fault.
        tell("Nobody listens.");
        let (_, nothing) = heard(async {}).await;
        assert_eq!(nothing, Vec::<String>::new());
    }

    #[tokio::test]
    async fn a_long_list_is_cut_and_counted() {
        let (_, left_undone) = heard(async {
            for number in 0..25 {
                tell(&format!("Check {number} has no monitor."));
            }
        })
        .await;
        assert_eq!(left_undone.len(), MOST_SAID + 1);
        assert_eq!(left_undone.last().map(String::as_str), Some("And 5 more."));
    }
}
