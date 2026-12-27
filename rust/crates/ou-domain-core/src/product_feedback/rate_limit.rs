//! How many answers one person may give in an hour (Node's
//! `Server/Utils/ProductFeedbackRateLimit.ts`, issue #6832): far more than
//! anyone answers, and few enough that a stuck loop or a script cannot fill
//! the table. Kept in this process's memory, per person, for an hour; the
//! people kept longest are forgotten first once [`RateLimit::max_people`]
//! are kept. The same counter, with other numbers, holds how much Give
//! feedback is emailed ([`crate::product_feedback::give_feedback`]).

use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};

/// How many answers one person may give in an hour
/// (`PRODUCT_FEEDBACK_ANSWERS_PER_HOUR`).
pub const PRODUCT_FEEDBACK_ANSWERS_PER_HOUR: usize = 30;
/// The window the answers are counted over (`PRODUCT_FEEDBACK_RATE_WINDOW_MS`).
pub const PRODUCT_FEEDBACK_RATE_WINDOW_MS: i64 = 60 * 60 * 1000;
/// The most people kept (`PRODUCT_FEEDBACK_RATE_MAX_PEOPLE`).
pub const PRODUCT_FEEDBACK_RATE_MAX_PEOPLE: usize = 10_000;

/// What a counter keeps: each person's recent answers, and the order the
/// people were first kept in (Node's `OldestKeyMap`, whose oldest key is the
/// first one written).
#[derive(Debug, Default)]
struct Kept {
    answers: HashMap<String, Vec<i64>>,
    order: VecDeque<String>,
}

/// One counter of answers per person (`ProductFeedbackRateLimit`).
#[derive(Debug)]
pub struct RateLimit {
    limit: usize,
    window_ms: i64,
    max_people: usize,
    kept: Mutex<Kept>,
}

impl Default for RateLimit {
    /// The answers' counter: [`PRODUCT_FEEDBACK_ANSWERS_PER_HOUR`] an hour.
    fn default() -> Self {
        Self::new(
            PRODUCT_FEEDBACK_ANSWERS_PER_HOUR,
            PRODUCT_FEEDBACK_RATE_WINDOW_MS,
            PRODUCT_FEEDBACK_RATE_MAX_PEOPLE,
        )
    }
}

impl RateLimit {
    /// A counter of `limit` a `window_ms` per person, keeping `max_people`.
    pub fn new(limit: usize, window_ms: i64, max_people: usize) -> Self {
        Self {
            limit,
            window_ms,
            max_people,
            kept: Mutex::new(Kept::default()),
        }
    }

    /// Whether `person_id` may give one more now; counts it when they may
    /// (`take`).
    pub fn take(&self, person_id: &str, now_ms: i64) -> bool {
        let mut kept = self.kept.lock();
        let window_ms = self.window_ms;
        let recent: Vec<i64> = kept
            .answers
            .get(person_id)
            .map(|answers| {
                answers
                    .iter()
                    .copied()
                    .filter(|at_ms| now_ms - at_ms < window_ms)
                    .collect()
            })
            .unwrap_or_default();
        let is_new = !kept.answers.contains_key(person_id);
        if is_new {
            kept.order.push_back(person_id.to_string());
        }
        let may = recent.len() < self.limit;
        let mut recent = recent;
        if may {
            recent.push(now_ms);
        }
        kept.answers.insert(person_id.to_string(), recent);
        if may {
            while kept.answers.len() > self.max_people {
                let Some(oldest) = kept.order.pop_front() else {
                    break;
                };
                kept.answers.remove(&oldest);
            }
        }
        may
    }

    /// How many people it keeps now (`size`).
    pub fn size(&self) -> usize {
        self.kept.lock().answers.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl RateLimit {
        /// The most people it keeps.
        fn max_people(&self) -> usize {
            self.max_people
        }
    }

    const HOUR: i64 = PRODUCT_FEEDBACK_RATE_WINDOW_MS;

    #[test]
    fn a_person_may_answer_so_many_times_an_hour_and_again_the_hour_after() {
        let limit = RateLimit::default();
        for _ in 0..PRODUCT_FEEDBACK_ANSWERS_PER_HOUR {
            assert!(limit.take("ada", 1_000));
        }
        assert!(!limit.take("ada", 1_000));
        // A refusal is not counted: an hour after the first, all are free again.
        assert!(!limit.take("ada", 1_000 + HOUR - 1));
        assert!(limit.take("ada", 1_000 + HOUR));
        // Somebody else was never held back.
        assert!(limit.take("grace", 1_000));
    }

    #[test]
    fn the_people_kept_longest_are_forgotten_first() {
        let limit = RateLimit::new(1, HOUR, 2);
        assert!(limit.take("first", 0));
        assert!(limit.take("second", 0));
        assert!(!limit.take("first", 1));
        assert!(limit.take("third", 2));
        assert_eq!(limit.size(), 2);
        // The first person was forgotten, so may answer again; the second may not.
        assert!(limit.take("first", 3));
        assert!(!limit.take("third", 3));
        assert_eq!(limit.max_people(), 2);
    }
}
